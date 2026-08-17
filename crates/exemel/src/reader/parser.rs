//! Reader type `Parser`.

mod content;
mod dtd;
mod element;
mod entity;
mod external_subset_scan;
mod retry;
mod scanner;
mod text_run;

#[cfg(test)]
mod interrupted_campaign_tests;

use self::retry::{RetryScan, ScanKind};
use self::text_run::TextTrigger;
use crate::chars::version_agnostic_plain_literal_run;
use alloc::collections::BTreeSet;
use alloc::sync::Arc;

use crate::interner::{DISTINCT_NAME_BYTE_LIMIT, DISTINCT_NAME_LIMIT};
use crate::reader::att_decl::AttDecl;
use crate::reader::attribute_default_decl::AttributeDefaultDecl;
use crate::reader::attribute_shapes::AttributeShapes;
use crate::reader::chars;
use crate::reader::content_model::ContentModel;
use crate::reader::declared_id_attribute::DeclaredIdAttribute;
use crate::reader::helpers::{
    ParseResult, advance, advance_line_column, attr_value, event_into_owned, is_zero, lt,
    normalize_public_id,
};
use crate::reader::open_elem::OpenElem;
use crate::reader::options::ReaderOptions;
use crate::reader::parse_failure::ParseFailure;
use crate::reader::phase::Phase;
use crate::reader::secure_collections::{Map as SecureMap, Set as SecureSet};
use crate::reader::snapshot::Snapshot;
use crate::reader::step::Step;
use crate::reader::table_indexes::{LINEAR_SCAN_LIMIT, TableIndexes};
use crate::reader::validation_frame::ValidationFrame;
use crate::reader::xml_space::XmlSpace;
use crate::{Atom, Interner};
use crate::{Attribute, NamespaceBinding, XmlEvent};
use crate::{Error, Position};
use crate::{ExpandedName, QName};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem;
use core::{cell::Cell, result};
use memchr::memmem;

#[cfg(test)]
std::thread_local! {
    static SNAPSHOT_COST: Cell<(usize, usize, usize)> = const { Cell::new((0, 0, 0)) };
}

/// A declared external general parsed entity: `(name, public_id, system_id)`.
type ExternalEntityDecl = (Box<str>, Option<Box<str>>, Box<str>);
/// The `(public_id, system_id)` of an external identifier.
type ExternalId = (Option<Box<str>>, Option<Box<str>>);

/// The binding position or positions currently in scope for a namespace prefix.
#[derive(Debug)]
enum NamespaceIndex {
    /// A prefix declared once in the current scope.
    Current(usize),
    /// A prefix declared more than once. Retaining this stack preserves its capacity as nested
    /// scopes close and reopen.
    Stack(Vec<usize>),
}

#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "distinct one-shot parser state flags, not a state enum"
)]
pub(super) struct Parser {
    pub(super) pos: usize,
    /// The 1-based line and column *at offset zero of the current input buffer*, and the byte
    /// immediately before it.
    ///
    /// The cursor's own line and column are not maintained as it advances. They are derived on
    /// demand from this base by scanning the consumed prefix, which only the error path asks
    /// for, so a successful parse never pays for them and advancing the cursor costs an
    /// addition. `prev_base` is the byte before offset zero, so a `\r\n` straddling a compaction
    /// boundary is not counted as two line terminators.
    ///
    /// The base moves when a streaming reader discards a consumed prefix, and is re-established
    /// whenever the parser switches to a different input string — a general entity's replacement
    /// text, or a parameter entity's markup declarations.
    ///
    /// Both saturate at `u32::MAX` rather than wrapping: `max_document_size` is unbounded by
    /// default, so a document *can* exceed 2^32 characters, and a clamped position is merely
    /// imprecise where a wrapped one would be actively wrong.
    line_base: u32,
    column_base: u32,
    prev_base: u8,
    /// The absolute byte offset the line/column base describes. Zero, and so the start of the
    /// buffer, unless a streaming reader is discarding consumed prefixes.
    base_at: usize,
    /// The last parameter-entity inclusion point resolved in the current input, as its absolute
    /// offset, line, column, and preceding byte. The next inclusion further on resumes the
    /// line/column scan from here instead of from the base, so a run of references costs one
    /// pass over the DTD rather than one pass each. Cleared whenever the input is swapped.
    inclusion_memo: Option<(usize, u32, u32, u8)>,
    interner: Interner,
    options: ReaderOptions,
    pub(super) document_size_limit: Option<usize>,
    phase: Phase,
    pending_end: Option<(QName, ExpandedName)>,
    open: Vec<OpenElem>,
    ns_stack: Vec<(Option<Atom>, Atom)>,
    /// The innermost `ns_stack` binding for each prefix (and, under the `None` key, for the
    /// default namespace). Without it `resolve_prefix` walked the whole in-scope stack for every
    /// name — and the unprefixed case walked it in full every time, because a default-namespace
    /// binding usually does not exist at all. Only built once the stack exceeds
    /// `LINEAR_SCAN_LIMIT`, so shallow documents allocate nothing.
    ns_index: SecureMap<Option<Atom>, NamespaceIndex>,
    ns_index_built: bool,
    entities: Vec<(Box<str>, Box<str>)>,
    /// Internal-subset parameter entities (`<!ENTITY % name "value">`), keyed by name.
    param_entities: Vec<(Box<str>, Box<str>)>,
    /// External general parsed entities (`<!ENTITY name SYSTEM "uri">`): name -> (public, system).
    external_entities: Vec<ExternalEntityDecl>,
    /// Unparsed (`NDATA`) general entities, which may not be referenced from content, as
    /// `(name, system-id)` — the system id is needed by XSLT's `unparsed-entity-uri()` (§12.4).
    pub(super) unparsed_entities: Vec<(Box<str>, Box<str>)>,
    /// The notation names referenced by `NDATA` unparsed-entity declarations, validated once the
    /// whole DTD is known (a notation may be declared after the entity). See §4.7 Notation Declared.
    ndata_notations: Vec<Box<str>>,
    /// Resources supplied by the caller in response to a [`Step::NeedResource`] suspension, keyed
    /// by system identifier. `None` records "the caller was asked and had nothing", which stops
    /// the same URI being requested forever.
    ///
    /// Deliberately *not* part of [`Snapshot`]: surviving the rollback is precisely what makes the
    /// retry after a suspension find the resource and make progress. It also means each URI is
    /// fetched once even though an atomically-parsed DOCTYPE is re-parsed on every refill.
    resolved_resources: BTreeMap<Box<str>, Option<Box<str>>>,
    /// Whether an unresolved external reference produces [`Step::NeedResource`] instead of being skipped.
    /// Push consumers can answer requests. Pull conveniences report them as errors.
    pub(super) request_resources: bool,
    /// Source of the currently parsed external markup, when URI-aware loading is enabled.
    pub(super) resource_base_uri: Option<String>,
    /// Captured DTD element content models (for validation), keyed by element name; the
    /// `bool` records whether the declaration came from the external subset (Standalone VC).
    element_models: Vec<(Atom, ContentModel, bool)>,
    /// Declared notation names (for `NOTATION`-typed attribute validation).
    notations: Vec<Box<str>>,
    /// The declared root element name from `<!DOCTYPE name ...>` (for the Root VC).
    doctype_name: Option<Atom>,
    /// `standalone="yes"` in the XML declaration.
    standalone: bool,
    /// Whether any markup declaration was read from the external subset or a parameter
    /// entity (affects standalone and default-attribute validity constraints).
    saw_external_markup: bool,
    /// IDs seen in the document, for the ID/IDREF validity constraints.
    ids_declared: Vec<Atom>,
    /// Lazily built membership index for `ids_declared`.
    ids_index: SecureSet<Atom>,
    ids_index_built: bool,
    /// IDREF/IDREFS values referenced, checked against `ids_declared` at end of document.
    idrefs: Vec<Atom>,
    /// Content-model validation stack, one frame per open element (validating mode).
    validation_stack: Vec<ValidationFrame>,
    /// Cleared child lists of finished frames, reused so validation does not allocate a list per
    /// element.
    validation_children_pool: Vec<Vec<Atom>>,
    /// The stacks of the last snapshot that was not needed, refilled by the next snapshot so
    /// copying them keeps their allocations.
    spare_open: Vec<OpenElem>,
    spare_ns_stack: Vec<(Option<Atom>, Atom)>,
    spare_validation_stack: Vec<ValidationFrame>,
    saw_root: bool,
    saw_doctype: bool,
    depth: usize,
    xml_space: XmlSpace,
    att_decls: Vec<AttDecl>,
    failed_size_limit: bool,
    /// How far into the input the `Char`-production validation has already scanned. This
    /// advances monotonically and is intentionally excluded from `Snapshot`, so restoring
    /// a `NeedMore` snapshot never re-scans bytes that were already validated.
    chars_checked_to: usize,
    /// The complete input contains no `]`, so no borrowed character-data run can contain the
    /// forbidden `]]>` sequence. Incremental parsers leave this false.
    no_right_bracket: bool,
    /// Remaining cumulative entity-expansion budget for the whole document, in characters.
    /// Initialized from [`ReaderOptions::entity_expansion_limit`] and drawn down by *every*
    /// expansion — content references, attribute-value references, and parameter-entity
    /// references alike (never reset per reference) — so both the "billion laughs" (nested) and
    /// "quadratic blowup" (many shallow references) attacks are bounded by a single total.
    ///
    /// Rollback restores this output allowance. The separate DTD work allowance is never
    /// restored, so retries cannot reset the limit on repeated parsing and expansion.
    ///
    /// It is a `Cell` because attribute-value decoding runs from `&self` receivers; without the
    /// interior mutability those paths would have to allocate a fresh budget per value, which is
    /// exactly the defect this field exists to prevent.
    entity_budget: Cell<usize>,
    /// Bytes admitted to DTD parsing and expansion passes, including retries.
    /// Excluded from `Snapshot` so refill and resource rollback cannot replenish it.
    dtd_work_remaining: Cell<usize>,
    /// Bounded retry credit, replenished only by newly available input. Rollback and resource
    /// answers cannot restore it. See `retry` for the fixed credit per new byte.
    incremental_work_remaining: usize,
    incremental_credited_to: usize,
    #[cfg(test)]
    incremental_work_charged: usize,
    retry_scan: Cell<Option<RetryScan>>,
    retry_tag_start: Option<usize>,
    /// The document offset of a start tag that preflight found whole in the buffer, so the
    /// single-pass attribute parser may run on it even though the input is incomplete.
    preflighted_tag: Cell<Option<usize>>,
    /// The attribute names of recent start tags, built when one has three or more attributes.
    attribute_shapes: Option<Box<AttributeShapes>>,
    /// One bit per atom index for the duplicate check of start tags with many attributes. Each
    /// tag clears the bits that it set, so the map is all zeros between tags.
    attribute_bitmap: Vec<u64>,
    /// The triggers of the last text run scanned by `parse_text`, so its decode does not search
    /// for them again.
    text_triggers: Vec<TextTrigger>,
    version_decided: bool,
    declaration_scanned_to: usize,
    /// Whether the document declared `version="1.1"`. Determined once from the XML
    /// declaration; governs the runtime character rules (e.g. XML 1.1 restricted chars).
    doc_is_11: bool,
    /// Whether events satisfy the unchecked document writer: namespace-aware, not recovering, and
    /// not XML 1.1. Cached because readers attach it to every event.
    writer_safe: bool,
    /// Number of input bytes discarded ahead of the current buffer by the async reader's
    /// buffer compaction, so reported byte positions and the total-size limit stay absolute
    /// even though `pos` indexes the (compacted) buffer. Always 0 on the synchronous path.
    pub(super) base_offset: usize,
    /// Events produced by expanding a general entity reference, served before more input is
    /// consumed. Populated when a `&name;` reference in content is re-parsed as markup.
    pending: VecDeque<super::entity_event::EntityEvent>,
    pub(super) event_base_uri: Option<Arc<str>>,
    entity_origin_uris: BTreeSet<Arc<str>>,
    /// Processing instructions read in the DTD, queued before the `Doctype` event when
    /// `ReaderOptions::dtd_processing_instructions` is on.
    dtd_processing_instructions: Vec<super::entity_event::EntityEvent>,
    /// The location of the external DTD text that is being parsed, kept only for
    /// `ReaderOptions::dtd_processing_instructions`.
    dtd_origin: Option<Arc<str>>,
    /// The location of each processing instruction in expanded external DTD text, in text
    /// order, kept only for `ReaderOptions::dtd_processing_instructions`. The expansion puts the
    /// text of each external parameter entity inline, so it records each location before the
    /// declarations are parsed.
    dtd_pi_origins: VecDeque<Option<Arc<str>>>,
    /// Names of general entities currently being expanded, for the No-Recursion WFC.
    entity_stack: super::entity_stack::EntityStack,
    /// Reused buffer for the events of a general entity referenced in content.
    entity_events: Vec<super::entity_event::EntityEvent>,
    /// Reused buffer for the replacement text of an internal general entity.
    entity_text: String,
    /// Whether the DOCTYPE declares an external subset (`SYSTEM`/`PUBLIC`), which a
    /// non-validating processor may not have read — affecting the Entity Declared WFC.
    has_external_subset: bool,
    /// Whether an external parameter entity was referenced, which likewise may hide
    /// declarations from a non-validating processor.
    saw_external_pe: bool,
    /// Whether any parameter-entity reference (internal or external) appeared in the DTD.
    /// Its presence downgrades the "Entity Declared" WFC to a validity constraint (§4.1),
    /// so a non-validating processor must not reject undeclared general entities.
    saw_pe_reference: bool,
    /// Whether the parser is currently reading the external subset (or an external parameter
    /// entity), so declarations can be attributed to the external DTD.
    in_external_subset: bool,
    /// Whether the input being parsed is an internal entity's replacement text, whose line
    /// endings were normalized when the entity was declared. A carriage return still in that
    /// text came from a character reference and is data, not a line ending (§2.11).
    literal_line_ends: bool,
    /// Names of general entities declared in the external subset; referencing one from a
    /// `standalone="yes"` document is a well-formedness error (§2.9).
    external_general_entities: Vec<Box<str>>,
    /// Declared external parameter entities (`<!ENTITY % name SYSTEM …>`): name -> external id.
    external_param_entities: Vec<ExternalEntityDecl>,
    /// Lazily-built lookup indexes over the DTD tables above, so neither declaring nor
    /// referencing a name is linear in the size of the DTD. Small tables are still scanned
    /// linearly and never allocate; see [`TableIndexes`].
    tables: TableIndexes,
}

/// The line and column of a position the parser has not resolved yet. Both are 1-based, so
/// zero is not a position any document can produce.
const UNRESOLVED: u32 = 0;

struct ResourceStored;
struct WhitespaceLen(usize);

impl Parser {
    pub(super) fn new(options: ReaderOptions) -> Self {
        let interner = Self::name_interner(
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec10:f6fff6e72589 Only the parser interner's initial allocation hints change; limits, builtin atoms, cache policy, and stored-name/byte accounting are installed independently.")]
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:758b4407f398 Only the parser interner's initial allocation hints change; limits, builtin atoms, cache policy, and stored-name/byte accounting are installed independently.")]
            // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Dec10:1394b33914ea Only the parser interner's initial allocation hints change; limits, builtin atoms, cache policy, and stored-name/byte accounting are installed independently.")]
            // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Dec10:80854aba0672 Only the parser interner's initial allocation hints change; limits, builtin atoms, cache policy, and stored-name/byte accounting are installed independently.")]
            64,
        );
        Self::with_interner(options, interner)
    }
    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "This helper's sole parameter controls initial name-storage capacity; atoms, name limits and eager-cache policy are unchanged.")]
    #[expect(
        clippy::inline_always,
        reason = "Keep the capacity-only mutation scope inlined into parser construction"
    )]
    #[inline(always)]
    pub(super) fn name_interner(names: usize) -> Interner {
        Interner::with_capacity(
            names,
            // #[gamma::skip(iter.max_to_min, tag = "equivalent", reason = "The mutated argument supplies an initial table/allocation capacity, not a name or resource limit; insertion and stored-name accounting grow independently. Campaign: abeb4b9001f5.")]
            names
                .saturating_mul(
                    // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec10:41f6e9e90385 Only the parser interner's initial allocation hints change; limits, builtin atoms, cache policy, and stored-name/byte accounting are installed independently.")]
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:7d8991e9578a Only the parser interner's initial allocation hints change; limits, builtin atoms, cache policy, and stored-name/byte accounting are installed independently.")]
                    // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Dec10:9117e50ae089 Only the parser interner's initial allocation hints change; limits, builtin atoms, cache policy, and stored-name/byte accounting are installed independently.")]
                    // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Dec10:183094f1e2e1 Only the parser interner's initial allocation hints change; limits, builtin atoms, cache policy, and stored-name/byte accounting are installed independently.")]
                    8,
                )
                .max(
                    // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec10:648437ff12ce Only the parser interner's initial allocation hints change; limits, builtin atoms, cache policy, and stored-name/byte accounting are installed independently.")]
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:08ac646397f4 Only the parser interner's initial allocation hints change; limits, builtin atoms, cache policy, and stored-name/byte accounting are installed independently.")]
                    // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Dec10:0863007c2691 Only the parser interner's initial allocation hints change; limits, builtin atoms, cache policy, and stored-name/byte accounting are installed independently.")]
                    // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Dec10:c0a537b10fdf Only the parser interner's initial allocation hints change; limits, builtin atoms, cache policy, and stored-name/byte accounting are installed independently.")]
                    1024,
                ),
        )
        .with_eager_short_cache()
    }

    pub(super) fn with_interner(options: ReaderOptions, mut interner: Interner) -> Self {
        interner.set_name_limits(
            options.max_distinct_names(),
            options.max_distinct_name_bytes(),
        );
        Self {
            pos: 0,
            line_base: 1,
            column_base: 1,
            prev_base: 0,
            base_at: 0,
            inclusion_memo: None,
            interner,
            options,
            document_size_limit: Some(options.max_document_size()),
            phase: Phase::Start,
            pending_end: None,
            open: Vec::with_capacity(
            // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "Open-stack capacity does not limit nesting. retry_tag_start is reset before parsing, writer_safe is recomputed by check_chars before any event, and declaration search clamps initial zero/one to XML_PREFIX.len(). Campaign: 7c4ef4add83e 4f501d69583c daea5bf3a543 b6ece86bf599.")]
            32),
            ns_stack: Vec::new(),
            ns_index: SecureMap::default(),
            ns_index_built: false,
            entities: Vec::new(),
            param_entities: Vec::new(),
            external_entities: Vec::new(),
            unparsed_entities: Vec::new(),
            ndata_notations: Vec::new(),
            resolved_resources: BTreeMap::new(),
            resource_base_uri: None,
            request_resources: false,
            element_models: Vec::new(),
            notations: Vec::new(),
            doctype_name: None,
            standalone: false,
            saw_external_markup: false,
            ids_declared: Vec::new(),
            ids_index: SecureSet::default(),
            ids_index_built: false,
            idrefs: Vec::new(),
            validation_stack: Vec::new(),
            validation_children_pool: Vec::new(),
            spare_open: Vec::new(),
            spare_ns_stack: Vec::new(),
            spare_validation_stack: Vec::new(),
            saw_root: false,
            saw_doctype: false,
            depth: 0,
            xml_space: XmlSpace::Default,
            att_decls: Vec::new(),
            failed_size_limit: false,
            chars_checked_to: 0,
            no_right_bracket: false,
            entity_budget: Cell::new(options.entity_expansion_limit()),
            dtd_work_remaining: Cell::new(options.max_dtd_work()),
            incremental_work_remaining: options.max_incremental_work(),
            incremental_credited_to: 0,
            #[cfg(test)]
            incremental_work_charged: 0,
            retry_scan: Cell::new(None),
            retry_tag_start:
            // #[gamma::skip(option.none_to_some, tag = "equivalent", reason = "Open-stack capacity does not limit nesting. retry_tag_start is reset before parsing, writer_safe is recomputed by check_chars before any event, and declaration search clamps initial zero/one to XML_PREFIX.len(). Campaign: 9023ba497df9.")]
            None,
            preflighted_tag: Cell::new(None),
            attribute_shapes: None,
            attribute_bitmap: Vec::new(),
            text_triggers: Vec::new(),
            version_decided: false,
            declaration_scanned_to:
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "declaration_complete takes max(scanned_to.saturating_sub(1), XML_PREFIX.len()); initial zero and one therefore choose exactly the same first declaration search offset. Campaign: c864eb2b7251.")]
            0,
            doc_is_11: false,
            writer_safe:
            // #[gamma::skip(bool_expr.negate, tag = "equivalent", reason = "Open-stack capacity does not limit nesting. retry_tag_start is reset before parsing, writer_safe is recomputed by check_chars before any event, and declaration search clamps initial zero/one to XML_PREFIX.len(). Campaign: 9a253c54cae9.")]
            Self::writer_safe(&options,
            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Open-stack capacity does not limit nesting. retry_tag_start is reset before parsing, writer_safe is recomputed by check_chars before any event, and declaration search clamps initial zero/one to XML_PREFIX.len(). Campaign: a56aaf19f184.")]
            false),
            base_offset: 0,
            pending: VecDeque::new(),
            event_base_uri: None,
            entity_origin_uris: BTreeSet::new(),
            dtd_processing_instructions: Vec::new(),
            dtd_origin: None,
            dtd_pi_origins: VecDeque::new(),
            entity_stack: super::entity_stack::EntityStack::default(),
            entity_events: Vec::new(),
            entity_text: String::new(),
            has_external_subset: false,
            saw_external_pe: false,
            saw_pe_reference: false,
            in_external_subset: false,
            literal_line_ends: false,
            external_general_entities: Vec::new(),
            external_param_entities: Vec::new(),
            tables: TableIndexes::default(),
        }
    }

    /// Without namespace processing the parser accepts names, such as `a:b:c`, that the
    /// namespace-aware writer rejects.
    const fn writer_safe(options: &ReaderOptions, is_11: bool) -> bool {
        options.namespaces() && !options.recover() && !is_11
    }

    pub(super) fn next_event<'b>(&mut self, input: &'b str, input_complete: bool) -> Step<'b> {
        self.next_event_with_hint(input, input_complete, |_| false)
    }

    pub(super) fn next_buffered_event<'b>(
        &mut self,
        input: &'b str,
        input_complete: bool,
    ) -> Step<'b> {
        self.next_event_with_hint(
            input,
            input_complete,
            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Dec10:f72b084c65cc A false buffered hint allocates an extra suspension snapshot; it never omits a required snapshot or changes the actual parse, admission limits, or returned event.")]
            |_| true,
        )
    }

    fn next_event_with_hint<'b>(
        &mut self,
        input: &'b str,
        input_complete: bool,
        buffered_hint: impl FnOnce(&Self) -> bool,
    ) -> Step<'b> {
        // The single point at which an error leaves the parser, and so the single point at
        // which its line and column have to exist. Errors raised while parsing an entity's
        // replacement text are resolved earlier, against that text, and pass through here
        // untouched.
        let step = self.next_event_unresolved_with_hint(input, input_complete, buffered_hint);
        match step {
            Step::Error(e) => Step::Error(self.resolve(input, e)),
            other => other,
        }
    }

    #[cfg(test)]
    fn next_event_unresolved<'b>(&mut self, input: &'b str, input_complete: bool) -> Step<'b> {
        self.next_event_unresolved_with_hint(input, input_complete, |_| false)
    }

    fn next_event_unresolved_with_hint<'b>(
        &mut self,
        input: &'b str,
        input_complete: bool,
        buffered_hint: impl FnOnce(&Self) -> bool,
    ) -> Step<'b> {
        if self
            .document_size_limit
            .is_some_and(|limit| self.base_offset.saturating_add(input.len()) > limit)
        {
            self.failed_size_limit = true;
        }

        if self.failed_size_limit {
            self.phase = Phase::Done;
            return Step::Error(
                self.err_ctx(Error::resource_limit, "document size limit exceeded"),
            );
        }
        if let Err(e) = self.check_chars(input, input_complete) {
            self.phase = Phase::Done;
            return Step::Error(e);
        }
        // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Successful check_chars always decides the version on complete input; an undecided version therefore already implies incomplete input.")]
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "An undecided version after check_chars means an incomplete XML declaration prefix. next_inner independently returns NeedMore for that same prefix before producing an event; incremental work credit is cumulative only for newly seen bytes. Campaign: 8badf79d5e9b.")]
        !self.version_decided &&
        // #[gamma::skip(unary.remove_not, tag = "equivalent", reason = "An undecided version after check_chars means an incomplete XML declaration prefix. next_inner independently returns NeedMore for that same prefix before producing an event; incremental work credit is cumulative only for newly seen bytes. Campaign: 3dbb97ca4109.")]
        !input_complete
        {
            return Step::NeedMore;
        }
        self.credit_incremental_input(input);
        if !input_complete && self.phase != Phase::Done {
            match self.suspend_scan(input) {
                Ok(true) => return Step::NeedMore,
                Ok(false) => {}
                Err(error) => {
                    self.phase = Phase::Done;
                    return Step::Error(error);
                }
            }
        }
        self.retry_scan.set(None);
        self.retry_tag_start = None;
        // A snapshot is only needed to roll back after `NeedMore`, which can only occur when
        // the input is incomplete. On the synchronous (complete-input) path we skip the
        // snapshot entirely, avoiding a full clone of the parser's entity/DTD/namespace state
        // on every event. A parser that may suspend for an external resource is the exception:
        // that suspension can arise on complete input too, and it has to roll back for the retry.
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Complete non-resource input cannot suspend; taking and recycling a snapshot leaves the same next_inner event or terminal failure.")]
        input_complete && !self.request_resources {
            return match self.next_inner(input, input_complete) {
                Ok(Some(ev)) => Step::Event(ev),
                Ok(None) => Step::Done,
                Err(failure) => Step::Error(self.terminal_failure(failure)),
            };
        }
        let buffered = buffered_hint(self);
        let attempt_start = self.pos;
        let snapshot = (self.options.recover()
            ||
                // #[gamma::skip(logical.and_to_or, logical.and_remove_left, logical.and_remove_right, tag = "equivalent", reason = "These broader conditions only allocate extra snapshots for already-buffered events; suspension restoration and returned events are unchanged.")]
                (!buffered && !self.next_event_is_buffered(input)))
        .then(|| self.snapshot());
        let result = self.next_inner(input, input_complete);
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "The preflight hint is keyed by absolute tag position; later tags cannot reuse it, and a resource retry at the same position has the same complete lexical extent.")]
        self.preflighted_tag.set(None);
        match result {
            Ok(Some(ev)) => {
                // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "recycle only stores spare snapshot buffers, never live parser state.")]
                self.recycle(snapshot);
                Step::Event(ev)
            }
            Ok(None) => {
                // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "recycle only stores spare snapshot buffers, never live parser state.")]
                self.recycle(snapshot);
                Step::Done
            }
            Err(ParseFailure::NeedMore) if
                // #[gamma::skip(match_guard.always_true, tag = "equivalent", reason = "Every complete-input scanner returns a concrete EOF error for truncation; complete resource suspension uses NeedResource, never NeedMore.")]
                !input_complete => {
                if let Err(error) = self.charge_incremental_work(input.len() - attempt_start) {
                    self.phase = Phase::Done;
                    return Step::Error(error);
                }
                self.restore(
                    snapshot.expect("buffer preflight must reject events that can suspend"),
                );
                self.wait_for_start_tag();
                Step::NeedMore
            }
            Err(ParseFailure::NeedResource {
                public_id,
                system_id,
            }) => {
                self.restore(
                    snapshot
                        .expect("buffer preflight must reject events that can request a resource"),
                );
                Step::NeedResource {
                    public_id,
                    system_id,
                }
            }
            Err(failure) => Step::Error(self.terminal_failure(failure)),
        }
    }

    /// Ends the parse on a failure the caller cannot resume from: an error, a suspension for more
    /// input after the input was declared complete, or a resource request the reader cannot serve.
    #[cold]
    #[inline(never)]
    fn terminal_failure(&mut self, failure: ParseFailure) -> Error {
        self.phase = Phase::Done;
        match failure {
            ParseFailure::Error(error) => *error,
            ParseFailure::NeedMore => self.err(Error::unexpected_eof),
            ParseFailure::NeedResource { .. } => self.err_ctx(
                Error::well_formedness,
                "external resource requested by a reader that cannot supply one",
            ),
        }
    }

    pub(super) const fn options(&self) -> &ReaderOptions {
        &self.options
    }

    /// Whether events read so far satisfy the unchecked document writer.
    pub(super) const fn emits_writer_safe_events(&self) -> bool {
        self.writer_safe
    }

    /// Whether the next event's complete lexical extent is already in `input`.
    ///
    /// This is deliberately conservative: a false result only retains the snapshot fallback. A
    /// true result lets the streaming path skip cloning its depth-proportional stacks because
    /// `next_inner` cannot return `NeedMore`. Resource-enabled parses additionally retain the
    /// fallback around DOCTYPEs and entity references, the two constructs that can suspend even
    /// when their document bytes are complete.
    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Removing the complete-input lending shortcut only takes an owned/snapshotted parse path; the unchanged parser returns the same next event or failure. Campaign: 744b5f7d3366.")]
    pub(super) fn can_lend_next(&self, input: &str, complete: bool) -> bool {
        // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Removing the complete-input lending shortcut only takes an owned/snapshotted parse path; the unchanged parser returns the same next event or failure. Campaign: 9e7a941ab96c.")]
        (complete && !self.request_resources)
            || (!self.options.recover()
                && self.retry_scan.get().is_none()
                && self.next_event_is_buffered(input))
    }

    fn pending_is_buffered(&self) -> bool {
        if !self.options.coalesce_character_data() {
            return true;
        }
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "pending_is_buffered is only called when self.pending is non-empty, so a non-text front element is also found by the following any(...) scan.")]
        !matches!(
            self.pending.front().map(|ev| &ev.event),
            Some(XmlEvent::Text(_) | XmlEvent::CData(_))
        ) {
            return true;
        }
        self.pending
            .iter()
            .any(|ev| !matches!(ev.event, XmlEvent::Text(_) | XmlEvent::CData(_)))
    }

    fn next_event_is_buffered(&self, input: &str) -> bool {
        if !self.pending.is_empty() {
            return self.pending_is_buffered();
        }
        if self.pending_end.is_some() || self.phase == Phase::Done {
            return true;
        }

        let rest = self.rest(input);
        if self.phase == Phase::Start {
            if rest.starts_with("<?xml") {
                let Some(after) = rest.as_bytes().get(5) else {
                    return false;
                };
                if !matches!(after, b' ' | b'\t' | b'\r' | b'\n' | b'?') {
                    return true;
                }
                return memmem::find(rest.as_bytes(), b"?>").is_some();
            }
            return !"<?xml".starts_with(rest);
        }

        let Some(&first) = rest.as_bytes().first() else {
            return false;
        };
        if first != b'<' {
            if self.depth == 0 || self.options.coalesce_character_data() {
                return false;
            }
            // An empty or skipped entity can advance into an incomplete following token.
            if first == b'&' {
                if !self.options.entity_references_as_events() || self.request_resources {
                    return false;
                }
                let Some(end) = memchr::memchr(b';', rest.as_bytes()) else {
                    return false;
                };
                return !rest.as_bytes()[
                    // #[gamma::skip(range.exclusive_to_inclusive, tag = "equivalent", reason = "end is the semicolon offset; including ';' cannot change whether this slice contains '<'.")]
                    ..end]
                    .contains(&b'<');
            }
            let Some(end) = memchr::memchr(b'<', rest.as_bytes()) else {
                return false;
            };
            return !self.request_resources
                || !rest.as_bytes()[
                // #[gamma::skip(range.exclusive_to_inclusive, tag = "equivalent", reason = "end is the less-than offset; including '<' cannot change whether this slice contains '&'.")]
                ..end]
                    .contains(&b'&');
        }

        let Some(&second) = rest.as_bytes().get(1) else {
            return false;
        };
        match second {
            b'?' => memmem::find(rest.as_bytes(), b"?>").is_some(),
            b'/' => memchr::memchr(
                b'>',
                &rest.as_bytes()[
                // #[gamma::skip(literal.int_decrement, literal.int_to_zero, tag = "equivalent", reason = "The first two bytes are the verified less-than and slash opener, neither of which is greater-than; including them cannot change terminator detection.")]
                2..],
            )
            .is_some(),
            b'!' => {
                if rest.starts_with("<!--") {
                    return memmem::find(&rest.as_bytes()[4..], b"-->").is_some();
                }
                if rest.starts_with("<![CDATA[") {
                    return !self.options.coalesce_character_data()
                        && memmem::find(rest.as_bytes(), b"]]>").is_some();
                }
                if rest.starts_with("<!DOCTYPE") {
                    // The DTD parser performs the extent scan under its cumulative work limit.
                    return false;
                }
                // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "The right conjunct requires '>' in rest; none of the tested construct prefixes contains '>', so the left conjunct is then always true.")]
                !
                    // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "any over pure prefix predicates is independent of the order of these three strings.")]
                    // #[gamma::skip(iter.any_to_all, tag = "equivalent", reason = "When the right conjunct finds '>', every pure prefix predicate is false; otherwise that right conjunct already makes the result false.")]
                    [
                        // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "Neither the original nor replacement contains '>'; no such prefix can match a rest that satisfies the right conjunct.")]
                        "<!--",
                        // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "Neither the original nor replacement contains '>'; no such prefix can match a rest that satisfies the right conjunct.")]
                        "<![CDATA[",
                        // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "Neither the original nor replacement contains '>'; no such prefix can match a rest that satisfies the right conjunct.")]
                        "<!DOCTYPE"
                    ]
                    .iter()
                    .any(|construct|
                        // #[gamma::skip(string.starts_with_to_ends_with, tag = "equivalent", reason = "Neither a prefix nor a suffix of these strings can contain the '>' required by the right conjunct.")]
                        construct.starts_with(rest))
                    && memchr::memchr(
                        b'>',
                        &rest.as_bytes()[
                        // #[gamma::skip(literal.int_decrement, literal.int_to_zero, tag = "equivalent", reason = "The extra bytes at offsets zero and one are '<' and '!', never the searched '>'.")]
                        2..],
                    )
                    .is_some()
            }
            _ => {
                let Some(tag) = crate::reader::scan::start_tag(input.as_bytes(), self.pos) else {
                    return false;
                };
                // The single-pass attribute parser has nothing to do for a tag without attributes,
                // so recording one would only add work.
                if tag.attrs_end > tag.name_end {
                    self.preflighted_tag
                        .set(self.base_offset.checked_add(self.pos));
                }
                !self.request_resources || !input.as_bytes()[self.pos..tag.tag_end].contains(&b'&')
            }
        }
    }

    pub(super) fn next_event_owned(&mut self, input: &str, input_complete: bool) -> Step<'static> {
        match self.next_event(input, input_complete) {
            Step::Event(ev) => Step::Event(event_into_owned(ev)),
            Step::Error(e) => Step::Error(e),
            Step::Done => Step::Done,
            Step::NeedMore => Step::NeedMore,
            Step::NeedResource {
                public_id,
                system_id,
            } => Step::NeedResource {
                public_id,
                system_id,
            },
        }
    }

    #[expect(
        clippy::inline_always,
        reason = "prepared resource-aware reusable event loop"
    )]
    #[inline(always)]
    pub(super) fn next_event_prepared_reusing<'b>(
        &mut self,
        input: &'b str,
        attributes: &mut Option<Vec<Attribute<'b>>>,
        namespaces: &mut Option<Vec<NamespaceBinding>>,
    ) -> Option<result::Result<XmlEvent<'b>, Error>> {
        let result = self.next_inner_reusing(input, true, attributes, namespaces);
        self.complete_result(input, result).transpose()
    }

    #[expect(
        clippy::inline_always,
        reason = "measured public pull-reader event loop"
    )]
    #[inline(always)]
    #[cfg(any(test, feature = "readonly-dom", feature = "internal-bench"))]
    pub(super) fn next_event_prepared<'b>(
        &mut self,
        input: &'b str,
    ) -> result::Result<Option<XmlEvent<'b>>, Error> {
        let result = self.next_inner(input, true);
        self.complete_result(input, result)
    }

    pub(super) fn resource_requests_can_suspend(&self, input: &str) -> bool {
        // After the root starts, a DOCTYPE is rejected before resolving resources.
        // With no external general entities, complete input cannot suspend.
        if !self.external_entities.is_empty() {
            return true;
        }
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Removing this negative shortcut conservatively retains suspension-safe owned/snapshot parsing when no resource request is possible; it cannot bypass an actual resource request. Campaign: 82cb0a9f14f4.")]
        // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Dec10:ccd49caa4cd0 Weakening this early negative suspension shortcut only chooses the conservative resource-aware owned/snapshot path more often; every actual possible resource request keeps that path.")]
        // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "Dec10:242858419d27 Weakening this early negative suspension shortcut only chooses the conservative resource-aware owned/snapshot path more often; every actual possible resource request keeps that path.")]
        // #[gamma::skip(logical.or_to_and, tag = "equivalent", reason = "Dec10:90a3b8abc896 Weakening this early negative suspension shortcut only chooses the conservative resource-aware owned/snapshot path more often; every actual possible resource request keeps that path.")]
        self.saw_root || self.phase != Phase::Content {
            return false;
        }
        // A strict start tag cannot advance into a later resource-bearing DOCTYPE.
        // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Dec10:cca9b59a2738 After the external-entity check, an ASCII-name start tag always returns its start event or an error directly from parse_content_with, even in recovery mode; it cannot loop into a later DOCTYPE. Removing the recovery conservatism therefore cannot bypass a resource request.")]
        self.options.recover()
            || !matches!(
                self.rest(input).as_bytes(),
                [b'<', b'A'..=b'Z' | b'a'..=b'z' | b'_', ..]
            )
    }

    #[expect(
        clippy::inline_always,
        reason = "avoid copying decoded events through the prepared-reader result adapter"
    )]
    #[inline(always)]
    fn complete_result<'b>(
        &mut self,
        input: &str,
        result: ParseResult<Option<XmlEvent<'b>>>,
    ) -> result::Result<Option<XmlEvent<'b>>, Error> {
        result.map_err(|failure| {
            let error = self.terminal_failure(failure);
            self.resolve(input, error)
        })
    }

    pub(super) fn prepare_reusing(&mut self, input: &str) -> result::Result<(), Error> {
        if self
            .document_size_limit
            .is_some_and(|limit| self.base_offset.saturating_add(input.len()) > limit)
        {
            self.failed_size_limit = true;
            self.phase = Phase::Done;
            return Err(self.err_ctx(Error::resource_limit, "document size limit exceeded"));
        }
        if let Err(error) = self.check_chars(input, true) {
            self.phase = Phase::Done;
            return Err(self.resolve(input, error));
        }
        Ok(())
    }

    /// Record the caller's answer to a [`Step::NeedResource`] suspension.
    ///
    /// `None` means "unavailable", which is remembered just as a successful fetch is, so the
    /// same identifier is never requested twice.
    pub(super) fn provide_resource(&mut self, system_id: &str, text: Option<&str>) {
        let _ = self.store_resource(system_id, text);
    }

    fn store_resource(&mut self, system_id: &str, text: Option<&str>) -> ResourceStored {
        let _ = self
            .resolved_resources
            .insert(Box::from(system_id), text.map(Box::from));
        ResourceStored
    }

    pub(super) fn interner(&self) -> &Interner {
        &self.interner
    }

    #[cfg(test)]
    pub(super) fn set_name_capacity_limits(&mut self, names: usize, bytes: usize) {
        self.interner.set_capacity_limits(names, bytes);
    }

    /// Consume the parser and return its interner without the limits of the reader options, so
    /// that a document can add names to it.
    #[cfg(any(feature = "readwrite-dom", feature = "internal-bench", test))]
    pub(super) fn into_interner(mut self) -> Interner {
        self.interner.clear_name_limits();
        self.interner
    }

    pub(super) fn xml_space(&self) -> XmlSpace {
        self.xml_space
    }

    pub(super) fn declared_id_attributes(&self) -> impl Iterator<Item = DeclaredIdAttribute> + '_ {
        self.att_decls.iter().filter(|d| d.is_id).map(|d| {
            DeclaredIdAttribute::new(d.element, d.attribute, d.element_qname, d.attribute_qname)
        })
    }

    pub(super) fn attribute_defaults(&self) -> impl Iterator<Item = AttributeDefaultDecl<'_>> {
        self.att_decls.iter().filter_map(|d| {
            d.value.as_deref().map(|value| {
                AttributeDefaultDecl::new(d.element, d.attribute, value, d.fixed, d.is_id)
            })
        })
    }

    /// Record the cursor position, for look-ahead probes that only move the cursor.
    const fn mark(&self) -> usize {
        self.pos
    }

    /// Rewind the cursor to a [`Self::mark`].
    const fn reset_to(&mut self, mark: usize) {
        self.pos = mark;
    }

    /// Push a namespace binding, keeping `ns_index` in step.
    fn ns_push(&mut self, prefix: Option<Atom>, uri: Atom) {
        let index = self.ns_stack.len();
        self.ns_stack.push((prefix, uri));
        if self.ns_index_built {
            self.ns_index_binding(prefix, index);
        } else if
        // #[gamma::skip(cond.always_true, relational.gt_to_ge, tag = "equivalent", reason = "The linear reverse stack search and maintained namespace index resolve the same innermost binding; the mutations only select index construction timing, vector capacity, or the linear fallback. Campaign: 02fa70330a89 3c7ff932a723.")]
        self.ns_stack.len() > LINEAR_SCAN_LIMIT {
            self.rebuild_ns_index();
        }
    }

    /// Record `binding` as the innermost namespace binding for `prefix`.
    fn ns_index_binding(&mut self, prefix: Option<Atom>, binding: usize) {
        if let Some(index) = self.ns_index.get_mut(&prefix) {
            match index {
                NamespaceIndex::Current(previous) => {
                    let mut positions = Vec::with_capacity(
                        // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "The linear reverse stack search and maintained namespace index resolve the same innermost binding; the mutations only select index construction timing, vector capacity, or the linear fallback. Campaign: dc353489c458 2ba83854af8e 6c88f699b9d3 0dab4b6dabb5.")]
                        4,
                    );
                    positions.push(*previous);
                    positions.push(binding);
                    *index = NamespaceIndex::Stack(positions);
                }
                NamespaceIndex::Stack(positions) => positions.push(binding),
            }
        } else {
            self.ns_index
                .insert(prefix, NamespaceIndex::Current(binding));
        }
    }

    /// Drop the innermost `count` namespace bindings, keeping `ns_index` in step.
    fn ns_pop(&mut self, count: usize) {
        let target = self.ns_stack.len().saturating_sub(count);
        if self.ns_index_built {
            for binding in (target..self.ns_stack.len()).rev() {
                let prefix = self.ns_stack[binding].0;
                // Bindings close innermost first, so `binding` is the latest entry for `prefix`.
                if let Some(NamespaceIndex::Stack(positions)) = self.ns_index.get_mut(&prefix) {
                    debug_assert_eq!(positions.last(), Some(&binding));
                    let _ = positions.pop();
                } else {
                    debug_assert!(matches!(
                        self.ns_index.get(&prefix),
                        Some(NamespaceIndex::Current(current)) if *current == binding
                    ));
                    self.ns_index.remove(&prefix);
                }
            }
        }
        self.ns_stack.truncate(target);
    }

    /// Rebuild `ns_index` from scratch after the stack is replaced wholesale.
    fn rebuild_ns_index(&mut self) {
        self.ns_index.clear();
        self.ns_index_built =
        // #[gamma::skip(relational.gt_to_ge, tag = "equivalent", reason = "Earlier index construction is equivalent to linear lookup; populating an unused short-stack index changes no lookup while ns_index_built is false. Campaign: 1e2244c11977.")]
        self.ns_stack.len() > LINEAR_SCAN_LIMIT;
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Earlier index construction is equivalent to linear lookup; populating an unused short-stack index changes no lookup while ns_index_built is false. Campaign: bdfdae0528dc.")]
        self.ns_index_built {
            for binding in 0..self.ns_stack.len() {
                let prefix = self.ns_stack[binding].0;
                self.ns_index_binding(prefix, binding);
            }
        }
    }

    /// The innermost namespace URI bound to `prefix`, if any.
    #[expect(
        clippy::inline_always,
        reason = "measured namespace-heavy pull-reader loop"
    )]
    #[inline(always)]
    fn lookup_ns(&self, prefix: Option<Atom>) -> Option<Atom> {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The linear reverse stack search and maintained namespace index resolve the same innermost binding; the mutations only select index construction timing, vector capacity, or the linear fallback. Campaign: 3ff7f804208a.")]
        self.ns_index_built {
            match self.ns_index.get(&prefix)? {
                NamespaceIndex::Current(binding) => Some(self.ns_stack[*binding].1),
                NamespaceIndex::Stack(positions) => {
                    positions.last().map(|&binding| self.ns_stack[binding].1)
                }
            }
        } else {
            self.ns_stack
                .iter()
                .rev()
                .find(|(bound, _)| *bound == prefix)
                .map(|&(_, uri)| uri)
        }
    }

    #[cfg_attr(
        test,
        expect(
            clippy::semicolon_outside_block,
            reason = "cfg gates test-only snapshot accounting"
        )
    )]
    fn snapshot(&mut self) -> Snapshot {
        #[cfg(test)]
        {
            SNAPSHOT_COST.with(|cost| {
                let (calls, cloned, peak) = cost.get();
                cost.set((
                    calls.saturating_add(1),
                    cloned,
                    peak.max(self.ns_stack.len()),
                ));
            });
        }
        let mut open = mem::take(&mut self.spare_open);
        open.clone_from(&self.open);
        let ns_stack = self.options.recover().then(|| {
            #[cfg(test)]
            {
                SNAPSHOT_COST.with(|cost| {
                    let (calls, cloned, peak) = cost.get();
                    cost.set((calls, cloned.saturating_add(self.ns_stack.len()), peak));
                });
            }
            let mut stack = mem::take(&mut self.spare_ns_stack);
            stack.clone_from(&self.ns_stack);
            stack
        });
        let mut validation_stack = mem::take(&mut self.spare_validation_stack);
        validation_stack.clone_from(&self.validation_stack);
        Snapshot {
            pos: self.pos,
            phase: self.phase,
            pending_end: self.pending_end,
            open,
            ns_stack,
            ns_stack_len: self.ns_stack.len(),
            validation_stack,
            entities_len: self.entities.len(),
            param_entities_len: self.param_entities.len(),
            external_entities_len: self.external_entities.len(),
            unparsed_entities_len: self.unparsed_entities.len(),
            ndata_notations_len: self.ndata_notations.len(),
            element_models_len: self.element_models.len(),
            notations_len: self.notations.len(),
            ids_declared_len: self.ids_declared.len(),
            idrefs_len: self.idrefs.len(),
            att_decls_len: self.att_decls.len(),
            external_general_entities_len: self.external_general_entities.len(),
            external_param_entities_len: self.external_param_entities.len(),
            doctype_name: self.doctype_name,
            standalone: self.standalone,
            saw_external_markup: self.saw_external_markup,
            saw_root: self.saw_root,
            saw_doctype: self.saw_doctype,
            depth: self.depth,
            xml_space: self.xml_space,
            failed_size_limit: self.failed_size_limit,
            has_external_subset: self.has_external_subset,
            saw_external_pe: self.saw_external_pe,
            saw_pe_reference: self.saw_pe_reference,
            in_external_subset: self.in_external_subset,
            entity_budget: self.entity_budget.get(),
        }
    }

    /// Keep the stacks of a snapshot that was not restored for the next snapshot to refill.
    // #[gamma::skip(fn_value.unit, tag = "equivalent", reason = "Only spare snapshot allocations are retained here. New snapshots replace their contents from the actual parser stacks before using them. Campaign: 404f4b685296.")]
    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Dec10:04d5b8ab135c recycle only saves snapshot allocations as spare buffers. Dropping some or all spare allocations does not alter live parsing state, rollback contents, returned events, or logical resource counters.")]
    fn recycle(&mut self, snapshot: Option<Snapshot>) {
        if let Some(s) = snapshot {
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Dec10:1224ee69bb90 recycle only saves snapshot allocations as spare buffers. Dropping some or all spare allocations does not alter live parsing state, rollback contents, returned events, or logical resource counters.")]
            self.spare_open = s.open;
            if let Some(stack) = s.ns_stack {
                // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Dec10:f33ea8bd3593 recycle only saves snapshot allocations as spare buffers. Dropping some or all spare allocations does not alter live parsing state, rollback contents, returned events, or logical resource counters.")]
                self.spare_ns_stack = stack;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Dec10:29401132713c recycle only saves snapshot allocations as spare buffers. Dropping some or all spare allocations does not alter live parsing state, rollback contents, returned events, or logical resource counters.")]
            self.spare_validation_stack = s.validation_stack;
        }
    }

    fn restore(&mut self, mut s: Snapshot) {
        self.pos = s.pos;
        self.phase = s.phase;
        self.pending_end = s.pending_end;
        // Swapping leaves the abandoned stacks in the snapshot, so they become the spares.
        mem::swap(&mut self.open, &mut s.open);
        if let Some(stack) = &mut s.ns_stack {
            mem::swap(&mut self.ns_stack, stack);
            self.rebuild_ns_index();
        } else {
            self.ns_pop(self.ns_stack.len() - s.ns_stack_len);
        }
        mem::swap(&mut self.validation_stack, &mut s.validation_stack);
        self.entities.truncate(s.entities_len);
        self.param_entities.truncate(s.param_entities_len);
        self.external_entities.truncate(s.external_entities_len);
        self.unparsed_entities.truncate(s.unparsed_entities_len);
        self.ndata_notations.truncate(s.ndata_notations_len);
        self.element_models.truncate(s.element_models_len);
        self.notations.truncate(s.notations_len);
        self.truncate_declared_ids(s.ids_declared_len);
        self.idrefs.truncate(s.idrefs_len);
        self.att_decls.truncate(s.att_decls_len);
        self.external_general_entities
            .truncate(s.external_general_entities_len);
        self.external_param_entities
            .truncate(s.external_param_entities_len);
        self.doctype_name = s.doctype_name;
        self.standalone = s.standalone;
        self.saw_external_markup = s.saw_external_markup;
        self.saw_root = s.saw_root;
        self.saw_doctype = s.saw_doctype;
        self.depth = s.depth;
        self.xml_space = s.xml_space;
        self.failed_size_limit = s.failed_size_limit;
        self.has_external_subset = s.has_external_subset;
        self.saw_external_pe = s.saw_external_pe;
        self.saw_pe_reference = s.saw_pe_reference;
        self.in_external_subset = s.in_external_subset;
        self.entity_budget.set(s.entity_budget);
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "The restored live state is complete; recycle only retains abandoned buffers for reuse.")]
        self.recycle(
            // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Dropping the abandoned snapshot instead of storing its buffers changes no restored live state.")]
            Some(s),
        );
    }

    /// The cursor's position, with the line and column left unresolved.
    ///
    /// Resolving them means scanning the consumed prefix of the input, which the error-building
    /// helpers do not have in hand; [`Parser::resolve`] fills them in at the boundary where it
    /// is. `line` and `column` are 1-based, so zero cannot be mistaken for a real position.
    fn position(&self) -> Position {
        Position::new(
            self.base_offset.saturating_add(self.pos),
            UNRESOLVED,
            UNRESOLVED,
        )
    }

    /// Fill in the line and column of an error whose position is still just a byte offset.
    ///
    /// `input` must be the buffer the error's offset refers to, and the line/column base must
    /// still be the one that goes with it — so this is called either at the top-level event
    /// boundary, or, for an error raised while parsing an entity's replacement text, at the
    /// point where that text goes out of scope.
    fn resolve(&self, input: &str, e: Error) -> Error {
        let e = self.place_name_limit_error(e);
        let position = e.position();
        if position.line != UNRESOLVED {
            return e;
        }
        let from = self.base_at.saturating_sub(self.base_offset);
        let to = position.byte_offset.saturating_sub(self.base_offset);
        let span = &input.as_bytes()[from.min(
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "The parser contract keeps the cursor and scanned line base within the current buffer, so increasing a redundant input-length clamp by one cannot enlarge the span. Advancing across an empty span preserves the same base and previous byte. Campaign: 187cbd553728.")]
            input.len(),
        )
            ..to.clamp(
                from,
                // #[gamma::skip(expr.increment, tag = "equivalent", reason = "The parser contract keeps the cursor and scanned line base within the current buffer, so increasing a redundant input-length clamp by one cannot enlarge the span. Advancing across an empty span preserves the same base and previous byte. Campaign: 65f7ae4eadfd.")]
                input.len(),
            )];
        let (line, column) =
            advance_line_column(self.line_base, self.column_base, self.prev_base, span);
        e.relocated(Position::new(position.byte_offset, line, column))
    }

    /// The interner has no input position, so give its name-limit errors the parser position.
    fn place_name_limit_error(&self, e: Error) -> Error {
        let from_interner = e.position() == Position::START
            && matches!(
                e.context(),
                Some(DISTINCT_NAME_LIMIT | DISTINCT_NAME_BYTE_LIMIT)
            );
        if from_interner {
            e.relocated(self.position())
        } else {
            e
        }
    }

    /// Carry the line/column base forward to the cursor.
    ///
    /// Only a compaction calls this, while the bytes it is about to drop are still in `input`:
    /// the base has to cross them first. Deferring the scan to that point accounts for every
    /// consumed byte in one contiguous pass per compaction rather than one per event.
    fn advance_base(&mut self, input: &str) {
        let from = self.base_at.saturating_sub(self.base_offset);
        let span = &input.as_bytes()[from.min(
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "The parser contract keeps the cursor and scanned line base within the current buffer, so increasing a redundant input-length clamp by one cannot enlarge the span. Advancing across an empty span preserves the same base and previous byte. Campaign: 673e23a7c44d.")]
            input.len(),
        )
            ..self.pos.max(from).min(
                // #[gamma::skip(expr.increment, tag = "equivalent", reason = "The parser contract keeps the cursor and scanned line base within the current buffer, so increasing a redundant input-length clamp by one cannot enlarge the span. Advancing across an empty span preserves the same base and previous byte. Campaign: 586ba865c7c9.")]
                input.len(),
            )];
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The parser contract keeps the cursor and scanned line base within the current buffer, so increasing a redundant input-length clamp by one cannot enlarge the span. Advancing across an empty span preserves the same base and previous byte. Campaign: b9dcf23487b5.")]
        span.is_empty() {
            return;
        }
        (self.line_base, self.column_base) =
            advance_line_column(self.line_base, self.column_base, self.prev_base, span);
        self.prev_base = span.last().copied().unwrap_or(self.prev_base);
        self.base_at = self.base_offset.saturating_add(self.pos);
    }

    /// The line and column of the cursor in `input`, the inclusion point of a parameter entity.
    ///
    /// Equivalent to resolving an error at the cursor, but the scan resumes from the previous
    /// inclusion point when that lies between the line/column base and the cursor.
    fn resolve_inclusion_point(&mut self, input: &str) -> (u32, u32) {
        let at = self.base_offset.saturating_add(self.pos);
        let (from, line, column, prev) = match self.inclusion_memo {
            // #[gamma::skip(match_guard.always_false, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
            Some(memo)
                if (
                    // #[gamma::skip(relational.le_to_ge, tag = "timeout", reason = "The recorded mutation discards usable inclusion checkpoints and makes repeated entity-position resolution quadratic.")]
                    // #[gamma::skip(relational.le_to_lt, tag = "equivalent", reason = "Dec10:c44108bdb32f Equality at either checkpoint bound selects recomputation from the current line base instead of the identical checkpoint. Both compute the same position; only cache reuse differs.")]
                    self.base_at <= memo.0
                ) &&
                // #[gamma::skip(relational.le_to_lt, tag = "equivalent", reason = "Dec10:15e60a09d192 Equality at either checkpoint bound selects recomputation from the current line base instead of the identical checkpoint. Both compute the same position; only cache reuse differs.")]
                memo.0 <= at =>
            {
                memo
            }
            _ => (
                self.base_at,
                self.line_base,
                self.column_base,
                self.prev_base,
            ),
        };
        let start = from.saturating_sub(self.base_offset).min(
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Dec10:d0d6d4039d34 Valid parser positions and retained line-base offsets already lie within the current str, whose length is at most isize::MAX. Incrementing the redundant upper clamp cannot enlarge the span or overflow.")]
            input.len(),
        );
        let span = &input.as_bytes()[start
            ..self.pos.clamp(
                start,
                // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Dec10:d4c49ef024b4 Valid parser positions and retained line-base offsets already lie within the current str, whose length is at most isize::MAX. Incrementing the redundant upper clamp cannot enlarge the span or overflow.")]
                input.len(),
            )];
        let (line, column) = advance_line_column(line, column, prev, span);
        let prev = span.last().copied().unwrap_or(prev);
        // #[gamma::skip(stmt.delete_assign, option.some_to_none, tag = "timeout", reason = "The recorded mutants prevent inclusion-position memoization and repeatedly rescan the document prefix.")]
        self.inclusion_memo = Some((at, line, column, prev));
        (line, column)
    }

    /// [`Parser::resolve`] applied to whichever variant of a failure carries an error.
    fn resolve_failure(&self, input: &str, failure: ParseFailure) -> ParseFailure {
        match failure {
            ParseFailure::Error(mut error) => {
                *error = self.resolve(input, *error);
                ParseFailure::Error(error)
            }
            other => other,
        }
    }

    /// The number of bytes of the current buffer already consumed; everything before this
    /// offset can be discarded by the async reader (nothing borrows or references it once an
    /// event has been produced).
    pub(super) fn consumed_offset(&self) -> usize {
        self.pos
    }

    /// The line/column base as an absolute position, with the byte before it.
    pub(super) const fn line_base_position(&self) -> (Position, u8) {
        (
            Position::new(self.base_at, self.line_base, self.column_base),
            self.prev_base,
        )
    }

    /// Rebase parser state before the front `n` bytes of `input` are dropped.
    ///
    /// `input` is the buffer of the last [`Parser::next_event`] call, still holding those bytes.
    pub(super) fn compact(&mut self, input: &str, n: usize) {
        debug_assert!(n <= self.pos, "cannot compact past the parse cursor");
        self.advance_base(input);
        debug_assert!(
            self.base_offset.saturating_add(n) <= self.base_at,
            "the line/column base must have crossed the bytes being dropped"
        );
        self.pos -= n;
        self.chars_checked_to = self.chars_checked_to.saturating_sub(n);
        self.incremental_credited_to = self.incremental_credited_to.saturating_sub(n);
        if let Some(mut scan) = self.retry_scan.get() {
            scan.compact(n);
            self.retry_scan.set(Some(scan));
        }
        self.base_offset = self.base_offset.saturating_add(n);
    }

    /// Enforce the XML `Char` production across the whole document entity.
    ///
    /// Every character in a well-formed XML document - in text, attribute values,
    /// comments, PIs, CDATA, and the DTD alike - must match `Char` (XML 1.0/1.1 §2.2), and
    /// under XML 1.1 a literal `RestrictedChar` is additionally forbidden. We scan
    /// newly-available input once, monotonically, so a stray control or non-character
    /// codepoint is rejected regardless of where it appears. The applicable rules depend on
    /// the document's declared version, so we resolve that from the declaration first. A
    /// precise line/column is computed only on the (rare) failure path.
    pub(super) fn check_chars(&mut self, input: &str, complete: bool) -> result::Result<(), Error> {
        if !self.version_decided {
            let declaration_complete = super::encoding::declaration_complete(
                input.as_bytes(),
                &mut self.declaration_scanned_to,
                self.options.max_text_len(),
            )?;
            if !complete && !declaration_complete {
                return Ok(());
            }
            let is_11 = Self::detect_version_11(input, complete)
                .expect("complete input or a complete declaration decides the version");
            self.doc_is_11 = is_11;
            self.writer_safe = Self::writer_safe(&self.options, is_11);
            self.version_decided = true;
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Leaving no_right_bracket at false merely retains the ordinary ']]>' checks instead of skipping them.")]
            complete {
                // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "The initial false flag retains all right-bracket checks; this assignment only enables their omission when no bracket exists.")]
                self.no_right_bracket = memchr::memchr(b']', input.as_bytes()).is_none();
            }
        }
        if
        // #[gamma::skip(cond.always_false, relational.ge_to_gt, tag = "equivalent", reason = "At equality the remaining region is empty and its scan returns without effects; checked_to never exceeds input length.")]
        self.chars_checked_to >= input.len() {
            return Ok(());
        }
        let region = &input[self.chars_checked_to..];
        // Pass plainly-legal bytes in SIMD blocks with no UTF-8 decode. Only the few bytes that
        // need the version table or a range check (C0 controls, `0x7F`, and the `0xC2`/`0xEF`
        // lead bytes) are classified one by one.
        let ascii_legal = if self.doc_is_11 {
            &chars::LEGAL_LITERAL_ASCII_11
        } else {
            &chars::LEGAL_LITERAL_ASCII_10
        };
        let region_bytes = region.as_bytes();
        let mut k = 0;
        let bad = loop {
            // Clear the long runs of plainly-legal characters first; `k` then sits on a byte that
            // needs the version table or a UTF-8 decode, or at the end of the region.
            // #[gamma::skip(assign.add_to_mul, tag = "timeout", reason = "Multiplying a zero checked cursor cannot consume a plain character run.")]
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Removing the plain-character shortcut classifies each byte through the same XML character legality rules.")]
            k += version_agnostic_plain_literal_run(&region_bytes[k..]);
            if k >= region_bytes.len() {
                break
                    // #[gamma::skip(loop.break_value_default, tag = "equivalent", reason = "The bad-character scan returns an Option whose default is already None.")]
                    None;
            }
            let b = region_bytes[k];
            if
            // #[gamma::skip(cond.always_false, relational.lt_to_le, tag = "equivalent", reason = "At a valid UTF-8 character boundary, the Unicode legality check agrees with the ASCII table and byte 0x80 cannot begin a character.")]
            b <
                // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "These thresholds only route ASCII controls or DEL to the identical scalar Unicode legality check; 0x80 cannot begin valid UTF-8.")]
                0x80
            {
                if ascii_legal[b as usize] {
                    // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The character preflight must consume each checked ASCII byte.")]
                    advance(
                        &mut k,
                        // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero ASCII stride leaves character preflight on the same byte.")]
                        1,
                    );
                } else {
                    break Some((k, b as char));
                }
            } else {
                let c = region[k..].chars().next().expect("valid UTF-8");
                if chars::is_legal_literal_char(c, self.doc_is_11) {
                    // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The character preflight must consume each checked Unicode character.")]
                    advance(&mut k, c.len_utf8());
                } else {
                    break Some((k, c));
                }
            }
        };
        // Recover mode rejects illegal characters too: a caller that trusts XML text to hold no
        // C0 controls must not receive NUL or terminal escape sequences.
        if let Some((rel, bad)) = bad {
            let off = self.chars_checked_to + rel;
            let context = format!("illegal literal XML character U+{:04X}", bad as u32);
            let error = Error::well_formedness(Position::new(
                self.base_offset.saturating_add(off),
                UNRESOLVED,
                // #[gamma::skip(expr.increment, tag = "equivalent", reason = "The unchanged zero line sentinel makes resolve recompute both line and column from the byte offset before this error is returned; incrementing this placeholder column is overwritten.")]
                UNRESOLVED,
            ))
            .with_context(context);
            return Err(self.resolve(input, error));
        }
        self.chars_checked_to = input.len();
        Ok(())
    }

    /// Determine whether the document declares `version="1.1"`. Returns `None` when an XML
    /// declaration has started but is not yet complete (async: wait for more input).
    fn detect_version_11(input: &str, complete: bool) -> Option<bool> {
        // A short prefix of `<?xml` may still grow into a declaration once more async input
        // arrives, so defer the decision instead of assuming version 1.0.
        let declaration_prefix_len =
            // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Both strings have five bytes and only their length is used here.")]
            "<?xml".len();
        if (
            // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Dec10:995a8dcc526a The retained literal-prefix check implies input length at most five; the exact-five prefix already returns None through the subsequent missing-declaration-terminator branch.")]
            !complete &&
            // #[gamma::skip(relational.lt_to_le, tag = "equivalent", reason = "At exactly five bytes the undecided XML prefix also returns None in the later missing-terminator branch.")]
            input.len() < declaration_prefix_len
        ) && "<?xml".starts_with(input)
        {
            return None;
        }
        if !input.starts_with("<?xml") {
            return Some(false);
        }
        if input
            .as_bytes()
            .get(declaration_prefix_len)
            .is_some_and(|byte| !matches!(byte, b' ' | b'\t' | b'\r' | b'\n' | b'?'))
        {
            return Some(false);
        }
        match input.find("?>") {
            Some(end) => Some(
                attr_value(
                    &input[
                // #[gamma::skip(range.exclusive_to_inclusive, tag = "equivalent", reason = "Including the question-mark terminator byte does not change the already-quoted version pseudo-attribute value.")]
                ..end],
                    "version",
                )
                .as_deref()
                    == Some("1.1"),
            ),
            None if complete => Some(false),
            None => None,
        }
    }

    #[expect(
        clippy::inline_always,
        reason = "share cursor bounds checks with the consuming parser operation"
    )]
    #[inline(always)]
    fn rest<'b>(&self, input: &'b str) -> &'b str {
        &input[self.pos..]
    }

    /// The current byte at the cursor, or `None` at end of input.
    fn cur(&self, input: &str) -> Option<u8> {
        input.as_bytes().get(self.pos).copied()
    }

    fn starts_with(&self, input: &str, s: &str) -> bool {
        self.rest(input).starts_with(s)
    }

    /// Advance the cursor by `n` bytes.
    const fn bump(&mut self, n: usize) {
        self.pos += n;
    }

    #[cold]
    #[inline(never)]
    fn err(&self, constructor: fn(Position) -> Error) -> Error {
        constructor(self.position())
    }

    #[inline(never)]
    fn err_ctx(&self, constructor: fn(Position) -> Error, ctx: &str) -> Error {
        constructor(self.position()).with_context(ctx)
    }

    fn eof_or(&self, kind: fn(Position) -> Error, complete: bool) -> ParseFailure {
        if complete {
            self.err(kind).into()
        } else {
            ParseFailure::NeedMore
        }
    }

    #[inline]
    fn skip_ws(&mut self, input: &str) {
        let bytes = input.as_bytes();
        let mut pos = self.pos;
        loop {
            match bytes.get(pos) {
                Some(b' ' | b'\t' | b'\r' | b'\n') => {
                    // #[gamma::skip(literal.int_decrement, stmt.delete_assign, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
                    pos += 1;
                }
                Some(0xC2 | 0xE2) => {
                    // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Dec10:aeb1edf3ebcf Without the temporary cursor assignment, skip_xml11_ws simply reconsumes the same leading ASCII whitespace before the Unicode whitespace. It handles all those ASCII bytes too.")]
                    self.pos = pos;
                    self.skip_xml11_ws(input);
                    return;
                }
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
                _ => break,
            }
        }
        self.pos = pos;
    }

    /// Skip whitespace without growing the caller, for call sites inside the content loop.
    #[inline(never)]
    fn skip_ws_outlined(&mut self, input: &str) {
        self.skip_ws(input);
    }

    /// Skip whitespace that may include XML 1.1 NEL and LS, which start with 0xC2 and 0xE2.
    #[cold]
    #[inline(never)]
    fn skip_xml11_ws(&mut self, input: &str) {
        loop {
            let n = self.ws_len_at(input, self.pos);
            // #[gamma::skip(cond.always_false, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
            if is_zero(n) {
                // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
                break;
            }
            // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
            self.bump(n);
        }
    }

    /// Byte length of the whitespace character at `pos`, or 0 if none.
    fn ws_len_at(&self, input: &str, pos: usize) -> usize {
        self.classify_whitespace(input, pos).0
    }

    /// Classify XML whitespace, including XML 1.1 NEL and LS.
    fn classify_whitespace(&self, input: &str, pos: usize) -> WhitespaceLen {
        let bytes = input.as_bytes();
        match bytes.get(pos) {
            Some(b' ' | b'\t' | b'\r' | b'\n') => WhitespaceLen(1),
            Some(0xC2) if self.doc_is_11 && bytes.get(pos + 1) == Some(&0x85) => WhitespaceLen(2),
            Some(0xE2)
                if self.doc_is_11
                    && bytes.get(pos + 1) == Some(&0x80)
                    && bytes.get(pos + 2) == Some(&0xA8) =>
            {
                WhitespaceLen(3)
            }
            _ => WhitespaceLen(0),
        }
    }

    /// Obtain the text of an external resource, or suspend the parse until the caller supplies it.
    ///
    /// Reuse a previous answer across parser retries. Otherwise, request the resource
    /// when enabled, or leave it unresolved. The parser never performs external I/O.
    fn resolve_external(
        &self,
        public_id: Option<&str>,
        system_id: &str,
    ) -> ParseResult<Option<String>> {
        let system_id = crate::uri::normalize_location(system_id);
        let system_id = system_id.as_ref();
        if let Some(cached) = self.resolved_resources.get(system_id) {
            return Ok(cached.as_ref().map(|t| String::from(&**t)));
        }
        if self.request_resources {
            if crate::uri::has_control_characters(system_id) {
                return Err(self
                    .err_ctx(
                        Error::well_formedness,
                        "external resource identifier contains control characters",
                    )
                    .into());
            }
            if self.resolved_resources.len() >= self.options.max_resource_requests() {
                return Err(self
                    .err_ctx(
                        Error::resource_limit,
                        "external resource request limit exceeded",
                    )
                    .into());
            }
            return Err(ParseFailure::NeedResource {
                public_id: public_id.map(|id| normalize_public_id(id).into_boxed_str()),
                system_id: Box::from(system_id),
            });
        }
        Ok(None)
    }

    fn resource_location(&self, reference: &str) -> String {
        self.resource_base_uri.as_deref().map_or_else(
            || String::from(reference),
            |base| crate::uri::resolve_reference(base, reference),
        )
    }

    fn with_resource_base<T>(
        &mut self,
        location: &str,
        parse: impl FnOnce(&mut Self) -> ParseResult<T>,
    ) -> ParseResult<T> {
        let next = self
            .resource_base_uri
            .as_ref()
            .map(|_| String::from(location));
        let previous = mem::replace(&mut self.resource_base_uri, next);
        let origin = self
            .options
            .dtd_processing_instructions()
            .then(|| Self::origin_uri(&mut self.entity_origin_uris, location));
        let previous_origin = mem::replace(&mut self.dtd_origin, origin);
        let result = parse(self);
        self.resource_base_uri = previous;
        self.dtd_origin = previous_origin;
        result
    }

    /// Distinguish a failed lookahead from an incomplete prefix when more input may arrive.
    fn starts_with_or_need_more(&self, input: &str, s: &str, complete: bool) -> ParseResult<bool> {
        let rest = self.rest(input);
        if rest.starts_with(s) {
            return Ok(true);
        }
        if !complete && s.starts_with(rest) {
            return Err(ParseFailure::NeedMore);
        }
        Ok(false)
    }

    fn eat(&mut self, input: &str, s: &str) -> bool {
        if self.starts_with(input, s) {
            self.bump(s.len());
            true
        } else {
            false
        }
    }

    fn find_required(
        &self,
        input: &str,
        needle: &'static str,
        kind: fn(Position) -> Error,
        complete: bool,
    ) -> ParseResult<usize> {
        crate::reader::scan::find(input.as_bytes(), self.pos, needle.as_bytes()).ok_or_else(|| {
            if !complete {
                self.wait_for_scan(
                    input,
                    self.pos,
                    ScanKind::Delimited {
                        needle,
                        text_limit: false,
                    },
                );
            }
            self.eof_or(kind, complete)
        })
    }

    fn find_text_end(
        &self,
        input: &str,
        needle: &'static str,
        complete: bool,
    ) -> ParseResult<usize> {
        match self.find_required(input, needle, Error::unexpected_eof, complete) {
            Err(ParseFailure::NeedMore) => {
                self.check_text_len(self.incomplete_delimited_text(input, needle))?;
                self.wait_for_scan(
                    input,
                    self.pos,
                    ScanKind::Delimited {
                        needle,
                        text_limit: true,
                    },
                );
                Err(ParseFailure::NeedMore)
            }
            result => result,
        }
    }

    fn incomplete_delimited_text<'b>(&self, input: &'b str, needle: &str) -> &'b str {
        let rest = self.rest(input);
        let partial = (
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec10:61d56f1f8b83 Adding a zero-length suffix candidate only replaces the existing unwrap_or(0) result with zero.")]
            1..needle.len()
        )
            .rev()
            .find(|&n| rest.ends_with(&needle[..n]))
            .unwrap_or(0);
        &rest[..rest.len() - partial]
    }

    #[expect(
        clippy::inline_always,
        reason = "fast ASCII start-tag name scan that tracks colon presence without a second pass"
    )]
    #[inline(always)]
    fn read_start_tag_name<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
    ) -> ParseResult<(&'b str, bool)> {
        let start = self.pos;
        let bytes = input.as_bytes();
        if
        // #[gamma::skip(cond.always_false, relational.lt_to_gt, tag = "equivalent", reason = "Skipping the ASCII start-tag name fast path falls back to read_start_tag_name_slow with identical result; self.pos never exceeds input.len().")]
        start < bytes.len() {
            let b0 = bytes[
                // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "The sole caller bumps past '<' immediately before calling read_start_tag_name, so bytes[start - 1] is always '<', which falls back to read_start_tag_name_slow.")]
                start
            ];
            if
            // #[gamma::skip(cond.always_false, logical.or_remove_left, logical.or_remove_right, logical.or_to_and, tag = "equivalent", reason = "Narrowing or skipping the ASCII NameStartChar fast-path guard falls back to read_start_tag_name_slow with identical result.")]
            b0.is_ascii_alphabetic()
                || b0
                    ==
                    // #[gamma::skip(literal.byte_to_distinct, literal.byte_to_nul, tag = "equivalent", reason = "b'x' is already alphabetic and NUL is forbidden by character preflight, so both mutations only send '_' names to the identical slow path.")]
                    b'_'
            {
                let mut i =
                    // #[gamma::skip(arith.add_to_mul, tag = "equivalent", reason = "Starting the NCName scan at start rescans the already-validated ASCII NameStartChar byte and lands at the same position.")]
                    start
                        +
                        // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Starting the NCName scan at start rescans the already-validated ASCII NameStartChar byte and lands at the same position.")]
                        1;
                let max_end = start.saturating_add(self.options.max_name_len());
                let scan_limit = bytes.len().min(max_end.saturating_add(
                    // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Shortening scan_limit by one only routes max-length names to the identical slow path.")]
                    1,
                ));
                while
                // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Without the NCName byte check, the loop reaches scan_limit and falls back to read_start_tag_name_slow without mutating self.pos.")]
                i < scan_limit && chars::NCNAME_CHAR_ASCII[bytes[i] as usize] {
                    // #[gamma::skip(literal.int_decrement, stmt.delete_assign, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                    i += 1;
                }
                if
                // #[gamma::skip(cond.always_false, relational.lt_to_gt, tag = "equivalent", reason = "i <= scan_limit always holds after the loop, so skipping this branch falls back to read_start_tag_name_slow.")]
                i < scan_limit {
                    let b = bytes[i];
                    if
                    // #[gamma::skip(cond.always_false, relational.lt_to_le, tag = "equivalent", reason = "0x80 cannot appear at a UTF-8 char boundary, and skipping this check falls back to read_start_tag_name_slow.")]
                    b <
                        // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "0x80 cannot appear at a UTF-8 char boundary, NUL is forbidden by preflight, and DEL/ASCII bytes routed to read_start_tag_name_slow yield the identical result.")]
                        0x80
                    {
                        if b != b':' {
                            self.pos = i;
                            return Ok((&input[start..i], false));
                        }
                        // #[gamma::skip(stmt.delete_assign, assign.add_to_sub, tag = "equivalent", reason = "Both bytes[i] (':') and bytes[i - 1] (an ASCII NCNameChar) are in NAME_CHAR_ASCII, so the following loop rescans them to the exact same position.")]
                        i +=
                            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "bytes[i] is ':', which is in NAME_CHAR_ASCII, so adding 0 lets the following loop consume it identically.")]
                            1;
                        while
                        // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Without the NameChar byte check, the loop reaches scan_limit and falls back to read_start_tag_name_slow without mutating self.pos.")]
                        i < scan_limit && chars::NAME_CHAR_ASCII[bytes[i] as usize] {
                            // #[gamma::skip(literal.int_decrement, stmt.delete_assign, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                            i += 1;
                        }
                        if
                        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Skipping this fast-path return falls back to read_start_tag_name_slow with identical result.")]
                        (
                            // #[gamma::skip(relational.lt_to_gt, tag = "equivalent", reason = "i <= scan_limit always holds after the loop, so i > scan_limit falls back to read_start_tag_name_slow.")]
                            i < scan_limit
                        ) && (
                            // #[gamma::skip(relational.lt_to_le, tag = "equivalent", reason = "0x80 cannot appear at a UTF-8 char boundary.")]
                            bytes[i]
                                    <
                                    // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "0x80 cannot appear at a UTF-8 char boundary, NUL is forbidden by preflight, and bytes routed to read_start_tag_name_slow yield the identical result.")]
                                    0x80
                        ) {
                            self.pos = i;
                            return Ok((&input[start..i], true));
                        }
                    }
                }
            }
        }
        self.read_start_tag_name_slow(input, complete)
    }

    #[cold]
    #[inline(never)]
    fn read_start_tag_name_slow<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
    ) -> ParseResult<(&'b str, bool)> {
        let raw_name = self.read_name(input, complete)?;
        Ok((raw_name, raw_name.as_bytes().contains(&b':')))
    }

    #[expect(
        clippy::inline_always,
        clippy::too_many_lines,
        reason = "keep the measured name-scanning loop together; exact mutation directives split expressions across lines"
    )]
    #[inline(always)]
    fn read_name<'b>(&mut self, input: &'b str, complete: bool) -> ParseResult<&'b str> {
        let start = self.pos;
        let bytes = input.as_bytes();
        if start >= bytes.len() {
            return Err(self.eof_or(Error::invalid_name, complete));
        }
        // Validate the NameStartChar. The overwhelmingly common case is an ASCII byte, which
        // is checked directly; only a byte >= 0x80 needs UTF-8 decoding and the full Unicode
        // range test.
        let b0 = bytes[start];
        let mut i = if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The scalar Unicode name-start check agrees with NAME_START_ASCII for every ASCII character.")]
        lt(
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Incrementing this u8-derived usize can only reroute DEL across the threshold; both name-start checks reject DEL.")]
            usize::from(b0),
            // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "Threshold changes only reroute ASCII to the identical scalar name-start predicate; DEL fails both predicates and 0x80 or 0x81 cannot lead valid UTF-8.")]
            0x80,
        ) {
            if !chars::is_ascii_name_start(b0) {
                return Err(self.err(Error::invalid_name).into());
            }
            // #[gamma::skip(arith.add_to_mul, tag = "equivalent", reason = "These mutations only rescan the already validated NameStartChar, shorten/omit the unrolled ASCII prefix, or route a delimiter to the unchanged full NameChar scanner. Both scanners stop at the identical absolute UTF-8 name boundary. Campaign: b3e31fb2ca5b.")]
            start +
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "These mutations only rescan the already validated NameStartChar, shorten/omit the unrolled ASCII prefix, or route a delimiter to the unchanged full NameChar scanner. Both scanners stop at the identical absolute UTF-8 name boundary. Campaign: b2342314821b.")]
            1
        } else {
            let c = input[start..]
                .chars()
                .next()
                .expect("byte >= 0x80 begins a char");
            if !chars::is_name_start(c) {
                return Err(self.err(Error::invalid_name).into());
            }
            start + c.len_utf8()
        };
        let max_end = start.saturating_add(self.options.max_name_len());
        let scan_limit = bytes.len().min(max_end.saturating_add(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Scanning one extra byte past max_end still satisfies name.len() > max_name_len and returns the same ResourceLimit error before any NeedMore check.")]
            1,
        ));
        let fast_end = scan_limit.min(i.saturating_add(size_of::<usize>()));
        while i < fast_end {
            if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "These mutations only rescan the already validated NameStartChar, shorten/omit the unrolled ASCII prefix, or route a delimiter to the unchanged full NameChar scanner. Both scanners stop at the identical absolute UTF-8 name boundary. Campaign: 77a74ebb1966.")]
            !chars::NAME_CHAR_ASCII[bytes[i] as usize] {
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                break;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "These mutations only rescan the already validated NameStartChar, shorten/omit the unrolled ASCII prefix, or route a delimiter to the unchanged full NameChar scanner. Both scanners stop at the identical absolute UTF-8 name boundary. Campaign: 376591376500.")]
            i +=
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "These mutations only rescan the already validated NameStartChar, shorten/omit the unrolled ASCII prefix, or route a delimiter to the unchanged full NameChar scanner. Both scanners stop at the identical absolute UTF-8 name boundary. Campaign: 19a819aaa174.")]
            1;
        }
        if
        // #[gamma::skip(cond.always_true, logical.and_remove_right, tag = "equivalent", reason = "Entering the full scanner at scan_limit or at an ASCII delimiter is a no-op because both inner scanners immediately stop without advancing i.")]
        i < scan_limit
            && (
                // #[gamma::skip(relational.ge_to_gt, tag = "equivalent", reason = "These mutations only rescan the already validated NameStartChar, shorten/omit the unrolled ASCII prefix, or route a delimiter to the unchanged full NameChar scanner. Both scanners stop at the identical absolute UTF-8 name boundary. Campaign: 44a97d776c8e.")]
                bytes[i] >=
            // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "These mutations only rescan the already validated NameStartChar, shorten/omit the unrolled ASCII prefix, or route a delimiter to the unchanged full NameChar scanner. Both scanners stop at the identical absolute UTF-8 name boundary. Campaign: 459b865e0b0f 09999defac02 c0df12f1ddfe 9a9d2963530e.")]
            0x80 || chars::NAME_CHAR_ASCII[bytes[i] as usize]
            )
        {
            // Long ASCII-leading names use a word-at-a-time classifier, falling back to one
            // UTF-8 decode when it reaches a non-ASCII byte.
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Dec10:52da3ea037a3 Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:0a00bbe7d3e5 Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
            // #[gamma::skip(cond.negate, tag = "equivalent", reason = "Dec10:87b04c7901ad Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
            // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Dec10:455c614ae880 Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
            // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "Dec10:940a8331c0ee Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
            // #[gamma::skip(logical.or_to_and, tag = "equivalent", reason = "Dec10:d8110c4b13ff Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
            // #[gamma::skip(relational.ge_to_gt, tag = "equivalent", reason = "Dec10:881c95bc500a Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
            // #[gamma::skip(relational.ge_to_le, tag = "equivalent", reason = "Dec10:27642837e22d Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
            b0 >=
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec10:560f08dfc4f5 Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:5870a02318d1 Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
            // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Dec10:18c2bae71cb8 Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
            // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Dec10:0b3dbb915e33 Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
            0x80 ||
            // #[gamma::skip(arith.sub_to_add, tag = "equivalent", reason = "Dec10:2d2adbc1e683 Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
            // #[gamma::skip(arith.sub_to_div, tag = "equivalent", reason = "Dec10:3844e12064bf Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
            // #[gamma::skip(relational.lt_to_gt, tag = "equivalent", reason = "Dec10:e592b23c00c9 Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
            // #[gamma::skip(relational.lt_to_le, tag = "equivalent", reason = "Dec10:8ceae743faad Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
            scan_limit - i <
            // #[gamma::skip(arith.mul_to_add, tag = "equivalent", reason = "Dec10:145157cffd8b Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
            // #[gamma::skip(arith.mul_to_div, tag = "equivalent", reason = "Dec10:3c41e3029788 Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
            size_of::<usize>() *
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec10:9b6594f0fa4f Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:eadea6bfcd48 Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
            // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Dec10:4cee1081ff11 Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
            2
            {
                while
                // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Continuing past max_end still yields name.len() > max_name_len and returns the same ResourceLimit error without advancing self.pos.")]
                i < bytes.len() && i <= max_end {
                    let b = bytes[i];
                    if chars::NAME_CHAR_ASCII[b as usize] {
                        // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "The scalar name scanner must consume each accepted ASCII byte.")]
                        i += 1;
                    } else if
                    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:f91da9642a1e Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
                    // #[gamma::skip(relational.ge_to_gt, tag = "equivalent", reason = "Dec10:bfa876aca69c Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
                    b >=
                    // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec10:e1ce248aa892 Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:d0bd54b51e11 Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
                    // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Dec10:fabbbf84173d Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
                    // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Dec10:f54cd7af9caa Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
                    0x80
                    {
                        let c = input[i..]
                            .chars()
                            .next()
                            .expect("byte >= 0x80 begins a char");
                        if chars::is_name_char(c) {
                            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The name scanner must consume the accepted Unicode character.")]
                            i += c.len_utf8();
                        } else {
                            // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "timeout", reason = "A non-name Unicode character terminates this scan without advancing the cursor.")]
                            break;
                        }
                    } else {
                        // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "timeout", reason = "An ASCII name delimiter must terminate this scan.")]
                        break;
                    }
                }
            } else {
                loop {
                    i += crate::reader::scan::ascii_name_run(&bytes[i..scan_limit]);
                    if
                    // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "When i > max_end and i < bytes.len(), bytes[i] either breaks as ASCII/non-NameChar or advances one Unicode NameChar and breaks at the inner i > max_end check, returning the same ResourceLimit error.")]
                    i > max_end || i == bytes.len() {
                        // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "An exhausted ASCII scan cannot make further progress.")]
                        break;
                    }
                    let b = bytes[i];
                    if
                    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Dec10:2b77ed96c070 Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
                    // #[gamma::skip(relational.lt_to_le, tag = "equivalent", reason = "Dec10:d15aa8efcd8e Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
                    b <
                    // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec10:8660a3076c59 Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:b6ceb69947ea Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
                    // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Dec10:580ca6b31448 Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
                    // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Dec10:87f86f1618be Both scalar and word-assisted name scanners consume exactly the same ASCII NameChar run and decode the same non-ASCII characters. The changed dispatch thresholds only select between those implementations; the word scanner stops at a character boundary. Threshold 0x80/0x81 cannot distinguish any valid UTF-8 lead byte; ASCII delimiters also fail the scalar NameChar predicate. Remaining-length addition cannot exceed twice isize::MAX, and division's cursor divisor is positive after the first validated name character.")]
                    0x80
                    {
                        // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "The ASCII scanner has stopped at a delimiter that must end the name.")]
                        // #[gamma::skip(loop.delete_break, tag="equivalent", reason="ascii_name_run already stopped at a non-NameChar ASCII byte; without this shortcut the unchanged scalar decoder reads that same byte and the following NameChar check breaks.")]
                        break;
                    }
                    let c = input[i..]
                        .chars()
                        .next()
                        .expect("byte >= 0x80 begins a char");
                    if chars::is_name_char(c) {
                        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The word-assisted name scanner must consume the accepted Unicode character.")]
                        // #[gamma::skip(assign.add_to_sub, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                        i += c.len_utf8();
                        if i > max_end {
                            break;
                        }
                    } else {
                        // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "timeout", reason = "A rejected Unicode character must terminate the word-assisted name scan.")]
                        break;
                    }
                }
            }
        }
        let name = &input[start..i];
        if name.len() > self.options.max_name_len() {
            return Err(self
                .err_ctx(Error::resource_limit, "name length limit exceeded")
                .into());
        }
        if i == bytes.len() && !complete {
            self.wait_for_scan(input, start, ScanKind::Name);
            return Err(ParseFailure::NeedMore);
        }
        self.pos = i;
        Ok(name)
    }
}

#[cfg(test)]
mod gamma_parser_core_tests {
    #![expect(
        clippy::assertions_on_result_states,
        clippy::panic,
        clippy::too_many_lines,
        reason = "mutation regression tests"
    )]

    use super::*;
    use alloc::vec;

    fn parser() -> Parser {
        Parser::new(ReaderOptions::default())
    }

    #[test]
    fn campaign_recovering_attribute_waits_do_not_rescan_unchanged_input() {
        for prefix in ["<r ", "<r a \t"] {
            let options = ReaderOptions::default()
                .with_recover(true)
                .with_max_incremental_work(prefix.len());
            let mut parser = Parser::new(options);
            assert!(matches!(parser.next_event(prefix, false), Step::Event(_)));
            for _ in 0..8 {
                assert!(
                    matches!(parser.next_event(prefix, false), Step::NeedMore),
                    "{prefix:?}"
                );
            }
        }
    }

    #[test]
    fn campaign_namespace_snapshot_restores_indexed_and_append_only_scopes() {
        for recover in [false, true] {
            let mut parser = Parser::new(ReaderOptions::default().with_recover(recover));
            let uri = parser
                .interner
                .try_intern("urn:old")
                .expect("the original namespace URI must fit");
            let replacement = parser
                .interner
                .try_intern("urn:new")
                .expect("the replacement namespace URI must fit");
            let mut prefixes = Vec::new();
            for i in 0..20 {
                let prefix = parser
                    .interner
                    .try_intern(format!("p{i}"))
                    .expect("each namespace prefix must fit");
                prefixes.push(prefix);
                parser.ns_push(Some(prefix), uri);
            }
            let snapshot = parser.snapshot();
            if recover {
                parser.ns_pop(1);
                let other = parser
                    .interner
                    .try_intern("other")
                    .expect("the replacement namespace prefix must fit");
                parser.ns_push(Some(other), replacement);
            } else {
                parser.ns_push(Some(prefixes[19]), replacement);
            }
            parser.restore(snapshot);
            assert_eq!(parser.ns_stack.len(), 20);
            for prefix in prefixes {
                assert_eq!(
                    parser
                        .resolve_prefix(Some(prefix))
                        .unwrap_or_else(|_| panic!("restored prefix must resolve")),
                    Some(uri),
                    "recover={recover}"
                );
            }
        }
    }

    #[test]
    fn campaign_version_wait_and_suspended_scan_errors_are_terminal() {
        let mut parser = parser();
        assert!(matches!(
            parser.next_event_unresolved_with_hint("<?xm", false, |_| false),
            Step::NeedMore
        ));
        let mut parser = Parser::new(ReaderOptions::default().with_max_text_len(2));
        let prefix = "<r><!--x";
        assert!(matches!(parser.next_event(prefix, false), Step::Event(_)));
        assert!(matches!(parser.next_event(prefix, false), Step::Event(_)));
        assert!(matches!(parser.next_event(prefix, false), Step::NeedMore));
        assert!(matches!(
            parser.next_event("<r><!--xxxxx", false),
            Step::Error(_)
        ));
        assert_eq!(parser.phase, Phase::Done);
    }

    #[test]
    fn campaign_buffered_prediction_waits_for_the_actual_markup_terminator() {
        let mut parser = parser();
        parser.phase = Phase::Content;
        parser.depth = 1;
        for (input, buffered) in [
            ("<!X", false),
            ("<!>", true),
            ("<!X>", true),
            ("<!-", false),
            ("<?pi>", false),
            ("<?pi?>", true),
            ("</r", false),
            ("</>", true),
        ] {
            assert_eq!(parser.next_event_is_buffered(input), buffered, "{input}");
        }
        parser.options = ReaderOptions::default().with_coalesce_character_data(true);
        assert!(!parser.next_event_is_buffered("<![CDATA[x]]>"));
    }

    #[test]
    fn replay_invalid_end_tag_quotes_still_have_a_buffered_terminator() {
        let mut parser = parser();
        parser.phase = Phase::Content;
        parser.depth = 1;
        assert!(parser.next_event_is_buffered("</r'>"));
        assert!(parser.next_event_is_buffered("</r\">"));
        assert!(!parser.next_event_is_buffered("</r'"));
    }

    #[test]
    fn replay_character_errors_resolve_both_coordinates_and_invalid_names_do_not_underflow() {
        let mut parser = parser();
        let error = parser
            .check_chars("a\nx\0", true)
            .expect_err("NUL is not an XML character");
        assert_eq!(error.position(), Position::new(3, 2, 2));
        assert!(matches!(
            parser.read_name("\0name", true),
            Err(ParseFailure::Error(error)) if error.is_invalid_name()
        ));
    }

    #[test]
    fn gamma_parser_core_initial_state_and_terminal_transitions() {
        let p = parser();
        assert_eq!(
            (
                p.pos,
                p.line_base,
                p.column_base,
                p.prev_base,
                p.base_at,
                p.ns_index_built,
                p.ids_index_built,
                p.saw_root,
                p.saw_external_markup,
            ),
            (0, 1, 1, 0, 0, false, false, false, false)
        );

        let mut too_large = Parser::new(ReaderOptions::default().with_max_document_size(3));
        assert!(matches!(
            too_large.next_event_unresolved("<r/>", true),
            Step::Error(_)
        ));
        assert!(too_large.failed_size_limit);
        assert_eq!(too_large.phase, Phase::Done);

        let mut illegal = parser();
        assert!(matches!(
            illegal.next_event_unresolved("<r>\0", true),
            Step::Error(_)
        ));
        assert_eq!(illegal.phase, Phase::Done);

        let mut complete = parser();
        assert!(matches!(
            complete.next_event_unresolved("<", true),
            Step::Event(XmlEvent::StartDocument { .. })
        ));
        assert!(matches!(
            complete.next_event_unresolved("<", true),
            Step::Error(_)
        ));
        assert_eq!(complete.phase, Phase::Done);

        let mut streaming = parser();
        assert!(matches!(
            streaming.next_event_unresolved("<", false),
            Step::NeedMore
        ));
        assert_eq!((streaming.pos, streaming.phase), (0, Phase::Start));

        let mut supplied = parser();
        supplied.provide_resource("entity", Some("text"));
        assert!(supplied.resolved_resources.contains_key("entity"));
        assert_eq!(
            supplied
                .resolved_resources
                .get("entity")
                .and_then(|value| value.as_deref()),
            Some("text")
        );

        let mut uncompacted = parser();
        assert!(matches!(
            uncompacted.next_event("<r/>", true),
            Step::Event(_)
        ));
        assert!(matches!(
            uncompacted.next_event("<r/>", true),
            Step::Event(_)
        ));
        assert_eq!(uncompacted.base_at, 0);

        let mut request_enabled = parser();
        request_enabled.request_resources = true;
        assert!(matches!(
            request_enabled.next_event_unresolved("<", true),
            Step::Event(_)
        ));
        assert!(matches!(
            request_enabled.next_event_unresolved("<", true),
            Step::Error(_)
        ));
        assert_eq!(request_enabled.phase, Phase::Done);

        let mut malformed = parser();
        malformed.request_resources = true;
        assert!(matches!(
            malformed.next_event_unresolved("<r>", true),
            Step::Event(_)
        ));
        assert!(matches!(
            malformed.next_event_unresolved("<r>", true),
            Step::Event(_)
        ));
        assert!(matches!(
            malformed.next_event_unresolved("<r>", true),
            Step::Error(_)
        ));
        assert_eq!(malformed.phase, Phase::Done);
    }

    #[test]
    fn a_completed_tag_marker_does_not_disable_lending_the_next_event() {
        let mut p = parser();
        let input = "<r><n a='value'/></r>";
        assert!(matches!(p.next_event(input, false), Step::Event(_)));
        assert!(matches!(
            p.next_event(input, false),
            Step::Event(XmlEvent::StartElement { .. })
        ));
        assert!(p.retry_tag_start.is_some());
        assert!(p.retry_scan.get().is_none());
        assert!(p.can_lend_next(input, false));
        assert!(matches!(
            p.next_buffered_event(input, false),
            Step::Event(XmlEvent::StartElement { .. })
        ));
    }

    #[test]
    fn pending_retry_keeps_lending_preflight_from_rescanning_a_growing_token() {
        let mut p = parser();
        let partial = "<r a='";
        assert!(matches!(p.next_event(partial, false), Step::Event(_)));
        assert!(matches!(p.next_event(partial, false), Step::NeedMore));
        assert!(p.retry_scan.get().is_some() || p.retry_tag_start.is_some());
        let complete = "<r a='finished'>";
        assert!(!p.can_lend_next(complete, false));
        assert!(matches!(
            p.next_event(complete, false),
            Step::Event(XmlEvent::StartElement { .. })
        ));
    }

    #[test]
    fn buffered_hint_preserves_document_and_character_preflight_failures() {
        let mut limited = Parser::new(ReaderOptions::default().with_max_document_size(3));
        assert!(limited.can_lend_next("<r/>", false));
        assert!(matches!(
            limited.next_buffered_event("<r/>", false),
            Step::Error(_)
        ));
        assert!(limited.failed_size_limit);

        let mut illegal = parser();
        assert!(illegal.can_lend_next("<r>\0</r>", false));
        assert!(matches!(
            illegal.next_buffered_event("<r>\0</r>", false),
            Step::Error(_)
        ));
        assert_eq!(illegal.phase, Phase::Done);
    }

    #[test]
    fn gamma_parser_core_buffer_preflight_table() {
        struct Case {
            input: &'static str,
            phase: Phase,
            depth: usize,
            resources: bool,
            coalesce: bool,
            expected: bool,
        }

        let cases = [
            Case {
                input: "",
                phase: Phase::Start,
                depth: 0,
                resources: false,
                coalesce: false,
                expected: false,
            },
            Case {
                input: "<",
                phase: Phase::Start,
                depth: 0,
                resources: false,
                coalesce: false,
                expected: false,
            },
            Case {
                input: "x",
                phase: Phase::Start,
                depth: 0,
                resources: false,
                coalesce: false,
                expected: true,
            },
            Case {
                input: "<?xml",
                phase: Phase::Start,
                depth: 0,
                resources: false,
                coalesce: false,
                expected: false,
            },
            Case {
                input: "<?xmlfoo",
                phase: Phase::Start,
                depth: 0,
                resources: false,
                coalesce: false,
                expected: true,
            },
            Case {
                input: "<?xml ",
                phase: Phase::Start,
                depth: 0,
                resources: false,
                coalesce: false,
                expected: false,
            },
            Case {
                input: "<?xml ?>",
                phase: Phase::Start,
                depth: 0,
                resources: false,
                coalesce: false,
                expected: true,
            },
            Case {
                input: "",
                phase: Phase::Content,
                depth: 1,
                resources: false,
                coalesce: false,
                expected: false,
            },
            Case {
                input: "text<",
                phase: Phase::Content,
                depth: 0,
                resources: false,
                coalesce: false,
                expected: false,
            },
            Case {
                input: "text<",
                phase: Phase::Content,
                depth: 1,
                resources: false,
                coalesce: false,
                expected: true,
            },
            Case {
                input: "text<",
                phase: Phase::Content,
                depth: 1,
                resources: true,
                coalesce: false,
                expected: true,
            },
            Case {
                input: "text",
                phase: Phase::Content,
                depth: 1,
                resources: false,
                coalesce: false,
                expected: false,
            },
            Case {
                input: "a&b;<",
                phase: Phase::Content,
                depth: 1,
                resources: true,
                coalesce: false,
                expected: false,
            },
            Case {
                input: "text<",
                phase: Phase::Content,
                depth: 1,
                resources: false,
                coalesce: true,
                expected: false,
            },
            Case {
                input: "<?p?>",
                phase: Phase::Content,
                depth: 1,
                resources: false,
                coalesce: false,
                expected: true,
            },
            Case {
                input: "<?p",
                phase: Phase::Content,
                depth: 1,
                resources: false,
                coalesce: false,
                expected: false,
            },
            Case {
                input: "</r>",
                phase: Phase::Content,
                depth: 1,
                resources: false,
                coalesce: false,
                expected: true,
            },
            Case {
                input: "</r",
                phase: Phase::Content,
                depth: 1,
                resources: false,
                coalesce: false,
                expected: false,
            },
            Case {
                input: "<!--x-->",
                phase: Phase::Content,
                depth: 1,
                resources: false,
                coalesce: false,
                expected: true,
            },
            Case {
                input: "<!--x",
                phase: Phase::Content,
                depth: 1,
                resources: false,
                coalesce: false,
                expected: false,
            },
            Case {
                input: "<![CDATA[x]]>",
                phase: Phase::Content,
                depth: 1,
                resources: false,
                coalesce: false,
                expected: true,
            },
            Case {
                input: "<![CDATA[x]]>",
                phase: Phase::Content,
                depth: 1,
                resources: false,
                coalesce: true,
                expected: false,
            },
            Case {
                input: "<!DOCTYPE r>",
                phase: Phase::Content,
                depth: 0,
                resources: false,
                coalesce: false,
                expected: false,
            },
            Case {
                input: "<!DOCTYPE r>",
                phase: Phase::Content,
                depth: 0,
                resources: true,
                coalesce: false,
                expected: false,
            },
            Case {
                input: "<!DOC",
                phase: Phase::Content,
                depth: 0,
                resources: false,
                coalesce: false,
                expected: false,
            },
            Case {
                input: "<!bad>",
                phase: Phase::Content,
                depth: 0,
                resources: false,
                coalesce: false,
                expected: true,
            },
            Case {
                input: "<r/>",
                phase: Phase::Content,
                depth: 0,
                resources: false,
                coalesce: false,
                expected: true,
            },
            Case {
                input: "<r a='&x;'/>",
                phase: Phase::Content,
                depth: 0,
                resources: true,
                coalesce: false,
                expected: false,
            },
            Case {
                input: "<r",
                phase: Phase::Content,
                depth: 0,
                resources: false,
                coalesce: false,
                expected: false,
            },
        ];

        for case in cases {
            let mut p =
                Parser::new(ReaderOptions::default().with_coalesce_character_data(case.coalesce));
            p.phase = case.phase;
            p.depth = case.depth;
            p.request_resources = case.resources;
            assert_eq!(
                p.next_event_is_buffered(case.input),
                case.expected,
                "{}",
                case.input
            );
        }

        let mut pending = parser();
        pending.pending.push_back(XmlEvent::EndDocument.into());
        assert!(pending.next_event_is_buffered(""));
        let mut ended = parser();
        ended.phase = Phase::Done;
        assert!(ended.next_event_is_buffered(""));
    }

    #[test]
    fn gamma_parser_core_complete_result_and_prepare_errors_are_terminal() {
        let failures = [
            ParseFailure::NeedMore,
            ParseFailure::NeedResource {
                public_id: Some(Box::from("public")),
                system_id: Box::from("system"),
            },
            Error::malformed_tag(Position::new(0, UNRESOLVED, UNRESOLVED)).into(),
        ];
        for failure in failures {
            let mut p = parser();
            let result: ParseResult<Option<XmlEvent<'static>>> = Err(failure);
            assert!(p.complete_result("", result).is_err());
            assert_eq!(p.phase, Phase::Done);
        }

        let mut p = Parser::new(ReaderOptions::default().with_max_document_size(1));
        let error = p.prepare_reusing("xx").expect_err("size limit");
        assert!(error.context().unwrap_or_default().contains("size limit"));
        assert!(p.failed_size_limit);
        assert_eq!(p.phase, Phase::Done);

        let mut p = parser();
        let error = p.prepare_reusing("\0").expect_err("illegal character");
        assert_eq!(error.position(), Position::new(0, 1, 1));
        assert_eq!(p.phase, Phase::Done);

        let mut declaration_prefix = parser();
        declaration_prefix
            .prepare_reusing("<?xml")
            .expect("character scan succeeds before declaration parsing");
        assert_eq!(declaration_prefix.chars_checked_to, 5);
    }

    #[test]
    fn gamma_parser_core_namespace_index_tracks_shadowing_and_thresholds() {
        let mut p = parser();
        let prefix = p.interner.intern("p");
        let other = p.interner.intern("q");
        let unique = p.interner.intern("unique");
        let first = p.interner.intern("urn:first");
        let second = p.interner.intern("urn:second");
        let newest = p.interner.intern("urn:newest");

        for n in 0..=LINEAR_SCAN_LIMIT {
            let uri = if n == 0 { first } else { second };
            p.ns_push(Some(if n == 0 { prefix } else { other }), uri);
            assert_eq!(p.ns_index_built, p.ns_stack.len() > LINEAR_SCAN_LIMIT);
        }
        assert_eq!(p.lookup_ns(Some(prefix)), Some(first));
        p.ns_push(Some(prefix), newest);
        assert_eq!(p.lookup_ns(Some(prefix)), Some(newest));
        assert!(matches!(
            p.ns_index.get(&Some(prefix)),
            Some(NamespaceIndex::Stack(positions)) if positions.len() == 2
        ));
        p.ns_pop(1);
        assert_eq!(p.lookup_ns(Some(prefix)), Some(first));
        p.ns_push(Some(unique), newest);
        assert_eq!(p.lookup_ns(Some(unique)), Some(newest));
        p.ns_pop(usize::MAX);
        assert_eq!((p.ns_stack).len(), 0);
        assert_eq!(p.lookup_ns(Some(prefix)), None);
        assert_eq!(p.lookup_ns(Some(other)), None);
        assert_eq!(p.lookup_ns(Some(unique)), None);
        p.ns_push(Some(prefix), first);
        assert_eq!(p.lookup_ns(Some(prefix)), Some(first));
    }

    fn sample_att_decl() -> AttDecl {
        AttDecl {
            element_full: Box::from("r"),
            element_qname: Atom::XML,
            element: Atom::XML,
            attribute_full: Box::from("a"),
            attribute_qname: Atom::XMLNS,
            attribute: Atom::XMLNS,
            value: None,
            value_offset: None,
            fixed: false,
            is_id: false,
            tokenized: false,
            att_type: AttDecl::type_name("CDATA"),
            required: false,
            external: false,
        }
    }

    #[test]
    fn gamma_parser_core_snapshot_captures_and_restores_every_state_class() {
        let mut p = parser();
        p.options = p.options.with_recover(true);
        p.pos = 17;
        p.phase = Phase::Done;
        p.pending_end = Some((
            QName::local(Atom::XML),
            ExpandedName::no_namespace(Atom::XML),
        ));
        p.open.push(OpenElem {
            name: QName::local(Atom::XML),
            expanded: ExpandedName::no_namespace(Atom::XML),
            ns_count: 1,
            xml_space: XmlSpace::Preserve,
            end_key: crate::reader::end_tag_key::EndTagKey::NONE,
        });
        p.ns_stack.push((Some(Atom::XMLNS), Atom::XML));
        p.validation_stack.push(ValidationFrame {
            name: Atom::XML,
            children: vec![Atom::XMLNS],
            declared: true,
            allows_text: true,
            is_empty: true,
            external_element_content: true,
            records_children: true,
        });
        p.entities.push((Box::from("e"), Box::from("v")));
        p.param_entities.push((Box::from("p"), Box::from("v")));
        p.external_entities
            .push((Box::from("e"), Some(Box::from("pub")), Box::from("sys")));
        p.unparsed_entities.push((Box::from("u"), Box::from("sys")));
        p.ndata_notations.push(Box::from("n"));
        p.element_models.push((Atom::XML, ContentModel::Any, true));
        p.notations.push(Box::from("n"));
        p.ids_declared.push(Atom::XML);
        p.idrefs.push(Atom::XMLNS);
        p.att_decls.push(sample_att_decl());
        p.external_general_entities.push(Box::from("e"));
        p.external_param_entities
            .push((Box::from("p"), None, Box::from("sys")));
        p.doctype_name = Some(Atom::XML);
        p.standalone = true;
        p.saw_external_markup = true;
        p.saw_root = true;
        p.saw_doctype = true;
        p.depth = 9;
        p.xml_space = XmlSpace::Preserve;
        p.failed_size_limit = true;
        p.has_external_subset = true;
        p.saw_external_pe = true;
        p.saw_pe_reference = true;
        p.in_external_subset = true;
        p.entity_budget.set(23);

        let snapshot = p.snapshot();
        assert_eq!(
            (
                snapshot.pos,
                snapshot.phase,
                snapshot.open.len(),
                snapshot
                    .ns_stack
                    .as_ref()
                    .expect("recovery captures namespace state")
                    .len(),
                snapshot.validation_stack.len(),
                snapshot.entities_len,
                snapshot.param_entities_len,
                snapshot.external_entities_len,
            ),
            (17, Phase::Done, 1, 1, 1, 1, 1, 1)
        );
        assert_eq!(
            (
                snapshot.unparsed_entities_len,
                snapshot.ndata_notations_len,
                snapshot.element_models_len,
                snapshot.notations_len,
                snapshot.ids_declared_len,
                snapshot.idrefs_len,
                snapshot.att_decls_len,
                snapshot.external_general_entities_len,
                snapshot.external_param_entities_len,
            ),
            (1, 1, 1, 1, 1, 1, 1, 1, 1)
        );
        assert!(snapshot.pending_end.is_some());
        assert_eq!(snapshot.doctype_name, Some(Atom::XML));
        assert_eq!(
            (
                snapshot.standalone,
                snapshot.saw_external_markup,
                snapshot.saw_root,
                snapshot.saw_doctype,
                snapshot.depth,
                snapshot.xml_space,
                snapshot.failed_size_limit,
                snapshot.has_external_subset,
                snapshot.saw_external_pe,
                snapshot.saw_pe_reference,
                snapshot.in_external_subset,
                snapshot.entity_budget,
            ),
            (
                true,
                true,
                true,
                true,
                9,
                XmlSpace::Preserve,
                true,
                true,
                true,
                true,
                true,
                23,
            )
        );

        p.pos = 99;
        p.phase = Phase::Start;
        p.pending_end = None;
        p.open.clear();
        p.ns_stack.clear();
        p.validation_stack.clear();
        p.entities.push((Box::from("extra"), Box::from("extra")));
        p.param_entities
            .push((Box::from("extra"), Box::from("extra")));
        p.external_entities
            .push((Box::from("extra"), None, Box::from("extra")));
        p.unparsed_entities
            .push((Box::from("extra"), Box::from("extra")));
        p.ndata_notations.push(Box::from("extra"));
        p.element_models
            .push((Atom::XMLNS, ContentModel::Empty, false));
        p.notations.push(Box::from("extra"));
        p.ids_declared.push(Atom::XMLNS);
        p.idrefs.push(Atom::XML);
        p.att_decls.push(sample_att_decl());
        p.external_general_entities.push(Box::from("extra"));
        p.external_param_entities
            .push((Box::from("extra"), None, Box::from("extra")));
        p.doctype_name = None;
        p.standalone = false;
        p.saw_external_markup = false;
        p.saw_root = false;
        p.saw_doctype = false;
        p.depth = 0;
        p.xml_space = XmlSpace::Default;
        p.failed_size_limit = false;
        p.has_external_subset = false;
        p.saw_external_pe = false;
        p.saw_pe_reference = false;
        p.in_external_subset = false;
        p.entity_budget.set(0);
        p.restore(snapshot);

        assert_eq!((p.pos, p.phase, p.depth), (17, Phase::Done, 9));
        assert!(p.pending_end.is_some());
        assert_eq!(
            (p.open.len(), p.ns_stack.len(), p.validation_stack.len()),
            (1, 1, 1)
        );
        assert_eq!(
            (
                p.entities.len(),
                p.param_entities.len(),
                p.external_entities.len(),
                p.unparsed_entities.len(),
                p.ndata_notations.len(),
                p.element_models.len(),
                p.notations.len(),
                p.ids_declared.len(),
                p.idrefs.len(),
                p.att_decls.len(),
                p.external_general_entities.len(),
                p.external_param_entities.len(),
            ),
            (1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1)
        );
        assert_eq!(p.doctype_name, Some(Atom::XML));
        assert_eq!(
            (
                p.standalone,
                p.saw_external_markup,
                p.saw_root,
                p.saw_doctype,
                p.xml_space,
                p.failed_size_limit,
                p.has_external_subset,
                p.saw_external_pe,
                p.saw_pe_reference,
                p.in_external_subset,
                p.entity_budget.get(),
            ),
            (
                true,
                true,
                true,
                true,
                XmlSpace::Preserve,
                true,
                true,
                true,
                true,
                true,
                23,
            )
        );

        // The restore left the abandoned stacks as spares; the next snapshot must copy the live
        // stacks over them, including each frame's children.
        p.validation_stack[0].children = vec![Atom::XML, Atom::XML];
        p.ns_stack.clear();
        let snapshot = p.snapshot();
        assert_eq!(
            (
                snapshot.open.len(),
                snapshot.ns_stack.as_ref().map(Vec::len),
                snapshot.validation_stack[0].children.as_slice(),
            ),
            (1, Some(0), [Atom::XML, Atom::XML].as_slice())
        );
        p.recycle(Some(snapshot));
        p.open.clear();
        p.validation_stack[0].children.clear();
        let snapshot = p.snapshot();
        assert_eq!(
            (
                snapshot.open.len(),
                snapshot.validation_stack[0].children.len()
            ),
            (0, 0)
        );
    }

    #[test]
    fn gamma_parser_core_position_rebase_and_compaction_table() {
        let initial = parser().position();
        assert_eq!((initial.line, initial.column), (UNRESOLVED, UNRESOLVED));

        let mut p = parser();
        p.base_offset = 10;
        p.base_at = 10;
        p.line_base = 4;
        p.column_base = 7;
        p.pos = 4;
        let resolved = p.resolve(
            "a\r\nb",
            Error::malformed_tag(Position::new(14, UNRESOLVED, UNRESOLVED)),
        );
        assert_eq!(resolved.position(), Position::new(14, 5, 2));

        let already = Error::malformed_tag(Position::new(11, 9, 8));
        assert_eq!(
            p.resolve("a\r\nb", already).position(),
            Position::new(11, 9, 8)
        );

        p.advance_base("a\r\nb");
        assert_eq!(
            (p.line_base, p.column_base, p.prev_base, p.base_at),
            (5, 2, b'b', 14)
        );
        p.chars_checked_to = 4;
        p.compact("a\r\nb", 3);
        assert_eq!(
            (p.pos, p.chars_checked_to, p.base_offset, p.base_at),
            (1, 1, 13, 14)
        );

        let mut ordinary = parser();
        ordinary.column_base = 7;
        ordinary.pos = 2;
        ordinary.advance_base("ab");
        assert_eq!((ordinary.line_base, ordinary.column_base), (1, 9));

        let mut split_crlf = parser();
        split_crlf.line_base = 4;
        split_crlf.column_base = 7;
        split_crlf.prev_base = b'\r';
        split_crlf.pos = 1;
        split_crlf.advance_base("\n");
        assert_eq!((split_crlf.line_base, split_crlf.column_base), (4, 1));
    }

    #[test]
    fn compaction_near_the_address_space_limit_saturates_offsets() {
        let input = "ab\ncd\nef";
        let mut p = parser();
        p.base_offset = usize::MAX - 4;
        p.base_at = usize::MAX - 4;
        p.pos = 3;
        p.compact(input, 3);
        assert_eq!(p.base_offset, usize::MAX - 1);
        assert_eq!((p.line_base, p.column_base), (2, 1));

        p.pos = 1;
        let resolved = p.resolve(&input[3..], Error::malformed_tag(p.position()));
        assert_eq!(resolved.position(), Position::new(usize::MAX, 2, 2));

        p.pos = 3;
        p.compact(&input[3..], 3);
        assert_eq!((p.base_offset, p.base_at), (usize::MAX, usize::MAX));
        assert_eq!((p.line_base, p.column_base), (3, 1));

        let mut late = parser();
        late.base_offset = usize::MAX - 1;
        late.base_at = usize::MAX - 1;
        assert!(matches!(
            late.next_event_unresolved_with_hint("<r/>", true, |_| false),
            Step::Event(_)
        ));
    }

    #[test]
    fn gamma_parser_core_character_version_and_name_tables() {
        let whitespace = parser();
        assert_eq!(whitespace.ws_len_at("x", 0), 0);
        assert_eq!(whitespace.ws_len_at(" x", 0), 1);

        for (input, complete, expected) in [
            ("", false, None),
            ("<", false, None),
            ("<?xml", false, None),
            ("x", false, Some(false)),
            ("<?xml", true, Some(false)),
            ("<?xml version='1.0'?>", true, Some(false)),
            ("<?xml version='1.1'?>", true, Some(true)),
            ("<?xml version='1.1'", false, None),
        ] {
            assert_eq!(
                Parser::detect_version_11(input, complete),
                expected,
                "{input}"
            );
        }

        let mut p = parser();
        p.chars_checked_to = 1;
        assert!(p.check_chars("a", true).is_ok());
        assert_eq!(p.chars_checked_to, 1);
        assert!(p.check_chars("ab", true).is_ok());
        assert_eq!(p.chars_checked_to, 2);
        let error = p
            .check_chars("ab\u{FFFF}", true)
            .expect_err("non-character");
        assert_eq!(error.position().byte_offset, 2);

        let mut incremental = parser();
        incremental
            .check_chars("abc", false)
            .expect("incomplete legal prefix");
        incremental
            .check_chars("abc]]>", true)
            .expect("new bytes satisfy Char");
        assert!(incremental.check_char_data("]]>").is_err());

        let mut carriage_return = parser();
        let error = carriage_return
            .check_chars("a\r\0", true)
            .expect_err("illegal character after CR");
        assert_eq!((error.position().line, error.position().column), (2, 1));

        for (input, complete, expected, pos) in [
            ("a ", true, Ok("a"), 1),
            ("a-b ", true, Ok("a-b"), 3),
            ("ascii", true, Ok("ascii"), 5),
            (
                "abcdefghijklmnopqrstu",
                true,
                Ok("abcdefghijklmnopqrstu"),
                21,
            ),
            ("éx ", true, Ok("éx"), 3),
            ("abcdefghijklmnoéx ", true, Ok("abcdefghijklmnoéx"), 18),
            ("abcdefghijklmno·x ", true, Ok("abcdefghijklmno·x"), 18),
            ("é☃ ", true, Ok("é"), 2),
            ("abcdefghijklmno☃ ", true, Ok("abcdefghijklmno"), 15),
            ("abcdefghijklmno! ", true, Ok("abcdefghijklmno"), 15),
            ("1bad", true, Err(()), 0),
        ] {
            let mut p = parser();
            let actual = p.read_name(input, complete).map_err(
                |failure| matches!(failure, ParseFailure::Error(error) if error.is_invalid_name()),
            );
            assert_eq!(actual, expected.map_err(|()| true), "{input}");
            assert_eq!(p.pos, pos, "{input}");
        }

        let mut incomplete = parser();
        assert!(matches!(
            incomplete.read_name("", false),
            Err(ParseFailure::NeedMore)
        ));
        assert!(matches!(
            incomplete.read_name("complete_name", false),
            Err(ParseFailure::NeedMore)
        ));
        assert_eq!(incomplete.pos, 0);

        let mut exact_long = parser();
        assert_eq!(
            exact_long
                .read_name("abcdefghijklmnop", true)
                .unwrap_or_else(|_| panic!("long ASCII name")),
            "abcdefghijklmnop"
        );
    }

    #[test]
    fn name_prefix_scan_preserves_unicode_limits_and_chunk_boundaries() {
        for len in 1..=size_of::<usize>() * 3 + 1 {
            for suffix in ["", "é", "·"] {
                let name = format!("{}{suffix}", "a".repeat(len));
                for delimiter in [" ", ">", "/", "☃"] {
                    let input = format!("{name}{delimiter}padding_after_the_name");
                    for complete in [false, true] {
                        let mut p =
                            Parser::new(ReaderOptions::default().with_max_name_len(name.len()));
                        assert_eq!(
                            p.read_name(&input, complete).ok(),
                            Some(name.as_str()),
                            "{input:?}, complete {complete}"
                        );
                        assert_eq!(p.pos, name.len());
                    }
                    let mut limited =
                        Parser::new(ReaderOptions::default().with_max_name_len(name.len() - 1));
                    assert!(matches!(
                        limited.read_name(&input, true),
                        Err(ParseFailure::Error(error))
                            if error.category() == crate::ErrorCategory::ResourceLimit
                    ));
                    assert_eq!(limited.pos, 0);
                }
                for (boundary, _) in name.char_indices() {
                    let mut partial = parser();
                    assert!(matches!(
                        partial.read_name(&name[..boundary], false),
                        Err(ParseFailure::NeedMore)
                    ));
                    assert_eq!(partial.pos, 0);
                }
                let mut partial = parser();
                assert!(matches!(
                    partial.read_name(&name, false),
                    Err(ParseFailure::NeedMore)
                ));
                assert_eq!(partial.pos, 0);
            }
        }
    }

    #[test]
    fn gamma_parser_core_xml11_whitespace_widths_are_exact() {
        let mut p = parser();
        p.doc_is_11 = true;
        assert_eq!(p.ws_len_at("\u{85}x", 0), 2);
        assert_eq!(p.ws_len_at("\u{2028}x", 0), 3);
        assert_eq!(p.ws_len_at(" x", 0), 1);
        assert_eq!(p.ws_len_at("x", 0), 0);
        p.doc_is_11 = false;
        assert_eq!(p.ws_len_at("\u{85}\u{2028}", 0), 0);
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::assertions_on_result_states,
        clippy::too_many_lines,
        clippy::panic,
        clippy::unwrap_used,
        reason = "test code"
    )]

    use core::fmt;
    use core::iter;
    use core::str;

    #[test]
    fn campaign_version_probe_decides_complete_declarations_before_eof() {
        for (input, complete, expected) in [
            ("<?xml version='1.1'?>", false, Some(true)),
            ("<?xml version='1.0'?>", false, Some(false)),
            ("<?xml-stylesheet version='1.1'?>", false, Some(false)),
            ("<?xml-stylesheet version='1.1'?>", true, Some(false)),
            ("<?xml", false, None),
        ] {
            assert_eq!(super::Parser::detect_version_11(input, complete), expected);
        }
    }
    use super::Parser;
    use super::scanner::advance_past_ascii_whitespace;
    use crate::reader::test_error_kind as error_kind;
    use error_kind::ErrorKind;

    use crate::XmlText;
    use crate::reader::att_decl::AttDecl;
    use crate::reader::content_model::ContentModel;
    use crate::reader::content_particle::ParticleKind;
    use crate::reader::parse_failure::ParseFailure;
    use crate::reader::raw_attr::RawAttr;
    use crate::reader::step::Step;
    use crate::reader::validation_frame::ValidationFrame;
    use crate::stream::ReaderOptions;

    #[test]
    fn hardened_incremental_snapshots_do_not_clone_large_namespace_scopes() {
        use super::SNAPSHOT_COST;
        use alloc::string::String;
        use core::cell::Cell;
        use core::fmt::Write as _;

        use crate::model::EventKind;
        use crate::stream::{ByteReader, ReaderItem, ReaderItems};

        const LEVELS: usize = 256;
        const BINDINGS: usize = 256;
        const CHILDREN: usize = 100_000;

        fn drain<B: AsRef<[u8]>>(
            operation: &mut ReaderItems<'_, B>,
            elements: &mut usize,
            characters: &mut usize,
        ) {
            while let Some(item) = operation.next_item() {
                match item.expect("bounded namespace fixture parses") {
                    ReaderItem::Event(event) => match event.kind() {
                        EventKind::StartElement { .. } => *elements += 1,
                        EventKind::Text(text) => *characters += text.len(),
                        _ => {}
                    },
                    ReaderItem::Resource(_) => panic!("the fixture has no external resources"),
                }
            }
        }

        SNAPSHOT_COST.with(|cost| cost.set((0, 0, 0)));
        let mut recovery = ByteReader::with_options(&ReaderOptions::default().with_recover(true));
        let (mut elements, mut characters) = (0, 0);
        for chunk in [b"<r xmlns:p='urn:p'>&lt".as_slice(), b";</r>"] {
            drain(
                &mut recovery.push(chunk).expect("reader remains live"),
                &mut elements,
                &mut characters,
            );
        }
        drain(
            &mut recovery.finish().expect("recovery finishes"),
            &mut elements,
            &mut characters,
        );
        assert_eq!((elements, characters), (1, 1));
        assert!(
            SNAPSHOT_COST.with(|cost| cost.get().1) > 0,
            "recovery exercises the actual namespace-clone probe"
        );

        let mut prefix = String::new();
        for level in 0..LEVELS {
            prefix.push_str("<n");
            for binding in 0..BINDINGS {
                write!(prefix, " xmlns:p{level}_{binding}='urn:test'").unwrap();
            }
            prefix.push('>');
        }
        // The extra level holds the children below the 256 namespace-bearing ancestors.
        let options = ReaderOptions::hardened().with_max_depth(LEVELS + 1);
        let mut reader = ByteReader::with_options(&options);
        SNAPSHOT_COST.with(|cost| cost.set((0, 0, 0)));
        let (mut elements, mut characters) = (0, 0);
        for chunk in prefix.as_bytes().chunks(4096) {
            drain(
                &mut reader.push(chunk).expect("reader remains live"),
                &mut elements,
                &mut characters,
            );
        }
        for _ in 0..CHILDREN {
            for chunk in [b"&lt".as_slice(), b";<a/>"] {
                drain(
                    &mut reader.push(chunk).expect("reader remains live"),
                    &mut elements,
                    &mut characters,
                );
            }
        }
        drain(
            &mut reader
                .push("</n>".repeat(LEVELS).as_bytes())
                .expect("reader remains live"),
            &mut elements,
            &mut characters,
        );
        drain(
            &mut reader.finish().expect("document finishes"),
            &mut elements,
            &mut characters,
        );
        assert_eq!((elements, characters), (LEVELS + CHILDREN, CHILDREN));
        let (snapshots, cloned, peak) = SNAPSHOT_COST.with(Cell::get);
        assert!(
            snapshots >= CHILDREN,
            "incomplete references force rollback snapshots"
        );
        assert_eq!(peak, LEVELS * BINDINGS);
        assert_eq!(
            cloned, 0,
            "ordinary incremental snapshots never clone scope bindings"
        );
        std::println!(
            "snapshot_scope ancestors={LEVELS} bindings={peak} children={CHILDREN} snapshots={snapshots} cloned_bindings={cloned}"
        );
    }

    #[test]
    fn incomplete_prefix_work_is_cumulative_across_rollback() {
        for chunk in [1, 3, 5] {
            let mut parser = Parser::new(ReaderOptions::default().with_max_incremental_work(80));
            let mut input = String::from("<r>");
            assert!(matches!(parser.next_event(&input, false), Step::Event(_)));
            assert!(matches!(parser.next_event(&input, false), Step::Event(_)));
            input.push_str("<!--");
            for _ in 0..1024 {
                input.extend(iter::repeat_n('x', chunk));
                assert!(matches!(parser.next_event(&input, false), Step::NeedMore));
                assert!(parser.incremental_work_charged <= 3 * (input.len() - 3) + 8);
                assert_eq!(parser.pos, 3);
            }
            let charged = parser.incremental_work_charged;
            assert!(matches!(parser.next_event(&input, false), Step::NeedMore));
            assert_eq!(parser.incremental_work_charged, charged);
            input.push_str("--></r>");
            assert!(matches!(parser.next_event(&input, false), Step::Event(_)));
        }

        let mut parser = Parser::new(ReaderOptions::default().with_max_incremental_work(1));
        let input = "<r><!--unfinished";
        assert!(matches!(parser.next_event(input, false), Step::Event(_)));
        assert!(matches!(parser.next_event(input, false), Step::Event(_)));
        let Step::Error(error) = parser.next_event(input, false) else {
            panic!("a tiny allowance must reject an incomplete parsing pass");
        };
        assert_eq!(
            error.context(),
            Some("incremental parsing work limit exceeded")
        );
        assert!(matches!(parser.next_event(input, false), Step::Done));
    }

    #[test]
    fn semantic_retry_work_cannot_outgrow_input_credit() {
        let options = ReaderOptions::default()
            .with_coalesce_character_data(true)
            .with_max_incremental_work(80);
        let mut parser = Parser::new(options);
        let mut input = String::from("<!DOCTYPE r [<!ENTITY x 'x'>]><r>");
        assert!(matches!(parser.next_event(&input, false), Step::Event(_)));
        assert!(matches!(parser.next_event(&input, false), Step::Event(_)));
        assert!(matches!(parser.next_event(&input, false), Step::Event(_)));
        for _ in 0..80 {
            input.push_str("&x;");
            match parser.next_event(&input, false) {
                Step::NeedMore => {}
                Step::Error(error) => {
                    assert_eq!(
                        error.context(),
                        Some("incremental parsing work limit exceeded")
                    );
                    assert!(parser.incremental_work_charged <= 80 + 8 * input.len());
                    return;
                }
                _ => panic!("expected an incomplete coalesced run"),
            }
        }
        panic!("replaying coalesced segments escaped the work allowance");
    }

    #[test]
    fn lexical_retry_scans_inspect_only_linear_bytes() {
        use core::fmt::Write as _;

        let body = "x".repeat(1024);
        let mut attributes = String::new();
        for i in 0..32 {
            write!(attributes, " a{i}='{}'", "x".repeat(64)).expect("write fixture string");
        }
        let mut documents = vec![
            format!("<r>{body}</r>"),
            format!("<r><!--{body}--></r>"),
            format!("<r><![CDATA[{body}]]></r>"),
            format!("<r><?p {body}?></r>"),
            format!("<r a='{body}'/>"),
        ];
        documents.push(format!("<r{attributes}/>"));
        documents.push(format!("<r>{}</r>", "<![CDATA[x]]>".repeat(128)));
        for coalesce in [false, true] {
            for input in &documents {
                let mut parser =
                    Parser::new(ReaderOptions::default().with_coalesce_character_data(coalesce));
                for end in 1..=input.len() {
                    loop {
                        match parser.next_event(&input[..end], false) {
                            Step::Event(_) => {}
                            Step::NeedMore => break,
                            _ => panic!("a legal token did not wait for its boundary"),
                        }
                    }
                }
                assert!(parser.incremental_work_charged <= 6 * input.len() + 64);
                loop {
                    match parser.next_event(input, true) {
                        Step::Event(_) => {}
                        Step::Done => break,
                        _ => panic!("a complete legal document did not finish"),
                    }
                }
            }
        }
    }

    #[test]
    fn dtd_work_counts_parsing_and_expansion_across_rollback() {
        let prefix = "<!DOCTYPE r [<!ENTITY % p '<!ELEMENT x EMPTY>'>%p;";
        let fragment = "<!ELEMENT x EMPTY>";
        let charge = prefix.len() + fragment.len();
        let options = ReaderOptions::default().with_max_dtd_work(3 * charge);
        let mut parser = Parser::new(options);
        assert!(matches!(
            parser.next_event(prefix, false),
            Step::Event(XmlEvent::StartDocument { .. })
        ));
        for pass in 1..=3 {
            assert!(matches!(parser.next_event(prefix, false), Step::NeedMore));
            assert_eq!(parser.dtd_work_remaining.get(), (3 - pass) * charge);
            assert_eq!(parser.entity_budget.get(), options.entity_expansion_limit());
        }
        let Step::Error(error) = parser.next_event(prefix, false) else {
            panic!("refill must not restore the work allowance");
        };
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert_eq!(error.context(), Some("DTD work limit exceeded"));

        let whole = format!("{prefix}]><r/>");
        let mut parser = Parser::new(options);
        assert!(matches!(parser.next_event(&whole, true), Step::Event(_)));
        assert!(matches!(
            parser.next_event(&whole, true),
            Step::Event(XmlEvent::Doctype(_))
        ));
        assert_eq!(parser.dtd_work_remaining.get(), 3 * charge - charge - 2);
        assert_eq!(
            parser.entity_budget.get(),
            options.entity_expansion_limit() - fragment.len()
        );
    }

    #[test]
    fn name_capacity_errors_cover_element_namespace_attribute_and_dtd_paths() {
        let cases: &[(&str, &[&str])] = &[
            ("<root/>", &[]),
            ("<p:r/>", &["r"]),
            ("<r a='v'/>", &["r"]),
            ("<r a='v' b='w'/>", &["r", "a"]),
            ("<r a='&amp;'/>", &["r"]),
            ("<r xml:new='v'/>", &["r"]),
            ("<r xmlns:p='urn:p'/>", &["r"]),
            ("<r xmlns:p='urn:p'/>", &["r", "p"]),
            ("<r xmlns='urn:d'/>", &["r"]),
            ("<!DOCTYPE root><root/>", &[]),
            ("<!DOCTYPE r [<!ATTLIST p:r a CDATA #IMPLIED>]><r/>", &["r"]),
            (
                "<!DOCTYPE p:r [<!ATTLIST p:r a CDATA #IMPLIED>]><p:r/>",
                &["p:r"],
            ),
            ("<!DOCTYPE r [<!ATTLIST r a CDATA #IMPLIED>]><r/>", &["r"]),
            ("<!DOCTYPE r [<!ELEMENT child EMPTY>]><r/>", &["r"]),
            ("<!DOCTYPE r [<!ELEMENT r (#PCDATA|child)*>]><r/>", &["r"]),
            ("<!DOCTYPE r [<!ELEMENT r (child)>]><r/>", &["r"]),
            ("<!DOCTYPE r [<!ATTLIST r p:a CDATA 'v'>]><r/>", &["r", "a"]),
        ];
        for &(xml, known_names) in cases {
            for byte_limit in [false, true] {
                for (prepared, recover) in
                    [(false, false), (true, false), (false, true), (true, true)]
                {
                    let mut parser = Parser::new(ReaderOptions::default().with_recover(recover));
                    for name in known_names {
                        parser.interner.try_intern(name).unwrap();
                    }
                    let names = parser.interner.len();
                    let bytes = parser.interner.stored_bytes();
                    parser.interner.set_capacity_limits(
                        if byte_limit { usize::MAX } else { names },
                        if byte_limit { bytes } else { usize::MAX },
                    );
                    parser.prepare_reusing(xml).unwrap();
                    let error = loop {
                        if prepared {
                            match parser.next_event_prepared(xml) {
                                Ok(Some(_)) => {}
                                Err(error) => break error,
                                Ok(None) => panic!("capacity error was lost: {xml}"),
                            }
                        } else {
                            match parser.next_event(xml, false) {
                                Step::Event(_) => {}
                                Step::Error(error) => break error,
                                _ => panic!("capacity error was lost: {xml}"),
                            }
                        }
                    };
                    assert!(error.is_capacity_exceeded(), "{xml}: {error}");
                    assert_eq!(parser.interner.len(), names, "{xml}");
                    assert_eq!(parser.interner.stored_bytes(), bytes, "{xml}");
                    assert!(matches!(parser.next_event(xml, true), Step::Done));
                }
            }
        }
    }

    #[test]
    fn name_capacity_errors_cover_validating_id_and_reference_values() {
        for kind in ["ID", "IDREF", "IDREFS"] {
            let xml = format!(
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a {kind} #IMPLIED>]><r a='new'/>"
            );
            let mut parser =
                Parser::new(ReaderOptions::default().with_dtd(crate::stream::DtdPolicy::Validate));
            for name in ["r", "a"] {
                parser.interner.try_intern(name).unwrap();
            }
            parser
                .interner
                .set_capacity_limits(parser.interner.len(), usize::MAX);
            loop {
                match parser.next_event(&xml, true) {
                    Step::Event(_) => {}
                    Step::Error(error) => {
                        assert!(error.is_capacity_exceeded(), "{kind}: {error}");
                        break;
                    }
                    _ => panic!("expected capacity error for {kind}"),
                }
            }
            assert_eq!(parser.ids_declared.len(), 0);
            assert_eq!(parser.idrefs, []);
        }
    }

    #[test]
    fn full_name_storage_still_accepts_repeated_names() {
        let xml = "<r a='v'><r a='w'/><r a='x'/></r>";
        for prepared in [false, true] {
            let mut parser = Parser::new(ReaderOptions::default());
            for name in ["r", "a"] {
                parser.interner.try_intern(name).unwrap();
            }
            let count = parser.interner.len();
            let bytes = parser.interner.stored_bytes();
            parser.interner.set_capacity_limits(count, bytes);
            parser.prepare_reusing(xml).unwrap();
            let mut elements = 0;
            loop {
                let event = if prepared {
                    parser.next_event_prepared(xml).unwrap()
                } else {
                    match parser.next_event(xml, true) {
                        Step::Event(event) => Some(event),
                        Step::Done => None,
                        _ => panic!("existing names must remain usable"),
                    }
                };
                let Some(event) = event else { break };
                elements += usize::from(matches!(event, crate::XmlEvent::StartElement { .. }));
            }
            assert_eq!(elements, 3);
            assert_eq!(parser.interner.len(), count);
            assert_eq!(parser.interner.stored_bytes(), bytes);
        }
    }

    #[test]
    fn complete_result_reports_unexpected_eof_if_a_suspended_parse_leaks_through() {
        let mut parser = Parser::new(ReaderOptions::default());
        let error = parser
            .complete_result("", Err(ParseFailure::NeedMore))
            .unwrap_err();
        assert!(error.is_unexpected_eof());
    }

    /// Only input-backed attribute names seed the Unique Att Spec check; atom-backed defaults are
    /// excluded.
    #[test]
    fn borrowed_full_name_accepts_only_borrowed_names() {
        let borrowed = RawAttr::Input {
            prefix: None,
            full: "k",
            value: "v",
            needs_decode: false,
            namespace_declaration: false,
            fingerprint: 0,
        };
        assert_eq!(Parser::borrowed_full_name(&borrowed), Some("k"));

        let synthesized = RawAttr::Default {
            declaration: 0,
            prefix: None,
            local: Atom::EMPTY,
        };
        assert_eq!(Parser::borrowed_full_name(&synthesized), None);

        let parser = Parser::new(ReaderOptions::default());
        assert_eq!(parser.split_name("p:é"), Some((Some("p"), "é")));
    }

    #[test]
    fn indexed_tokenized_normalization_follows_the_binding_declaration() {
        // Over LINEAR_SCAN_LIMIT declarations, so the per-element index drives normalization.
        let mut xml = String::from(
            "<!DOCTYPE r [<!ATTLIST r t NMTOKENS #IMPLIED c CDATA #IMPLIED k CDATA #IMPLIED \
         e (x|y) #IMPLIED m NMTOKEN #IMPLIED>\
         <!ATTLIST r k NMTOKENS #IMPLIED>",
        );
        for index in 0..crate::reader::table_indexes::LINEAR_SCAN_LIMIT {
            fmt::Write::write_fmt(
                &mut xml,
                format_args!("<!ATTLIST f{index} a NMTOKENS #IMPLIED>"),
            )
            .unwrap();
        }
        xml.push_str("]><r t='  a   b ' c='  c  ' k='  k  ' e='x'/>");
        let mut parser = Parser::new(ReaderOptions::default());
        let mut values = Vec::new();
        loop {
            match parser.next_event(&xml, true) {
                Step::Event(XmlEvent::StartElement { attributes, .. }) => {
                    values.extend(attributes.iter().map(|attribute| {
                        (
                            String::from(parser.interner.resolve(attribute.expanded.local)),
                            String::from(attribute.value.as_str()),
                        )
                    }));
                }
                Step::Event(_) => {}
                Step::Done => break,
                Step::Error(error) => panic!("unexpected parser error: {error}"),
                Step::NeedMore | Step::NeedResource { .. } => {
                    panic!("complete internal XML suspended")
                }
            }
        }
        let values: Vec<(&str, &str)> = values
            .iter()
            .map(|(n, v)| (n.as_str(), v.as_str()))
            .collect();
        assert_eq!(
            values,
            [("t", "a b"), ("c", "  c  "), ("k", "  k  "), ("e", "x")]
        );
    }

    #[test]
    fn verbatim_defaults_borrow_the_input_and_transformed_defaults_stay_owned() {
        let xml = r#"<!DOCTYPE r [<!ATTLIST r plain CDATA "plain" ref CDATA "x&amp;y" tok NMTOKEN " t "><!ATTLIST s d CDATA "direct">]><r><s/></r>"#;
        let source = xml.as_ptr() as usize..xml.as_ptr() as usize + xml.len();
        let mut parser = Parser::new(ReaderOptions::default());
        let mut values = Vec::new();
        loop {
            match parser.next_event(xml, true) {
                Step::Event(XmlEvent::StartElement { attributes, .. }) => {
                    values.extend(attributes.iter().map(|attribute| {
                    (
                        String::from(parser.interner.resolve(attribute.expanded.local)),
                        String::from(attribute.value.as_str()),
                        matches!(attribute.value, XmlText::Borrowed(value) if source.contains(&(value.as_ptr() as usize))),
                    )
                }));
                }
                Step::Event(_) => {}
                Step::Done => break,
                Step::Error(error) => panic!("unexpected parser error: {error}"),
                Step::NeedMore | Step::NeedResource { .. } => {
                    panic!("complete internal XML suspended")
                }
            }
        }
        let values: Vec<(&str, &str, bool)> = values
            .iter()
            .map(|(n, v, b)| (n.as_str(), v.as_str(), *b))
            .collect();
        assert_eq!(
            values,
            [
                ("plain", "plain", true),
                ("ref", "x&y", false),
                ("tok", "t", false),
                ("d", "direct", true),
            ]
        );

        let mut decl = att("CDATA");
        decl.value = Some(Box::from("abc"));
        decl.value_offset = Some(2);
        for (input, borrowed) in [
            ("xxabc", true),
            ("xxabd", false),
            ("xx", false),
            ("xé", false),
        ] {
            let text = decl.default_text(input).expect("declared default");
            assert_eq!(text.as_str(), "abc", "{input}");
            assert_eq!(matches!(text, XmlText::Borrowed(_)), borrowed, "{input}");
        }
    }

    #[test]
    fn input_attribute_metadata_preserves_namespaces_defaults_and_decoding() {
        let xml = "<!DOCTYPE r [<!ATTLIST r xmlns:p NMTOKENS '  urn:p  '>]>\
               <r xmlns='urn:d' xmlns:q='urn:&#x71;' p:\u{e9}='a&amp;b' \
               xmlnsish='plain' q:xmlns='keep'/>";
        let mut parser = Parser::new(ReaderOptions::default());
        let mut roots = 0;
        loop {
            match parser.next_event(xml, true) {
                Step::Event(XmlEvent::StartElement {
                    expanded,
                    attributes,
                    namespaces,
                    ..
                }) => {
                    roots += 1;
                    let names = &parser.interner;
                    assert_eq!(
                        expanded.namespace.map(|atom| names.resolve(atom)),
                        Some("urn:d")
                    );
                    assert_eq!(namespaces.len(), 3);
                    let actual: Vec<_> = attributes
                        .iter()
                        .map(|attribute| {
                            (
                                attribute.expanded.namespace.map(|atom| names.resolve(atom)),
                                names.resolve(attribute.expanded.local),
                                attribute.value.as_str(),
                            )
                        })
                        .collect();
                    assert_eq!(
                        actual,
                        [
                            (Some("urn:p"), "\u{e9}", "a&b"),
                            (None, "xmlnsish", "plain"),
                            (Some("urn:q"), "xmlns", "keep"),
                        ]
                    );
                }
                Step::Event(_) => {}
                Step::Done => break,
                Step::Error(error) => panic!("unexpected parser error: {error}"),
                Step::NeedMore | Step::NeedResource { .. } => {
                    panic!("complete internal XML suspended")
                }
            }
        }
        assert_eq!(roots, 1);
    }

    #[test]
    fn failed_entity_expansion_restores_stack_suffixes_and_parent_validation_diff() {
        let mut p =
            Parser::new(ReaderOptions::default().with_dtd(crate::stream::DtdPolicy::Validate));
        let root = p.interner.intern("root");
        let child = p.interner.intern("child");
        let mut bindings = Vec::new();
        for i in 0..20 {
            let prefix = p.interner.intern(format!("p{i}"));
            let uri = p.interner.intern(format!("urn:{i}"));
            p.ns_push(Some(prefix), uri);
            bindings.push((prefix, uri));
        }
        p.open.push(crate::reader::open_elem::OpenElem {
            name: QName {
                prefix: None,
                local: root,
            },
            expanded: ExpandedName::new(None, root),
            ns_count: bindings.len(),
            xml_space: crate::reader::xml_space::XmlSpace::Preserve,
            end_key: crate::reader::end_tag_key::EndTagKey::NONE,
        });
        p.validation_stack.push(ValidationFrame {
            name: root,
            children: vec![root],
            declared: true,
            allows_text: true,
            is_empty: false,
            external_element_content: false,
            records_children: true,
        });
        p.element_models.push((child, ContentModel::Any, false));
        p.att_decls.push(AttDecl {
            element_full: Box::from("child"),
            element_qname: child,
            element: child,
            attribute_full: Box::from("id"),
            attribute_qname: p.interner.intern("id"),
            attribute: p.interner.intern("id"),
            value: None,
            value_offset: None,
            fixed: false,
            is_id: true,
            tokenized: true,
            att_type: AttDecl::type_name("ID"),
            required: false,
            external: false,
        });
        p.att_decls.push(AttDecl {
            element_full: Box::from("child"),
            element_qname: child,
            element: child,
            attribute_full: Box::from("ref"),
            attribute_qname: p.interner.intern("ref"),
            attribute: p.interner.intern("ref"),
            value: None,
            value_offset: None,
            fixed: false,
            is_id: false,
            tokenized: true,
            att_type: AttDecl::type_name("IDREF"),
            required: false,
            external: false,
        });
        let kept_id = p.interner.intern("kept");
        let kept_ref = p.interner.intern("kept-ref");
        p.ids_declared.push(kept_id);
        p.idrefs.push(kept_ref);
        p.depth = 1;
        p.xml_space = crate::reader::xml_space::XmlSpace::Preserve;
        p.pos = 37;

        let assert_restored = |p: &Parser| {
            assert_eq!(p.pos, 37);
            assert_eq!(p.depth, 1);
            assert_eq!(p.open.len(), 1);
            assert_eq!(p.open[0].name.local, root);
            assert_eq!(p.ns_stack.len(), bindings.len());
            for &(prefix, uri) in &bindings {
                assert_eq!(p.lookup_ns(Some(prefix)), Some(uri));
            }
            assert_eq!(p.validation_stack.len(), 1);
            assert_eq!(p.validation_stack[0].name, root);
            assert_eq!(p.validation_stack[0].children, [root]);
            assert_eq!(p.ids_declared, [kept_id]);
            assert_eq!(p.idrefs, [kept_ref]);
            assert_eq!(p.xml_space, crate::reader::xml_space::XmlSpace::Preserve);
        };

        p.entity_budget.set(1_000);
        assert!(
            p.collect_entity_events_vec("<child xmlns:q='urn:q'>", "e")
                .is_err()
        );
        assert_restored(&p);

        p.entity_budget.set(1_000);
        assert!(
            p.collect_entity_events_vec("<child id='entity-id' ref='entity-ref'></child><", "e",)
                .is_err()
        );
        assert_restored(&p);
    }

    #[test]
    fn namespace_index_restores_shadowed_binding_after_pop() {
        let mut parser = Parser::new(ReaderOptions::default());
        let outer = parser.interner.intern("urn:outer");
        let inner = parser.interner.intern("urn:inner");
        let p0 = parser.interner.intern("p0");

        parser.ns_push(Some(p0), outer);
        for index in 1..20 {
            let prefix = parser.interner.intern(format!("p{index}"));
            let uri = parser.interner.intern(format!("urn:{index}"));
            parser.ns_push(Some(prefix), uri);
        }
        parser.ns_push(Some(p0), inner);
        assert_eq!(parser.lookup_ns(Some(p0)), Some(inner));

        parser.ns_pop(1);
        assert_eq!(parser.lookup_ns(Some(p0)), Some(outer));
    }

    #[test]
    fn buffered_event_prediction_is_exact_for_ambiguous_markup_prefixes() {
        let start = Parser::new(ReaderOptions::default());
        for (input, expected) in [
            ("", false),
            ("<", false),
            ("<?", false),
            ("<?x", false),
            ("<?xml", false),
            ("<?xml version='1.0'?>", true),
            ("<r/>", true),
        ] {
            assert_eq!(
                start.next_event_is_buffered(input),
                expected,
                "start input {input:?}"
            );
        }

        let mut content = Parser::new(ReaderOptions::default());
        content.phase = crate::reader::phase::Phase::Content;
        content.depth = 1;
        for (input, expected) in [
            ("", false),
            ("<", false),
            ("<!", false),
            ("<!-", false),
            ("<![C", false),
            ("<!D", false),
            ("<!-- >", false),
            ("<!--x-->", true),
            ("<![CDATA[x]]>", true),
            ("<!DOCTYPE r>", false),
            ("<!BOGUS>", true),
        ] {
            assert_eq!(
                content.next_event_is_buffered(input),
                expected,
                "content input {input:?}"
            );
        }

        for (input, complete, expected) in [
            ("", false, None),
            ("<", false, None),
            ("<?x", false, None),
            ("<?xml", false, None),
            ("<?xml version='1.0'?>", true, Some(false)),
            ("<?xml version='1.1'?>", true, Some(true)),
        ] {
            assert_eq!(
                Parser::detect_version_11(input, complete),
                expected,
                "version input {input:?}"
            );
        }

        let xml11_space = "x\u{2028}".as_bytes();
        let xml11_wrong_middle = "x\u{2068}".as_bytes();
        let parser = Parser::new(ReaderOptions::default());
        assert_eq!(parser.ws_len_at(str::from_utf8(xml11_space).unwrap(), 1), 0);
        let mut parser = Parser::new(ReaderOptions::default());
        parser.doc_is_11 = true;
        assert_eq!(
            parser.ws_len_at(str::from_utf8(xml11_wrong_middle).unwrap(), 1),
            0
        );
    }

    #[test]
    fn private_parser_diagnostic_contexts_are_exact() {
        let mut parser = Parser::new(ReaderOptions::default().with_max_document_size(1));
        let Step::Error(error) = parser.next_event("<root/>", true) else {
            panic!("oversized direct parser input must fail");
        };
        assert_eq!(
            (ErrorKind::from(&error), error.context()),
            (
                ErrorKind::ResourceLimit,
                Some("document size limit exceeded")
            )
        );

        let mut parser = Parser::new(ReaderOptions::default());
        parser
            .unparsed_entities
            .push((Box::from("u"), Box::from("system")));
        assert_eq!(
            failure_detail(parser.validate_general_entity_reference("u", false)),
            (
                ErrorKind::InvalidEntityReference,
                Some(String::from("reference to unparsed entity"))
            )
        );

        let mut parser = Parser::new(ReaderOptions::default());
        parser.entities.push((Box::from("e"), Box::from("value")));
        parser.external_general_entities.push(Box::from("e"));
        parser.standalone = true;
        assert_eq!(
            failure_detail(parser.validate_general_entity_reference("e", false)),
            (
                ErrorKind::WellFormedness,
                Some(String::from(
                    "reference to externally-declared entity in a standalone document"
                ))
            )
        );

        let mut parser = Parser::new(ReaderOptions::default());
        parser
            .external_entities
            .push((Box::from("e"), None, Box::from("system")));
        assert_eq!(
            failure_detail(parser.validate_general_entity_reference("e", true)),
            (
                ErrorKind::WellFormedness,
                Some(String::from(
                    "reference to external entity in attribute value"
                ))
            )
        );
        parser.standalone = true;
        assert_eq!(
            failure_detail(parser.validate_general_entity_reference("e", false)),
            (
                ErrorKind::WellFormedness,
                Some(String::from(
                    "reference to external entity in standalone document"
                ))
            )
        );

        let parser = Parser::new(ReaderOptions::default());
        assert_eq!(
            failure_detail(parser.check_char_data("a]]>b")),
            (
                ErrorKind::WellFormedness,
                Some(String::from("']]>' in character data"))
            )
        );

        let mut parser =
            Parser::new(ReaderOptions::default().with_dtd(crate::stream::DtdPolicy::Validate));
        parser.validation_stack.push(ValidationFrame {
            name: Atom::EMPTY,
            children: Vec::new(),
            declared: true,
            allows_text: false,
            is_empty: true,
            external_element_content: false,
            records_children: true,
        });
        assert_eq!(
            failure_detail(parser.parse_comment("<!--comment-->", true)),
            (
                ErrorKind::WellFormedness,
                Some(String::from(
                    "an EMPTY element must not contain any content"
                ))
            )
        );

        let mut parser =
            Parser::new(ReaderOptions::default().with_dtd(crate::stream::DtdPolicy::Validate));
        parser.saw_root = true;
        parser.depth = 1;
        parser.validation_stack.push(ValidationFrame {
            name: Atom::EMPTY,
            children: Vec::new(),
            declared: true,
            allows_text: false,
            is_empty: false,
            external_element_content: false,
            records_children: true,
        });
        assert_eq!(
            failure_detail(parser.parse_cdata("<![CDATA[data]]>", true)),
            (
                ErrorKind::WellFormedness,
                Some(String::from("CDATA section not allowed in element content"))
            )
        );

        let mut parser =
            Parser::new(ReaderOptions::default().with_dtd(crate::stream::DtdPolicy::Validate));
        parser.saw_root = true;
        parser.depth = 1;
        parser.validation_stack.push(ValidationFrame {
            name: Atom::EMPTY,
            children: Vec::new(),
            declared: true,
            allows_text: false,
            is_empty: false,
            external_element_content: false,
            records_children: true,
        });
        assert_eq!(
            failure_detail(parser.parse_coalesced_text("<![CDATA[data]]>", true)),
            (
                ErrorKind::WellFormedness,
                Some(String::from("CDATA section not allowed in element content"))
            )
        );

        let mut parser = Parser::new(ReaderOptions::default());
        assert_eq!(
            failure_detail(parser.parse_cdata("<![CDATA[data]]>", true)),
            (
                ErrorKind::WellFormedness,
                Some(String::from("CDATA outside root"))
            )
        );

        let mut parser = Parser::new(ReaderOptions::default());
        parser.entity_budget.set(1_000);
        assert_eq!(
            failure_detail(parser.parse_dtd_decls("%missing", 0)),
            (
                ErrorKind::MalformedDoctype,
                Some(String::from("PE reference missing ';'"))
            )
        );
        parser.pos = 0;
        assert_eq!(
            failure_detail(parser.parse_dtd_decls("<!BOGUS>", 0)),
            (
                ErrorKind::MalformedDoctype,
                Some(String::from("unknown declaration in parameter entity"))
            )
        );
        parser.pos = 0;
        assert_eq!(
            failure_detail(parser.parse_dtd_decls("x", 0)),
            (
                ErrorKind::MalformedDoctype,
                Some(String::from("unexpected character in parameter entity"))
            )
        );

        let mut parser = Parser::new(ReaderOptions::default());
        parser.entity_budget.set(1_000);
        must(parser.parse_dtd_decls(
            "<!--comment--><?pi?><!NOTATION n SYSTEM 'n'><!ELEMENT r EMPTY>",
            0,
        ));
        assert_eq!(parser.element_models.len(), 1);
        assert_eq!(parser.notations.len(), 1);

        let mut parser = Parser::new(ReaderOptions::default());
        parser.in_external_subset = true;
        assert_eq!(
            failure_detail(parser.parse_entity_decl("<!ENTITY e '%missing'>", true)),
            (
                ErrorKind::MalformedDoctype,
                Some(String::from("unterminated PE reference in entity value"))
            )
        );
        parser.pos = 0;
        assert_eq!(
            failure_detail(parser.parse_entity_decl("<!ENTITY e '%1bad;'>", true)),
            (
                ErrorKind::MalformedDoctype,
                Some(String::from("invalid PE reference in entity value"))
            )
        );

        let mut parser = Parser::new(ReaderOptions::default());
        assert_eq!(
            failure_detail(
                parser.parse_attlist_decl("<!ATTLIST r a CDATA #IMPLIEDb CDATA #IMPLIED>", true,)
            ),
            (
                ErrorKind::MalformedDoctype,
                Some(String::from(
                    "whitespace required before attribute definition"
                ))
            )
        );
        let mut parser = Parser::new(ReaderOptions::default());
        must(parser.parse_attlist_decl("<!ATTLIST r fixed CDATA #FIXED 'value'>", true));
        assert!(parser.att_decls[0].fixed);
        let mut parser = Parser::new(ReaderOptions::default());
        assert!(matches!(
            parser.parse_attlist_decl("<!ATTLIST r fixed CDATA #FI", false),
            Err(ParseFailure::NeedMore)
        ));
        let mut parser = Parser::new(ReaderOptions::default());
        assert!(matches!(
            parser.parse_attlist_decl("<!ATTLIST r implied CDATA #IM", false),
            Err(ParseFailure::NeedMore)
        ));

        for prefix in ["SYS", "PUB"] {
            let mut parser = Parser::new(ReaderOptions::default());
            assert!(
                matches!(
                    parser.parse_external_id(prefix, false, false),
                    Err(ParseFailure::NeedMore)
                ),
                "{prefix:?}"
            );
        }

        let mut parser = Parser::new(ReaderOptions::default());
        assert_eq!(
            failure_detail(parser.parse_notation_decl("<!NOTATION n PUBLIC '['>", true)),
            (
                ErrorKind::MalformedDoctype,
                Some(String::from("illegal character in public identifier"))
            )
        );

        let mut parser = Parser::new(ReaderOptions::default());
        assert_eq!(
            failure_detail(parser.parse_mixed("(bad)", true)),
            (
                ErrorKind::MalformedDoctype,
                Some(String::from("invalid mixed content model"))
            )
        );
        parser.pos = 0;
        assert_eq!(
            failure_detail(parser.parse_mixed("(#PCDATA bad)", true)),
            (
                ErrorKind::MalformedDoctype,
                Some(String::from("invalid mixed content model"))
            )
        );

        let mut parser = Parser::new(ReaderOptions::default().with_max_depth(0));
        assert_eq!(
            failure_detail(parser.parse_cp("(a)", true, 1)),
            (
                ErrorKind::MalformedDoctype,
                Some(String::from("content model nested too deeply"))
            )
        );

        let mut parser = Parser::new(ReaderOptions::default().with_max_name_len(2));
        parser.entity_budget.set(1_000);
        assert_eq!(
            failure_detail(parser.parse_external_pe_decl("", "<!ENTITY % long 'value'>", 0)),
            (
                ErrorKind::ResourceLimit,
                Some(String::from("name length limit exceeded"))
            )
        );

        let mut parser = Parser::new(ReaderOptions::default());
        parser
            .external_param_entities
            .push((Box::from("pe"), None, Box::from("system")));
        parser.provide_resource("system", Some("\0"));
        assert_eq!(
            failure_detail(parser.parse_pe_reference("%pe;", true)),
            (
                ErrorKind::WellFormedness,
                Some(String::from(
                    "illegal character in external parameter entity"
                ))
            )
        );

        let mut parser = Parser::new(ReaderOptions::default());
        parser.provide_resource("system", Some("\0"));
        parser.entity_budget.set(1_000);
        assert_eq!(
            failure_detail(parser.flatten_external_text("<!ENTITY % pe SYSTEM 'system'>%pe;")),
            (
                ErrorKind::WellFormedness,
                Some(String::from(
                    "illegal character in external parameter entity"
                ))
            )
        );

        let mut parser = Parser::new(ReaderOptions::default());
        assert_eq!(
            failure_detail(parser.require_ws("x", true)),
            (
                ErrorKind::MalformedDoctype,
                Some(String::from("whitespace required"))
            )
        );
        assert_eq!(
            failure_detail(parser.validate_attribute_value(&att("NMTOKENS"), "good bad?")),
            (
                ErrorKind::WellFormedness,
                Some(String::from(
                    "NMTOKENS attribute value is not a valid name token"
                ))
            )
        );

        let mut parser = Parser::new(ReaderOptions::default());
        parser.entity_budget.set(1_000);
        assert_eq!(
            failure_detail(parser.collect_entity_events_vec("\0", "entity")),
            (
                ErrorKind::WellFormedness,
                Some(String::from("illegal character in entity"))
            )
        );
        assert_eq!(
            failure_detail(parser.collect_entity_events_vec("<!ELEMENT child EMPTY>", "entity",)),
            (
                ErrorKind::WellFormedness,
                Some(String::from("markup declaration in entity content"))
            )
        );
        let events = must(parser.collect_entity_events_vec("<![CDATA[data]]>", "entity"));
        assert!(matches!(
            events.as_slice(),
            [crate::reader::entity_event::EntityEvent { event: XmlEvent::CData(value), .. }] if value.as_str() == "data"
        ));

        let mut parser = Parser::new(ReaderOptions::default());
        parser.entities.push((Box::from("e"), Box::from("<")));
        assert_eq!(
            failure_detail(parser.decode_value_owned("&e;")),
            (
                ErrorKind::WellFormedness,
                Some(String::from(
                    "'<' in attribute value from entity replacement"
                ))
            )
        );
        let mut parser = Parser::new(ReaderOptions::default());
        let mut expanded = String::new();
        parser.entity_budget.set(1_000);
        let mut stack = Vec::new();
        assert_eq!(
            failure_detail(parser.expand_entity("lt", &mut expanded, 1, &mut stack,)),
            (
                ErrorKind::WellFormedness,
                Some(String::from(
                    "markup delimiter in attribute value from entity replacement"
                ))
            )
        );

        let mut parser = Parser::new(ReaderOptions::default());
        parser.entities.push((Box::from("ext"), Box::from("value")));
        parser.external_general_entities.push(Box::from("ext"));
        parser.standalone = true;
        let mut expanded = String::new();
        parser.entity_budget.set(1_000);
        let mut stack = Vec::new();
        assert_eq!(
            failure_detail(parser.expand_entity("ext", &mut expanded, 1, &mut stack,)),
            (
                ErrorKind::WellFormedness,
                Some(String::from(
                    "reference to externally-declared entity in a standalone document"
                ))
            )
        );

        let mut parser = Parser::new(ReaderOptions::default().with_recover(true));
        let root = parser.interner.intern("root");
        parser.open.push(crate::reader::open_elem::OpenElem {
            name: QName::local(root),
            expanded: ExpandedName::no_namespace(root),
            ns_count: 0,
            xml_space: crate::reader::xml_space::XmlSpace::Default,
            end_key: crate::reader::end_tag_key::EndTagKey::NONE,
        });
        parser.depth = 1;
        let end_tag = "</root ignored>";
        let event = must(parser.parse_end_tag(end_tag, true))
            .expect("recovered end tag must produce an event");
        assert!(matches!(event, XmlEvent::EndElement { .. }));
        assert_eq!(parser.pos, end_tag.len());
    }

    fn assert_xml11_whitespace_lengths(parser: &Parser) {
        assert_eq!(parser.ws_len_at("x\u{85}", 1), 2);
        assert_eq!(parser.ws_len_at("x\u{2028}", 1), 3);
        assert_eq!(parser.ws_len_at("x\u{84}", 1), 0);
    }

    use crate::Atom;
    use crate::Error;
    use crate::{Attribute, XmlEvent};
    use crate::{ExpandedName, QName};
    use alloc::boxed::Box;
    use alloc::format;
    use alloc::string::String;
    use alloc::vec;
    use alloc::vec::Vec;
    #[cfg(feature = "std")]
    use core::panic::AssertUnwindSafe;
    use core::result;
    use smallvec::SmallVec;
    #[cfg(feature = "std")]
    use std::panic::catch_unwind;

    #[test]
    fn declared_id_index_tracks_rollbacks() {
        let mut parser = Parser::new(ReaderOptions::default());
        let ids: Vec<_> = (0..20)
            .map(|i| parser.interner.intern(format!("id{i}")))
            .collect();
        for &id in &ids {
            assert!(parser.insert_declared_id(id));
        }
        assert!(parser.ids_index_built);
        assert!(!parser.insert_declared_id(ids[17]));

        parser.truncate_declared_ids(18);
        assert!(parser.ids_index_built);
        assert!(!parser.insert_declared_id(ids[17]));
        assert!(parser.insert_declared_id(ids[19]));

        parser.truncate_declared_ids(4);
        assert!(!parser.ids_index_built);
        assert!(parser.insert_declared_id(ids[17]));
    }

    #[test]
    fn document_end_checks_idrefs_against_the_promoted_id_index() {
        let mut parser = Parser::new(ReaderOptions::default());
        let ids: Vec<_> = (0..20)
            .map(|i| parser.interner.intern(format!("id{i}")))
            .collect();
        for &id in &ids {
            assert!(parser.insert_declared_id(id));
        }
        assert!(parser.ids_index_built);
        parser.idrefs.push(ids[19]);
        assert!(parser.validate_document_end().is_ok());

        let missing = parser.interner.intern("missing");
        parser.idrefs.push(missing);
        let error = parser
            .validate_document_end()
            .err()
            .and_then(|failure| match failure {
                ParseFailure::Error(error) => Some(error),
                ParseFailure::NeedMore | ParseFailure::NeedResource { .. } => None,
            })
            .expect("an undeclared IDREF must fail validation");
        assert!(error.is_well_formedness());
        assert_eq!(
            error.context(),
            Some("IDREF does not match any declared ID")
        );
    }

    /// A `\r\n` split across two base advances is still one line terminator.
    ///
    /// No document can reach this through the reader's own API: an event boundary can only fall
    /// where a construct begins or ends, and nothing may begin or end between the two bytes of a
    /// `\r\n`. The parser carries `prev_base` anyway, because `advance_base` and `compact` are
    /// written against the weaker invariant that the base may be carried across *any* byte span,
    /// and a future reader that split long text runs into several events would reach it. Driven
    /// directly here, since it cannot be driven from outside.
    #[test]
    fn a_line_terminator_split_across_two_base_advances_counts_once() {
        let input = "a\r\nb";
        let mut p = Parser::new(ReaderOptions::default());
        p.pos = 2;
        p.advance_base(input);
        assert_eq!((p.line_base, p.column_base, p.prev_base), (2, 1, b'\r'));
        p.pos = 4;
        p.advance_base(input);
        // The `\n` completes the terminator the `\r` already counted, so line two, not three.
        assert_eq!((p.line_base, p.column_base), (2, 2));
        let e = p.resolve(input, p.err(Error::well_formedness));
        assert_eq!((e.position().line, e.position().column), (2, 2));
    }

    /// The `(line, column)` the parser would report for an error at its current cursor.
    fn position_of(p: &Parser, input: &str) -> (u32, u32) {
        let e = p.resolve(input, p.err(Error::well_formedness));
        (e.position().line, e.position().column)
    }

    #[track_caller]
    fn must<T>(result: result::Result<T, ParseFailure>) -> T {
        match result {
            Ok(value) => value,
            Err(ParseFailure::Error(error)) => panic!("{error:?}"),
            Err(ParseFailure::NeedMore) => panic!("the parser needs more input"),
            Err(ParseFailure::NeedResource { system_id, .. }) => {
                panic!("the parser needs the resource {system_id}")
            }
        }
    }

    #[test]
    fn buffered_event_prediction_distinguishes_pending_ends_and_resource_references() {
        let mut p = Parser::new(ReaderOptions::default().with_entity_references_as_events(true));
        p.phase = crate::reader::phase::Phase::Content;
        p.depth = 1;
        p.pending_end = Some((
            QName::local(Atom::XML),
            ExpandedName::no_namespace(Atom::XML),
        ));
        assert!(p.next_event_is_buffered(""));
        p.pending_end = None;

        for resources in [false, true] {
            p.request_resources = resources;
            for (input, expected) in [
                ("&entity;<next/>", !resources),
                ("&entity<next/>;", false),
                ("&entity", false),
                ("a&entity;<next/>", !resources),
                ("text<&next", true),
                ("</r>", true),
                ("</r", false),
            ] {
                assert_eq!(
                    p.next_event_is_buffered(input),
                    expected,
                    "{input:?}, resources={resources}"
                );
            }
        }
    }

    #[test]
    fn buffered_start_tag_preflight_records_only_attributes_at_the_absolute_offset() {
        for (input, resources, buffered, preflighted) in [
            ("__<r/>", true, true, None),
            ("__<r a='b'/>", true, true, Some(12)),
            ("__<r a='&x;'/>", false, true, Some(12)),
            ("__<r a='&x;'/>", true, false, Some(12)),
            ("__<r a='b'", false, false, None),
        ] {
            let mut p = Parser::new(ReaderOptions::default());
            p.phase = crate::reader::phase::Phase::Content;
            p.pos = 2;
            p.base_offset = 10;
            p.request_resources = resources;
            assert_eq!(p.next_event_is_buffered(input), buffered, "{input:?}");
            assert_eq!(p.preflighted_tag.get(), preflighted, "{input:?}");
        }
    }
    fn failure_detail<T>(result: result::Result<T, ParseFailure>) -> (ErrorKind, Option<String>) {
        match result {
            Err(ParseFailure::Error(error)) => (
                ErrorKind::from(error.as_ref()),
                error.context().map(alloc::borrow::ToOwned::to_owned),
            ),
            Err(ParseFailure::NeedMore) => panic!("expected a concrete parse error, got NeedMore"),
            Err(ParseFailure::NeedResource { .. }) => {
                panic!("expected a concrete parse error, got a resource request")
            }
            Ok(_) => panic!("expected a parse error, got success"),
        }
    }

    #[test]
    fn detect_version_waits_for_split_xml_declaration() {
        // A short prefix of `<?xml` under async (incomplete) input must defer, not assume 1.0.
        assert_eq!(Parser::detect_version_11("<", false), None);
        assert_eq!(Parser::detect_version_11("<?x", false), None);
        assert_eq!(Parser::detect_version_11("", false), None);
        // A non-declaration prefix resolves to 1.0.
        assert_eq!(Parser::detect_version_11("<a", false), Some(false));
        // A complete declaration resolves the version.
        assert_eq!(
            Parser::detect_version_11("<?xml version=\"1.1\"?>", true),
            Some(true)
        );
        assert_eq!(
            Parser::detect_version_11("<?xml version=\"1.0\"?>", true),
            Some(false)
        );
        // A complete short input is not a declaration.
        assert_eq!(Parser::detect_version_11("<", true), Some(false));
    }

    #[test]
    fn character_scan_does_not_redetect_version_after_progress() {
        let mut p = Parser::new(ReaderOptions::default());
        p.doc_is_11 = true;
        p.version_decided = true;
        p.chars_checked_to = 1;

        assert!(p.check_chars("ab", true).is_ok());
        assert!(p.doc_is_11);
        assert_eq!(p.chars_checked_to, 2);
    }

    #[test]
    fn incomplete_and_private_parser_edges() {
        let mut p = Parser::new(ReaderOptions::default());
        assert!(matches!(p.next_event("<?xml", false), Step::NeedMore));

        let mut p = Parser::new(ReaderOptions::default());
        assert!(matches!(p.next_event("<", false), Step::NeedMore));

        let mut p = Parser::new(ReaderOptions::default());
        assert!(matches!(p.next_event("<!x>", false), Step::Event(_)));
        assert!(matches!(p.next_event("<!x>", false), Step::Error(e) if e.is_malformed_tag()));

        let mut p = Parser::new(ReaderOptions::default());
        p.pos = 0;
        assert!(p.parse_cdata("<![CDATA[x]]>", true).is_err());

        let mut opts = ReaderOptions::default();
        opts = opts.with_recover(true);
        let mut p = Parser::new(opts);
        p.pos = 0;
        assert!(p.read_attr_value("abc", false).is_err());

        let mut p = Parser::new(ReaderOptions::default());
        let mut attrs: [Attribute<'_>; 0] = [];
        let _ = p.normalize_tokenized_attributes(&mut attrs, "r");

        // normalize_tokenized_attributes: a `standalone="yes"` document must reject a tokenized
        // attribute, declared externally, whose value changes under whitespace collapsing.
        // Kills the guard's two `&&`->`||` mutants (3447:36, 3447:53) and its `==`->`!=`
        // (3447:73): each alone would make the guard evaluate differently for this combination
        // of `standalone = true`, `external = true`, and `dtd == Validate`.
        let mut p =
            Parser::new(ReaderOptions::default().with_dtd(crate::stream::DtdPolicy::Validate));
        p.standalone = true;
        let attr_atom = p.interner.intern("a");
        p.att_decls.push(AttDecl {
            element_full: Box::from("r"),
            element_qname: Atom::EMPTY,
            element: Atom::EMPTY,
            attribute_full: Box::from("a"),
            attribute_qname: attr_atom,
            attribute: attr_atom,
            value: None,
            value_offset: None,
            fixed: false,
            is_id: false,
            tokenized: true,
            att_type: AttDecl::type_name("NMTOKENS"),
            required: false,
            external: true,
        });
        let mut attrs = [Attribute {
            name: QName::local(attr_atom),
            expanded: ExpandedName::no_namespace(attr_atom),
            value: XmlText::Borrowed("a  b"),
        }];
        assert!(p.normalize_tokenized_attributes(&mut attrs, "r").is_err());

        let mut p = Parser::new(ReaderOptions::default());
        p.doc_is_11 = true;
        assert_eq!(p.ws_len_at("\u{2028}", 0), 3);
        assert_eq!(p.ws_len_at("\u{85}", 0), 2);
        assert_xml11_whitespace_lengths(&p);
        let mixed = "x \t\u{85} \u{2028}\n\u{e9}";
        p.pos = 1;
        p.skip_ws(mixed);
        assert_eq!(p.pos, mixed.len() - "\u{e9}".len());
        p.pos = 0;
        p.skip_ws("\u{a0} ");
        assert_eq!(p.pos, 0);
        let _ = p.next_event("text", false);
        assert!(matches!(p.next_event("text", false), Step::NeedMore));

        let mut p = Parser::new(ReaderOptions::default());
        p.entity_budget.set(100);
        assert!(p.parse_dtd_fragment("", "", usize::MAX).is_err());
        assert!(p.flatten_external_text("<!ENTITY e \"x\"").is_ok());
        assert!(p.flatten_external_text("<!ENTITY %   pe \"x\">").is_ok());

        let mut p =
            Parser::new(ReaderOptions::default().with_dtd(crate::stream::DtdPolicy::Validate));
        p.unparsed_entities.push((Box::from("u"), Box::from("")));
        assert!(p.validate_general_entity_reference("u", false).is_err());
        p.unparsed_entities.clear();
        p.entities.push((Box::from("e"), Box::from("v")));
        p.external_general_entities.push(Box::from("e"));
        p.standalone = true;
        assert!(p.validate_general_entity_reference("e", false).is_err());
        p.entities.clear();
        p.external_entities
            .push((Box::from("ext"), None, Box::from("sys")));
        assert!(p.validate_general_entity_reference("ext", true).is_err());
        assert!(
            p.validate_general_entity_reference("missing", false)
                .is_err()
        );

        assert!(p.validate_references_in_attr_raw("&#0;").is_err());
        assert!(p.validate_references_in_attr_raw("&#x110000;").is_err());
        assert!(p.validate_references_in_attr_raw("&1bad;").is_err());
        p.pos = 0;
        assert!(matches!(p.is_general_ref_start("&bad<;", true), Ok(false)));

        let mut opts = ReaderOptions::default();
        opts = opts.with_recover(true);
        let mut p = Parser::new(opts);
        assert!(matches!(p.parse_end_tag("</r junk>", true), Ok(None)));

        let mut p = Parser::new(ReaderOptions::default());
        p.has_external_subset = true;
        let mut out = String::new();
        p.entity_budget.set(10);
        assert!(
            p.expand_entity("missing", &mut out, 0, &mut Vec::new())
                .is_ok()
        );
        p.external_entities
            .push((Box::from("ext"), None, Box::from("sys")));
        assert!(
            p.expand_entity("ext", &mut out, 0, &mut Vec::new())
                .is_err()
        );
        p.external_entities.clear();
        p.entities.push((Box::from("e"), Box::from("&lt;")));
        p.entity_budget.set(10);
        let _ = p.expand_entity("e", &mut out, 0, &mut Vec::new());
        assert!(p.expand_entity("lt", &mut out, 1, &mut Vec::new()).is_err());
        // Kills the `depth > 0 && matches!(c, '<' | '&')` guard's `>`->`>=` mutant (4243:22): at
        // depth 0 (a character reference directly in the attribute literal, not nested inside
        // another entity's replacement text), `&#38;` must decode to a literal `&` rather than
        // being rejected as a markup delimiter.
        out.clear();
        p.entity_budget.set(10);
        assert!(p.expand_entity("#38", &mut out, 0, &mut Vec::new()).is_ok());
        assert_eq!(out, "&");

        let mut p =
            Parser::new(ReaderOptions::default().with_dtd(crate::stream::DtdPolicy::Validate));
        p.depth = 1;
        p.validation_stack.push(ValidationFrame {
            name: Atom::EMPTY,
            children: Vec::new(),
            declared: true,
            allows_text: false,
            is_empty: false,
            external_element_content: false,
            records_children: true,
        });
        assert!(p.parse_coalesced_text("<![CDATA[x]]>", true).is_err());
        assert!(p.validate_element_end().is_ok());
        p.depth = 1;
        p.pos = 0;
        assert!(p.parse_coalesced_text("abc", false).is_err());
        p.pos = 0;
        assert!(p.parse_coalesced_text("&;", true).is_err());

        let mut p = Parser::new(ReaderOptions::default());
        let mut events = Vec::new();
        p.entity_budget.set(100);
        p.external_entities
            .push((Box::from("ext"), None, Box::from("sys")));
        p.provide_resource("sys", Some("<x/>"));
        assert!(p.expand_general_entity("ext", &mut events).is_ok());
        assert!(
            events
                .iter()
                .any(|ev| matches!(ev.event, XmlEvent::StartElement { .. }))
        );
        p.provide_resource("sys", Some("\u{0}"));
        assert!(p.expand_general_entity("ext", &mut Vec::new()).is_err());
        assert!(p.collect_entity_events_vec("<", "e").is_err());
        assert!(p.collect_entity_events_vec("\u{0}", "e").is_err());
        assert!(p.collect_entity_events_vec("&bad;", "e").is_err());

        let mut p = Parser::new(ReaderOptions::default());
        p.external_param_entities
            .push((Box::from("pe"), None, Box::from("sys")));
        p.provide_resource("sys", Some("body"));
        assert_eq!(
            p.expand_entity_value_pes("%pe;").unwrap_or_default(),
            "body"
        );
    }

    #[test]
    fn remaining_private_parser_branches_are_reachable() {
        let mut p = Parser::new(ReaderOptions::default());
        assert!(matches!(p.next_event("<", true), Step::Event(_)));
        assert!(matches!(p.next_event("<", true), Step::Error(e) if e.is_unexpected_eof()));
        let mut p = Parser::new(ReaderOptions::default());
        assert!(matches!(p.next_event("<?xml", true), Step::Error(_)));
        let mut p = Parser::new(ReaderOptions::default());
        let malformed_entity = "<!DOCTYPE r [<!ENTITY e '&u'>]><r>&e;</r>";
        while matches!(p.next_event(malformed_entity, true), Step::Event(_)) {}
        let mut p = Parser::new(ReaderOptions::default());
        assert!(matches!(p.next_event("text<r/>", true), Step::Event(_)));
        assert!(matches!(p.next_event("text<r/>", true), Step::Error(e) if e.is_well_formedness()));

        let mut p = Parser::new(ReaderOptions::default());
        while !matches!(p.next_event("<r/>", true), Step::Done) {}
        assert!(matches!(p.next_event("<r/>", false), Step::Done));

        let mut p = Parser::new(ReaderOptions::default());
        p.entity_budget.set(100);
        assert!(p.flatten_external_text("%missing;").is_ok());
        p.param_entities
            .push((Box::from("pe"), Box::from("<!ELEMENT r EMPTY>")));
        let expanded = p
            .flatten_external_text("%pe;")
            .unwrap_or_else(|_| panic!("parameter entity expansion should succeed"));
        assert!(expanded.contains("ELEMENT"));

        // An external parameter entity is recorded where it is declared and fetched only when
        // a reference includes it.
        for decl in [
            "<!ENTITY % ext SYSTEM 'sys'>",
            "<!ENTITY % ext SYSTEM 'sys'   >",
        ] {
            let mut p = Parser::new(ReaderOptions::default());
            p.provide_resource("sys", Some("<!ELEMENT r EMPTY>"));
            p.entity_budget.set(100);
            let end = p
                .parse_external_pe_decl("", decl, 0)
                .unwrap_or_else(|_| panic!("external parameter entity declaration should parse"));
            assert_eq!(end, decl.len());
            assert_eq!(p.param_entities.len(), 0);
            assert!(
                p.external_param_entities
                    .iter()
                    .any(|(name, _, system)| name.as_ref() == "ext" && system.as_ref() == "sys")
            );
            assert_eq!(p.entity_budget.get(), 100);
        }

        let mut p = Parser::new(ReaderOptions::default());
        p.external_param_entities
            .push((Box::from("pe"), None, Box::from("sys")));
        p.provide_resource("sys", Some("<!ELEMENT r EMPTY>"));
        p.pos = 0;
        assert!(p.parse_pe_reference("%pe;", true).is_ok());

        let mut p = Parser::new(ReaderOptions::default());
        p.external_param_entities
            .push((Box::from("pe"), None, Box::from("sys")));
        p.provide_resource("sys", Some("\u{0}"));
        p.pos = 0;
        assert!(p.parse_pe_reference("%pe;", true).is_err());

        let mut p = Parser::new(ReaderOptions::default());
        p.provide_resource("sys", Some("<!ELEMENT r EMPTY>"));
        assert!(
            p.flatten_external_text("<!ENTITY % pe SYSTEM 'sys'> %pe;")
                .is_ok()
        );

        let mut p = Parser::new(ReaderOptions::default());
        p.pos = 0;
        assert!(
            p.parse_attlist_decl("<!ATTLIST e a CDATA #", false)
                .is_err()
        );
        p.pos = 0;
        assert!(
            p.parse_attlist_decl("<!ATTLIST e a CDATA #FI", false)
                .is_err()
        );
        p.pos = 0;
        assert!(p.read_nmtoken("abc", false).is_err());

        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.validate_element_end().is_ok());

        let mut p = Parser::new(ReaderOptions::default());
        p.att_decls.push(AttDecl {
            element_full: Box::from("r"),
            element_qname: Atom::EMPTY,
            element: Atom::EMPTY,
            attribute_full: Box::from("p:"),
            attribute_qname: Atom::EMPTY,
            attribute: Atom::EMPTY,
            value: Some(Box::from("v")),
            value_offset: None,
            fixed: false,
            is_id: false,
            tokenized: false,
            att_type: AttDecl::type_name("CDATA"),
            required: false,
            external: false,
        });
        let mut attrs = SmallVec::<[_; 16]>::new();
        let _ = p.apply_default_raw_attrs(&mut attrs, "r");
        assert!(attrs.is_empty());

        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.validate_references_in_attr_raw("&#x0;").is_err());
        assert!(p.validate_references_in_attr_raw("&#x110000;").is_err());
        assert!(p.include_entity_char_refs("bad &#x110000;", false).is_err());
        let mut out = String::new();
        p.entity_budget.set(100);
        assert!(
            p.expand_entity("#x110000", &mut out, 0, &mut Vec::new())
                .is_err()
        );
        let mut limited = Parser::new(ReaderOptions::default().with_max_entity_depth(0));
        let mut out = String::new();
        p.entity_budget.set(100);
        assert!(
            limited
                .expand_entity("amp", &mut out, 1, &mut Vec::new())
                .is_err()
        );
        p.entities.push((Box::from("e"), Box::from("v")));
        assert!(p.validate_general_entity_reference("e", false).is_ok());
        p.external_entities
            .push((Box::from("ext"), None, Box::from("sys")));
        assert!(p.validate_general_entity_reference("ext", false).is_ok());
        p.standalone = true;
        assert!(p.validate_general_entity_reference("ext", false).is_err());
        let mut p = Parser::new(ReaderOptions::default());
        p.has_external_subset = true;
        assert!(
            p.validate_general_entity_reference("missing", false)
                .is_ok()
        );

        let mut p =
            Parser::new(ReaderOptions::default().with_dtd(crate::stream::DtdPolicy::Validate));
        p.entities
            .push((Box::from("e"), Box::from("<![CDATA[x]]>")));
        p.validation_stack.push(ValidationFrame {
            name: Atom::EMPTY,
            children: Vec::new(),
            declared: true,
            allows_text: false,
            is_empty: false,
            external_element_content: false,
            records_children: true,
        });
        p.pos = 0;
        assert!(p.parse_coalesced_text("&e;", true).is_err());
        p.validation_stack.clear();
        p.pos = 0;
        assert!(p.parse_coalesced_text("&bad<", true).is_err());

        let mut p = Parser::new(ReaderOptions::default().with_recover(true));
        p.entity_budget.set(100);
        assert!(p.collect_entity_events_vec("<a></b></a>", "e").is_ok());
        p.entity_budget.set(100);
        assert!(p.collect_entity_events_vec("&1bad;", "e").is_err());

        let mut p = Parser::new(ReaderOptions::default());
        p.external_entities
            .push((Box::from("ext"), None, Box::from("sys")));
        p.provide_resource("sys", Some("<?xml encoding='utf-8'?>text"));
        let mut events = Vec::new();
        p.entity_budget.set(100);
        assert!(p.expand_general_entity("ext", &mut events).is_ok());

        let mut p = Parser::new(ReaderOptions::default());
        p.external_param_entities
            .push((Box::from("pe"), None, Box::from("sys")));
        p.provide_resource("sys", Some("<?xml encoding='utf-8'?>body"));
        assert_eq!(
            p.expand_entity_value_pes("%pe;").unwrap_or_default(),
            "body"
        );
        let mut p = Parser::new(ReaderOptions::default());
        p.external_param_entities
            .push((Box::from("pe"), None, Box::from("sys")));
        assert_eq!(p.expand_entity_value_pes("%pe;").unwrap_or_default(), "");
    }

    #[test]
    fn mutation_edges_size_interner_and_position_accounting() {
        let mut p = Parser::new(ReaderOptions::default().with_max_document_size(4));
        assert!(matches!(p.next_event("<r/>", true), Step::Event(_)));
        let mut p = Parser::new(ReaderOptions::default().with_max_document_size(3));
        assert!(matches!(p.next_event("<r/>", true), Step::Error(_)));
        assert!(matches!(p.next_event("<r/>", true), Step::Error(_)));

        let mut p = Parser::new(ReaderOptions::default());
        let atom = p.interner.intern("survives_into_interner");
        let interner = p.into_interner();
        assert_eq!(interner.resolve(atom), "survives_into_interner");

        let mut p = Parser::new(ReaderOptions::default());
        let err = p.check_chars("ab\r\né\0", true).unwrap_err();
        assert_eq!(err.position().byte_offset, 6);
        assert_eq!(err.position().line, 2);
        assert_eq!(err.position().column, 2);
        assert!(err.context().unwrap_or_default().contains("U+0000"));

        let mut p = Parser::new(ReaderOptions::default());
        p.chars_checked_to = 2;
        let err = p.check_chars("xy\0", true).unwrap_err();
        assert_eq!(err.position().byte_offset, 2);
        assert_eq!(err.position().column, 3);
    }

    /// `line` and `column` are `u32`, and `max_document_size` is unbounded by default, so a
    /// document can carry the cursor past 2^32. Wrapping there would report a position near the
    /// start of the file for an error near its end — actively misleading, in a library whose
    /// errors are its product. They saturate instead. Driving 4 GiB of input through the parser
    /// is not a test, so the base is placed at the boundary directly and the position derived
    /// from it.
    #[test]
    fn position_counters_saturate_instead_of_wrapping() {
        let mut p = Parser::new(ReaderOptions::default());
        p.line_base = u32::MAX;
        p.column_base = u32::MAX;
        // One ordinary character: the column must clamp.
        p.bump(1);
        let e = p.resolve("a\nb", p.err(Error::well_formedness));
        assert_eq!(e.position().column, u32::MAX);
        assert_eq!(e.position().line, u32::MAX);
        // Then a line terminator: the line must clamp where it would carry past the end.
        p.bump(1);
        let e = p.resolve("a\nb", p.err(Error::well_formedness));
        assert_eq!(e.position().line, u32::MAX);
        assert_eq!(e.position().column, 1);

        // A `\r` terminator takes the other branch.
        let mut p = Parser::new(ReaderOptions::default());
        p.line_base = u32::MAX;
        p.bump(1);
        let e = p.resolve("\r", p.err(Error::well_formedness));
        assert_eq!(e.position().line, u32::MAX);

        // The name scanner advances the cursor in bulk, and the column follows it.
        let mut p = Parser::new(ReaderOptions::default());
        p.column_base = u32::MAX - 1;
        assert_eq!(p.read_name("abcdef", true).unwrap_or_default(), "abcdef");
        let e = p.resolve("abcdef", p.err(Error::well_formedness));
        assert_eq!(e.position().column, u32::MAX);
    }

    #[test]
    fn xml11_reference_text_and_decode_guards_preserve_origin_semantics() {
        let frame = ValidationFrame {
            name: Atom::EMPTY,
            children: Vec::new(),
            declared: true,
            allows_text: false,
            is_empty: false,
            external_element_content: false,
            records_children: true,
        };

        let mut p = Parser::new(ReaderOptions::default());
        p.doc_is_11 = true;
        p.validation_stack.push(frame);
        assert!(p.validate_text("\u{85}", false).is_ok());
        assert!(p.validate_text("\u{85}", true).is_err());

        let mut p10 = Parser::new(ReaderOptions::default());
        p10.doc_is_11 = false;
        assert_eq!(
            must(p10.decode_impl("\u{85}&amp;", false)).as_ref(),
            "\u{85}&"
        );

        let mut p11 = Parser::new(ReaderOptions::default());
        p11.doc_is_11 = true;
        assert_eq!(must(p11.decode_impl("\u{85}&amp;", false)).as_ref(), "\n&");
    }

    #[test]
    fn mutation_edges_cursor_name_and_text_scanners() {
        // A `\r\n` is one line terminator even when the two bytes are consumed separately: the
        // base's `prev` byte is what stops the `\n` being counted a second time.
        let mut p = Parser::new(ReaderOptions::default());
        p.line_base = 7;
        p.column_base = 11;
        p.prev_base = b'\r';
        p.pos = 1;
        assert_eq!(position_of(&p, "\nb"), (7, 1));

        // A continuation byte of a multi-byte character does not advance the column.
        let mut p = Parser::new(ReaderOptions::default());
        p.bump("é".len());
        assert_eq!((p.pos, position_of(&p, "é")), (2, (1, 2)));

        let mut p = Parser::new(ReaderOptions::default().with_max_name_len(3));
        assert_eq!(must(p.read_name("éa ", true)), "éa");
        assert_eq!((p.pos, position_of(&p, "éa ").1), (3, 3));

        let mut p = Parser::new(ReaderOptions::default());
        assert_eq!(must(p.read_name("a-b rest", true)), "a-b");
        assert_eq!((p.pos, position_of(&p, "a-b rest").1), (3, 4));

        let mut p = Parser::new(ReaderOptions::default());
        assert_eq!(must(p.read_name("aéx ", true)), "aéx");
        assert_eq!((p.pos, position_of(&p, "aéx ").1), (4, 4));

        assert_eq!(Parser::text_run_len("ab&amp;cd<e"), 9);
        assert_eq!(Parser::text_run_len("ab&#65;cd<e"), 9);
        assert_eq!(Parser::text_run_len("ab&name;cd"), 2);
        assert_eq!(Parser::text_run_len("ab&bad<still;"), 2);
    }

    #[test]
    fn mutation_edges_decoding_and_length_limits() {
        let mut p = Parser::new(ReaderOptions::default());
        assert_eq!(
            p.decode_value_owned("a\r\n\tb&amp;")
                .unwrap_or_else(|_| panic!("expected Ok(..)")),
            "a  b&"
        );
        assert_eq!(
            p.decode("a\r\nb", false)
                .unwrap_or_else(|_| panic!("expected Ok(..)"))
                .as_str(),
            "a\nb"
        );
        assert_eq!(must(p.decode("a&amp;b", false)).as_str(), "a&b");

        let mut limited = Parser::new(
            ReaderOptions::default()
                .with_max_text_len(3)
                .with_max_entity_depth(0),
        );
        assert!(limited.check_text_len("abc").is_ok());
        assert!(limited.check_text_len("abcd").is_err());
        let mut out = String::new();
        p.entity_budget.set(10);
        assert!(
            limited
                .expand_entity("amp", &mut out, 0, &mut Vec::new())
                .is_ok()
        );
        assert_eq!(out, "&");
    }

    #[test]
    fn mutation_edges_external_subset_parameter_entities() {
        let mut p = Parser::new(ReaderOptions::default());
        p.entity_budget.set(1000);
        let expanded = p
            .flatten_external_text("<!ENTITY % pe \"<!ELEMENT r EMPTY>\"> %pe;")
            .unwrap_or_else(|_| panic!("expected Ok(..)"));
        assert!(!expanded.contains("<!ENTITY % pe"));
        assert!(expanded.contains("<!ELEMENT r EMPTY>"));
        assert!(expanded.contains('\u{1}'));
        assert!(expanded.contains('\u{2}'));

        let mut p = Parser::new(ReaderOptions::default());
        p.param_entities
            .push((Box::from("pe"), Box::from("EXPANDED")));
        p.entity_budget.set(1000);
        let expanded = p
            .flatten_external_text("<!--%pe;--><?pi %pe;?>%pe;")
            .unwrap_or_else(|_| panic!("expected Ok(..)"));
        assert_eq!(expanded, "<!--%pe;--><?pi %pe;?>\u{1} EXPANDED \u{2}");

        let bytes = b"xx \t\nname";
        let mut offset = 2;
        advance_past_ascii_whitespace(bytes, &mut offset);
        assert_eq!(offset, 5);

        let mut p = Parser::new(ReaderOptions::default());
        p.param_entities.push((Box::from("pe"), Box::from("OK")));
        p.entity_budget.set(1000);
        let expanded = p
            .flatten_external_text("<!ENTITY e \"%pe; > quoted\">%pe;")
            .unwrap_or_else(|_| panic!("expected Ok(..)"));
        assert_eq!(expanded, "<!ENTITY e \"%pe; > quoted\">\u{1} OK \u{2}");

        let mut p = Parser::new(ReaderOptions::default());
        p.provide_resource("sys", Some("<?xml encoding='utf-8'?>resolved"));
        p.entity_budget.set(1000);
        let expanded = p
            .flatten_external_text("<!ENTITY % pub PUBLIC 'pub-id' 'sys'>%pub;")
            .unwrap_or_else(|_| panic!("expected Ok(..)"));
        assert_eq!(expanded, "\u{1} resolved \u{2}");
        assert_eq!(p.external_param_entities[0].0.as_ref(), "pub");
        assert_eq!(p.external_param_entities[0].1.as_deref(), Some("pub-id"));
    }

    #[test]
    fn mutation_edges_dtd_fragment_and_entity_value_validation() {
        let mut p = Parser::new(ReaderOptions::default());
        p.param_entities
            .push((Box::from("pe"), Box::from("<!ELEMENT r EMPTY>")));
        must(p.parse_internal_subset("%pe;]", true));
        assert_eq!(p.pos, "%pe;]".len());
        assert_eq!(p.element_models.len(), 1);

        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.parse_internal_subset("%pe]", true).is_err());

        let p = Parser::new(ReaderOptions::default());
        assert!(p.validate_entity_value("a&amp;&#65;", false).is_ok());
        assert!(p.validate_entity_value("%pe;", false).is_err());
        assert!(p.validate_entity_value("%pe;", true).is_ok());
        assert!(p.validate_entity_value("&;", true).is_err());
        assert!(p.validate_entity_value("&#x;", true).is_err());
        // Kills the decimal-numeric-char-ref digit check `!num.is_empty() && num.bytes().all(is_ascii_digit)`
        // -> `||` (1924:45): with `num` empty, `.all()` over an empty iterator is vacuously
        // `true`, so a weakened `||` would wrongly accept `&#;` as valid.
        assert!(p.validate_entity_value("&#;", true).is_err());
        assert!(p.validate_entity_value("%;", true).is_err());
    }

    #[test]
    fn mutation_edges_incomplete_boundaries_and_error_positions() {
        assert_eq!(Parser::detect_version_11("<?xml", true), Some(false));
        assert_eq!(Parser::detect_version_11("<?xml", false), None);

        let mut p = Parser::new(ReaderOptions::default());
        let err = p.check_chars("a\n\0", true).unwrap_err();
        assert_eq!(err.position().line, 2);
        assert_eq!(err.position().column, 1);

        let mut p = Parser::new(ReaderOptions::default());
        assert_eq!(must(p.read_name("abc ", true)), "abc");
        assert_eq!((p.pos, position_of(&p, "abc ").1), (3, 4));

        let mut p = Parser::new(ReaderOptions::default());
        p.pos = 2;
        assert!(matches!(
            p.parse_content("xxab<r/>", true),
            Err(ParseFailure::Error(e)) if e.position().byte_offset == 2
        ));

        let mut p = Parser::new(ReaderOptions::default());
        p.depth = 1;
        assert!(matches!(
            p.parse_content("<![CDATA[", false),
            Err(ParseFailure::NeedMore)
        ));

        let mut p = Parser::new(ReaderOptions::default().with_recover(true));
        let ev = must(p.parse_content("<!x><r/>", true));
        assert!(matches!(ev, Some(XmlEvent::StartElement { .. })));

        let mut p = Parser::new(ReaderOptions::default());
        p.pos = 3;
        let ev = must(p.parse_content("xxx  <r/>", true));
        assert!(matches!(ev, Some(XmlEvent::StartElement { .. })));

        let mut p = Parser::new(ReaderOptions::default());
        assert!(matches!(
            p.parse_content("<", false),
            Err(ParseFailure::NeedMore)
        ));
        assert!(matches!(
            p.parse_content("<", true),
            Err(ParseFailure::Error(_))
        ));

        let mut p = Parser::new(ReaderOptions::default());
        p.depth = 1;
        assert!(matches!(
            p.parse_coalesced_text("&missing", false),
            Err(ParseFailure::NeedMore)
        ));

        let mut p =
            Parser::new(ReaderOptions::default().with_dtd(crate::stream::DtdPolicy::Validate));
        p.validation_stack.push(ValidationFrame {
            name: Atom::EMPTY,
            children: Vec::new(),
            declared: true,
            allows_text: true,
            is_empty: true,
            external_element_content: false,
            records_children: true,
        });
        p.depth = 1;
        assert!(p.parse_coalesced_text("<![CDATA[x]]>", true).is_err());

        let mut p =
            Parser::new(ReaderOptions::default().with_dtd(crate::stream::DtdPolicy::Validate));
        p.validation_stack.push(ValidationFrame {
            name: Atom::EMPTY,
            children: Vec::new(),
            declared: true,
            allows_text: false,
            is_empty: false,
            external_element_content: false,
            records_children: true,
        });
        p.depth = 1;
        assert!(p.parse_coalesced_text("<![CDATA[x]]><", true).is_err());

        let mut p =
            Parser::new(ReaderOptions::default().with_dtd(crate::stream::DtdPolicy::Validate));
        p.validation_stack.push(ValidationFrame {
            name: Atom::EMPTY,
            children: Vec::new(),
            declared: true,
            allows_text: true,
            is_empty: false,
            external_element_content: false,
            records_children: true,
        });
        p.depth = 1;
        assert!(p.parse_coalesced_text("<![CDATA[x]]><", true).is_ok());

        // validate_text: non-empty character data directly in an element declared EMPTY is a
        // WFC violation, regardless of whether that data is whitespace-only. Kills the
        // `!raw.is_empty()` deletion (2788:34): the mutant only rejects *empty* text on an
        // EMPTY element (never observable) and lets real character data through.
        let mut p =
            Parser::new(ReaderOptions::default().with_dtd(crate::stream::DtdPolicy::Validate));
        p.validation_stack.push(ValidationFrame {
            name: Atom::EMPTY,
            children: Vec::new(),
            declared: true,
            allows_text: true,
            is_empty: true,
            external_element_content: false,
            records_children: true,
        });
        assert!(p.validate_text("x", false).is_err());

        let mut p = Parser::new(ReaderOptions::default());
        p.depth = 1;
        assert!(matches!(
            p.parse_coalesced_text("abc", false),
            Err(ParseFailure::NeedMore)
        ));
        let mut p = Parser::new(ReaderOptions::default());
        p.depth = 1;
        assert!(matches!(
            p.parse_coalesced_text("&;", true),
            Err(ParseFailure::Error(_))
        ));

        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.parse_pi("<?pi=data?>", true).is_err());
        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.parse_pi("<?pi?data?>", true).is_err());

        let mut p = Parser::new(ReaderOptions::default());
        assert!(matches!(
            p.parse_doctype("<!DOCTYPE r SY", false),
            Err(ParseFailure::NeedMore)
        ));
        let mut p = Parser::new(ReaderOptions::default());
        assert!(matches!(
            p.parse_doctype("<!DOCTYPE r ", false),
            Err(ParseFailure::NeedMore | ParseFailure::Error(_))
        ));
        let mut p = Parser::new(ReaderOptions::default());
        assert!(matches!(
            p.parse_doctype("<!DOCTYPE r PUBLI", false),
            Err(ParseFailure::NeedMore)
        ));

        let mut p = Parser::new(ReaderOptions::default());
        assert!(matches!(
            p.parse_internal_subset("<!NOT", false),
            Err(ParseFailure::NeedMore)
        ));
        let mut p = Parser::new(ReaderOptions::default());
        assert!(matches!(
            p.parse_internal_subset("<", false),
            Err(ParseFailure::NeedMore)
        ));

        let mut p = Parser::new(ReaderOptions::default().with_max_entity_depth(0));
        p.entity_budget.set(10);
        assert!(p.parse_dtd_fragment("", "", 0).is_ok());

        let mut p = Parser::new(ReaderOptions::default().with_max_entity_depth(0));
        p.entity_budget.set(10);
        assert!(p.flatten_external_text("").is_ok());

        let mut p = Parser::new(ReaderOptions::default());
        p.entity_budget.set(100);
        assert_eq!(must(p.flatten_external_text("xx<?pi?>yy")), "xx<?pi?>yy");
        let mut p = Parser::new(ReaderOptions::default());
        p.entity_budget.set(100);
        assert_eq!(
            must(p.flatten_external_text("x<?abcdef?>z")),
            "x<?abcdef?>z"
        );

        let mut p = Parser::new(ReaderOptions::default());
        p.entity_budget.set(100);
        assert_eq!(must(p.flatten_external_text("<!ENTITY   ")), "<!ENTITY   ");
    }

    #[test]
    fn mutation_edges_attlist_and_content_models() {
        let mut p = Parser::new(ReaderOptions::default());
        p.parse_attlist_decl(
            "<!ATTLIST r id ID #REQUIRED tokens NMTOKENS \" a   b \">",
            true,
        )
        .unwrap_or_else(|_| panic!("expected Ok(..)"));
        assert_eq!(p.att_decls.len(), 2);
        assert!(p.att_decls[0].required);
        assert!(p.att_decls[0].is_id);
        assert_eq!(p.att_decls[1].value.as_deref(), Some("a b"));
        assert!(p.att_decls[1].tokenized);

        let mut p = Parser::new(ReaderOptions::default());
        p.parse_attlist_decl("<!ATTLIST r a CDATA #FIXED \" a   b \">", true)
            .unwrap_or_else(|_| panic!("expected fixed CDATA default"));
        assert_eq!(p.att_decls[0].value.as_deref(), Some(" a   b "));

        let mut p = Parser::new(ReaderOptions::default());
        p.parse_attlist_decl("<!ATTLIST r xml:id CDATA #IMPLIED>", true)
            .unwrap_or_else(|_| panic!("expected xml:id declaration"));
        assert!(p.att_decls[0].is_id);

        let mut p = Parser::new(ReaderOptions::default());
        assert!(matches!(
            p.parse_attlist_decl("<!ATTLIST r a CDATA #RE", false),
            Err(ParseFailure::NeedMore)
        ));
        let mut p = Parser::new(ReaderOptions::default());
        assert!(
            p.parse_attlist_decl("<!ATTLIST r a CDATA #IMPLIEDb CDATA #IMPLIED>", true)
                .is_err()
        );

        let mut p =
            Parser::new(ReaderOptions::default().with_dtd(crate::stream::DtdPolicy::Validate));
        assert!(
            p.parse_element_decl("<!ELEMENT r (#PCDATA|a|a)*>", true)
                .is_err()
        );

        let mut p = Parser::new(ReaderOptions::default());
        let cp = must(p.parse_cp("(a,b)+", true, 0));
        assert!(matches!(
            cp.occ,
            crate::reader::occurrence::Occurrence::Plus
        ));
        assert!(matches!(
            cp.kind,
            crate::reader::content_particle::ParticleKind::Seq(_)
        ));

        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.parse_cp("(a,b|c)", true, 0).is_err());
    }

    #[test]
    fn prefixed_attlist_uses_the_full_element_name_in_small_tables() {
        let mut p =
            Parser::new(ReaderOptions::default().with_dtd(crate::stream::DtdPolicy::Validate));
        p.parse_attlist_decl("<!ATTLIST p:r id CDATA #REQUIRED>", true)
            .unwrap_or_else(|_| panic!("expected prefixed ATTLIST declaration"));
        let elem = p.interner.intern("p:r");
        p.doctype_name = Some(elem);
        assert_eq!(p.interner.resolve(p.att_decls[0].element_qname), "p:r");
        assert_eq!(p.interner.resolve(p.att_decls[0].element), "r");

        assert!(
            p.validate_element_start(elem, &[]).is_err(),
            "the required attribute must apply to the prefixed element"
        );
    }

    #[test]
    fn mutation_edges_start_tag_namespaces_attributes_and_recovery() {
        let mut p = Parser::new(ReaderOptions::default());
        let ev = must(p.parse_start_tag("<p:r xmlns:p='urn' p:a='1'/>", true));
        assert!(matches!(
            ev,
            XmlEvent::StartElement {
                ref attributes,
                ref namespaces,
                empty: true,
                ..
            } if namespaces.len() == 1
                && attributes.len() == 1
                && p.interner.resolve(namespaces[0].uri) == "urn"
                && attributes[0].value.as_str() == "1"
        ));

        let mut p = Parser::new(ReaderOptions::default());
        assert!(
            p.parse_start_tag("<r xmlns:p='u' xmlns:q='u' p:a='1' q:a='2'/>", true)
                .is_err()
        );

        let mut p = Parser::new(ReaderOptions::default());
        p.parse_attlist_decl("<!ATTLIST r xmlns:p NMTOKEN #IMPLIED>", true)
            .unwrap_or_else(|_| panic!("expected Ok(..)"));
        p.pos = 0;
        let ev = must(p.parse_start_tag("<r xmlns:p=' urn '/>", true));
        assert!(matches!(
            ev,
            XmlEvent::StartElement { ref namespaces, .. }
                if p.interner.resolve(namespaces[0].uri) == "urn"
        ));

        let mut p = Parser::new(ReaderOptions::default());
        let ev = must(p.parse_start_tag("<r xml:space='preserve'>", true));
        assert!(matches!(ev, XmlEvent::StartElement { .. }));
        assert_eq!(p.xml_space(), crate::reader::xml_space::XmlSpace::Preserve);

        let mut p = Parser::new(ReaderOptions::default().with_recover(true));
        assert_eq!(must(p.read_attr_value("abc/>", true)), "abc");
        assert_eq!(p.pos, 3);
        let mut p = Parser::new(ReaderOptions::default().with_recover(true));
        assert_eq!(must(p.read_attr_value("abc def", false)), "abc");
    }

    #[test]
    fn mutation_edges_end_tag_recovery_and_entity_reference_validation() {
        let mut p = Parser::new(ReaderOptions::default().with_recover(true));
        assert!(matches!(
            must(p.parse_start_tag("<a>", true)),
            XmlEvent::StartElement { .. }
        ));
        p.pos = 0;
        assert!(matches!(
            must(p.parse_start_tag("<b>", true)),
            XmlEvent::StartElement { .. }
        ));
        p.pos = 0;
        let ev = must(p.parse_end_tag("</a>", true));
        assert!(matches!(
            ev,
            Some(XmlEvent::EndElement { name, .. })
                if p.interner.resolve(name.local) == "b"
        ));
        assert!(matches!(
            p.pop_pending_event(),
            Some(XmlEvent::EndElement { name, .. })
                if p.interner.resolve(name.local) == "a"
        ));

        let mut p = Parser::new(ReaderOptions::default().with_recover(true));
        assert!(matches!(
            must(p.parse_start_tag("<a>", true)),
            XmlEvent::StartElement { .. }
        ));
        p.pos = 0;
        assert!(matches!(
            must(p.parse_start_tag("<b>", true)),
            XmlEvent::StartElement { .. }
        ));
        p.pos = 0;
        assert!(matches!(
            must(p.parse_start_tag("<c>", true)),
            XmlEvent::StartElement { .. }
        ));
        p.pos = 0;
        let ev = must(p.parse_end_tag("</b>", true));
        assert!(matches!(ev, Some(XmlEvent::EndElement { .. })));
        assert_eq!(p.pending.len(), 1);

        let mut p = Parser::new(ReaderOptions::default());
        p.entities.push((Box::from("good"), Box::from("ok")));
        assert!(
            p.validate_references_in_attr_raw("&amp;&#65;&good;")
                .is_ok()
        );
        assert!(p.validate_references_in_attr_raw("&;").is_err());
        p.external_entities
            .push((Box::from("ext"), None, Box::from("sys")));
        assert!(p.validate_general_entity_reference("ext", true).is_err());
        assert!(p.validate_general_entity_reference("ext", false).is_ok());
    }

    #[test]
    fn mutation_edges_entity_expansion_paths() {
        let mut p = Parser::new(ReaderOptions::default());
        p.entities.push((Box::from("f"), Box::from("OK")));
        p.entities.push((Box::from("e"), Box::from("A&f;Z")));
        let mut events = Vec::new();
        p.entity_budget.set(100);
        must(p.expand_general_entity("e", &mut events));
        let mut text = String::new();
        for event in &events {
            if let XmlEvent::Text(value) = &event.event {
                text.push_str(value.as_str());
            }
        }
        assert_eq!(text, "AOKZ");

        let mut p = Parser::new(ReaderOptions::default());
        p.entity_budget.set(100);
        let events = must(p.collect_entity_events_vec("<x/>tail", "e"));
        assert!(matches!(
            events[0].event,
            XmlEvent::StartElement { empty: true, .. }
        ));
        assert!(matches!(events[1].event, XmlEvent::EndElement { .. }));
        assert!(matches!(&events[2].event, XmlEvent::Text(t) if t.as_str() == "tail"));

        let mut p = Parser::new(ReaderOptions::default());
        p.param_entities.push((Box::from("pe"), Box::from("AB")));
        p.external_param_entities
            .push((Box::from("ext"), None, Box::from("sys")));
        p.provide_resource("sys", Some("CD"));
        assert_eq!(must(p.expand_entity_value_pes("x%pe;y%ext;z")), "xAByCDz");
    }

    #[test]
    fn mutation_survivors_attribute_namespace_and_decoding_edges() {
        let mut p = Parser::new(ReaderOptions::default().with_entity_references_as_events(true));
        let ev = must(p.parse_start_tag("<r a='&amp;'/>", true));
        assert!(matches!(
            ev,
            XmlEvent::StartElement { ref attributes, .. }
                if attributes[0].value.as_str() == "&amp;"
        ));

        let mut p = Parser::new(ReaderOptions::default());
        p.att_decls.push(AttDecl {
            element_full: Box::from("other"),
            element_qname: Atom::EMPTY,
            element: Atom::EMPTY,
            attribute_full: Box::from("a"),
            attribute_qname: Atom::EMPTY,
            attribute: Atom::EMPTY,
            value: None,
            value_offset: None,
            fixed: false,
            is_id: false,
            tokenized: true,
            att_type: AttDecl::type_name("NMTOKENS"),
            required: false,
            external: false,
        });
        let ev = must(p.parse_start_tag("<r a=' one   two '/>", true));
        assert!(matches!(
            ev,
            XmlEvent::StartElement { ref attributes, .. }
                if attributes[0].value.as_str() == " one   two "
        ));

        let mut p = Parser::new(ReaderOptions::default());
        let ev = must(p.parse_start_tag("<r space='preserve'/>", true));
        assert!(matches!(ev, XmlEvent::StartElement { .. }));
        assert_eq!(p.xml_space(), crate::reader::xml_space::XmlSpace::Default);

        let mut p = Parser::new(ReaderOptions::default());
        p.att_decls.push(AttDecl {
            element_full: Box::from("other"),
            element_qname: Atom::EMPTY,
            element: Atom::EMPTY,
            attribute_full: Box::from("xmlns:p"),
            attribute_qname: Atom::EMPTY,
            attribute: Atom::EMPTY,
            value: None,
            value_offset: None,
            fixed: false,
            is_id: false,
            tokenized: true,
            att_type: AttDecl::type_name("NMTOKEN"),
            required: false,
            external: false,
        });
        let ev = must(p.parse_start_tag("<r xmlns:p=' urn   x '/>", true));
        assert!(matches!(
            ev,
            XmlEvent::StartElement { ref namespaces, .. }
                if p.interner.resolve(namespaces[0].uri) == " urn   x "
        ));

        let mut p = Parser::new(ReaderOptions::default());
        assert_eq!(must(p.decode_value_owned("a\tb\nc\rd&amp;")), "a b c d&");
        assert!(matches!(
            must(p.decode("text\tstill-borrowed", false)),
            XmlText::Borrowed("text\tstill-borrowed")
        ));
        assert_eq!(must(p.decode("a\rb", false)).as_str(), "a\nb");
    }

    #[test]
    fn mutation_survivors_validation_models_and_attribute_types() {
        let mut p = Parser::new(ReaderOptions::default().with_namespaces(true));
        let id_decl = AttDecl {
            element_full: Box::from("r"),
            element_qname: Atom::EMPTY,
            element: Atom::EMPTY,
            attribute_full: Box::from("id"),
            attribute_qname: Atom::EMPTY,
            attribute: Atom::EMPTY,
            value: None,
            value_offset: None,
            fixed: false,
            is_id: true,
            tokenized: true,
            att_type: AttDecl::type_name("ID"),
            required: false,
            external: false,
        };
        assert!(p.validate_attribute_value(&id_decl, "p:a").is_err());

        let mut p = Parser::new(ReaderOptions::default());
        let idrefs_decl = AttDecl {
            att_type: AttDecl::type_name("IDREFS"),
            ..id_decl
        };
        assert!(p.validate_attribute_value(&idrefs_decl, "").is_err());

        let entity_decl = AttDecl {
            att_type: AttDecl::type_name("ENTITY"),
            ..idrefs_decl
        };
        p.unparsed_entities.push((Box::from("u"), Box::from("sys")));
        assert!(p.validate_attribute_value(&entity_decl, "u").is_ok());
        assert!(p.validate_attribute_value(&entity_decl, "missing").is_err());

        let enum_decl = AttDecl {
            att_type: AttDecl::type_name("(red|green)"),
            ..entity_decl
        };
        assert!(p.validate_attribute_value(&enum_decl, "red").is_ok());
        assert!(p.validate_attribute_value(&enum_decl, "blue").is_err());

        let mut p = Parser::new(ReaderOptions::default());
        assert!(
            matches!(must(p.parse_mixed("(#PCDATA)", true)), ContentModel::Mixed(v) if v.is_empty())
        );
        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.parse_mixed("(#PCDATA|a)", true).is_err());
        let mut p = Parser::new(ReaderOptions::default());
        assert!(matches!(
            p.parse_mixed("(#PCDATA|a)", false),
            Err(ParseFailure::NeedMore)
        ));

        let mut p = Parser::new(ReaderOptions::default().with_max_depth(0));
        assert!(p.parse_cp("a", true, 0).is_ok());
        let mut p = Parser::new(ReaderOptions::default().with_max_depth(2));
        assert!(p.parse_cp("((a,b))", true, 1).is_err());
        let mut p = Parser::new(ReaderOptions::default());
        let cp = must(p.parse_cp("(a|b)*", true, 0));
        assert!(matches!(cp.kind, ParticleKind::Choice(_)));
        assert!(matches!(
            cp.occ,
            crate::reader::occurrence::Occurrence::Star
        ));
    }

    /// A truncated `<!ENTITY % p` must return an error rather than panic. Kept separate from the
    /// other scanner-boundary checks because `catch_unwind` is a std facility and this crate also
    /// builds without `std`.
    #[cfg(feature = "std")]
    #[test]
    fn a_truncated_external_subset_pe_decl_does_not_panic() {
        let mut p = Parser::new(ReaderOptions::default());
        p.entity_budget.set(1000);
        let result = catch_unwind(AssertUnwindSafe(|| {
            p.flatten_external_text("<!ENTITY % p").is_err()
        }));
        assert!(matches!(result, Ok(true)));
    }

    #[test]
    fn mutation_survivors_external_subset_scanner_boundaries() {
        let mut p = Parser::new(ReaderOptions::default());
        p.entity_budget.set(1000);
        assert_eq!(
            must(p.flatten_external_text("x<!--abc-->y")),
            "x<!--abc-->y"
        );
        // Kills the `-->` span mutant (1421:79, `i + e + 3` -> `i + e - 3`): a `%name;` PE
        // reference *inside* the comment must stay unexpanded (comments are copied verbatim).
        // Under-advancing the span so it stops right after the comment's opening `<!--` would
        // leave the `%a;` unconsumed by the verbatim copy, so the main loop would re-scan and
        // wrongly expand it as a live reference.
        let mut p = Parser::new(ReaderOptions::default());
        p.param_entities.push((Box::from("a"), Box::from("VALUE")));
        p.entity_budget.set(1000);
        assert_eq!(
            must(p.flatten_external_text("x<!--%a;-->y")),
            "x<!--%a;-->y"
        );
        let mut p = Parser::new(ReaderOptions::default());
        p.entity_budget.set(1000);
        assert_eq!(
            must(p.flatten_external_text("x<!ENTITY e 'a>b'>z")),
            "x<!ENTITY e 'a>b'>z"
        );
        // Kills the general-entity-declaration quote-aware scan start mutant (1452:34,
        // `i + 8` -> `i * 8`): with a non-zero `i` (the decl does not start at offset 0),
        // `i * 8` overshoots past the end of this short input, so the scan's very first
        // `bytes.get(scan)` is already `None` and the "declaration" is (wrongly) taken to
        // run verbatim to the end of the text, swallowing (and leaving unexpanded) the
        // `%pe;` reference that follows the declaration's real `>`.
        let mut p = Parser::new(ReaderOptions::default());
        p.param_entities.push((Box::from("pe"), Box::from("VALUE")));
        p.entity_budget.set(1000);
        assert_eq!(
            must(p.flatten_external_text("abc<!ENTITY e 'v'>%pe;")),
            "abc<!ENTITY e 'v'>\u{1} VALUE \u{2}"
        );
        let mut p = Parser::new(ReaderOptions::default());
        p.param_entities.push((Box::from("pe"), Box::from("OK")));
        p.entity_budget.set(1000);
        assert_eq!(must(p.flatten_external_text("a%pe;b")), "a\u{1} OK \u{2}b");
        let mut p = Parser::new(ReaderOptions::default());
        p.param_entities.push((Box::from("pe"), Box::from("OK")));
        p.entity_budget.set(1000);
        assert_eq!(must(p.flatten_external_text("a%pe b")), "a%pe b");

        let mut p = Parser::new(ReaderOptions::default());
        let decl = "<!ENTITY % pe 'a&#65;%missing;'>";
        p.entity_budget.set(1000);
        let end = must(p.parse_external_pe_decl("", decl, 0));
        assert_eq!(end, decl.len());
        assert_eq!(p.param_entities[0].1.as_ref(), "aA%missing;");

        let mut p = Parser::new(ReaderOptions::default());
        p.provide_resource("sys", Some("body"));
        p.entity_budget.set(1000);
        assert_eq!(
            must(p.flatten_external_text("<!ENTITY % pe SYSTEM 'sys'>%pe;")),
            "\u{1} body \u{2}"
        );

        let mut p = Parser::new(ReaderOptions::default());
        p.entity_budget.set(1000);
        assert!(
            p.parse_dtd_fragment("", "<?pi?><!ELEMENT r EMPTY>", 0)
                .is_ok()
        );
        assert_eq!(p.element_models.len(), 1);
    }

    #[test]
    fn mutation_survivors_references_text_and_general_entities() {
        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.validate_references_in_attr_raw("x&amp;y&#65;z").is_ok());
        assert!(p.validate_references_in_attr_raw("x&bad;y").is_err());

        let mut p = Parser::new(ReaderOptions::default());
        p.entities.push((Box::from("e"), Box::from("v")));
        p.external_general_entities.push(Box::from("e"));
        p.standalone = true;
        assert!(p.validate_general_entity_reference("e", false).is_err());
        p.standalone = false;
        assert!(
            p.validate_general_entity_reference("missing", false)
                .is_err()
        );
        p.has_external_subset = true;
        assert!(
            p.validate_general_entity_reference("missing", false)
                .is_ok()
        );

        assert_eq!(Parser::text_run_len("abc"), 3);
        assert_eq!(Parser::text_run_len("a&amp;b"), 7);
        assert_eq!(Parser::text_run_len("a&#65;b"), 7);
        assert_eq!(Parser::text_run_len("a&ent;b"), 1);

        let mut p = Parser::new(ReaderOptions::default());
        p.external_entities
            .push((Box::from("ext"), Some(Box::from("pub")), Box::from("sys")));
        p.provide_resource("sys", Some("resolved"));
        let mut events = Vec::new();
        p.entity_budget.set(100);
        must(p.expand_general_entity("ext", &mut events));
        let mut text = String::new();
        for event in &events {
            if let XmlEvent::Text(value) = &event.event {
                text.push_str(value.as_str());
            }
        }
        assert_eq!(text, "resolved");

        let mut p = Parser::new(ReaderOptions::default());
        p.param_entities.push((Box::from("pe"), Box::from("AB")));
        assert_eq!(must(p.expand_entity_value_pes("x%pe;yz")), "xAByz");
    }

    fn att(ty: &str) -> AttDecl {
        AttDecl {
            element_full: Box::from("r"),
            element_qname: Atom::EMPTY,
            element: Atom::EMPTY,
            attribute_full: Box::from("a"),
            attribute_qname: Atom::EMPTY,
            attribute: Atom::EMPTY,
            value: None,
            value_offset: None,
            fixed: false,
            is_id: false,
            tokenized: true,
            att_type: AttDecl::type_name(ty),
            required: false,
            external: false,
        }
    }

    fn run(opts: ReaderOptions, doc: &str) -> result::Result<Vec<XmlEvent<'static>>, ErrorKind> {
        let mut p = Parser::new(opts);
        let mut out = Vec::new();
        loop {
            let step = p.next_event_owned(doc, true);
            if matches!(&step, Step::Done) {
                return Ok(out);
            }
            if let Step::Error(error) = &step {
                return Err(ErrorKind::from(error));
            }
            if let Step::Event(event) = step {
                out.push(event);
            }
        }
    }

    #[test]
    fn mutation_survivors_attribute_and_entity_validation() {
        // validate_attribute_value IDREF: the `!is_valid_name(value) || (ns && has_colon)` guard
        // must reject an invalid Name with no colon via its first operand (2878 `|| -> &&`).
        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.validate_attribute_value(&att("IDREF"), "1abc").is_err());
        // Same for a single invalid IDREFS token (2891 `|| -> &&`).
        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.validate_attribute_value(&att("IDREFS"), "1abc").is_err());
        // ENTITIES: a token that *does* match the one declared unparsed entity must be accepted;
        // `!=` would reject it (2928 `== -> !=`).
        let mut p = Parser::new(ReaderOptions::default());
        p.unparsed_entities.push((Box::from("u"), Box::from("sys")));
        assert!(p.validate_attribute_value(&att("ENTITIES"), "u").is_ok());

        // validate_general_entity_reference: referencing a declared *parsed* entity while an
        // unrelated unparsed entity exists must succeed; `!=` flips the unparsed test (3544).
        let mut p = Parser::new(ReaderOptions::default());
        p.entities.push((Box::from("e"), Box::from("x")));
        p.unparsed_entities
            .push((Box::from("img"), Box::from("sys")));
        assert!(p.validate_general_entity_reference("e", false).is_ok());
        // A standalone document referencing an *internal* (non-external) entity is well-formed;
        // `&& -> ||` would wrongly report an external-in-standalone error (3553).
        let mut p = Parser::new(ReaderOptions::default());
        p.entities.push((Box::from("e"), Box::from("x")));
        p.standalone = true;
        assert!(p.validate_general_entity_reference("e", false).is_ok());

        // expand_general_entity: same unparsed-entity guard on the expansion path (3818 `== -> !=`).
        let mut p = Parser::new(ReaderOptions::default());
        p.entities.push((Box::from("e"), Box::from("x")));
        p.unparsed_entities
            .push((Box::from("img"), Box::from("sys")));
        let mut out = Vec::new();
        p.entity_budget.set(100_000usize);
        assert!(p.expand_general_entity("e", &mut out).is_ok());

        // expand_entity_value_pes: a single-char PE name exposes the name-slice arithmetic; an
        // under-computed end index yields an empty (invalid) name, so the PE is not expanded
        // (4067 `+ -> *`). The 2-char name in the sibling test cannot catch this.
        let mut p = Parser::new(ReaderOptions::default());
        p.param_entities.push((Box::from("a"), Box::from("AB")));
        assert_eq!(must(p.expand_entity_value_pes("x%a;yz")), "xAByz");
    }

    #[test]
    fn mutation_survivors_decode_normalization() {
        let mut p = Parser::new(ReaderOptions::default());
        // A lone `&` in an attribute value is a malformed reference; the `needs` scan must include
        // `&` so the value is processed rather than borrowed verbatim (3641:41 `== -> !=`).
        assert!(p.decode("&", true).is_err());
        // A tab / newline in an attribute value normalizes to a single space; the `needs` scan
        // must include each trigger (3641:55 / 3641:69 `== -> !=`).
        assert_eq!(must(p.decode("\t", true)).as_str(), " ");
        assert_eq!(must(p.decode("\n", true)).as_str(), " ");
        // A lone CR in an attribute value also normalizes to a space; the `needs` scan must include
        // the `\r` trigger (3641:69 `== -> !=`).
        assert_eq!(must(p.decode("\r", true)).as_str(), " ");
        // In text content a tab is preserved (not turned into a space); the match arm guard
        // `if in_attribute` must stay false here (3680 `guard -> true`).
        assert_eq!(must(p.decode("a\r\tb", false)).as_str(), "a\n\tb");
        // XML 1.1: a CR followed by an ordinary char must fold only the CR to LF and keep the
        // next char; `&& -> ||` would swallow the following char (3674).
        let mut p11 = Parser::new(ReaderOptions::default());
        p11.doc_is_11 = true;
        assert_eq!(must(p11.decode("a\rb", false)).as_str(), "a\nb");
        assert_eq!(
            must(p11.decode("\u{a9}\u{85}x", false)).as_str(),
            "\u{a9}\nx"
        );
    }

    #[test]
    fn resolving_failures_preserves_non_error_control_flow() {
        let parser = Parser::new(ReaderOptions::default());
        assert!(matches!(
            parser.resolve_failure("ignored", ParseFailure::NeedMore),
            ParseFailure::NeedMore
        ));
    }

    #[test]
    fn mutation_survivors_doctype_and_depth() {
        // parse_doctype: an unrecognized token after the name is a malformed DOCTYPE, not a
        // request for more input; `&& -> ||` on the keyword-prefix guard yields NeedMore (1098/1099).
        let mut p = Parser::new(ReaderOptions::default());
        let result = p.parse_doctype("<!DOCTYPE r XYZ", false);
        assert!(result.is_err());
        assert!(!matches!(result, Err(ParseFailure::NeedMore)));
        // parse_internal_subset: an unknown markup declaration with the buffer complete is an
        // error, not NeedMore; `&& -> ||` (1207:38) makes it NeedMore.
        let mut p = Parser::new(ReaderOptions::default());
        let result = p.parse_doctype("<!DOCTYPE r [<!X", true);
        assert!(result.is_err());
        assert!(!matches!(result, Err(ParseFailure::NeedMore)));
        // Same guard's length bound at exactly `"<!NOTATION".len()`: a 10-char unknown decl is
        // long enough to be rejected, so `< -> <=` (1207:64) wrongly waits for more.
        let mut p = Parser::new(ReaderOptions::default());
        let result = p.parse_doctype("<!DOCTYPE r [<!BOGUSXYZ", false);
        assert!(result.is_err());
        assert!(!matches!(result, Err(ParseFailure::NeedMore)));

        // parse_start_tag: `<a/` with the buffer complete is a malformed tag, not NeedMore;
        // `&& -> ||` on the `/>` split guard yields NeedMore (3049). Disable recovery so the
        // non-recovering path (a hard error) is deterministic.
        let mut p = Parser::new(ReaderOptions::default().with_recover(false));
        assert!(matches!(p.next_event("<a/", true), Step::Event(_))); // StartDocument
        // Normal yields a hard MalformedTag error; the `&& -> ||` mutant returns NeedMore, which on
        // a complete buffer becomes an UnexpectedEof error, so we must check the specific kind.
        assert!(matches!(
            p.next_event("<a/", true),
            Step::Error(e) if e.is_malformed_tag()
        ));

        // parse_start_tag depth check `self.depth > max_depth`: nesting exactly to `max_depth`
        // must succeed; `== ` / `>=` would reject the deepest allowed element (3256).
        let opts = ReaderOptions::default().with_max_depth(3);
        assert!(run(opts, "<a><b><c/></b></a>").is_ok());
        let mut p = Parser::new(ReaderOptions::default().with_max_depth(0));
        assert!(matches!(p.next_event("<a x= '1'/>", true), Step::Event(_)));
        assert!(matches!(
            p.next_event("<a x= '1'/>", true),
            Step::Error(error) if error.is_depth_limit_exceeded()
        ));
        let mut p = Parser::new(ReaderOptions::default().with_max_depth(0));
        assert!(matches!(
            p.next_event("<a x='1' y='2'/>", true),
            Step::Event(_)
        ));
        assert!(matches!(
            p.next_event("<a x='1' y='2'/>", true),
            Step::Error(error) if error.is_depth_limit_exceeded()
        ));
        let mut p = Parser::new(ReaderOptions::default().with_max_depth(0));
        assert!(matches!(
            p.next_event("<a x='&amp;' y='2'/>", true),
            Step::Event(_)
        ));
        assert!(matches!(
            p.next_event("<a x='&amp;' y='2'/>", true),
            Step::Error(error) if error.is_depth_limit_exceeded()
        ));
        let mut p = Parser::new(ReaderOptions::default());
        assert!(matches!(p.next_event("<a x=y/>", true), Step::Event(_)));
        assert!(matches!(
            p.next_event("<a x=y/>", true),
            Step::Error(error) if error.is_malformed_tag()
        ));

        // parse_external_id: a token that is a *prefix* of SYSTEM/PUBLIC on a complete buffer is a
        // malformed external id, not a request for more input; `&& -> ||` (1872:26) turns the
        // streaming-boundary guard into an unconditional NeedMore.
        let mut p = Parser::new(ReaderOptions::default());
        let result = p.parse_external_id("SYS", true, false);
        assert!(result.is_err());
        assert!(!matches!(result, Err(ParseFailure::NeedMore)));
    }

    #[test]
    fn depth_limit_admits_exactly_max_depth_on_every_attribute_path() {
        use crate::Error;
        use crate::stream::ByteReader;
        use alloc::format;
        use alloc::string::String;

        fn complete(options: ReaderOptions, doc: &str) -> result::Result<(), Error> {
            let mut parser = Parser::new(options);
            loop {
                match parser.next_event_owned(doc, true) {
                    Step::Done => return Ok(()),
                    Step::Error(error) => return Err(error),
                    _ => {}
                }
            }
        }

        fn byte_at_a_time(options: ReaderOptions, doc: &str) -> result::Result<(), Error> {
            let mut reader = ByteReader::with_options(&options);
            for byte in doc.as_bytes().chunks(1) {
                let mut items = reader.push(byte)?;
                while let Some(item) = items.next_item() {
                    item?;
                }
            }
            let mut items = reader.finish()?;
            while let Some(item) = items.next_item() {
                item?;
            }
            Ok(())
        }

        let options = ReaderOptions::default().with_max_depth(2);
        let attlist = "<!DOCTYPE a [<!ATTLIST b y CDATA 'd'>]>";
        // Each pair nests to exactly the limit, then one level past it.
        for (options, allowed, too_deep) in [
            (
                options,
                String::from("<a x='1'><b y='2'/></a>"),
                String::from("<a x='1'><b y='2'><c z='3'/></b></a>"),
            ),
            (
                options,
                String::from("<a xmlns:p='u'><p:b p:y='2'/></a>"),
                String::from("<a xmlns:p='u'><p:b p:y='2'><p:c p:z='3'/></p:b></a>"),
            ),
            (
                options,
                format!("{attlist}<a><b y='2'/></a>"),
                format!("{attlist}<a><b y='2'><b y='3'/></b></a>"),
            ),
            (
                options.with_recover(true),
                String::from("<a x='1'><b y='2'/></a>"),
                String::from("<a x='1'><b y='2'><c z='3'/></b></a>"),
            ),
        ] {
            for parse in [complete, byte_at_a_time] {
                assert!(parse(options, &allowed).is_ok(), "{allowed}");
                assert!(
                    parse(options, &too_deep).is_err_and(|error| error.is_depth_limit_exceeded()),
                    "{too_deep}"
                );
            }
        }
    }

    #[test]
    fn mutation_survivors_external_pe_conditional_nesting() {
        // Kills parse_pe_reference external-branch mutants 1276:37 and 1282:63
        // (`dtd == Validate` -> `dtd != Validate`). Both gate a well-formedness/VC check
        // on the resolved external parameter-entity body; the mutation flips the guard so
        // the check is skipped under Validate and a malformed body is accepted.
        fn parse_doc_res(
            dtd: crate::stream::DtdPolicy,
            body: &'static str,
            doc: &str,
        ) -> result::Result<(), ErrorKind> {
            let opts = ReaderOptions::default().with_dtd(dtd);
            let mut p = Parser::new(opts);
            p.provide_resource("u", Some(body));
            loop {
                let step = p.next_event_owned(doc, true);
                if matches!(&step, Step::Done) {
                    return Ok(());
                }
                if let Step::Error(error) = &step {
                    return Err(ErrorKind::from(error));
                }
            }
        }

        // Validation rejects a conditional section whose `<![` and body come from different
        // parameter-entity replacements.
        let doc1 = "<!DOCTYPE r [<!ENTITY % open \"<![\"><!ENTITY % pe SYSTEM \"u\">%pe;]><r/>";
        let body1 = "%open;INCLUDE[ <!ELEMENT r EMPTY> ]]>";
        assert!(parse_doc_res(crate::stream::DtdPolicy::Validate, body1, doc1).is_err());

        // Validation rejects a declaration whose opening and closing delimiters cross
        // parameter-entity replacement boundaries.
        let doc2 = "<!DOCTYPE r [<!ENTITY % x \"EMPTY>\"><!ENTITY % pe SYSTEM \"u\">%pe;]><r/>";
        let body2 = "<!ELEMENT r %x;";
        assert!(parse_doc_res(crate::stream::DtdPolicy::Validate, body2, doc2).is_err());
        assert!(parse_doc_res(crate::stream::DtdPolicy::Parse, "", "<r/>").is_ok());
    }

    #[test]
    fn mutation_survivors_load_external_subset_validating_flag() {
        // Kills `parse_external_markup`'s `check_pe_nesting(&processed, self.options.dtd() ==
        // DtdPolicy::Validate)` call-site mutant (1375:55, `==` -> `!=`). Unlike the
        // `parse_pe_reference`-driven cases above, this exercises the external subset's *own*
        // top-level `expand_external_subset` pass (no internal-subset PE indirection): a `)`
        // whose opening `(` and closing `)` come from different parameter-entity replacements
        // is a VC violation (Proper Declaration/PE Nesting), enforced only under
        // `DtdPolicy::Validate`. A `!=` mutation passes the opposite boolean, silently
        // accepting this DTD under `Validate` and rejecting it under `Parse`.
        fn parse_doc_res(
            dtd: crate::stream::DtdPolicy,
            body: &'static str,
        ) -> result::Result<(), ErrorKind> {
            let opts = ReaderOptions::default().with_dtd(dtd);
            let mut p = Parser::new(opts);
            p.provide_resource("sys", Some(body));
            let doc = "<!DOCTYPE r SYSTEM 'sys'><r/>";
            loop {
                let step = p.next_event_owned(doc, true);
                if matches!(&step, Step::Done) {
                    return Ok(());
                }
                if let Step::Error(error) = &step {
                    return Err(ErrorKind::from(error));
                }
            }
        }

        let body = "<!ENTITY % pe '(EMPTY'><!ELEMENT r %pe;)>";
        assert!(parse_doc_res(crate::stream::DtdPolicy::Validate, body).is_err());
        assert!(parse_doc_res(crate::stream::DtdPolicy::Parse, body).is_ok());
    }

    #[test]
    fn mutation_survivors_coalesced_ampersand_guard() {
        // parse_coalesced_text run==0 guard `cur == Some(b'&') && is_general_ref_start(..)?`: when
        // the buffer is exhausted (cur == None) the `&&` short-circuits and the run==0 path returns
        // an invalid-reference error. `&& -> ||` (926:25) would instead call is_general_ref_start on
        // an empty remainder, which indexes `rest[1..]` out of bounds. Bare text with no following
        // markup on a complete buffer must therefore be a clean error, never a panic.
        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.parse_coalesced_text("abc", true).is_err());
    }

    #[test]
    fn mutation_survivors_dtd_depth_limits() {
        // parse_dtd_decls: a `%name;` at a declaration separator expands the entity's replacement
        // as DTD markup with a strictly deeper budget; `+ -> *` (1649:63) keeps the depth at 0 so
        // the entity-depth limit is never enforced.
        let opts = ReaderOptions::default().with_max_entity_depth(0);
        let mut p = Parser::new(opts);
        p.param_entities.push((Box::from("a"), Box::from("")));
        p.entity_budget.set(10_000usize);
        assert!(
            p.parse_dtd_decls("%a;", 0).is_err(),
            "a DeclSep PE reference at the depth limit must error (1649:63)"
        );

        // parse_cp: a content particle *after a separator* recurses via a distinct call site;
        // only a nested group there (not the first particle) exercises 2458:73. With max_depth 1
        // the first particle `a` is allowed, but the nested `(b)` after `,` must overflow the
        // depth counter; `+ -> *` keeps the depth at 0 so it never does.
        let opts = ReaderOptions::default().with_max_depth(1);
        let mut p = Parser::new(opts);
        assert!(
            p.parse_cp("(a,(b))", true, 0).is_err(),
            "a nested content particle past the depth limit must error (2458:73)"
        );
    }

    #[test]
    fn mutation_survivors_external_param_entity_store() {
        fn flatten(
            opts: ReaderOptions,
            preload: &[(&str, &str)],
            resolved: &'static str,
            text: &str,
        ) -> result::Result<(String, Vec<String>), ParseFailure> {
            let mut p = Parser::new(opts);
            p.provide_resource("u", Some(resolved));
            for (n, v) in preload {
                p.param_entities.push((Box::from(*n), Box::from(*v)));
            }
            p.entity_budget.set(1_000_000usize);
            let out = p.flatten_external_text(text)?;
            Ok((
                out,
                p.external_param_entities
                    .iter()
                    .map(|(n, _, _)| String::from(n.as_ref()))
                    .collect(),
            ))
        }

        // An external parameter entity whose name is not yet bound must be recorded; the presence
        // of an *unrelated* prior binding must not suppress it.
        let (_, external) = flatten(
            ReaderOptions::default(),
            &[("other", "x")],
            "VAL",
            "<!ENTITY % q SYSTEM \"u\">",
        )
        .unwrap_or_else(|_| panic!("expand should succeed"));
        assert_eq!(external, ["q"]);

        // An external parameter entity whose name is *already* bound must not be recorded, and a
        // reference keeps expanding the first binding.
        let (out, external) = flatten(
            ReaderOptions::default(),
            &[("q", "OLD")],
            "VAL",
            "<!ENTITY % q SYSTEM \"u\">%q;",
        )
        .unwrap_or_else(|_| panic!("expand should succeed"));
        assert!(external.is_empty(), "{external:?}");
        assert_eq!(out, "\u{1} OLD \u{2}");

        // Expanding the resolved external body recurses with a strictly deeper counter, so a
        // nested `%ref;` trips the depth limit.
        let opts = ReaderOptions::default().with_max_entity_depth(1);
        assert!(
            flatten(
                opts,
                &[("z", "deep")],
                "%z;",
                "<!ENTITY % q SYSTEM \"u\">%q;"
            )
            .is_err(),
            "a nested reference in an external PE body past the depth limit must error"
        );
    }

    #[test]
    fn mutation_survivors_external_subset_expansion() {
        fn xsub(pes: &[(&str, &str)], text: &str) -> (String, Vec<(String, String)>) {
            let mut p = Parser::new(ReaderOptions::default());
            for (n, v) in pes {
                p.param_entities.push((Box::from(*n), Box::from(*v)));
            }
            p.entity_budget.set(1_000_000usize);
            let out = must(p.flatten_external_text(text));
            let regs = p
                .param_entities
                .iter()
                .map(|(n, v)| (String::from(n.as_ref()), String::from(v.as_ref())))
                .collect();
            (out, regs)
        }

        // A `%name;` parameter-entity reference is expanded from the registered value; the `%`
        // detection guard and the post-`;` advance must both be exact (1457, and the fold
        // `i += 1 + rel + 1`).
        assert_eq!(xsub(&[("p", "EXP")], "z%p;z").0, "z\u{1} EXP \u{2}z");

        // A processing instruction is copied verbatim and the copy must advance exactly past its
        // `?>` terminator; an off-by-two advance re-scans into (or past) the PI and expands the
        // trailing reference differently (1407:78 `+ -> -`).
        assert_eq!(
            xsub(&[("p", "EXP")], "<?pi x?>%p;").0,
            "<?pi x?>\u{1} EXP \u{2}"
        );

        // A comment is likewise copied verbatim up to and including `-->`.
        assert_eq!(
            xsub(&[("p", "EXP")], "<!--c-->%p;").0,
            "<!--c-->\u{1} EXP \u{2}"
        );

        // A quoted declaration literal may contain `>` and `%ref;` without ending the declaration
        // or expanding the reference.
        assert_eq!(
            xsub(&[("p", "EXP")], "<!ENTITY g \"a>%p;b\">%p;").0,
            "<!ENTITY g \"a>%p;b\">\u{1} EXP \u{2}"
        );

        // An internal parameter-entity declaration must register its literal value.
        let (_, regs) = xsub(&[], "<!ENTITY % q \"VAL\">");
        assert!(
            regs.iter().any(|(n, v)| n == "q" && v == "VAL"),
            "internal PE `q` should be registered as `VAL`, got {regs:?}"
        );

        // The registered value must be exactly the literal.
        let (_, regs) = xsub(&[], "<!ENTITY % name 'abcdef'>");
        assert!(
            regs.iter().any(|(n, v)| n == "name" && v == "abcdef"),
            "internal PE `name` should be `abcdef`, got {regs:?}"
        );

        // `<!ENTITY %q ...>` (no space after `%`) is NOT a parameter-entity declaration; the
        // whitespace test must look at the byte *after* `%` (1420:53 `bytes.get(j+1) -> get(j-1)`
        // would inspect the space *before* `%` and wrongly register `q`).
        let (_, regs) = xsub(&[], "<!ENTITY %q \"V\">");
        assert!(
            !regs.iter().any(|(n, _)| n == "q"),
            "`%q` (no space) must not register a PE, got {regs:?}"
        );

        // An ordinary byte that is not `%` must never be treated as a parameter-entity reference;
        // `&& -> ||` (1457:37) would expand a trailing `name;` following a non-`%` byte.
        assert_eq!(xsub(&[("p", "EXP")], "ap;").0, "ap;");

        // A repeated internal PE declaration keeps only the first binding; `&& -> ||` (1549:33)
        // would also push a duplicate registration for the same name.
        let (_, regs) = xsub(&[], "<!ENTITY % q \"A\"><!ENTITY % q \"B\">");
        assert_eq!(
            regs.iter().filter(|(n, _)| n == "q").count(),
            1,
            "a duplicate PE declaration must register exactly once, got {regs:?}"
        );
        assert!(
            regs.iter().any(|(n, v)| n == "q" && v == "A"),
            "the first PE declaration must win, got {regs:?}"
        );
    }

    #[test]
    fn mutation_survivors_external_subset_bounds_and_depth() {
        fn expand_res(
            opts: ReaderOptions,
            pes: &[(&str, &str)],
            text: &str,
        ) -> result::Result<String, ParseFailure> {
            let mut p = Parser::new(opts);
            for (n, v) in pes {
                p.param_entities.push((Box::from(*n), Box::from(*v)));
            }
            p.entity_budget.set(1_000_000usize);
            p.flatten_external_text(text)
        }

        // An all-whitespace name region must be reported as an invalid PE name, never indexed one
        // past the buffer end (1508:17 `< -> <=` would panic on `bytes[len]`).
        assert!(expand_res(ReaderOptions::default(), &[], "<!ENTITY %   ").is_err());
        // The same bound after a `SYSTEM` keyword with no following literal (1562:21 `< -> <=`).
        assert!(expand_res(ReaderOptions::default(), &[], "<!ENTITY % q SYSTEM   ").is_err());
        // The same bound after a `PUBLIC` public-id literal with no system literal (1571:25).
        assert!(
            expand_res(
                ReaderOptions::default(),
                &[],
                "<!ENTITY % q PUBLIC \"pid\"   "
            )
            .is_err()
        );

        // The recursion depth for a nested `%ref;` must strictly increase; `+ -> *` (1468:71)
        // keeps the depth at 0 so the entity-depth limit is never reached.
        let deep = ReaderOptions::default().with_max_entity_depth(1);
        assert!(
            expand_res(deep, &[("a", "%b;"), ("b", "deep")], "%a;").is_err(),
            "a nested PE reference past the depth limit must error (1468:71)"
        );
        // A reference in an entity value is expanded one level deeper than the value.
        let value = "<!ENTITY % q \"%r;\">";
        assert!(expand_res(deep, &[("r", "deep")], value).is_ok());
        assert!(
            expand_res(
                ReaderOptions::default().with_max_entity_depth(0),
                &[("r", "deep")],
                value
            )
            .is_err(),
            "an internal PE value expanded past the depth limit must error"
        );
    }

    #[test]
    fn mutation_survivors_coalesced_and_recover() {
        // parse_coalesced_text: with more input following the text run (a `<`), a *complete=false*
        // buffer must still emit the finished run rather than asking for more; `&& -> ||` on the
        // `run == rest.len() && !complete` guard (954:50) would return NeedMore.
        let mut p = Parser::new(ReaderOptions::default());
        assert!(matches!(
            p.next_event("<r>abc<x/></r>", true),
            Step::Event(_)
        )); // StartDocument
        assert!(matches!(
            must(p.parse_coalesced_text("abc<x/></r>", false)),
            Some(XmlEvent::Text(t)) if t.as_str() == "abc"
        ));

        // parse_content recover mode drops an unrecognised `<!...>` construct up to and including
        // its `>`; the advance `self.bump(rel + 1)` (786:50) must land exactly past the
        // `>`. An off-by-one leaves a stray `>`-adjacent byte that is re-read as text.
        let opts = ReaderOptions::default().with_recover(true);
        let events = run(opts, "<r><!FOO>hi</r>").expect("recover should succeed");
        let mut text = String::new();
        for event in &events {
            if let XmlEvent::Text(value) = event {
                text.push_str(value.as_str());
            }
        }
        assert_eq!(
            text, "hi",
            "recovered text must be exactly `hi`, got {text:?}"
        );
    }

    /// `validate_attribute_defaults_legal` test helper: whether a lone `AttDecl` of the given
    /// `att_type` with the given fixed/default `value` is rejected.
    fn defaults_legal_err(att_type: &str, value: &str) -> bool {
        let mut p = Parser::new(ReaderOptions::default());
        p.att_decls.push(AttDecl {
            element_full: Box::from("r"),
            element_qname: Atom::EMPTY,
            element: Atom::EMPTY,
            attribute_full: Box::from("a"),
            attribute_qname: Atom::EMPTY,
            attribute: Atom::EMPTY,
            value: Some(Box::from(value)),
            value_offset: None,
            fixed: false,
            is_id: false,
            tokenized: true,
            att_type: AttDecl::type_name(att_type),
            required: false,
            external: false,
        });
        p.validate_attribute_defaults_legal().is_err()
    }

    #[test]
    fn coverage_error_and_private_branch_edges() {
        let mut p = Parser::new(ReaderOptions::default());
        assert!(
            p.terminal_failure(ParseFailure::NeedMore)
                .is_unexpected_eof()
        );
        assert!(matches!(p.phase, crate::reader::phase::Phase::Done));
        let mut p = Parser::new(ReaderOptions::default());
        let error = p.terminal_failure(ParseFailure::NeedResource {
            public_id: None,
            system_id: Box::from("x.dtd"),
        });
        assert!(
            error
                .context()
                .unwrap_or_default()
                .contains("cannot supply one")
        );
        assert!(matches!(p.phase, crate::reader::phase::Phase::Done));

        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.read_name("\u{00d7} ", true).is_err());
        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.parse_pi("<?p:x?>", true).is_err());
        let mut p = Parser::new(ReaderOptions::default());
        assert!(
            p.parse_doctype("<!DOCTYPE r PUBLIC 'bad\t' 'sys'>", true)
                .is_err()
        );
        let p = Parser::new(ReaderOptions::default());
        assert!(
            p.check_entity_version("<?xml version='1.1' encoding='utf-8'?>x")
                .is_err()
        );

        let mut p = Parser::new(ReaderOptions::default());
        p.entity_budget.set(1_000);
        must(p.flatten_external_text("<!ENTITY % p 'a\rb'   >"));
        assert_eq!(p.param_entities[0].1.as_ref(), "a\nb");
        let mut p = Parser::new(ReaderOptions::default());
        p.entity_budget.set(1_000);
        assert!(p.parse_dtd_decls("<!BOGUS>", 0).is_err());
        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.parse_dtd_decls("x", 0).is_err());

        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.parse_entity_decl("<!ENTITY p:x 'v'>", true).is_err());
        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.parse_entity_decl("<!ENTITY e 'value'>", true).is_ok());
        let mut p = Parser::new(ReaderOptions::default());
        p.in_external_subset = true;
        assert!(p.parse_entity_decl("<!ENTITY e 'value'>", true).is_ok());
        assert_eq!(p.external_general_entities[0].as_ref(), "e");
        // Kills `first_declaration && self.in_external_subset` -> `||` (1752:42): declaring an
        // entity outside the external subset must never register it in
        // `external_general_entities`, even on its first (winning) declaration.
        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.parse_entity_decl("<!ENTITY e 'value'>", true).is_ok());
        assert_eq!((p.external_general_entities).len(), 0);
        let mut p = Parser::new(ReaderOptions::default());
        assert!(
            p.parse_entity_decl("<!ENTITY e SYSTEM 's'NDATA n>", true)
                .is_err()
        );
        let mut p = Parser::new(ReaderOptions::default());
        assert!(
            p.parse_notation_decl("<!NOTATION p:n SYSTEM 's'>", true)
                .is_err()
        );
        let mut p = Parser::new(ReaderOptions::default());
        assert!(
            p.parse_notation_decl("<!NOTATION n SYSTEM 's' junk>", true)
                .is_err()
        );

        let mut p = Parser::new(ReaderOptions::default());
        assert!(
            p.parse_external_id("PUBLIC 'bad\t' 's'", true, false)
                .is_err()
        );
        let mut p = Parser::new(ReaderOptions::default());
        assert_eq!(
            must(p.parse_external_id("PUBLIC 'id' 'sys'", true, true)),
            (Some(Box::from("id")), Some(Box::from("sys")))
        );
        let mut p = Parser::new(ReaderOptions::default());
        assert_eq!(
            must(p.parse_external_id("PUBLIC 'id' 'sys'", true, false)),
            (Some(Box::from("id")), Some(Box::from("sys")))
        );
        let p = Parser::new(ReaderOptions::default());
        assert!(p.validate_entity_value("%unterminated", true).is_err());

        let mut p = Parser::new(ReaderOptions::default());
        assert!(
            p.parse_attlist_decl("<!ATTLIST r a CDATA BOGUS>", true)
                .is_err()
        );
        let mut p = Parser::new(ReaderOptions::default());
        p.att_decls.push(AttDecl {
            element_full: Box::from("r"),
            element_qname: Atom::EMPTY,
            element: Atom::EMPTY,
            attribute_full: Box::from("a"),
            attribute_qname: Atom::EMPTY,
            attribute: Atom::EMPTY,
            value: Some(Box::from("one two")),
            value_offset: None,
            fixed: false,
            is_id: false,
            tokenized: true,
            att_type: AttDecl::type_name("ENTITIES"),
            required: false,
            external: false,
        });
        assert!(p.validate_attribute_defaults_legal().is_ok());

        // validate_attribute_defaults_legal: each typed arm must actually reject a malformed
        // default (deleting the arm falls through to the permissive `_ => true` catch-all, and
        // weakening the arm's inner `&&` to `||` is equally permissive whenever its first
        // conjunct is true).
        // Kills the "NMTOKEN" arm deletion (2077:17) and its `&&`->`||` (2079:35): an embedded
        // space is not a name char, so a single-token NMTOKEN default containing one must fail.
        assert!(defaults_legal_err("NMTOKEN", "a b"));
        // Kills the "NMTOKENS" arm deletion (2081:17) and its `&&`->`||` (2083:25): one invalid
        // token amongst otherwise-valid ones must still fail the whole default.
        assert!(defaults_legal_err("NMTOKENS", "ok not@valid"));
        // Kills the "IDREF" | "ENTITY" arm deletion (2085:17): a default starting with a digit
        // is not a valid Name.
        assert!(defaults_legal_err("ENTITY", "1bad"));
        // Kills the "IDREFS" | "ENTITIES" arm deletion (2086:17) and its `&&`->`||` (2087:47).
        assert!(defaults_legal_err("IDREFS", "ok 1bad"));
        // Kills the enumeration/NOTATION guard forced to `false` (2089:22), its `||`->`&&`
        // (2089:42), and the membership check's `==`->`!=` (2098:36): a default outside the
        // declared enumeration must fail.
        assert!(defaults_legal_err("(red|green)", "blue"));

        // validate_id_attributes: two `ID` attributes on *different* elements, with different
        // attribute names, must never conflict (XML 1.0 §3.3.1 only limits at most one ID
        // attribute *per element type*). Kills the "at most one ID attribute" conjunction's two
        // `&&`->`||` mutants (2151:21, 2152:21): either alone would make the guard fire whenever
        // just one of the three conditions holds, wrongly flagging this as a conflict.
        let mut p = Parser::new(ReaderOptions::default());
        p.att_decls.push(AttDecl {
            element_full: Box::from("r1"),
            element_qname: Atom::EMPTY,
            element: Atom::EMPTY,
            attribute_full: Box::from("a"),
            attribute_qname: Atom::EMPTY,
            attribute: Atom::EMPTY,
            value: None,
            value_offset: None,
            fixed: false,
            is_id: true,
            tokenized: true,
            att_type: AttDecl::type_name("ID"),
            required: false,
            external: false,
        });
        p.att_decls.push(AttDecl {
            element_full: Box::from("r2"),
            element_qname: Atom::EMPTY,
            element: Atom::EMPTY,
            attribute_full: Box::from("b"),
            attribute_qname: Atom::EMPTY,
            attribute: Atom::EMPTY,
            value: None,
            value_offset: None,
            fixed: false,
            is_id: true,
            tokenized: true,
            att_type: AttDecl::type_name("ID"),
            required: false,
            external: false,
        });
        assert!(p.validate_id_attributes().is_ok());
        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.read_att_type("NOTATION x", true).is_err());
        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.parse_enumeration("(a,b)", true, false).is_err());
        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.parse_enumeration("(a|a)", true, false).is_ok());
        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.parse_element_decl("<!ELEMENT r EMPTY>", true).is_ok());
        p.pos = 0;
        assert!(p.parse_element_decl("<!ELEMENT r ANY>", true).is_ok());

        let mut p = Parser::new(ReaderOptions::default());
        assert!(matches!(
            must(p.parse_contentspec("(  a)", true)),
            ContentModel::Children(_)
        ));
        // Kills the `(  #PCDATA)` whitespace-skip loop's `<`->`>` mutant (2354:17): without
        // skipping the leading whitespace, the peek at the byte right after `(` sees a space
        // (not `#`) and wrongly dispatches to `parse_cp` instead of `parse_mixed`.
        let mut p = Parser::new(ReaderOptions::default());
        assert!(matches!(
            must(p.parse_contentspec("(  #PCDATA)", true)),
            ContentModel::Mixed(_)
        ));
        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.parse_mixed("(bad)", true).is_err());
        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.parse_mixed("(#PCDATA bad)", true).is_err());
        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.parse_mixed("(#PCDATA|a|a)*", true).is_ok());
        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.read_quoted("x", true).is_err());
        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.parse_start_tag("<a>", true).is_ok());
        p.pos = 0;
        assert!(p.parse_end_tag("</a", true).is_err());
        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.parse_start_tag("<r 1bad='x'>", true).is_err());
        // Kills the `Err(_) if self.options.recover()` match guard forced to `true` (3098:35):
        // with `recover` actually `false`, an offending attribute-name start must abort parsing
        // immediately. A guard stuck at `true` would instead skip the single offending byte and
        // resume - and here that resumed scan finds a well-formed `a="v"` attribute preceded by
        // whitespace, so it would wrongly succeed instead of erroring.
        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.parse_start_tag("<r @ a=\"v\">", true).is_err());
    }

    #[test]
    fn coverage_validation_namespace_and_entity_edges() {
        let mut p =
            Parser::new(ReaderOptions::default().with_dtd(crate::stream::DtdPolicy::Validate));
        assert!(p.validate_element_start(Atom::XML, &[]).is_err());

        let mut p = Parser::new(ReaderOptions::default());
        assert!(
            p.validate_attribute_value(&att("ENTITIES"), "missing")
                .is_err()
        );
        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.validate_attribute_value(&att("NMTOKENS"), "").is_err());
        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.parse_start_tag("<r a='<'>", true).is_err());
        let mut p = Parser::new(ReaderOptions::default());
        assert!(p.parse_start_tag("<r p:='x'>", true).is_err());

        for xml in [
            "<r xmlns:p='http://www.w3.org/XML/1998/namespace'/>",
            "<r xmlns:p='http://www.w3.org/2000/xmlns/'/>",
            "<r xmlns='http://www.w3.org/XML/1998/namespace'/>",
        ] {
            let mut p = Parser::new(ReaderOptions::default());
            assert!(p.parse_start_tag(xml, true).is_err());
        }
        let mut p = Parser::new(ReaderOptions::default());
        p.doc_is_11 = true;
        assert!(p.parse_start_tag("<r xmlns:p=''/>", true).is_ok());
        let mut p = Parser::new(ReaderOptions::default());
        p.doc_is_11 = true;
        assert!(p.parse_start_tag("<p:r xmlns:p=''/>", true).is_err());

        let p = Parser::new(ReaderOptions::default().with_namespaces(false));
        assert_eq!(p.split_name("p:name"), Some((None, "p:name")));
        let mut p = Parser::new(ReaderOptions::default().with_namespaces(false));
        assert!(p.parse_start_tag("<p:r p:a='v'/>", true).is_ok());
        let mut p = Parser::new(ReaderOptions::default());
        let missing = p.interner.intern("missing");
        assert!(p.resolve_prefix(Some(missing)).is_err());
        // Kills the `p == Atom::XMLNS` match guard forced to `false` (3504:24): with the guard
        // disabled the `xmlns` prefix falls through to the general-prefix arm and (being
        // unbound) reports `UndeclaredPrefix` instead of the dedicated `WellFormedness` error
        // for reserved-prefix use.
        let p = Parser::new(ReaderOptions::default());
        let err = p.resolve_prefix(Some(Atom::XMLNS)).unwrap_err();
        assert!(err.is_well_formedness());

        let mut p =
            Parser::new(ReaderOptions::default().with_dtd(crate::stream::DtdPolicy::Validate));
        p.standalone = true;
        p.att_decls.push(AttDecl {
            element_full: Box::from("r"),
            element_qname: Atom::EMPTY,
            element: Atom::EMPTY,
            attribute_full: Box::from("a"),
            attribute_qname: Atom::EMPTY,
            attribute: Atom::EMPTY,
            value: None,
            value_offset: None,
            fixed: false,
            is_id: false,
            tokenized: true,
            att_type: AttDecl::type_name("NMTOKENS"),
            required: false,
            external: true,
        });
        assert!(p.parse_start_tag("<r a=' one  two '/>", true).is_err());
        let mut p = Parser::new(ReaderOptions::default());
        p.att_decls.push(AttDecl {
            element_full: Box::from("r"),
            element_qname: Atom::EMPTY,
            element: Atom::EMPTY,
            attribute_full: Box::from("a"),
            attribute_qname: Atom::EMPTY,
            attribute: Atom::EMPTY,
            value: None,
            value_offset: None,
            fixed: false,
            is_id: false,
            tokenized: true,
            att_type: AttDecl::type_name("NMTOKENS"),
            required: false,
            external: false,
        });
        let event = must(p.parse_start_tag("<r a=' one  two '/>", true));
        assert!(matches!(
            event,
            XmlEvent::StartElement { ref attributes, .. }
                if attributes[0].value.as_str() == "one two"
        ));

        let mut p = Parser::new(ReaderOptions::default());
        p.entity_budget.set(1_000);
        assert!(p.collect_entity_events_vec("<a>", "e").is_err());
        let events = must(p.collect_entity_events_vec("<?pi?><!--x-->", "e"));
        assert!(matches!(
            events[0].event,
            XmlEvent::ProcessingInstruction { .. }
        ));
        assert!(matches!(events[1].event, XmlEvent::Comment(_)));
        assert_eq!(
            must(p.include_entity_char_refs("&named;&", false)),
            "&named;&"
        );
        assert_eq!(must(p.include_entity_char_refs("&amp;", false)), "&amp;");
        assert_eq!(
            must(p.include_entity_char_refs("&#65;&named;", false)),
            "A&named;"
        );
        // Kills the `preserve_line_separators && matches!(ch, '\u{85}' | '\u{2028}')` guard's
        // `&&`->`||` mutant (4196:45): with `preserve_line_separators = false`, a NEL numeric
        // character reference must be decoded to the literal character, not kept verbatim as
        // reference text (which the `||` mutant would do, since `matches!` alone is `true`).
        assert_eq!(must(p.include_entity_char_refs("&#133;", false)), "\u{85}");

        let mut p = Parser::new(ReaderOptions::default());
        p.standalone = true;
        p.external_general_entities.push(Box::from("ext"));
        let mut out = String::new();
        assert!(
            p.expand_entity("ext", &mut out, 0, &mut Vec::new())
                .is_err()
        );
        // Kills the standalone/externally-declared-entity guard's `&&`->`||` (4301:13) and its
        // membership check's `==`->`!=` (4304:37):
        // - 4301:13: with `standalone = false`, referencing an entity that merely happens to be
        //   in `external_general_entities` must succeed using its known replacement text (the
        //   `||` mutant would reject it outright, since `standalone` isn't even consulted).
        // - 4304:37: with `standalone = true` and the referenced entity actually declared
        //   externally, the reference must be rejected *before* its replacement text is used
        //   (the `!=` mutant only fires for a *different*, non-matching name, so with a single
        //   matching entry present it never rejects and instead expands the entity normally).
        let mut p = Parser::new(ReaderOptions::default());
        p.external_general_entities.push(Box::from("ext"));
        p.entities.push((Box::from("ext"), Box::from("v")));
        out.clear();
        p.entity_budget.set(10);
        assert!(p.expand_entity("ext", &mut out, 0, &mut Vec::new()).is_ok());
        assert_eq!(out, "v");
        p.standalone = true;
        out.clear();
        p.entity_budget.set(10);
        assert!(
            p.expand_entity("ext", &mut out, 0, &mut Vec::new())
                .is_err()
        );
        let mut p = Parser::new(ReaderOptions::default());
        p.entities.push((Box::from("loop"), Box::from("x")));
        assert!(
            p.expand_entity("loop", &mut out, 0, &mut vec![String::from("loop")],)
                .is_err()
        );
        let mut p = Parser::new(ReaderOptions::default());
        assert!(
            p.expand_entity("missing", &mut out, 0, &mut Vec::new())
                .is_err()
        );
        let mut p = Parser::new(ReaderOptions::default());
        p.entities.push((Box::from("lt"), Box::from("<")));
        assert!(p.expand_entity("lt", &mut out, 0, &mut Vec::new()).is_ok());
        p.entities.push((Box::from("bad"), Box::from("<")));
        assert!(
            p.expand_entity("bad", &mut out, 0, &mut Vec::new())
                .is_err()
        );
        assert!(run(ReaderOptions::default(), "<").is_err());
    }

    #[test]
    fn pending_is_buffered_handles_coalesce_and_mixed_pending_events() {
        let mut no_coalesce =
            Parser::new(ReaderOptions::default().with_coalesce_character_data(false));
        no_coalesce
            .pending
            .push_back(XmlEvent::Text(XmlText::Owned(Box::from("a"))).into());
        assert!(no_coalesce.next_event_is_buffered(""));

        let mut non_text_front =
            Parser::new(ReaderOptions::default().with_coalesce_character_data(true));
        non_text_front
            .pending
            .push_back(XmlEvent::EndDocument.into());
        assert!(non_text_front.next_event_is_buffered(""));

        let mut mixed = Parser::new(ReaderOptions::default().with_coalesce_character_data(true));
        mixed
            .pending
            .push_back(XmlEvent::Text(XmlText::Owned(Box::from("a"))).into());
        assert!(!mixed.next_event_is_buffered(""));
        mixed.pending.push_back(XmlEvent::EndDocument.into());
        assert!(mixed.next_event_is_buffered(""));
    }

    #[test]
    fn start_tag_and_word_assisted_name_boundaries() {
        // Kills `i += 2` after `:` in `read_start_tag_name`: with namespaces disabled, `<p:/>`
        // and `<p: a="1"/>` are valid XML 1.0 start tags named `"p:"`, whereas skipping 2 bytes
        // swallows `/` or ` ` into the element name.
        let mut p_attr = Parser::new(ReaderOptions::default().with_namespaces(false));
        assert!(matches!(
            p_attr.parse_start_tag("<p: a=\"1\"/>", true),
            Ok(XmlEvent::StartElement { name, attributes, .. })
                if p_attr.interner.resolve(name.local) == "p:" && attributes.len() == 1
        ));
        let mut p_empty = Parser::new(ReaderOptions::default().with_namespaces(false));
        assert!(matches!(
            p_empty.parse_start_tag("<p:/>", true),
            Ok(XmlEvent::StartElement { name, .. })
                if p_empty.interner.resolve(name.local) == "p:"
        ));

        // Kills `while i > fast_end` in `read_name`: a 3-byte NameStartChar at EOF with
        // `max_name_len == 1` has `i = 3 > fast_end = 2`, which must return ResourceLimit
        // instead of panicking on `bytes[3]`.
        let mut p = Parser::new(ReaderOptions::default().with_max_name_len(1));
        assert!(matches!(
            p.read_name("\u{4E00}", true),
            Err(ParseFailure::Error(e)) if e.category() == crate::ErrorCategory::ResourceLimit
        ));

        // Kills L1912 `i >= max_end` and L1939-1940 `cond.always_false` / `loop.break_to_continue` /
        // `loop.delete_break`: 30 ASCII bytes + 2-byte `'é'` reaches `i = 30 == max_end`, then
        // `i = 32 > scan_limit = 31`, which must break and return ResourceLimit without panicking
        // on `&bytes[32..31]` or truncating at 30.
        let over_by_unicode = format!("{}é>", "a".repeat(30));
        let mut p = Parser::new(ReaderOptions::default().with_max_name_len(30));
        assert!(matches!(
            p.read_name(&over_by_unicode, true),
            Err(ParseFailure::Error(e)) if e.category() == crate::ErrorCategory::ResourceLimit
        ));

        // Kills L1939 `i >= max_end`: 28 ASCII bytes + 2-byte `'é'` lands on `i = 30 == max_end`,
        // followed by `'a'` (31 bytes total > max_name_len 30), which must continue and reject.
        let exact_unicode_then_ascii = format!("{}éa>", "a".repeat(28));
        let mut p = Parser::new(ReaderOptions::default().with_max_name_len(30));
        let err = p.read_name(&exact_unicode_then_ascii, true).unwrap_err();
        assert!(matches!(
            err,
            ParseFailure::Error(e) if e.category() == crate::ErrorCategory::ResourceLimit
        ));
    }
}
