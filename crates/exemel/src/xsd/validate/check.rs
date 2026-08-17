//! Validate an instance document (as a DOM) against a compiled [`Schema`].

mod address_map;
mod automaton_symbols;
mod calendar_value;
mod content_automaton;
mod content_children;
mod content_model;
mod duration_value;
mod element_content;
mod element_validation;
mod enumeration_keys;
mod facets;
mod field_type_cache;
mod helpers;
mod identity_constraints;
mod identity_contexts;
mod identity_diagnostic_field;
mod inherited_default;
mod inherited_defaults;
mod inherited_defaults_view;
mod list_enumeration_keys;
#[cfg(all(feature = "std", feature = "internal-bench"))]
mod model_diagnostics;
mod name_step_fields;
mod namespace_context_guard;
mod ordered_value;
mod preparation;
mod prepared_ordered_range;
mod reach_positions;

mod reference_links;
mod schema_checks;
#[cfg(test)]
mod scope_probe;
mod substitution_verdicts;
mod uniform_repeat;
mod union_memo;
mod value_constraints;
mod vec_scratch;
mod wildcards;
mod xsi_derivation_verdict;
mod xsi_type;

use super::expanded_key::ExpandedKey;
use super::is_xsi_attribute;
use super::secure_collections::{Map, Set, set_with_capacity};
use crate::U64Cell;
#[cfg(test)]
use crate::dom::{LegacyNavigator, LegacyNavigatorExt};
use address_map::AddressMap;
#[cfg(test)]
use content_model::check_upa;
pub(super) use content_model::schema_upa_errors;
use content_model::{FlattenedModel, group_is_empty};
use enumeration_keys::EnumerationKeys;
pub(super) use facets::BigDecimal;
pub(super) use facets::apply_white_space;
pub(super) use facets::canonical_decimal;
#[cfg(test)]
use facets::check_range;
pub(super) use facets::{
    PATTERN_STEP_LIMIT, PatternFailure, RangeFailure, builtin_white_space, check_digits,
    check_length, check_patterns_with, check_range_with_work, effective_white_space, value_length,
};
use facets::{canonical_atomic, canonical_context_free, split_xml_whitespace, value_equal};
pub(super) use facets::{compare_ordered, is_decimal_family};
use helpers::*;
use identity_constraints::UniqueIdentityField;
use identity_contexts::IdentityContexts;
use inherited_defaults::InheritedDefaults;
use list_enumeration_keys::ListEnumerationKeys;
#[cfg(all(feature = "std", feature = "internal-bench"))]
pub(in crate::xsd) use model_diagnostics::model_vector_slack;
pub(super) use preparation::Preparation;
pub(in crate::xsd::validate) use prepared_ordered_range::PreparedOrderedRange;
pub(super) use reference_links::ReferenceLinks;
#[cfg(test)]
pub(super) use schema_checks::schema_errors;
pub(super) use schema_checks::schema_errors_with_budget;
#[cfg(test)]
use schema_checks::*;
use uniform_repeat::UniformRepeat;
use xsi_derivation_verdict::XsiDerivationVerdict;

use super::built_in::BuiltIn;

use super::model::{
    AttributeDecl, ComplexType, Compositor, ConstraintKind, Content, DerivationMethod,
    DerivationSet, ElementDecl, EnumerationValue, Group, IdKind, IdentityConstraint, MaxOccurs,
    OpenContent, Particle, ProcessContents, SimpleRef, SimpleType, SimpleVariety, Term, TypeDef,
    TypeRef, WhiteSpace, Wildcard, WildcardNs,
};

use super::regex::MatchScratch;
use super::schema::Schema;
use super::type_info_memo::TypeInfoMemo;
use super::validation_errors::{ValidationError, ValidationErrorCategory};

use super::schema::expanded_key;
use crate::xsd::convert::collapse_whitespace;

use alloc::collections::{BTreeMap, BTreeSet};

use alloc::borrow::Cow;
use alloc::boxed::Box;

use alloc::format;

use alloc::rc::Rc;
use alloc::sync::Arc;

use alloc::string::{String, ToString};

use alloc::vec;

use alloc::vec::Vec;

use compact_str::CompactString;

use smallvec::SmallVec;

use core::cell::{Cell, RefCell};

use core::fmt;

use core::mem;

use crate::{NodeKind, local_name};

use crate::dom::{Navigator, NodeHandle, NodeRef};

use crate::xpath::{Context, MaterializationBudget, NodeTypes, TypeChain, Value, XPath};

use crate::xsd::{XSD_NS, XSI_NS};
use core::ptr;

#[cfg(test)]
// Count scope comparisons without changing the production key representation.
use scope_probe::ScopeProbe as ScopeHandle;
#[cfg(not(test))]
type ScopeHandle = NodeHandle;

/// Identity-constraint key tuples indexed by constraint name and activation scope.
type KeyTables = Map<(CompactString, ScopeHandle), Vec<Vec<UniqueIdentityField>>>;

type XsiDerivationEntries =
    BTreeMap<CompactString, BTreeMap<CompactString, [Option<XsiDerivationVerdict>; 4]>>;

type ContentChild<'a> = (NodeHandle, &'a str, CompactString);

/// A deferred keyref check: `(refer, name, scope_node, tuples, path)`.
type PendingKeyRef = (
    CompactString,
    CompactString,
    NodeHandle,
    Vec<Vec<UniqueIdentityField>>,
    String,
);

type OccurrenceMaxima = BTreeMap<CompactString, Option<u32>>;

#[path = "reference_memo.rs"]
mod reference_memo;
use reference_memo::ReferenceMemo;

type NamedTypeCacheEntry = (Option<Arc<str>>, CompactString, ResolvedType);
type AttributeTypeCacheEntry = (Arc<str>, Option<Arc<str>>, Arc<super::TypeInfo>);

/// A lazily-rendered element path (`/a/b/c`) threaded through validation as the error-message
/// prefix. Each level borrows its parent path plus the child's name, so a valid element — which
/// formats no error and descends no further — materializes no string at all. Only an actual `err`
/// (or a deferred check that must own its path) renders it through `Display`. The path was
/// otherwise `format!`-ed once per validated element, a cost that scales with the unbounded
/// document node count.
#[derive(Clone, Copy)]
enum Path<'a> {
    /// The document element: renders as `/{name}`.
    Root(&'a str),
    /// A child named `name` of `parent`: renders as `{parent}/{name}`.
    Child(&'a Self, &'a str),
}

impl fmt::Display for Path<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Root(name) => write!(f, "/{name}"),
            Self::Child(parent, name) => write!(f, "{parent}/{name}"),
        }
    }
}

pub(super) struct Checker<'a, N: Navigator + ?Sized> {
    schema: &'a Schema,
    doc: &'a N,
    /// Instance findings, in discovery order. Schema findings are added only when the report is built.
    pub(super) entries: Vec<ValidationError>,
    /// Cumulative bytes of paths and messages recorded in [`Self::entries`].
    diagnostic_bytes: usize,
    /// Whether non-resource-limit diagnostics have been capped for this run.
    diagnostics_truncated: bool,
    xpath_budget: MaterializationBudget,
    /// The validation work allowance left, shared with [`Self::xpath_budget`].
    validation_work: Arc<U64Cell>,
    identity_equality_depth_limit: usize,
    identity_budget: super::identity_budget::IdentityBudget,
    automaton_build_work: Cell<usize>,
    automaton_table_entries: Cell<usize>,
    xpath_failure: RefCell<Option<crate::Error>>,
    resource_failure: Option<ValidationError>,
    /// When `Some`, PSVI type annotations are recorded as each node is validated.
    psvi: Option<super::Psvi>,
    /// Expanded keys of the element declarations in the content model currently being matched,
    /// used to resolve an element wildcard's `notQName="##definedSibling"` exclusion. Saved and
    /// restored around each nested [`Self::check_content_model`] so it always reflects the enclosing
    /// content model. `None` outside any content model, which reads as the empty set.
    sib_names: Option<Arc<BTreeSet<String>>>,
    /// Roots of subtrees matched by a `skip` content wildcard. These
    /// elements are not ·assessed·, so identity-constraint selectors/fields must not select into
    /// them (XSTS Wild/wild103, wild104).
    skipped_subtrees: BTreeSet<NodeHandle>,
    /// Undeclared lax-wildcard elements assessed against the ur-type, for identity fields.
    /// Elements matched by a `lax` wildcard with no global declaration: assessed against
    /// `xs:anyType`.
    lax_elements: BTreeSet<NodeHandle>,
    /// Attribute nodes admitted only by a `skip` or undeclared `lax` attribute wildcard: they have
    /// no declared simple type, so an identity-constraint field must not select them (XSTS
    /// `IdentityConstraint_w3c`/idZ015). The stored [`ProcessContents`] records whether the wildcard
    /// was `skip` or `lax` so diagnostics name the actual cause.
    skipped_attributes: BTreeMap<NodeHandle, ProcessContents>,
    /// Nesting count of active elements being validated that declare at least one identity
    /// constraint. While nonzero, element assessment records `(ResolvedType, default_or_fixed)` in
    /// [`Self::assessed_elements`] so identity-constraint field typing and defaults use the actual
    /// assessed declaration (local before global, honoring parent `xsi:type` and CTA).
    active_identity_scopes: usize,
    /// Assessed `(ResolvedType, default_or_fixed)` per element handle while inside an active
    /// identity-constraint scope.
    assessed_elements: Map<NodeHandle, (ResolvedType, Option<EnumerationValue>)>,
    /// Document-wide key/unique tuple tables indexed by constraint name and activation scope
    /// (W3C XSD §3.11.5; XSTS `IdentityConstraint_w3c`/idZ008, sunData `IdentityTestSuite`/004).
    global_key_sets: KeyTables,
    /// The `XPath` contexts of each identity constraint, keyed by its address. Created by the
    /// first identity constraint assessed.
    identity_contexts: Option<Box<AddressMap<usize, Rc<IdentityContexts>>>>,
    /// Deferred keyref checks: `(refer, name, scope_node, tuples, path)`.
    pending_keyrefs: Vec<PendingKeyRef>,
    /// Every `xs:ID` value seen in the document, used to resolve `xs:IDREF`/`xs:IDREFS` references
    /// against (XSTS saxonData/Id, idIDREF).
    /// The owning element each `xs:ID` value is bound to. XSD 1.1 permits the *same* ID value to be
    /// bound by more than one ID attribute/child of a *single* element, but a value bound by two
    /// *different* elements is a duplicate-ID error (saxon `Id` id001–: "two IDs on the same element
    /// can have the same value" vs "same ID on two different elements"; XSD 1.1 §3.16 cvc-id.2).
    id_owner: Map<CompactString, NodeHandle>,
    /// Deferred `xs:IDREF`/`xs:IDREFS` references `(value, path)`: each must match a declared ID
    /// once the whole document has been scanned.
    idref_refs: Vec<(CompactString, NodeHandle)>,
    /// Stack of XSD 1.1 inherited attribute nodes contributed by ancestor elements (attributes whose
    /// declaration is `inheritable="true"`), consulted when evaluating `xs:assert` / conditional
    /// type assignment `XPath` on a descendant (§3.4.4.4).
    inherited_attrs: Vec<NodeHandle>,
    /// The defaulted inheritable attributes whose handles [`Self::inherited_attrs`] holds.
    /// Created by the first one.
    inherited_defaults: Option<Box<InheritedDefaults>>,
    /// PSVI type derivation chains (atomic type local names, or `["untypedAtomic"]` for complex/mixed
    /// content) for each validated element/attribute node, supplied to `xs:assert` `XPath` for
    /// `instance of`. Populated only when the schema contains assertions.
    ///
    /// Held behind an [`Arc`] so each assertion's [`Context`] shares the map instead of copying it.
    /// The map grows by one entry per node assessed, so copying it per assertion would make
    /// validating a document with a repeated assertion quadratic in the element count.
    /// Created on the first recorded node, so a schema without assertions never allocates it.
    node_types: Option<Arc<NodeTypes>>,
    /// Whether to populate [`Self::node_types`] (true iff the schema declares any `xs:assert`).
    collect_node_types: bool,
    /// Memoized [`FlattenedModel`]s keyed by content-model `Group` address. A `Group` lives in the
    /// schema (named types) or in an `Arc`-shared inline type whose allocation the schema keeps alive
    /// for `'a`, so its address is stable for the checker's lifetime; the flatten result is a pure
    /// function of it. Avoids re-flattening (and re-cloning every `ElementDecl`, re-allocating every
    /// expanded key) the same content model once per element that uses it.
    flatten_cache: RefCell<AddressMap<usize, Arc<FlattenedModel>>>,
    uniform_repeat_cache: RefCell<AddressMap<usize, Option<UniformRepeat>>>,
    /// Memoized [`Checker::collect_restriction_base_decls`] results, keyed by the address of the
    /// schema-owned `ComplexType` (stable for the checker's lifetime, as with [`Self::flatten_cache`]).
    /// The wildcard-shadowed base-declaration set is a pure function of the type, otherwise recomputed
    /// — and every [`ElementDecl`] in it re-cloned — once per instance element of that type.
    restriction_base_cache: RefCell<AddressMap<usize, Arc<BTreeMap<String, ElementDecl>>>>,
    /// Memoized compiled `XPath`s for complex `xs:assert` tests, simple-type `xs:assertion` tests,
    /// `xs:alternative` tests, and identity-constraint selectors and fields, keyed by expression
    /// text.
    ///
    /// These are evaluated once per instance element/value, and compiling parses and optimizes an
    /// AST, so without this the same fixed expression is rebuilt for every occurrence it applies
    /// to.
    ///
    /// The key is the expression text rather than its address because assessment can clone
    /// declarations and later reuse a freed expression buffer for different text. Address-keying
    /// is sound only when every expression is schema-owned for the checker's full lifetime (XSTS
    /// 1.1 CTA/cta0014).
    ///
    /// Compile failures are not memoized so each declaration site reports its own error.
    xpath_cache: RefCell<BTreeMap<Box<str>, Arc<XPath>>>,
    regex_scratch: RefCell<MatchScratch>,
    schema_namespaces: RefCell<Option<crate::xpath::SharedNamespaces>>,
    /// Canonicalized `enumeration` keys keyed by the stable allocation address of the owning
    /// schema `SimpleType`. Namespace-sensitive QName/NOTATION types bypass this cache because
    /// their keys depend on the instance node's in-scope namespace bindings.
    atomic_enumeration_cache: RefCell<AddressMap<usize, Rc<EnumerationKeys>>>,
    list_enumeration_cache: RefCell<AddressMap<usize, Rc<ListEnumerationKeys>>>,
    union_enumeration_cache: RefCell<AddressMap<usize, Rc<Vec<EnumerationKeys>>>>,
    /// Memo for [`Checker::union_member_matches`], keyed by `(member identity, context, value)`.
    union_cache: RefCell<union_memo::UnionMemo>,
    union_context_cache: RefCell<AddressMap<usize, (Arc<SimpleType>, bool)>>,
    xsi_derivation_cache: RefCell<XsiDerivationEntries>,
    xsi_derivation_entries: Cell<usize>,
    child_scratch: Rc<RefCell<Vec<Vec<ContentChild<'a>>>>>,
    all_counts_scratch: Rc<RefCell<Vec<Vec<u32>>>>,
    /// Flattened particles for schema-owned `xs:all` groups, keyed by stable group address.
    all_particles_cache: RefCell<AddressMap<usize, Arc<content_model::AllParticles>>>,
    /// Maximum declared occurrences by expanded name for groups assessed with open content.
    open_content_max_cache: RefCell<AddressMap<usize, Arc<OccurrenceMaxima>>>,
    /// Lazily-populated `Arc<SimpleType>` per built-in atomic type, keyed by its resolved
    /// `(BuiltIn, IdKind)`. Built-ins are absent from the schema's type tables, so resolving one
    /// otherwise constructs a fresh `SimpleType` and `Arc` per validated node that references it;
    /// the cost is paid once per node and scales with the (unbounded) document node count. Sharing
    /// one `Arc` per built-in makes resolution an `Arc::clone`.
    builtin_cache: RefCell<AddressMap<(BuiltIn, IdKind), Arc<SimpleType>>>,
    /// Type derivation chains recorded in [`Self::node_types`], keyed by atomic built-in, or by
    /// `None` for `untypedAtomic`. Every node of a type shares one chain.
    type_chains: RefCell<AddressMap<Option<BuiltIn>, TypeChain>>,
    /// Resolved `xs:`/`xsd:` simple types, keyed by reference address and guarded by the spelling
    /// so an address reused by a temporary clone cannot return a stale type. Stable declarations
    /// avoid repeating built-in resolution for every instance node; one-shot custom references
    /// avoid paying to populate a cache they do not reuse.
    named_simple_cache: RefCell<ReferenceMemo<(Arc<str>, Arc<SimpleType>)>>,
    /// Resolved XSD built-in element type references. The stored expanded name guards
    /// pointer-address reuse by cloned or temporary declarations, as with
    /// [`Self::named_simple_cache`]; one-shot custom references bypass the cache.
    named_type_cache: RefCell<ReferenceMemo<NamedTypeCacheEntry>>,
    /// PSVI annotations for named attribute types, keyed by the type reference address and guarded
    /// by its spelling, so every attribute of one declaration shares one annotation.
    attribute_type_cache: AddressMap<usize, AttributeTypeCacheEntry>,
    /// The PSVI annotation shared by attributes of anonymous simple types.
    anonymous_attribute_type: Option<Arc<super::TypeInfo>>,
    element_type_memo: Option<TypeInfoMemo>,
    /// The ur-type `xs:anyType`, built once and shared. It is otherwise reconstructed per
    /// `anyType`/implicit-any/lax-wildcard element, again a per-node cost that scales with the
    /// document. Empty until the first element that needs it (zero cost for schemas that never do).
    ur_any_cache: RefCell<Option<Arc<ComplexType>>>,
    /// See [`Self::resolve_field_element_type`].
    field_type_memo: RefCell<FieldTypeMemo>,
    /// See [`Self::declared_field_type`].
    declared_type_memo: RefCell<DeclaredTypeMemo>,
    /// Per-particle match counts of the direct element sequences being assessed, used as a stack:
    /// each nested sequence appends its counts and truncates them away before returning.
    direct_counts: SmallVec<[u32; 16]>,
    /// Declaration indexes of the children that content automata are assessing, used as a stack
    /// in the same way as [`Self::direct_counts`].
    automaton_decls: SmallVec<[u32; 16]>,
    automaton_symbols: automaton_symbols::AutomatonSymbols,
    /// The step budget of each uniform-repeat content-model match.
    uniform_repeat_steps: u32,
    /// Current [`Self::check_element`] native recursion depth. General validation is capped at
    /// [`MAX_NATIVE_VALIDATION_DEPTH`]; the iterative plain-recursive-tree path can safely use the
    /// larger [`MAX_VALIDATION_DEPTH`] ceiling.
    depth: usize,
}

/// The resource-limit context for an exhausted validation work allowance.
pub(super) const VALIDATION_WORK_LIMIT: &str = "XSD validation work limit exceeded";

/// Maximum non-resource-limit instance diagnostics recorded per validation run.
const MAX_DIAGNOSTIC_ENTRIES: usize = 1024;

/// Maximum cumulative bytes of diagnostic paths and messages recorded per validation run.
const MAX_DIAGNOSTIC_BYTES: usize = 1024 * 1024;

/// How many identity-field element types [`Checker::resolve_field_element_type`] remembers.
const FIELD_TYPE_MEMO_SLOTS: usize = 4;

/// Recently resolved identity-field element types, least recently used first.
type FieldTypeMemo = SmallVec<[(NodeHandle, Option<ResolvedType>); FIELD_TYPE_MEMO_SLOTS]>;

/// How many element declaration lookups [`Checker::declared_field_type`] remembers.
const DECLARED_TYPE_MEMO_SLOTS: usize = 8;

#[cfg(test)]
std::thread_local! {
    static ROOT_DECLARATION_COPIES: Cell<usize> = const { Cell::new(0) };
    static IDREF_PATH_CAPACITY: Cell<usize> = const { Cell::new(0) };
    static KEYREF_MEMBERSHIP_BUILDS: Cell<usize> = const { Cell::new(0) };
}

/// Recent element declaration lookups by containing type (`None` for the global declarations)
/// and instance name, oldest first, with the declared type that each found.
type DeclaredTypeMemo = Vec<(
    Option<Arc<ComplexType>>,
    crate::ExpandedName,
    Option<ResolvedType>,
)>;

/// Maximum instance element-nesting depth accepted by the iterative recursive-tree path.
const MAX_VALIDATION_DEPTH: usize = 1024;

/// Maximum nesting sent through the general recursive validator.
///
/// Debug builds on Windows use enough stack per validation level that the test harness's native
/// stack can be exhausted well before [`MAX_VALIDATION_DEPTH`]. Plain self-recursive element trees
/// use an iterative path up to that public ceiling; all other shapes fail closed at this lower
/// bound.
const MAX_NATIVE_VALIDATION_DEPTH: usize = 256;

impl<'a, N: Navigator + ?Sized> Checker<'a, N> {
    pub(super) fn new(schema: &'a Schema, doc: &'a N) -> Self {
        let validation_work = Arc::new(U64Cell::new(schema.validation_work_limit));
        Self {
            schema,
            doc,
            entries: Vec::new(),
            // #[gamma::skip(literal.int_increment, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
            diagnostic_bytes: 0,
            diagnostics_truncated: false,
            xpath_budget: MaterializationBudget::default()
                .with_operation_work_budget(Arc::clone(&validation_work), VALIDATION_WORK_LIMIT),
            validation_work,
            xpath_failure: RefCell::new(None),
            resource_failure: None,
            psvi: None,
            sib_names: None,
            skipped_subtrees: BTreeSet::new(),
            lax_elements: BTreeSet::new(),
            skipped_attributes: BTreeMap::new(),
            active_identity_scopes: 0,
            assessed_elements: Map::default(),
            global_key_sets: Map::default(),
            identity_contexts: None,
            pending_keyrefs: Vec::new(),
            id_owner: Map::default(),
            idref_refs: Vec::new(),
            inherited_attrs: Vec::new(),
            inherited_defaults: None,
            node_types: None,
            collect_node_types: schema.preparation.collect_node_types.unwrap_or_else(|| {
                schema
                    .complex_types_ns
                    .values()
                    .any(|ct| ct_declares_assert(ct))
                    || schema.elements.values().any(el_declares_assert)
            }),
            flatten_cache: RefCell::new(AddressMap::default()),
            uniform_repeat_cache: RefCell::new(AddressMap::default()),
            restriction_base_cache: RefCell::new(AddressMap::default()),
            xpath_cache: RefCell::new(BTreeMap::new()),
            regex_scratch: RefCell::new(MatchScratch::default()),
            atomic_enumeration_cache: RefCell::new(AddressMap::default()),
            schema_namespaces: RefCell::default(),
            list_enumeration_cache: RefCell::new(AddressMap::default()),
            union_enumeration_cache: RefCell::new(AddressMap::default()),
            union_cache: RefCell::new(union_memo::UnionMemo::new()),
            union_context_cache: RefCell::new(AddressMap::default()),
            xsi_derivation_cache: RefCell::new(BTreeMap::new()),
            xsi_derivation_entries: Cell::new(0),
            child_scratch: Rc::new(RefCell::new(Vec::new())),
            all_counts_scratch: Rc::new(RefCell::new(Vec::new())),
            all_particles_cache: RefCell::new(AddressMap::default()),
            open_content_max_cache: RefCell::new(AddressMap::default()),
            builtin_cache: RefCell::new(AddressMap::default()),
            type_chains: RefCell::new(AddressMap::default()),
            named_simple_cache: RefCell::new(ReferenceMemo::new()),
            attribute_type_cache: AddressMap::default(),
            anonymous_attribute_type: None,
            element_type_memo: None,
            named_type_cache: RefCell::new(ReferenceMemo::new()),
            ur_any_cache: RefCell::new(None),
            field_type_memo: RefCell::new(SmallVec::new()),
            declared_type_memo: RefCell::new(Vec::new()),
            direct_counts: SmallVec::new(),
            automaton_decls: SmallVec::new(),
            automaton_symbols: automaton_symbols::AutomatonSymbols::default(),
            uniform_repeat_steps: content_model::MAX_REACH_STEPS,
            identity_equality_depth_limit: 256,
            identity_budget: super::identity_budget::IdentityBudget::new(schema),
            automaton_build_work: Cell::new(usize::MAX),
            automaton_table_entries: Cell::new(usize::MAX),
            depth: 0,
        }
    }

    /// Charge validation work to the shared `work` allowance instead of a fresh one.
    pub(super) fn with_validation_work(mut self, work: Arc<U64Cell>) -> Self {
        self.xpath_budget = MaterializationBudget::default()
            .with_operation_work_budget(Arc::clone(&work), VALIDATION_WORK_LIMIT);
        // #[gamma::skip(stmt.delete_assign, tag="equivalent", reason="The only production caller chains this on Checker::new, whose identity_contexts is None; no constraint can have populated the cache before this consuming builder.")]
        self.identity_contexts = None;
        self.validation_work = work;
        self
    }

    /// Like [`Self::new`] but records PSVI type annotations (retrieve with [`Self::take_psvi`]).
    pub(super) fn new_with_psvi(schema: &'a Schema, doc: &'a N) -> Self {
        let mut checker = Self::new(schema, doc);
        checker.psvi = Some(super::Psvi::for_document(doc));
        checker
    }

    /// Take the collected PSVI annotations (empty if PSVI recording was not enabled).
    pub(super) fn take_psvi(&mut self) -> super::Psvi {
        let mut annotations = self.psvi.take().unwrap_or_default();
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Psvi::finish only shrinks storage and converts dense element storage to an equivalent sparse map; it preserves every node/type annotation and lookup result.")]
        annotations.finish();
        annotations
    }

    pub(super) fn swap_match_scratch(&mut self, scratch: &mut MatchScratch) {
        mem::swap(self.regex_scratch.get_mut(), scratch);
    }

    pub(super) fn swap_all_counts_scratch(&self, scratch: &mut Vec<Vec<u32>>) {
        mem::swap(&mut *self.all_counts_scratch.borrow_mut(), scratch);
    }

    pub(super) fn xpath_context(&self) -> Context {
        Context::new().with_materialization_budget(&self.xpath_budget)
    }

    pub(super) fn restore_resource_failure(&mut self) {
        if self.resource_failure.is_none()
            && let Some(error) = self.xpath_failure.get_mut().take()
        {
            self.resource_failure = Some(ValidationError::instance_message(
                ValidationErrorCategory::ResourceLimit,
                error.to_string(),
            ));
        }
        if let Some(error) = &self.resource_failure
            && !self
                .entries
                .iter()
                .any(|entry| entry.category() == ValidationErrorCategory::ResourceLimit)
        {
            self.entries.push(error.clone());
        }
    }

    fn resource_failed(&self) -> bool {
        self.resource_failure.is_some() || self.xpath_failure.borrow().is_some()
    }

    fn record_xpath_failure(&self, error: &crate::Error) {
        // Union probes may discard ordinary value mismatches, but not operational failures.
        if error.category() == crate::ErrorCategory::ResourceLimit {
            self.xpath_failure
                .borrow_mut()
                .get_or_insert_with(|| error.clone());
        }
    }

    fn charge_validation_work(&self, cost: u64) -> bool {
        let available = self.validation_work.get();
        if available < cost {
            self.validation_work.set(0);
            self.record_xpath_failure(
                &crate::Error::resource_limit(crate::Position::START)
                    .with_context(VALIDATION_WORK_LIMIT),
            );
            // #[gamma::skip(literal.bool_flip, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is false, identical to returning false")]
            return false;
        }
        self.validation_work.set(available - cost);
        true
    }

    fn xpath_error_category(
        error: &crate::Error,
        otherwise: ValidationErrorCategory,
    ) -> ValidationErrorCategory {
        if error.category() == crate::ErrorCategory::ResourceLimit {
            ValidationErrorCategory::ResourceLimit
        } else {
            otherwise
        }
    }

    fn err(
        &mut self,
        category: super::ValidationErrorCategory,
        path: impl fmt::Display,
        msg: &str,
    ) {
        if self.resource_failure.is_some()
            || (self.xpath_failure.borrow().is_some()
                && category != ValidationErrorCategory::ResourceLimit)
        {
            return;
        }
        if category != ValidationErrorCategory::ResourceLimit {
            if self.diagnostics_truncated {
                return;
            }
            if self.entries.len() >= MAX_DIAGNOSTIC_ENTRIES {
                self.diagnostics_truncated = true;
                return;
            }
        }
        let path_str = path.to_string();
        if category != ValidationErrorCategory::ResourceLimit {
            let next_bytes = self
                .diagnostic_bytes
                .saturating_add(path_str.len())
                .saturating_add(msg.len());
            if next_bytes > MAX_DIAGNOSTIC_BYTES {
                if self.entries.is_empty() {
                    let error = ValidationError::instance_message(
                        ValidationErrorCategory::ResourceLimit,
                        "XSD validation diagnostic size limit exceeded".to_string(),
                    );
                    self.resource_failure = Some(error.clone());
                    self.entries.push(error);
                } else {
                    self.diagnostics_truncated = true;
                }
                return;
            }
            self.diagnostic_bytes = next_bytes;
        }
        let error = ValidationError::instance(category, path_str, msg.to_string());
        if category == ValidationErrorCategory::ResourceLimit {
            self.resource_failure = Some(error.clone());
        }
        self.entries.push(error);
    }

    /// Every recorded instance finding rendered as `{path}: {message}`.
    #[cfg(test)]
    pub(super) fn messages(&self) -> Vec<String> {
        self.entries.iter().map(ToString::to_string).collect()
    }

    /// Validate the document element against its top-level declaration.
    pub(super) fn check_root(&mut self, root: NodeRef<'a, N>) {
        let name = CompactString::from(root.local_name().unwrap_or(""));
        let ns = root.namespace_uri();
        let decl = match self.schema.element_by(ns, &name) {
            Some(decl) if reference_links::enabled() => Cow::Borrowed(decl),
            Some(decl) => {
                #[cfg(test)]
                ROOT_DECLARATION_COPIES.with(|copies| copies.set(copies.get() + 1));
                Cow::Owned(decl.clone())
            }
            None => {
                // A document element with no declaration but an `xsi:type` that resolves to a
                // known type is laxly assessed against it (XSD cvc-assess-elt; XSTS
                // SType/st_name00401m). A mismatched or absent xsi:type is an error.
                match Self::xsi_type(root) {
                    Some(xsi) if self.qname_type_in_scope(root, &xsi) => Cow::Owned(ElementDecl {
                        name: name.clone(),
                        namespace: ns.map(Arc::from),
                        type_ref: Self::xsi_type_reference(root, &xsi),
                        implicit_any_type:
                            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "This synthetic declaration is created only after the root xsi:type resolves and its type_ref is that same QName; xsi:type selects the assessed type and PSVI name, equality short-circuits derivation checks, and absent defaults/alternatives make the implicit-any marker otherwise irrelevant")]
                            false,
                        nillable: false,
                        is_abstract: false,
                        fixed: None,
                        default: None,
                        substitution_group: Vec::new(),
                        block: DerivationSet::default(),
                        constraints: Vec::new(),
                        alternatives: Vec::new(),
                        reference:
                            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "The synthetic root declaration is assessed directly and never stored as a content-model particle; reference is consulted only for child-particle resolution/substitution, not on this root declaration")]
                            false,
                        recursive:
                            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "The synthetic root is never a schema/content-model particle; recursive is read only on child declarations resolved from the schema, not on this temporary root declaration")]
                            false,
                    }),
                    _ => {
                        self.err(
                            ValidationErrorCategory::MissingDeclaration,
                            Path::Root(name.as_str()),
                            "no top-level element declaration for the document element",
                        );
                        return;
                    }
                }
            }
        };
        self.check_element(root, &decl, Path::Root(name.as_str()));
        if self.resource_failed() {
            return;
        }
        self.check_pending_keyrefs();
        self.check_id_references();
    }

    /// After the full document walk, verify every `xs:IDREF`/`xs:IDREFS` value matches a declared
    /// `xs:ID` (referential integrity). ID uniqueness is enforced as each ID is recorded.
    fn check_id_references(&mut self) {
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The only writers initialize an empty zero-capacity vector, push references, or mem::take it here; an empty vector therefore has no retained allocation and taking then iterating it changes nothing")]
        if self.idref_refs.is_empty() {
            return;
        }
        let refs = mem::take(&mut self.idref_refs);
        let mut cached_paths: Map<NodeHandle, Rc<str>> = Map::default();
        for (value, owner) in refs {
            if !self.charge_validation_work(1) {
                self.restore_resource_failure();
                return;
            }
            if !self.id_owner.contains_key(value.as_str()) {
                if self.diagnostics_truncated {
                    continue;
                }
                let path = if let Some(cached) = cached_paths.get(&owner) {
                    Rc::clone(cached)
                } else {
                    let mut names = Vec::new();
                    let mut node = Some(NodeRef::new(self.doc, owner));
                    while let Some(current) = node {
                        if !self.charge_validation_work(1) {
                            self.restore_resource_failure();
                            return;
                        }
                        if let Some(element) = current.as_element() {
                            names.push(element.local_name());
                        }
                        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The diagnostic path walk must advance to the parent.")]
                        node = current.parent();
                    }
                    let mut rendered =
                        String::with_capacity(names.iter().map(|name| name.len() + 1).sum());
                    #[cfg(test)]
                    IDREF_PATH_CAPACITY.with(|capacity| capacity.set(rendered.capacity()));
                    for name in names.into_iter().rev() {
                        rendered.push('/');
                        rendered.push_str(name);
                    }
                    let shared: Rc<str> = Rc::from(rendered);
                    cached_paths.insert(owner, Rc::clone(&shared));
                    shared
                };
                self.err(
                    ValidationErrorCategory::IdentityConstraint,
                    &*path,
                    &format!("IDREF {value:?} has no matching ID"),
                );
                if self.resource_failed() {
                    return;
                }
            }
        }
    }

    /// The effective ID/IDREF kind of `value` under type `st`: `st.id_kind` for atomic/list types,
    /// or — for a union — the kind of the first member type the value validates against (XSD union
    /// actual-member-type semantics; XSTS idIDREF unions-involving-ID cases).
    fn effective_id_kind(
        &self,
        st: &SimpleType,
        value: &str,
        context: Option<NodeRef<'_, N>>,
    ) -> IdKind {
        if st.id_kind != IdKind::None {
            return st.id_kind;
        }
        if let SimpleVariety::Union(members) = &st.variety {
            for m in members {
                if let Some(mst) = self.union_member_match(m, value, context) {
                    // The value's actual member type is the first it validates against.
                    return self.effective_id_kind(&mst, value, context);
                }
            }
        }
        IdKind::None
    }

    /// [`Self::effective_id_kind`] for a value bound to a node.
    fn effective_id_kind_at(&self, st: &SimpleType, value: &str, owner: NodeRef<'a, N>) -> IdKind {
        self.effective_id_kind(st, value, Some(owner))
    }

    /// Record the `xs:ID`/`xs:IDREF`(S) values contributed by a simple value of type `st` bound to
    /// `owner`. For a list whose item type is (or unions in) `xs:ID`/`xs:IDREF`, each token is
    /// classified by its own effective member type, so e.g. a `list of (xs:ID | xs:integer)` records
    /// only the ID-valued tokens and a `list of (xs:IDREF | xs:integer)` defers only the IDREF ones
    /// (XSTS saxon Id/id006, id007). Atomic/union values use the value's effective kind directly.
    fn record_ids(&mut self, st: &SimpleType, value: &str, path: Path<'_>, owner: NodeRef<'a, N>) {
        if let SimpleVariety::List(item) = &st.variety {
            let item_type = self.resolve_simple(item);
            for tok in split_xml_whitespace(value) {
                let kind = self.effective_id_kind_at(&item_type, tok, owner);
                if
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "record_id_value matches IdKind::None to an empty arm; it performs no allocation, document read, mutation or budget charge for that discriminant")]
                kind != IdKind::None {
                    self.record_id_value(kind, tok, path, owner);
                }
            }
            return;
        }
        let kind = self.effective_id_kind_at(st, value, owner);
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "record_id_value matches IdKind::None to an empty arm; it performs no allocation, document read, mutation or budget charge for that discriminant")]
        kind != IdKind::None {
            self.record_id_value(kind, value, path, owner);
        }
    }

    /// Record an `xs:ID`/`xs:IDREF`/`xs:IDREFS` simple value bound to owning element `owner`: an ID
    /// value bound by a *different* element is a duplicate-ID error, reported immediately;
    /// IDREF(S) references are deferred to [`Self::check_id_references`].
    fn record_id_value(
        &mut self,
        id_kind: IdKind,
        value: &str,
        path: Path<'_>,
        owner: NodeRef<'a, N>,
    ) {
        // XSD 1.1 relaxed the ID rules so a single element may carry more than one ID (several ID
        // attributes and/or ID-typed children) with the *same* value — those all bind that one
        // element (saxon Id id001.v01 `id-one="eee" id-two="eee"`). But the same value bound by two
        // *different* elements violates the uniqueness of the ID/IDREF binding (id001.n01).
        let bind_id = |this: &mut Self, v: &str| {
            if v.is_empty() {
                return;
            }
            let handle = owner.handle();
            let duplicate = *this
                .id_owner
                .entry(CompactString::from(v))
                .or_insert(handle)
                != handle;
            if duplicate {
                this.err(
                    ValidationErrorCategory::IdentityConstraint,
                    path,
                    &format!("duplicate ID {v:?} on more than one element"),
                );
            }
        };
        match id_kind {
            IdKind::None => {}
            IdKind::Id => bind_id(self, value.trim()),
            IdKind::Ids => {
                for tok in value.split_whitespace() {
                    bind_id(self, tok);
                }
            }
            IdKind::IdRef => {
                let v = value.trim();
                if !v.is_empty() {
                    self.idref_refs
                        .push((CompactString::from(v), owner.handle()));
                }
            }
            IdKind::IdRefs => {
                for tok in value.split_whitespace() {
                    self.idref_refs
                        .push((CompactString::from(tok), owner.handle()));
                }
            }
            // An `xs:ENTITY`/`xs:ENTITIES` value must name a declared unparsed (`NDATA`) entity in
            // the instance's DTD (XSD Datatypes §3.4.11; XSTS saxon Id/id017–021). All unparsed
            // entities are known once the DTD is parsed, so this is checked immediately.
            IdKind::Entity => {
                let v = value.trim();
                if !v.is_empty() && !self.doc.is_unparsed_entity(v) {
                    self.err(
                        ValidationErrorCategory::IdentityConstraint,
                        path,
                        &format!("ENTITY {v:?} is not a declared unparsed entity"),
                    );
                }
            }
            IdKind::Entities => {
                for tok in value.split_whitespace() {
                    if !self.doc.is_unparsed_entity(tok) {
                        self.err(
                            ValidationErrorCategory::IdentityConstraint,
                            path,
                            &format!("ENTITY {tok:?} is not a declared unparsed entity"),
                        );
                    }
                }
            }
        }
    }

    /// After the full document walk, verify every deferred `keyref` value matches a key/unique
    /// tuple in the effective node-table on the scope element the keyref is activated on (W3C XSD
    /// §3.11.5 clause 4.3).
    ///
    /// A key/unique activated directly on the same scope element takes precedence; otherwise,
    /// activations on descendant elements bubble upward, excluding any key-sequence that conflicts
    /// across sibling subtrees at the same parent. A key activated on a proper ancestor is a
    /// different activation and never satisfies a descendant keyref (XSTS `Additional_w3c/addB049`,
    /// `IdentityConstraint_w3c/idZ010`, W3C Bugzilla 4076).
    fn check_pending_keyrefs(&mut self) {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The empty fallback executes no tuple loops, allocates nothing, and restores the same key table without diagnostics or budget charges.")]
        self.pending_keyrefs.is_empty() {
            return;
        }
        let pending = mem::take(&mut self.pending_keyrefs);
        let tables = mem::take(&mut self.global_key_sets);
        let xsd11 = self.schema.xsd11;
        // A scope's pending keyrefs are adjacent, so keyrefs that share a referenced key and a
        // scope share one membership set.
        let mut sets: Vec<(&str, Set<Vec<&UniqueIdentityField>>)> = Vec::new();
        let mut sets_scope = None;
        for (refer, name, scope_raw, tuples, path) in &pending {
            // #[gamma::skip(logical.or_remove_right, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
            // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "identity_reserve immediately checks resource_failed() and returns false without side effects when a resource failure is already recorded")]
            if self.resource_failed() || !self.identity_reserve(refer.len().saturating_add(1), 1) {
                // #[gamma::skip(loop.delete_break, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                // #[gamma::skip(loop.break_to_continue, tag = "equivalent", reason = "resource_failed() is sticky, so continuing skips every subsequent iteration at the top of the loop with no observable effect")]
                break;
            }
            #[cfg(test)]
            let scope = ScopeHandle::new(*scope_raw);
            #[cfg(not(test))]
            let scope = *scope_raw;
            let refer = refer.as_str();
            if sets_scope != Some(scope) {
                sets.clear();
                sets_scope = Some(scope);
            }
            let position = sets
                .iter()
                .position(|(key, _)| *key == refer)
                .unwrap_or_else(|| {
                    #[cfg(test)]
                    KEYREF_MEMBERSHIP_BUILDS.with(|count| count.set(count.get() + 1));
                    let in_scope = if let Some(entries) =
                        tables.get(&(CompactString::from(refer), scope))
                    {
                        if !self.identity_reserve(entries.len().saturating_mul(64), entries.len()) {
                            return usize::MAX;
                        }
                        let mut set = set_with_capacity(entries.len());
                        for tuple in entries {
                            if !self.identity_index_tuple(tuple, set.len()) {
                                return usize::MAX;
                            }
                            set.insert(identity_constraints::match_tuple(tuple, xsd11));
                        }
                        set
                    } else {
                        self.bubbled_key_table(&tables, refer, *scope_raw, xsd11)
                    };
                    sets.push((refer, in_scope));
                    sets.len() - 1
                });
            // #[gamma::skip(logical.or_remove_left, logical.or_remove_right, logical.or_to_and, tag = "equivalent", reason = "position is usize::MAX only when resource_failed() is already true, and when resource_failed() holds with a valid position the inner identity_index_tuple and next outer iteration exit immediately with no observable effect")]
            if self.resource_failed() || position == usize::MAX {
                // #[gamma::skip(loop.break_to_continue, tag = "equivalent", reason = "resource_failed() is sticky, so continuing exits immediately on the next outer iteration with no observable effect")]
                break;
            }
            let in_scope = &sets[position].1;
            for tuple in tuples {
                if !self.identity_index_tuple(tuple, in_scope.len()) {
                    // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "equivalent", reason = "identity_index_tuple sets sticky resource_failed(), making subsequent identity_reserve and err calls immediate no-ops")]
                    break;
                }
                if !in_scope.contains(&identity_constraints::match_tuple(tuple, xsd11)) {
                    let cost = tuple.iter().fold(0usize, |cost, field| {
                        cost.saturating_add(field.comparison_work())
                    });
                    if !self.identity_reserve(cost.saturating_mul(8), tuple.len()) {
                        // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "equivalent", reason = "identity_reserve sets sticky resource_failed(), making err an immediate no-op and breaking the next tuple check")]
                        break;
                    }
                    self.err(
                        ValidationErrorCategory::IdentityConstraint,
                        path,
                        &format!(
                            "keyref '{name}' has no matching key for {:?}",
                            identity_constraints::tuple_text(tuple)
                        ),
                    );
                }
            }
        }
        drop(sets);
        self.global_key_sets = tables;
    }

    /// Compute the effective bubbled key/unique node-table at `scope` from strict-descendant
    /// activations of `refer` (W3C XSD §3.11.5 clause 4.3).
    #[expect(
        clippy::too_many_lines,
        reason = "scope merging includes allocation and comparison admission before each index operation"
    )]
    fn bubbled_key_table<'t>(
        &self,
        tables: &'t KeyTables,
        refer: &str,
        scope: NodeHandle,
        xsd11: bool,
    ) -> Set<Vec<&'t UniqueIdentityField>> {
        let mut effective: Map<NodeHandle, Set<Vec<&'t UniqueIdentityField>>> = Map::default();
        let mut by_depth: BTreeMap<usize, Vec<(NodeHandle, NodeHandle)>> = BTreeMap::new();
        let refer_key = CompactString::from(refer);

        for ((key, decl_scope), entries) in tables {
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "identity_charge sets sticky resource_failed() and zeroes validation_work; subsequent reserve/charge calls immediately return false so bubbled_key_table still returns an empty Set with identical state")]
            !self.identity_charge(key.len().saturating_add(1)) {
                return Set::default();
            }
            if key.as_str() != refer {
                // #[gamma::skip(loop.delete_continue, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                continue;
            }
            #[cfg(test)]
            let decl_handle = decl_scope.raw();
            #[cfg(not(test))]
            let decl_handle = *decl_scope;
            // Walk ancestors from `decl_handle` up to `scope`. An intermediate node with its own
            // direct activation of `refer` shadows this descendant activation.
            let mut chain = Vec::new();
            let mut current = decl_handle;
            let mut reached_scope = false;
            while let Some(parent) = NodeRef::new(self.doc, current).parent() {
                if !self.identity_reserve(refer.len().saturating_add(64), 1) {
                    return Set::default();
                }
                let parent_handle = parent.handle();
                chain.push((current, parent_handle));
                if parent_handle == scope {
                    reached_scope = true;
                    break;
                }
                #[cfg(test)]
                let probe = ScopeHandle::new(parent_handle);
                #[cfg(not(test))]
                let probe = parent_handle;
                if tables.contains_key(&(refer_key.clone(), probe)) {
                    break;
                }
                current = parent_handle;
            }
            if !reached_scope {
                continue;
            }
            if !self.identity_reserve(entries.len().saturating_mul(64), entries.len()) {
                return Set::default();
            }
            let mut tuple_set = set_with_capacity(entries.len());
            for tuple in entries {
                if !self.identity_index_tuple(tuple, tuple_set.len()) {
                    return Set::default();
                }
                tuple_set.insert(identity_constraints::match_tuple(tuple, xsd11));
            }
            effective.insert(decl_handle, tuple_set);
            let total_depth = chain.len();
            for (offset, (child, parent)) in chain.into_iter().enumerate() {
                let depth = total_depth - offset;
                by_depth.entry(depth).or_default().push((parent, child));
            }
        }

        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "by_depth is populated only alongside effective, so when effective is empty the loop runs zero iterations and returns the same empty Set")]
        if effective.is_empty() {
            return Set::default();
        }

        for (_, edges) in by_depth.into_iter().rev() {
            let mut grouped: Map<NodeHandle, Vec<NodeHandle>> = Map::default();
            for (parent, child) in edges {
                if !self.identity_compare(mem::size_of::<NodeHandle>(), grouped.len())
                    || !self.identity_reserve(64, 1)
                {
                    return Set::default();
                }
                let children = grouped.entry(parent).or_default();
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Duplicate child handles remove None on subsequent iterations with no budget, work, or result difference")]
                if !children.contains(&child) {
                    children.push(child);
                }
            }
            for (parent, children) in grouped {
                let mut present: Set<Vec<&'t UniqueIdentityField>> = Set::default();
                let mut conflicted: Set<Vec<&'t UniqueIdentityField>> = Set::default();
                for child in children {
                    for tuple in effective.remove(&child).into_iter().flatten() {
                        let cost = tuple
                            .iter()
                            .fold(0usize, |cost, field| cost.saturating_add(field.cost()));
                        if !self.identity_compare(
                            cost.saturating_mul(3),
                            present.len().saturating_add(conflicted.len()),
                        ) || !self.identity_reserve(
                            tuple
                                .len()
                                .saturating_mul(mem::size_of::<&UniqueIdentityField>())
                                .saturating_add(64),
                            1,
                        ) {
                            return Set::default();
                        }
                        if conflicted.contains(&tuple) {
                            continue;
                        }
                        if !present.insert(tuple.clone()) {
                            present.remove(&tuple);
                            conflicted.insert(tuple);
                        }
                    }
                }
                effective.insert(parent, present);
            }
        }

        effective.remove(&scope).unwrap_or_default()
    }

    /// The `##definedSibling` names of the content model currently being matched.
    fn sibling_names(&self) -> &BTreeSet<String> {
        static NONE: BTreeSet<String> = BTreeSet::new();
        self.sib_names.as_deref().unwrap_or(&NONE)
    }

    fn resolve_type(&self, type_ref: &TypeRef) -> ResolvedType {
        match type_ref {
            TypeRef::Inline(def) => match def.as_ref() {
                TypeDef::Complex(ct) => ResolvedType::Complex(Arc::clone(ct)),
                TypeDef::Simple(st) => ResolvedType::Simple(Arc::clone(st)),
            },
            TypeRef::Named { ns, local, linked } => {
                if reference_links::enabled()
                    && let Some(index) = linked.get()
                {
                    return self.schema.references.types[index].clone();
                }
                // A pure memo of a pure function: `resolve_named_type` depends on nothing but
                // `(ns, local)` and the immutable schema, so *which* resolutions are remembered,
                // and whether any are, changes only how much work is repeated.
                let key = (ns.as_deref() == Some(XSD_NS)).then(|| ptr::from_ref(type_ref) as usize);
                #[cfg(all(test, feature = "std"))]
                if key.is_some() {
                    reference_memo::tests::record_probe(false);
                }
                let occupied = if let Some(key) = key
                    && let Some(entry) = self.named_type_cache.borrow().get(key)
                {
                    if
                    // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "This cache is read and written only when key is Some, which requires ns == Some(XSD_NS); every stored namespace is therefore that same fixed namespace, including when a reference address is reused")]
                    entry.0 == *ns && entry.1 == *local {
                        return entry.2.clone();
                    }
                    true
                } else {
                    false
                };
                let ty = self.resolve_named_type(ns.as_deref(), local);
                if let Some(key) = key {
                    let mut cache = self.named_type_cache.borrow_mut();
                    let value = (ns.clone(), local.clone(), ty.clone());
                    if occupied && let Some(entry) = cache.get_mut(key) {
                        *entry = value;
                    } else {
                        cache.insert_vacant(key, value);
                    }
                }
                ty
            }
        }
    }

    /// Resolve a type named by a bare local name, with no namespace to disambiguate it: an
    /// instance `QName` whose prefix has already been checked, or a derivation `base`.
    fn resolve_local_type(&self, local: &str) -> ResolvedType {
        let (ns, local) = super::schema::reference_parts(local);
        self.resolve_named_type(ns, local)
    }

    fn resolve_named_type(&self, ns: Option<&str>, local: &str) -> ResolvedType {
        #[cfg(all(test, feature = "std"))]
        reference_links::tests::record_resolution(false);
        if ns == Some(XSD_NS) {
            return if local == "anyType" {
                ResolvedType::Complex(self.ur_any_type())
            } else {
                ResolvedType::Simple(
                    self.builtin_atomic(BuiltIn::resolve(local), builtin_id_kind(local)),
                )
            };
        }
        if let Some(ct) = self.schema.complex_type_by(ns, local) {
            ResolvedType::Complex(Arc::clone(ct))
        } else if let Some(st) = self.schema.simple_type_by(ns, local) {
            ResolvedType::Simple(Arc::clone(st))
        } else if ns.is_none() && local == "anyType" {
            // The ur-type `xs:anyType` (when not redefined by a user type of that name): a complex
            // type accepting any content (XSD Structures §3.4.7; XSTS SimpleType_w3c/stZ050).
            ResolvedType::Complex(self.ur_any_type())
        } else {
            // BuiltIn folds ID/IDREF/IDREFS into NCName; recover the identity kind from the name so
            // a directly-typed `xs:ID`/`xs:IDREF`/`xs:IDREFS` still participates in ID validation.
            ResolvedType::Simple(self.builtin_atomic(
                if ns.is_none() {
                    BuiltIn::resolve(local)
                } else {
                    BuiltIn::Unsupported
                },
                if ns.is_none() {
                    builtin_id_kind(local)
                } else {
                    IdKind::None
                },
            ))
        }
    }

    /// A shared `Arc<SimpleType>` for the built-in atomic type `(base, id_kind)`, allocated once and
    /// reused (see [`Self::builtin_cache`]). Built-ins live outside the schema's type tables, so a
    /// resolution that lands here would otherwise mint a fresh value per validated node.
    fn builtin_atomic(&self, base: BuiltIn, id_kind: IdKind) -> Arc<SimpleType> {
        if let Some(st) = self.schema.preparation.builtins.get(&(base, id_kind)) {
            return Arc::clone(st);
        }
        if let Some(st) = self.builtin_cache.borrow().get(&(base, id_kind)) {
            return Arc::clone(st);
        }
        let mut st = SimpleType::atomic(base);
        st.id_kind = id_kind;
        let st = Arc::new(st);
        self.builtin_cache
            .borrow_mut()
            .insert((base, id_kind), Arc::clone(&st));
        st
    }

    /// The shared ur-type `xs:anyType`, built on first use and reused (see [`Self::ur_any_cache`]).
    fn ur_any_type(&self) -> Arc<ComplexType> {
        if let Some(ct) = self.ur_any_cache.borrow().as_ref() {
            return Arc::clone(ct);
        }
        let ct = Arc::new(ur_any_type());
        *self.ur_any_cache.borrow_mut() = Some(Arc::clone(&ct));
        ct
    }

    /// Resolve an instance `xsi:type` `QName` to a type, honoring the namespace its prefix (or the
    /// default binding) names, so a same-local-name type in a different namespace is not
    /// mis-selected (XSTS `SType/st_targetNS00101m`, where `Test` exists in two namespaces).
    fn resolve_xsi_named_type(&self, node: NodeRef<'a, N>, name: &str) -> ResolvedType {
        let (prefix, local) = match name.split_once(':') {
            Some((p, l)) => (Some(p), l),
            None => (None, name),
        };
        let ns = node.namespace_for_prefix(prefix);
        self.resolve_named_type(ns, local)
    }

    // #[gamma::skip(literal.char_to_nul, literal.char_to_distinct, tag="equivalent", reason="parse_attribute computes the expanded SimpleRef and simple_namespace from the same lexical QName. For every admitted compiled declaration the explicit reference namespace equals the fallback namespace, so the separator admission cannot select a different namespace. The later missing-type fallback is unreachable for these already-resolving references.")]
    fn resolve_attribute_simple(&self, decl: &AttributeDecl) -> Arc<SimpleType> {
        if !self.schema.simple_reference_resolves(&decl.simple) {
            return self.builtin_atomic(BuiltIn::Unsupported, IdKind::None);
        }
        match &decl.simple {
            SimpleRef::Inline(st) => Arc::clone(st),
            SimpleRef::Named(reference) => {
                if reference_links::enabled()
                    && let Some(index) = reference.attribute_linked.get()
                {
                    return Arc::clone(&self.schema.references.simples[index]);
                }
                #[cfg(all(test, feature = "std"))]
                reference_links::tests::record_resolution(true);
                let name = &reference.name;
                let (reference_ns, local) = super::schema::reference_parts(name);
                let local = local_of(local);
                let namespace = if
                // #[gamma::skip(cond.always_false, tag="equivalent", reason="Compiled AttributeDecl.simple_namespace and the expanded SimpleRef namespace are produced from the same QName; preferring the fallback therefore chooses exactly reference_ns.")]
                name.contains('\u{1f}') {
                    reference_ns
                } else {
                    decl.simple_namespace.as_deref().or(reference_ns)
                };
                if namespace == Some(XSD_NS) {
                    return self.builtin_atomic(BuiltIn::resolve(local), builtin_id_kind(local));
                }
                self.schema
                    .simple_type_by(namespace, local)
                    .cloned()
                    .unwrap_or_else(|| {
                        if namespace.is_none() && !name.contains('\u{1f}') {
                            self.resolve_simple(&decl.simple)
                        } else {
                            self.builtin_atomic(BuiltIn::Unsupported, IdKind::None)
                        }
                    })
            }
        }
    }

    fn resolve_simple(&self, simple: &SimpleRef) -> Arc<SimpleType> {
        if !self.schema.simple_reference_resolves(simple) {
            return self.builtin_atomic(BuiltIn::Unsupported, IdKind::None);
        }
        match simple {
            SimpleRef::Inline(st) => Arc::clone(st),
            SimpleRef::Named(reference) => {
                if reference_links::enabled()
                    && let Some(index) = reference.linked.get()
                {
                    return Arc::clone(&self.schema.references.simples[index]);
                }
                let name = &reference.name;
                // A pure memo of a pure function, as in `resolve_type`: every entry it can return
                // was produced by the same resolution of the same name.
                let cacheable = super::schema::reference_parts(name).0 == Some(XSD_NS);
                let key = cacheable.then(|| ptr::from_ref(simple) as usize);
                #[cfg(all(test, feature = "std"))]
                if key.is_some() {
                    reference_memo::tests::record_probe(true);
                }
                let occupied = if let Some(key) = key
                    && let Some(entry) = self.named_simple_cache.borrow().get(key)
                {
                    // #[gamma::skip(cond.always_false, tag="equivalent", reason="Bypassing a pure built-in resolution memo repeats resolve_local_type and returns the identical builtin_atomic Arc; no validation work or instance state is changed.")]
                    if entry.0 == *name {
                        return Arc::clone(&entry.1);
                    }
                    true
                } else {
                    // #[gamma::skip(literal.bool_flip, tag="equivalent", reason="The later occupied branch also requires get_mut(key) to succeed. Marking a missing entry occupied still follows insert_vacant, unchanged.")]
                    false
                };
                let st = match self.resolve_local_type(name) {
                    ResolvedType::Simple(st) => st,
                    ResolvedType::Complex(_) => {
                        self.builtin_atomic(BuiltIn::resolve(name), IdKind::None)
                    }
                };
                if let Some(key) = key {
                    let mut cache = self.named_simple_cache.borrow_mut();
                    let value = (Arc::clone(name), Arc::clone(&st));
                    if occupied && let Some(entry) = cache.get_mut(key) {
                        // #[gamma::skip(stmt.delete_assign, tag="equivalent", reason="Leaving a stale memo entry only causes the name guard to miss again; every call still resolves and returns the correct builtin_atomic Arc before this optional write.")]
                        *entry = value;
                    } else {
                        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Omitting this pure built-in memo insert repeats the same bounded resolution on later calls; returned types and work budgets are unchanged.")]
                        cache.insert_vacant(key, value);
                    }
                }
                st
            }
        }
    }
}

/// Whether built-in `derived` is (transitively) a restriction of built-in `base`.
pub(super) fn builtin_derives_from(derived: BuiltIn, base: BuiltIn) -> bool {
    let mut cur = derived;
    // #[gamma::skip(bool_expr.negate, tag = "equivalent", reason = "This loop exits only through function-level returns; negating its never-produced value cannot negate either returned boolean")]
    loop {
        if cur == base {
            return true;
        }
        match builtin_base(cur) {
            Some(b) => cur = b,
            None => {
                return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
            false;
            }
        }
    }
}

#[cfg(test)]
mod checker_tests {
    #![expect(clippy::unwrap_used, reason = "test code")]
    #![expect(clippy::items_after_statements, reason = "test-local fixtures")]

    use crate::stream::adapters::StringEventReader;
    use crate::xsd::validate::validate_for_test as validate;
    use alloc::format;
    use alloc::string::String;
    use alloc::string::ToString;

    const XSI: &str = r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance""#;

    fn errors(body: &str, xml: &str) -> String {
        let xsd =
            format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#);
        match validate(&xsd, xml, |_| None) {
            Ok(()) => String::new(),
            Err(e) => ToString::to_string(&e),
        }
    }

    /// PSVI node types are collected whenever *any* declaration in the schema carries an
    /// `xs:assert`, whether that is a named complex type or an element's inline one — and an
    /// `instance of` assertion is the thing that notices when they are not.
    #[test]
    fn node_types_are_collected_for_an_assert_anywhere_in_the_schema() {
        // Only a named complex type asserts; a second, non-asserting named type shares the table.
        let named = r#"<xs:complexType name="Plain"><xs:sequence/></xs:complexType>
                       <xs:complexType name="Asserted">
                         <xs:sequence><xs:element name="d" type="xs:date"/></xs:sequence>
                         <xs:assert test="data(child::d[1]) instance of xs:date"/>
                       </xs:complexType>
                       <xs:element name="temp" type="Asserted"/>"#;
        let e = errors(named, "<temp><d>2008-07-01</d></temp>");
        assert!(
            e.is_empty(),
            "a named type's assert must switch node-type collection on: {e}"
        );

        // Only an element's inline complex type asserts, alongside a non-asserting element.
        let inline = r#"<xs:element name="plain"><xs:complexType><xs:sequence/></xs:complexType></xs:element>
                        <xs:element name="temp"><xs:complexType>
                          <xs:sequence><xs:element name="d" type="xs:date"/></xs:sequence>
                          <xs:assert test="data(child::d[1]) instance of xs:date"/>
                        </xs:complexType></xs:element>"#;
        let e = errors(inline, "<temp><d>2008-07-01</d></temp>");
        assert!(
            e.is_empty(),
            "an inline type's assert must switch node-type collection on: {e}"
        );
        assert_eq!(errors(inline, "<plain/>"), "");
        for body in [named, inline] {
            let source = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#
            );
            let mut schema = crate::xsd::validate::parse::compile(&source, &|_| None).unwrap();
            schema.preparation.collect_node_types = None;
            let document = crate::dom::ReadOnlyDocument::parse(
                crate::stream::adapters::StringEventReader::from_str(
                    "<temp><d>2008-07-01</d></temp>",
                ),
            )
            .unwrap();
            crate::xsd::validate::validation::check_instance_precomputed(&schema, &[], &document)
                .expect(
                    "the pre-preparation fallback must also type descendant values for assertions",
                );
        }
    }

    /// The declaration synthesised for an undeclared document element that carries a resolvable
    /// `xsi:type` is not nillable.
    #[test]
    fn a_synthesised_root_declaration_is_not_nillable() {
        let body = r#"<xs:complexType name="T"><xs:sequence/></xs:complexType>"#;
        const XS: &str = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
        let ok = errors(body, &format!(r#"<root {XSI} {XS} xsi:type="T"/>"#));
        assert!(
            ok.is_empty(),
            "an undeclared root with a resolvable xsi:type is laxly assessed: {ok}"
        );
        let nilled = errors(
            body,
            &format!(r#"<root {XSI} {XS} xsi:type="T" xsi:nil="true"/>"#),
        );
        assert!(
            nilled.contains("xsi:nil is not allowed on a non-nillable element"),
            "the synthesised declaration is not nillable; got {nilled}"
        );
    }

    /// An empty `xs:IDREF` value contributes no reference: it is already reported as lexically
    /// invalid, and recording it would add a second, spurious unresolved-reference error.
    #[test]
    fn an_empty_idref_value_contributes_no_reference() {
        let body = r#"<xs:element name="root" type="xs:IDREF"/>"#;
        let e = errors(body, "<root></root>");
        assert!(!e.is_empty(), "an empty xs:IDREF is lexically invalid");
        assert!(
            !e.contains("has no matching ID"),
            "it must not also be reported as an unresolved reference; got {e}"
        );
    }

    /// An `xsi:type` `QName` is resolved through the *prefix's* binding, not the default one, so a
    /// same-local-name type in another namespace is not selected.
    #[test]
    fn an_xsi_type_qname_resolves_through_its_own_prefix() {
        let other = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                                  targetNamespace="urn:b">
                         <xs:complexType name="T">
                           <xs:sequence><xs:element name="y" type="xs:string"/></xs:sequence>
                         </xs:complexType>
                       </xs:schema>"#;
        let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                                 xmlns:a="urn:a" targetNamespace="urn:a"
                                 elementFormDefault="qualified">
                        <xs:import namespace="urn:b" schemaLocation="b.xsd"/>
                        <xs:complexType name="T">
                          <xs:sequence><xs:element name="x" type="xs:string"/></xs:sequence>
                        </xs:complexType>
                        <xs:element name="root" type="xs:anyType"/>
                      </xs:schema>"#;
        let run = |xml: &str| match validate(main, xml, |loc: &str| {
            (loc == "b.xsd").then(|| {
                crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(other)).unwrap()
            })
        }) {
            Ok(()) => String::new(),
            Err(e) => ToString::to_string(&e),
        };
        let e = run(&format!(
            r#"<root xmlns="urn:a" xmlns:p="urn:a" xmlns:q="urn:b" {XSI} xsi:type="p:T"><x xmlns="urn:a"/></root>"#
        ));
        assert!(e.is_empty(), "the prefixed xsi:type selects urn:a's T: {e}");
        let wrong = run(&format!(
            r#"<root xmlns="urn:a" xmlns:p="urn:a" xmlns:q="urn:b" {XSI} xsi:type="q:T"><x xmlns="urn:a"/></root>"#
        ));
        assert!(
            !wrong.is_empty(),
            "urn:b's T requires a `y` child, not an `x`"
        );
    }
}

#[cfg(all(test, feature = "std"))]
mod preparation_tests {
    //! Paired reference/optimized checks use the same compiled declarations and instance nodes.

    #![expect(
        clippy::unwrap_used,
        clippy::panic,
        reason = "test fixtures require successful compilation"
    )]

    use super::super::model::ReferenceId;
    use super::*;
    use crate::dom::ReadOnlyDocument as Document;
    use crate::stream::adapters::StringEventReader;
    use crate::xsd::{
        AssessmentError, Schema as Program, SchemaForStreaming, SchemaOptions, SchemaVersion,
    };
    use core::fmt::Write as _;
    use std::thread;

    mod link_fixtures {
        use std::{
            format,
            string::{String, ToString},
            vec,
            vec::Vec,
        };
        include!("../../../benches/dom/support/references.rs");
    }

    #[test]
    fn campaign_unlinked_builtin_type_memo_reuses_and_replaces_address_bindings_without_miss_probes()
     {
        let schema = Schema::new();
        let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let checker = Checker::new(&schema, &doc);
        let mut reference = TypeRef::Named {
            ns: Some(Arc::from(XSD_NS)),
            local: "int".into(),
            linked: ReferenceId::default(),
        };
        let ((), resolutions, _) = reference_links::tests::measure(true, || {
            reference_memo::tests::reset_mutable_probes();
            for expected in [BuiltIn::Int, BuiltIn::Boolean] {
                if let TypeRef::Named { local, .. } = &mut reference {
                    *local = if expected == BuiltIn::Int {
                        "int"
                    } else {
                        "boolean"
                    }
                    .into();
                }
                for _ in 0..2 {
                    let ResolvedType::Simple(value) = checker.resolve_type(&reference) else {
                        panic!("builtin simple type")
                    };
                    assert!(
                        matches!(value.variety, SimpleVariety::Atomic(actual) if actual == expected)
                    );
                }
                assert_eq!(
                    reference_memo::tests::mutable_probes(),
                    usize::from(expected == BuiltIn::Boolean),
                    "an absent cache address must not pay for a replacement lookup"
                );
            }
        });
        assert_eq!(
            resolutions,
            (2, 0),
            "repeated immutable type references must resolve only once per name"
        );
    }

    #[test]
    fn campaign_unknown_type_namespaces_never_inherit_builtin_types_or_id_semantics() {
        let schema = Schema::new();
        let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let checker = Checker::new(&schema, &doc);
        for (namespace, local, expected, id_kind) in [
            (None, "ID", BuiltIn::NcName, IdKind::Id),
            (Some(XSD_NS), "ID", BuiltIn::NcName, IdKind::Id),
            (
                Some("urn:missing"),
                "ID",
                BuiltIn::Unsupported,
                IdKind::None,
            ),
            (
                Some("urn:missing"),
                "anyType",
                BuiltIn::Unsupported,
                IdKind::None,
            ),
        ] {
            let ResolvedType::Simple(value) = checker.resolve_named_type(namespace, local) else {
                panic!("unknown namespaced types must not become the builtin complex anyType")
            };
            assert!(matches!(value.variety, SimpleVariety::Atomic(actual) if actual == expected));
            assert_eq!(value.id_kind, id_kind);
        }
        assert!(matches!(
            checker.resolve_named_type(None, "anyType"),
            ResolvedType::Complex(_)
        ));
    }

    #[test]
    fn rebuilding_reference_links_preserves_bound_identities_and_type_objects() {
        let schema = program(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:simpleType name="Code"><xs:restriction base="xs:integer"/></xs:simpleType>
          <xs:complexType name="Record"><xs:attribute name="code" type="Code"/></xs:complexType>
          <xs:element name="record" type="Record"/>
        </xs:schema>"#,
        );
        let document = link_fixtures::parse("<record code='1'/>");
        let rebuilt = ReferenceLinks::build(&schema.inner, &document);
        assert_eq!(rebuilt.types.len(), schema.inner.references.types.len());
        assert_eq!(rebuilt.simples.len(), schema.inner.references.simples.len());
        for (before, after) in schema.inner.references.types.iter().zip(&rebuilt.types) {
            match (before, after) {
                (ResolvedType::Simple(before), ResolvedType::Simple(after)) => {
                    assert!(Arc::ptr_eq(before, after));
                }
                (ResolvedType::Complex(before), ResolvedType::Complex(after)) => {
                    assert!(Arc::ptr_eq(before, after));
                }
                _ => panic!("a reference must not change its type kind"),
            }
        }
        for (before, after) in schema.inner.references.simples.iter().zip(&rebuilt.simples) {
            assert!(Arc::ptr_eq(before, after));
        }
        schema.validate(&document).unwrap().into_result().unwrap();
    }

    #[test]
    fn linked_references_preserve_diagnostics_psvi_and_instance_local_identity() {
        for case in link_fixtures::CASES {
            for width in [1, 8] {
                for records in [0, 1, 3] {
                    let fixture = link_fixtures::Fixture::new(case, width, records);
                    let run = || {
                        fixture.evaluate();
                        fixture.check_psvi();
                        fixture
                            .inputs
                            .iter()
                            .map(|doc| {
                                fixture
                                    .schema
                                    .validate_psvi(doc)
                                    .unwrap()
                                    .into_result()
                                    .map_err(|error| error.as_slice().to_vec())
                            })
                            .collect::<Vec<_>>()
                    };
                    let (reference, reference_resolutions, reference_probes) =
                        reference_links::tests::measure(false, run);
                    for _ in 0..2 {
                        let (linked, resolutions, probes) =
                            reference_links::tests::measure(true, run);
                        assert_eq!(linked, reference, "{case} width={width} records={records}");
                        if records > 0
                            && matches!(
                                case,
                                "p22-link-builtin"
                                    | "p22-link-simple"
                                    | "p22-link-list"
                                    | "p22-link-union"
                                    | "p22-link-attributes"
                                    | "p22-link-recursive"
                                    | "p22-link-alternative"
                            )
                        {
                            assert!(
                                resolutions.0 + resolutions.1
                                    < reference_resolutions.0 + reference_resolutions.1,
                                "{case}: {resolutions:?} versus {reference_resolutions:?}"
                            );
                            assert_eq!(probes, (0, 0), "{case}");
                        }
                        std::println!(
                            "p22_resolution case={case} width={width} records={records} linked={resolutions:?} reference={reference_resolutions:?} linked_probes={probes:?} reference_probes={reference_probes:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn linked_references_cross_the_old_memo_boundary_without_resolution_or_probes() {
        for case in ["p22-link-builtin", "p22-link-list", "p22-link-attributes"] {
            for width in [511, 512, 513] {
                let fixture = link_fixtures::Fixture::new(case, width, 1);
                let ((), reference_resolutions, reference_probes) =
                    reference_links::tests::measure(false, || fixture.check());
                let ((), resolutions, probes) =
                    reference_links::tests::measure(true, || fixture.check());
                assert_eq!(resolutions, (0, 0), "{case} width={width}");
                assert_eq!(probes, (0, 0), "{case} width={width}");
                assert!(reference_resolutions.0 + reference_resolutions.1 > 0);
                std::println!(
                    "p22_resolution case={case} width={width} records=1 linked={resolutions:?} reference={reference_resolutions:?} linked_probes={probes:?} reference_probes={reference_probes:?}"
                );
            }
        }
    }

    fn linked_namespace_collision_fixture() -> (Schema, Document, [Arc<SimpleType>; 3]) {
        let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let mut schema = Schema::new();
        let integer = Arc::new(SimpleType::atomic(BuiltIn::Int));
        let boolean = Arc::new(SimpleType::atomic(BuiltIn::Boolean));
        let decimal = Arc::new(SimpleType::atomic(BuiltIn::Decimal));
        // The legacy projection must not replace the exact no-namespace binding below.
        schema
            .simple_types
            .insert("Same".into(), Arc::clone(&boolean));
        schema
            .simple_types_ns
            .insert(expanded_key(Some("urn:a"), "Same"), Arc::clone(&integer));
        schema
            .simple_types_ns
            .insert(expanded_key(Some("urn:b"), "Same"), Arc::clone(&boolean));
        schema
            .simple_types_ns
            .insert(expanded_key(None, "Same"), Arc::clone(&decimal));
        let base = program(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:element name='r' type='xs:int'/><xs:attribute name='a' type='xs:int'/></xs:schema>",
        );
        let declaration = base.inner.element_by(None, "r").unwrap();
        for (name, namespace, local) in [
            ("a", Some("urn:a"), "Same"),
            ("b", Some("urn:b"), "Same"),
            ("unresolved", Some("urn:missing"), "Same"),
            ("builtin-name", Some("urn:missing"), "string"),
            ("local", None, "Same"),
        ] {
            let mut decl = declaration.clone();
            decl.type_ref = TypeRef::Named {
                ns: namespace.map(Arc::from),
                local: local.into(),
                linked: ReferenceId::default(),
            };
            schema.elements.insert(expanded_key(None, name), decl);
            let mut attribute = base
                .inner
                .global_attribute_decls
                .values()
                .next()
                .unwrap()
                .clone();
            attribute.simple = SimpleRef::Named(local.into());
            attribute.simple_namespace = namespace.map(Arc::from);
            schema.global_attribute_decls.insert(name.into(), attribute);
        }
        schema.references = ReferenceLinks::build(&schema, &doc);
        (schema, doc, [integer, boolean, decimal])
    }

    #[test]
    fn linked_references_preserve_namespace_collisions_fallbacks_and_arc_identity() {
        let (schema, doc, [integer, boolean, decimal]) = linked_namespace_collision_fixture();
        let checker = Checker::new(&schema, &doc);
        for name in ["a", "b", "unresolved", "builtin-name", "local"] {
            let reference = &schema.element_by(None, name).unwrap().type_ref;
            let resolve = || match checker.resolve_type(reference) {
                ResolvedType::Simple(st) => st,
                ResolvedType::Complex(_) => panic!("simple fixture"),
            };
            let (expected, _, _) = reference_links::tests::measure(false, resolve);
            let (actual, resolutions, probes) = reference_links::tests::measure(true, resolve);
            let known = match name {
                "a" => Some(&integer),
                "b" => Some(&boolean),
                "local" => Some(&decimal),
                _ => None,
            };
            // Only concrete schema declarations have a schema-owned Arc identity.
            if let Some(known) = known {
                assert!(Arc::ptr_eq(&actual, &expected), "{name}");
                assert!(Arc::ptr_eq(&actual, known), "{name}");
            } else {
                assert!(
                    matches!(actual.variety, SimpleVariety::Atomic(BuiltIn::Unsupported)),
                    "{name}"
                );
                assert!(
                    matches!(
                        expected.variety,
                        SimpleVariety::Atomic(BuiltIn::Unsupported)
                    ),
                    "{name}"
                );
            }
            assert_eq!(resolutions, (0, 0));
            assert_eq!(probes, (0, 0));
        }
    }

    #[test]
    fn linked_attribute_references_preserve_namespace_and_simple_reference_identities() {
        let (schema, doc, [integer, boolean, decimal]) = linked_namespace_collision_fixture();
        let checker = Checker::new(&schema, &doc);
        for name in ["a", "b", "unresolved", "builtin-name", "local"] {
            let known = match name {
                "a" => Some(&integer),
                "b" => Some(&boolean),
                "local" => Some(&decimal),
                _ => None,
            };
            let attribute = &schema.global_attribute_decls[name];
            let (expected, _, _) = reference_links::tests::measure(false, || {
                checker.resolve_attribute_simple(attribute)
            });
            let (actual, resolutions, _) = reference_links::tests::measure(true, || {
                checker.resolve_attribute_simple(attribute)
            });
            if let Some(known) = known {
                assert!(Arc::ptr_eq(&actual, &expected), "attribute {name}");
                assert!(Arc::ptr_eq(&actual, known), "attribute {name}");
            } else {
                assert!(
                    matches!(actual.variety, SimpleVariety::Atomic(BuiltIn::Unsupported)),
                    "attribute {name}"
                );
                assert!(
                    matches!(
                        expected.variety,
                        SimpleVariety::Atomic(BuiltIn::Unsupported)
                    ),
                    "attribute {name}"
                );
            }
            assert_eq!(resolutions, (0, 0));
            if name == "a" {
                assert!(Arc::ptr_eq(&actual, &integer));
                assert!(Arc::ptr_eq(
                    &checker.resolve_simple(&attribute.simple),
                    &decimal
                ));
            }
        }
    }

    #[test]
    fn linked_synthetic_and_identity_paths_keep_errors_and_thread_local_state() {
        let schema = program(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r"><xs:complexType><xs:sequence>
        <xs:element name="id" type="xs:ID" minOccurs="0" maxOccurs="unbounded"/>
        <xs:element name="ref" type="xs:IDREF" minOccurs="0" maxOccurs="unbounded"/>
        <xs:element name="refs" type="xs:IDREFS" minOccurs="0"/>
      </xs:sequence></xs:complexType></xs:element>
      <xs:element name="any"/><xs:element name="explicit" type="xs:anyType"/>
    </xs:schema>"#,
        );
        for (xml, valid) in [
            ("<r><id>a</id><ref>a</ref><refs>a</refs></r>", true),
            ("<r><id>a</id><id>a</id></r>", false),
            ("<r><ref>missing</ref></r>", false),
            ("<r><id>a</id><refs>a missing</refs></r>", false),
            ("<any><unassessed/></any>", true),
            ("<explicit><unassessed/></explicit>", true),
            (
                "<unknown xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance' xmlns:p='http://www.w3.org/2001/XMLSchema' xsi:type='p:int'>1</unknown>",
                true,
            ),
            (
                "<unknown xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance' xmlns:p='http://www.w3.org/2001/XMLSchema' xsi:type='p:int'>bad</unknown>",
                false,
            ),
            (
                "<unknown xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance' xsi:type='unbound:int'>1</unknown>",
                false,
            ),
        ] {
            let document = link_fixtures::parse(xml);
            let run = || {
                schema
                    .validate_psvi(&document)
                    .unwrap()
                    .into_result()
                    .map_err(|error| error.as_slice().to_vec())
            };
            let (reference, _, _) = reference_links::tests::measure(false, run);
            assert_eq!(reference.is_ok(), valid, "{xml}");
            let (actual, _, _) = reference_links::tests::measure(true, run);
            assert_eq!(actual, reference, "{xml}");
        }
        thread::scope(|scope| {
            for _ in 0..4 {
                let schema = &schema;
                scope.spawn(move || {
                    for xml in ["<r><id>a</id><ref>a</ref></r>", "<r/>"] {
                        let document = link_fixtures::parse(xml);
                        assert!(schema.validate(&document).unwrap().is_valid());
                    }
                });
            }
        });
    }

    fn program(source: &str) -> Program {
        Program::compile(Document::parse(StringEventReader::from_str(source)).unwrap())
            .unwrap()
            .into_result()
            .unwrap()
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one schema covers every declaration kind a content automaton resolves"
    )]
    fn content_automata_preserve_diagnostics_and_psvi() {
        let mut schema = program(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' xmlns:t='urn:t' \
             targetNamespace='urn:t' elementFormDefault='qualified'>\
             <xs:complexType name='shape'><xs:attribute name='id' type='xs:int'/></xs:complexType>\
             <xs:complexType name='circle'><xs:complexContent><xs:extension base='t:shape'>\
             <xs:attribute name='r' type='xs:int' use='required'/>\
             </xs:extension></xs:complexContent></xs:complexType>\
             <xs:element name='shape' type='t:shape'/>\
             <xs:element name='circle' type='t:circle' substitutionGroup='t:shape'/>\
             <xs:element name='square' substitutionGroup='t:shape'/>\
             <xs:element name='abstract' type='xs:string' abstract='true'/>\
             <xs:element name='concrete' type='xs:string' substitutionGroup='t:abstract'/>\
             <xs:element name='blocked' type='t:shape' block='substitution'/>\
             <xs:element name='unblocked' type='t:shape' substitutionGroup='t:blocked'/>\
             <xs:element name='item' type='xs:int' nillable='true'/>\
             <xs:element name='tree'><xs:complexType><xs:sequence>\
             <xs:element ref='t:tree' minOccurs='0' maxOccurs='2'/></xs:sequence>\
             <xs:attribute name='v' type='xs:int'/></xs:complexType></xs:element>\
             <xs:element name='choice'><xs:complexType>\
             <xs:choice minOccurs='0' maxOccurs='unbounded'>\
             <xs:element name='a' type='xs:int'/>\
             <xs:element name='b' type='xs:string' nillable='true'/>\
             <xs:sequence><xs:element name='p' type='xs:int'/>\
             <xs:element name='q' type='xs:int' minOccurs='0'/></xs:sequence>\
             </xs:choice></xs:complexType></xs:element>\
             <xs:element name='refs'><xs:complexType><xs:sequence>\
             <xs:element ref='t:item' minOccurs='2' maxOccurs='4'/>\
             <xs:element ref='t:shape' minOccurs='0' maxOccurs='unbounded'/>\
             <xs:element ref='t:abstract' minOccurs='0'/>\
             <xs:element ref='t:blocked' minOccurs='0'/>\
             <xs:element name='u' form='unqualified' type='xs:int' minOccurs='0'/>\
             </xs:sequence></xs:complexType></xs:element>\
             <xs:element name='pos'><xs:complexType><xs:sequence>\
             <xs:element name='x' type='xs:string' fixed='1'/><xs:element ref='t:item'/>\
             <xs:element name='x' type='xs:string' fixed='2'/>\
             </xs:sequence></xs:complexType></xs:element>\
             </xs:schema>",
        );
        let cases = [
            ("<t:choice/>", true),
            (
                "<t:choice><t:a>1</t:a><t:b>x</t:b><t:p>1</t:p><t:q>2</t:q><t:p>3</t:p>\
                 <t:b xsi:nil='true'/></t:choice>",
                true,
            ),
            ("<t:choice><t:a>x</t:a></t:choice>", false),
            ("<t:choice><t:q>1</t:q></t:choice>", false),
            ("<t:choice><a>1</a></t:choice>", false),
            (
                "<t:refs><t:item>1</t:item><t:item xsi:nil='true'/><t:shape id='1'/>\
                 <t:circle r='2'/><t:square/><t:concrete>c</t:concrete><t:blocked/><u>3</u>\
                 </t:refs>",
                true,
            ),
            (
                "<t:refs><t:item>1</t:item><t:item>2</t:item>\
                 <t:shape xsi:type='t:circle' r='1'/></t:refs>",
                true,
            ),
            (
                "<t:refs><t:item>1</t:item><t:item>2</t:item><t:circle/></t:refs>",
                false,
            ),
            (
                "<t:refs><t:item>1</t:item><t:item>2</t:item><t:abstract>a</t:abstract></t:refs>",
                false,
            ),
            (
                "<t:refs><t:item>1</t:item><t:item>2</t:item><t:unblocked/></t:refs>",
                false,
            ),
            ("<t:refs><t:item>1</t:item></t:refs>", false),
            (
                "<t:tree v='1'><t:tree><t:tree v='x'/></t:tree><t:tree/></t:tree>",
                false,
            ),
            ("<t:tree><t:tree/><t:tree/><t:tree/></t:tree>", false),
            (
                "<t:pos><t:x>1</t:x><t:item>3</t:item><t:x>2</t:x></t:pos>",
                true,
            ),
            (
                "<t:pos><t:x>2</t:x><t:item>3</t:item><t:x>1</t:x></t:pos>",
                false,
            ),
        ];
        let documents: Vec<_> = cases
            .iter()
            .map(|(xml, _)| {
                let name_end = xml.find([' ', '/', '>']).unwrap();
                let xml = std::format!(
                    "{} xmlns:t='urn:t' xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance'{}",
                    &xml[..name_end],
                    &xml[name_end..],
                );
                Document::parse(StringEventReader::from_str(&xml)).unwrap()
            })
            .collect();
        let run = |schema: &Program| {
            documents
                .iter()
                .map(|doc| {
                    schema
                        .validate_psvi(doc)
                        .unwrap()
                        .into_result()
                        .map_err(|error| error.as_slice().to_vec())
                })
                .collect::<Vec<_>>()
        };
        let prepared = run(&schema);
        for (result, (xml, valid)) in prepared.iter().zip(cases) {
            assert_eq!(result.is_ok(), valid, "{xml}: {result:?}");
        }
        assert!(schema.inner.preparation.automata.len() >= 4);
        schema.inner.preparation.automata.clear();
        assert_eq!(prepared, run(&schema));
    }

    #[test]
    fn prepared_atomic_enumerations_preserve_values_and_diagnostics() {
        let mut schema = program(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
         <xs:element name='number'><xs:simpleType><xs:restriction base='xs:decimal'>\
         <xs:enumeration value='2.500'/><xs:enumeration value='3.25'/>\
         </xs:restriction></xs:simpleType></xs:element>\
         <xs:element name='flag'><xs:simpleType><xs:restriction base='xs:boolean'>\
         <xs:enumeration value='true'/></xs:restriction></xs:simpleType></xs:element>\
         </xs:schema>",
        );
        let cases = [
            ("<number>+02.50</number>", true),
            ("<number>3.2500</number>", true),
            ("<number>2.0</number>", false),
            ("<flag>1</flag>", true),
            ("<flag>false</flag>", false),
        ];
        let documents: Vec<_> = cases
            .iter()
            .map(|(xml, _)| Document::parse(StringEventReader::from_str(xml)).unwrap())
            .collect();
        let optimized: Vec<_> = documents
            .iter()
            .map(|doc| {
                schema
                    .validate(doc)
                    .unwrap()
                    .into_result()
                    .map_err(|error| error.as_slice().to_vec())
            })
            .collect();
        for (result, (_, valid)) in optimized.iter().zip(cases) {
            assert_eq!(result.is_ok(), valid);
        }
        schema.inner.preparation.atomic_enumerations.clear();
        let reference: Vec<_> = documents
            .iter()
            .map(|doc| {
                schema
                    .validate(doc)
                    .unwrap()
                    .into_result()
                    .map_err(|error| error.as_slice().to_vec())
            })
            .collect();
        assert_eq!(optimized, reference);
    }

    #[test]
    fn prepared_compound_enumerations_preserve_values_member_order_and_diagnostics() {
        let mut schema = program(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:simpleType name="Numbers"><xs:list itemType="xs:integer"/></xs:simpleType>
        <xs:simpleType name="L"><xs:restriction base="Numbers">
          <xs:enumeration value="01 +2"/><xs:enumeration value="3 4"/>
        </xs:restriction></xs:simpleType>
        <xs:simpleType name="Number"><xs:restriction base="xs:integer">
          <xs:minInclusive value="10"/>
        </xs:restriction></xs:simpleType>
        <xs:simpleType name="Members"><xs:union memberTypes="Number xs:boolean xs:string"/></xs:simpleType>
        <xs:simpleType name="U"><xs:restriction base="Members">
          <xs:enumeration value="1"/><xs:enumeration value="010"/><xs:enumeration value="word"/>
        </xs:restriction></xs:simpleType>
        <xs:simpleType name="Item"><xs:union memberTypes="xs:boolean xs:integer"/></xs:simpleType>
        <xs:simpleType name="Items"><xs:list itemType="Item"/></xs:simpleType>
        <xs:simpleType name="LI"><xs:restriction base="Items">
          <xs:enumeration value="1 02"/>
        </xs:restriction></xs:simpleType>
        <xs:simpleType name="TextFirst"><xs:union memberTypes="xs:string xs:integer"/></xs:simpleType>
        <xs:simpleType name="Texts"><xs:list itemType="TextFirst"/></xs:simpleType>
        <xs:simpleType name="TL"><xs:restriction base="Texts"><xs:enumeration value="01"/></xs:restriction></xs:simpleType>
        <xs:simpleType name="TU"><xs:restriction base="TextFirst"><xs:enumeration value="01"/></xs:restriction></xs:simpleType>
        <xs:simpleType name="ListMember"><xs:union memberTypes="Numbers xs:integer"/></xs:simpleType>
        <xs:simpleType name="UL"><xs:restriction base="ListMember"><xs:enumeration value="1 2"/></xs:restriction></xs:simpleType>
        <xs:element name="numbers" type="L"/><xs:element name="union" type="U"/>
        <xs:element name="items" type="LI"/><xs:element name="texts" type="TL"/>
        <xs:element name="outer" type="UL"/><xs:element name="text" type="TU"/>
        </xs:schema>"#,
        );
        assert!(!schema.inner.preparation.list_enumerations.is_empty());
        assert!(!schema.inner.preparation.union_enumerations.is_empty());
        let cases = [
            ("<numbers> 1&#x9;+2 </numbers>", true),
            ("<numbers>2 1</numbers>", false),
            ("<numbers>bad 2</numbers>", false),
            ("<union>true</union>", true),
            ("<union>10</union>", true),
            ("<union>word</union>", true),
            ("<union>other</union>", false),
            ("<items>true +2</items>", true),
            ("<items>1 3</items>", false),
            ("<texts>01</texts>", true),
            ("<texts>1</texts>", false),
            ("<outer>1 2</outer>", true),
            ("<outer>2 1</outer>", false),
            ("<text>1</text>", true),
            ("<text>x</text>", false),
        ];
        let documents: Vec<_> = cases
            .iter()
            .map(|(xml, _)| Document::parse(StringEventReader::from_str(xml)).unwrap())
            .collect();
        let run = |schema: &Program| {
            documents
                .iter()
                .map(|doc| {
                    schema
                        .validate(doc)
                        .unwrap()
                        .into_result()
                        .map_err(|error| error.as_slice().to_vec())
                })
                .collect::<Vec<_>>()
        };
        let prepared = run(&schema);
        for (result, (_, valid)) in prepared.iter().zip(cases) {
            assert_eq!(result.is_ok(), valid);
        }
        let lists = mem::take(&mut schema.inner.preparation.list_enumerations);
        let unions = mem::take(&mut schema.inner.preparation.union_enumerations);
        assert_eq!(prepared, run(&schema));
        schema.inner.preparation.list_enumerations = lists;
        schema.inner.preparation.union_enumerations = unions;
        assert_eq!(prepared, run(&schema));
    }

    #[test]
    fn compound_preparation_excludes_assertions_namespaces_and_identity_types() {
        let schema = program(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:p="urn:a">
        <xs:simpleType name="Asserted"><xs:restriction base="xs:integer">
          <xs:assertion test="$value = '01'"/>
        </xs:restriction></xs:simpleType>
        <xs:simpleType name="Members"><xs:union memberTypes="Asserted xs:token"/></xs:simpleType>
        <xs:simpleType name="U"><xs:restriction base="Members"><xs:enumeration value="1"/></xs:restriction></xs:simpleType>
        <xs:simpleType name="Names"><xs:list itemType="xs:QName"/></xs:simpleType>
        <xs:simpleType name="L"><xs:restriction base="Names"><xs:enumeration value="p:a"/></xs:restriction></xs:simpleType>
        <xs:simpleType name="Ids"><xs:union memberTypes="xs:ID xs:integer"/></xs:simpleType>
        <xs:simpleType name="I"><xs:restriction base="Ids"><xs:enumeration value="a"/></xs:restriction></xs:simpleType>
        <xs:element name="asserted" type="U"/><xs:element name="names" type="L"/><xs:element name="ids" type="I"/>
        </xs:schema>"#,
        );
        assert!(schema.inner.preparation.list_enumerations.is_empty());
        assert!(schema.inner.preparation.union_enumerations.is_empty());
        for (xml, valid) in [
            ("<asserted>1</asserted>", true),
            ("<asserted>01</asserted>", false),
            ("<names xmlns:p='urn:a' xmlns:q='urn:a'>q:a</names>", true),
            ("<names xmlns:p='urn:a' xmlns:q='urn:b'>q:a</names>", false),
            ("<names xmlns:p='urn:b' xmlns:q='urn:b'>q:a</names>", false),
        ] {
            let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
            assert_eq!(schema.validate(&doc).unwrap().is_valid(), valid, "{xml}");
        }
    }

    #[test]
    fn namespace_sensitive_list_enumerations_compare_every_value_on_its_own() {
        let schema = program(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:p="urn:a" xmlns:q="urn:b">
        <xs:simpleType name="Names"><xs:list itemType="xs:QName"/></xs:simpleType>
        <xs:simpleType name="L"><xs:restriction base="Names">
          <xs:enumeration value="p:long p:longer"/><xs:enumeration value="p:a q:b"/>
        </xs:restriction></xs:simpleType>
        <xs:element name="names" type="L"/>
        </xs:schema>"#,
        );
        for (xml, valid) in [
            (
                "<names xmlns:p='urn:a' xmlns:q='urn:b'>p:a q:b</names>",
                true,
            ),
            ("<names xmlns:p='urn:a' xmlns:q='urn:b'>p:a</names>", false),
            (
                "<names xmlns:p='urn:a' xmlns:q='urn:a'>q:long q:longer</names>",
                true,
            ),
            (
                "<names xmlns:p='urn:a' xmlns:q='urn:b'>q:long q:longer</names>",
                false,
            ),
        ] {
            let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
            assert_eq!(schema.validate(&doc).unwrap().is_valid(), valid, "{xml}");
        }
    }

    #[test]
    fn prepared_union_members_keep_schema_version_specific_lexical_rules() {
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:simpleType name="Members"><xs:union memberTypes="xs:double xs:token"/></xs:simpleType>
        <xs:element name="r"><xs:simpleType><xs:restriction base="Members">
        <xs:enumeration value="INF"/></xs:restriction></xs:simpleType></xs:element></xs:schema>"#;
        let doc = Document::parse(StringEventReader::from_str("<r>+INF</r>")).unwrap();
        for (version, valid) in [(SchemaVersion::Xsd10, false), (SchemaVersion::Xsd11, true)] {
            let mut schema = Program::compile_with_options(
                Document::parse(StringEventReader::from_str(source)).unwrap(),
                SchemaOptions::default().with_version(version),
            )
            .unwrap()
            .into_result()
            .unwrap();
            assert!(!schema.inner.preparation.union_enumerations.is_empty());
            let prepared = schema
                .validate(&doc)
                .unwrap()
                .into_result()
                .map_err(|error| error.as_slice().to_vec());
            assert_eq!(prepared.is_ok(), valid);
            schema.inner.preparation.union_enumerations.clear();
            assert_eq!(
                prepared,
                schema
                    .validate(&doc)
                    .unwrap()
                    .into_result()
                    .map_err(|error| error.as_slice().to_vec())
            );
        }
    }

    fn invalid_entries(error: AssessmentError) -> Vec<ValidationError> {
        let AssessmentError::Processing(errors) = error else {
            unreachable!("the fixture is a well-formed instance for a supported streaming schema");
        };
        errors.as_slice().to_vec()
    }

    fn prepared_source(types: usize, asserted: bool) -> String {
        let mut source = format!(r#"<xs:schema xmlns:xs="{XSD_NS}">"#);
        for index in 0..types {
            write!(source,
            r#"<xs:complexType name="t{index}"><xs:sequence><xs:element name="v" type="xs:int"/></xs:sequence>{}</xs:complexType><xs:element name="r{index}" type="t{index}"/>"#,
            if asserted { r#"<xs:assert test="v >= 0"/>"# } else { "" }
        ).unwrap();
        }
        source.push_str("</xs:schema>");
        source
    }

    fn width_source(width: usize, wildcard: bool) -> String {
        let mut source =
            format!(r#"<xs:schema xmlns:xs="{XSD_NS}"><xs:element name="r"><xs:complexType>"#);
        for index in 0..width {
            let policy = if index == 0 || index == width - 1 {
                "required"
            } else {
                "optional"
            };
            write!(
                source,
                r#"<xs:attribute name="a{index}" type="xs:int" use="{policy}"/>"#
            )
            .unwrap();
        }
        if wildcard {
            source.push_str(r#"<xs:attribute name="fixed" type="xs:int" fixed="9"/><xs:attribute name="default" type="xs:int" default="7"/><xs:attribute name="prohibited" use="prohibited"/><xs:anyAttribute processContents="lax"/>"#);
        }
        source.push_str("</xs:complexType></xs:element></xs:schema>");
        source
    }

    fn width_document(width: usize, case: &str) -> String {
        let mut xml = String::from("<r");
        for index in (0..width).rev() {
            if (case == "missing" && index == width - 1)
                || (case == "late" && index != 0 && index != width - 1)
            {
                continue;
            }
            let value = if case == "invalid" && (index == 0 || index == width - 1) {
                "bad"
            } else {
                "1"
            };
            write!(xml, r#" a{index}="{value}""#).unwrap();
        }
        if case == "foreign" {
            xml.push_str(r#" xmlns:p="urn:foreign" p:a0="x" extra="x""#);
        } else if case == "policies" {
            xml.push_str(r#" fixed="8" prohibited="x""#);
        }
        xml.push_str("/>");
        xml
    }

    #[test]
    fn prepared_identity_fields_share_syntax_and_preserve_ordered_failures() {
        let mut schema = program(&format!(
            "<xs:schema xmlns:xs='{XSD_NS}'><xs:element name='r'><xs:complexType>\
         <xs:sequence><xs:element name='row' maxOccurs='unbounded'><xs:complexType>\
         <xs:attribute name='a'/><xs:attribute name='b'/></xs:complexType></xs:element>\
         </xs:sequence></xs:complexType><xs:key name='k'><xs:selector xpath='row'/>\
         <xs:field xpath='@a'/><xs:field xpath='@b'/></xs:key></xs:element></xs:schema>"
        ));
        assert_eq!(schema.inner.preparation.identity_fields.len(), 1);
        let fields = schema
            .inner
            .preparation
            .identity_fields
            .values()
            .next()
            .unwrap()
            .as_ref()
            .unwrap();
        assert_eq!(fields.len(), 2);
        assert!(Arc::ptr_eq(
            &fields[0],
            schema.inner.preparation.xpaths["@a"].as_ref().unwrap()
        ));
        assert!(Arc::ptr_eq(
            &fields[1],
            schema.inner.preparation.xpaths["@b"].as_ref().unwrap()
        ));
        for input in [
            "<r><row a='1' b='A'/><row a='2' b='B'/></r>",
            "<r><row a='1' b='A'/><row a='1' b='A'/></r>",
            "<r><row a='1'/><row b='A'/></r>",
        ] {
            let doc = Document::parse(StringEventReader::from_str(input)).unwrap();
            let plans = mem::take(&mut schema.inner.preparation.identity_fields);
            let expected = schema
                .validate(&doc)
                .unwrap()
                .into_result()
                .map_err(|error| error.as_slice().to_vec());
            schema.inner.preparation.identity_fields = plans;
            for _ in 0..2 {
                let actual = schema
                    .validate(&doc)
                    .unwrap()
                    .into_result()
                    .map_err(|error| error.as_slice().to_vec());
                assert_eq!(actual, expected);
            }
        }
    }

    #[test]
    fn tiny_models_do_not_retain_underfilled_declaration_maps() {
        let schema = program(&prepared_source(100, false));
        assert!(schema.inner.preparation.flattened.is_empty());
        assert!(schema.inner.preparation.all_particles.is_empty());
        assert!(schema.inner.preparation.restrictions.is_empty());
        assert!(schema.inner.preparation.xpaths.is_empty());
        assert_eq!(schema.inner.preparation.collect_node_types, Some(false));
        let mut children = String::new();
        for index in 0..128 {
            write!(
                children,
                r#"<xs:element name="extra{index}" type="xs:int" minOccurs="0"/>"#
            )
            .unwrap();
        }
        let source = prepared_source(1, false)
            .replace("</xs:sequence>", &format!("{children}</xs:sequence>"));
        assert!(program(&source).inner.preparation.flattened.is_empty());
    }

    #[test]
    fn preparation_preserves_instance_isolation_and_sharing() {
        let mut optional = String::new();
        for index in 0..8 {
            write!(
                optional,
                r#"<xs:element name="optional{index}" type="xs:int" minOccurs="0"/>"#
            )
            .unwrap();
        }
        let source = prepared_source(10, true)
            .replace("</xs:sequence>", &format!("{optional}</xs:sequence>"))
            .replace("xs:sequence", "xs:all");
        let mut schema = program(&source);
        assert!(schema.inner.preparation.flattened.len() >= 10);
        assert_eq!(schema.inner.preparation.xpaths.len(), 1);
        let valid = Document::parse(StringEventReader::from_str("<r0><v>7</v></r0>")).unwrap();
        let invalid = Document::parse(StringEventReader::from_str("<r0><v>-1</v></r0>")).unwrap();
        let empty = Document::parse(StringEventReader::from_str("<r0/>")).unwrap();
        let prepared = mem::take(&mut schema.inner.preparation);
        let reference: Vec<_> = [&valid, &invalid, &empty]
            .into_iter()
            .map(|doc| {
                schema
                    .validate_psvi(doc)
                    .expect("assessment completed")
                    .into_result()
                    .map_err(|error| error.as_slice().to_vec())
            })
            .collect();
        schema.inner.preparation = prepared;
        for _ in 0..3 {
            let actual: Vec<_> = [&valid, &invalid, &empty]
                .into_iter()
                .map(|doc| {
                    schema
                        .validate_psvi(doc)
                        .expect("assessment completed")
                        .into_result()
                        .map_err(|error| error.as_slice().to_vec())
                })
                .collect();
            assert_eq!(actual, reference);
        }

        let a = Checker::new(&schema.inner, &valid);
        let b = Checker::new_with_psvi(&schema.inner, &invalid);
        let plan_a = a.compiled_xpath("v >= 0").unwrap();
        let plan_b = b.compiled_xpath("v >= 0").unwrap();
        assert!(Arc::ptr_eq(&plan_a, &plan_b));
        assert!(a.xpath_cache.borrow().is_empty());
        assert!(b.xpath_cache.borrow().is_empty());
        let ResolvedType::Complex(ct) =
            a.resolve_type(&schema.inner.element_by(None, "r0").unwrap().type_ref)
        else {
            unreachable!("complex fixture");
        };
        let Content::Elements(group) = &ct.content else {
            unreachable!("element fixture")
        };
        assert!(Arc::ptr_eq(
            &a.flattened_model(group),
            &b.flattened_model(group)
        ));
        assert!(a.flatten_cache.borrow().is_empty());
        assert!(b.flatten_cache.borrow().is_empty());
        thread::scope(|scope| {
            for index in 0..4 {
                let schema = &schema;
                scope.spawn(move || {
                    let doc = Document::parse(StringEventReader::from_str(
                        &(format!("<r{index}><v>{index}</v></r{index}>")),
                    ))
                    .unwrap();
                    schema
                        .validate_psvi(&doc)
                        .expect("assessment completed")
                        .into_result()
                        .unwrap();
                });
            }
        });
    }

    #[test]
    fn indexed_attribute_diagnostics_match_both_reference_orders() {
        for width in [4, 16, 31, 32, 33, 64, 128, 129, 512] {
            for (wildcard, version) in [
                (false, SchemaVersion::Xsd10),
                (true, SchemaVersion::Xsd10),
                (false, SchemaVersion::Xsd11),
                (true, SchemaVersion::Xsd11),
            ] {
                let options = SchemaOptions::default().with_version(version);
                let mut schema = Program::compile_with_options(
                    Document::parse(StringEventReader::from_str(
                        &(width_source(width, wildcard)),
                    ))
                    .unwrap(),
                    options,
                )
                .unwrap()
                .into_result()
                .unwrap();
                let indexes = mem::take(&mut schema.inner.preparation.attributes);
                let documents: Vec<_> =
                    ["all", "late", "missing", "invalid", "foreign", "policies"]
                        .into_iter()
                        .map(|case| {
                            Document::parse(StringEventReader::from_str(
                                &(width_document(width, case)),
                            ))
                            .unwrap()
                        })
                        .collect();
                let reference: Vec<_> = documents
                    .iter()
                    .map(|doc| {
                        schema
                            .validate_psvi(doc)
                            .expect("assessment completed")
                            .into_result()
                            .map_err(|error| error.as_slice().to_vec())
                    })
                    .collect();
                schema.inner.preparation.attributes = indexes;
                let actual: Vec<_> = documents
                    .iter()
                    .map(|doc| {
                        schema
                            .validate_psvi(doc)
                            .expect("assessment completed")
                            .into_result()
                            .map_err(|error| error.as_slice().to_vec())
                    })
                    .collect();
                assert_eq!(actual, reference, "width {width}, wildcard {wildcard}");
                if wildcard {
                    continue;
                }
                let plans = crate::xsd::validate::stream::Plans::new(&schema.inner);
                let mut checked = SchemaForStreaming {
                    schema,
                    plans: Arc::new(plans),
                };
                for case in ["all", "late", "missing", "invalid", "foreign"] {
                    let xml = width_document(width, case);
                    let run = |checked: &SchemaForStreaming| {
                        let mut byte_session = checked.byte_validator();
                        let bytes = byte_session
                            .push(xml.as_bytes())
                            .and_then(|()| byte_session.finish());
                        let mut reader = StringEventReader::from_str(&xml);
                        let mut event_session = checked.validate_events();
                        let events = loop {
                            let Some(event) = reader.next_raw_event().transpose().unwrap() else {
                                break event_session.finish();
                            };
                            if let Err(error) = event_session.push_raw(&event, reader.interner()) {
                                break Err(error);
                            }
                        };
                        (
                            bytes
                                .and_then(|report| {
                                    report.into_result().map_err(AssessmentError::Processing)
                                })
                                .map_err(invalid_entries),
                            events
                                .and_then(|report| {
                                    report.into_result().map_err(AssessmentError::Processing)
                                })
                                .map_err(invalid_entries),
                        )
                    };
                    let optimized = run(&checked);
                    let indexes = mem::take(&mut checked.schema.inner.preparation.attributes);
                    let reference = run(&checked);
                    checked.schema.inner.preparation.attributes = indexes;
                    assert_eq!(optimized, reference, "stream width {width}, case {case}");
                }
            }
        }
    }

    #[test]
    fn indexed_attributes_preserve_versioned_id_rules() {
        let source = width_source(64, true)
            .replace(
                "<xs:anyAttribute",
                r#"<xs:attribute name="first" type="xs:ID"/><xs:anyAttribute"#,
            )
            .replace(
                "</xs:schema>",
                r#"<xs:attribute name="second" type="xs:ID"/></xs:schema>"#,
            );
        let xml = width_document(64, "all").replace("/>", r#" first="one" second="two"/>"#);
        let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        for version in [SchemaVersion::Xsd10, SchemaVersion::Xsd11] {
            let options = SchemaOptions::default().with_version(version);
            let mut schema = Program::compile_with_options(
                Document::parse(StringEventReader::from_str(&source)).unwrap(),
                options,
            )
            .unwrap()
            .into_result()
            .unwrap();
            let optimized = schema
                .validate_psvi(&document)
                .expect("assessment completed")
                .into_result()
                .map_err(|error| error.as_slice().to_vec());
            assert_eq!(optimized.is_ok(), version == SchemaVersion::Xsd11);
            schema.inner.preparation.attributes.clear();
            assert_eq!(
                optimized,
                schema
                    .validate_psvi(&document)
                    .expect("assessment completed")
                    .into_result()
                    .map_err(|error| error.as_slice().to_vec())
            );
        }
    }

    #[test]
    fn indexed_attributes_keep_qualified_and_unqualified_names_distinct() {
        let source = width_source(64, false)
        .replacen(
            "><xs:element",
            r#" xmlns:p="urn:attr" targetNamespace="urn:attr"><xs:attribute name="a0" type="xs:boolean"/><xs:element"#,
            1,
        )
        .replace("</xs:complexType>", r#"<xs:attribute ref="p:a0"/></xs:complexType>"#);
        let mut schema = program(&source);
        for value in ["true", "2"] {
            let xml = width_document(64, "all").replacen(
                "<r",
                &format!(r#"<r xmlns="urn:attr" xmlns:p="urn:attr" p:a0="{value}""#),
                1,
            );
            let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            let optimized = schema
                .validate_psvi(&doc)
                .expect("assessment completed")
                .into_result()
                .map_err(|error| error.as_slice().to_vec());
            assert_eq!(optimized.is_ok(), value == "true");
            let indexes = mem::take(&mut schema.inner.preparation.attributes);
            let reference = schema
                .validate_psvi(&doc)
                .expect("assessment completed")
                .into_result()
                .map_err(|error| error.as_slice().to_vec());
            schema.inner.preparation.attributes = indexes;
            assert_eq!(optimized, reference);
        }
    }

    #[test]
    fn model_promotion_preserves_validation() {
        for (compositor, width) in [
            ("sequence", 1),
            ("sequence", 2),
            ("sequence", 8),
            ("sequence", 128),
            ("all", 1),
            ("all", 8),
            ("all", 32),
            ("all", 128),
        ] {
            let mut source = format!(
                r#"<xs:schema xmlns:xs="{XSD_NS}"><xs:element name="r"><xs:complexType><xs:{compositor}>"#
            );
            let mut xml = String::from("<r>");
            for index in 0..width {
                write!(source, r#"<xs:element name="v{index}" type="xs:int"/>"#).unwrap();
                write!(xml, "<v{index}>7</v{index}>").unwrap();
            }
            write!(
                source,
                "</xs:{compositor}></xs:complexType></xs:element></xs:schema>"
            )
            .unwrap();
            xml.push_str("</r>");
            let mut schema = program(&source);
            let instance = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            assert_eq!(
                !schema.inner.preparation.flattened.is_empty(),
                compositor == "all" && width >= 8
            );
            assert!(schema.validate(&instance).unwrap().is_valid());
            schema.inner.preparation = Preparation::default();
            assert!(schema.validate(&instance).unwrap().is_valid());
        }
    }

    #[test]
    fn indexed_attribute_policies_match_unindexed_validation() {
        for width in [4, 16, 64, 128, 129, 512] {
            for policy in ["wildcard", "prohibited", "default", "fixed"] {
                let (declaration, value) = match policy {
                    "wildcard" => (
                        r#"<xs:anyAttribute processContents="lax"/>"#,
                        r#" xmlns:p="urn:other" p:a0="1""#,
                    ),
                    "prohibited" => (
                        r#"<xs:attribute name="policy" use="prohibited"/>"#,
                        r#" policy="1""#,
                    ),
                    "default" => (
                        r#"<xs:attribute name="policy" type="xs:int" default="7"/>"#,
                        "",
                    ),
                    _ => (
                        r#"<xs:attribute name="policy" type="xs:int" fixed="7"/>"#,
                        r#" policy="8""#,
                    ),
                };
                let source = width_source(width, false).replace(
                    "</xs:complexType>",
                    &format!("{declaration}</xs:complexType>"),
                );
                let mut schema = program(&source);
                let instance = Document::parse(StringEventReader::from_str(
                    &(width_document(width, "all").replace("/>", &format!("{value}/>"))),
                ))
                .unwrap();
                let optimized = schema
                    .validate_psvi(&instance)
                    .expect("assessment completed")
                    .into_result()
                    .map_err(|error| error.as_slice().to_vec());
                assert_eq!(optimized.is_ok(), matches!(policy, "wildcard" | "default"));
                schema.inner.preparation.attributes.clear();
                assert_eq!(
                    optimized,
                    schema
                        .validate_psvi(&instance)
                        .expect("assessment completed")
                        .into_result()
                        .map_err(|error| error.as_slice().to_vec())
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::assertions_on_result_states,
        clippy::too_many_lines,
        clippy::unwrap_used,
        clippy::panic,
        clippy::redundant_clone,
        clippy::needless_raw_string_hashes,
        clippy::uninlined_format_args,
        reason = "test code"
    )]

    use crate::stream::adapters::StringEventReader;
    #[test]
    fn zero_dec11_canonical_absent_namespace_attribute_types_never_become_builtins() {
        let schema = Schema::new();
        let document = crate::dom::ReadOnlyDocument::new().expect("document");
        let checker = Checker::new(&schema, &document);
        for (reference, expected) in [
            (
                super::super::schema::expanded_key(None, "int"),
                BuiltIn::Unsupported,
            ),
            ("xs:int".into(), BuiltIn::Int),
            ("int".into(), BuiltIn::Int),
        ] {
            let declaration = AttributeDecl {
                name: "value".into(),
                namespace: None,
                simple_namespace: None,
                simple: SimpleRef::Named(reference.into()),
                required: false,
                fixed: None,
                prohibited: false,
                default: None,
                inheritable: false,
            };
            let resolved = checker.resolve_attribute_simple(&declaration);
            assert!(matches!(resolved.variety, SimpleVariety::Atomic(base) if base == expected));
        }
    }

    #[test]
    fn dec10_unprepared_checker_collects_descendant_types_for_each_assertion_owner_kind() {
        let compiled = super::super::parse::compile(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:complexType name='C'><xs:sequence><xs:element name='d' type='xs:date'/></xs:sequence><xs:assert test='data(child::d[1]) instance of xs:date'/></xs:complexType><xs:complexType name='Other'/><xs:element name='r' type='C'/></xs:schema>",
            &|_| None,
        ).expect("models");
        let mut complex = (*compiled.complex_types["C"]).clone();
        let Content::Elements(group) = &mut complex.content else {
            panic!("group")
        };
        let Term::Element(child) = &mut group.particles[0].term else {
            panic!("child")
        };
        child.type_ref = TypeRef::Inline(Box::new(TypeDef::Simple(Arc::new(SimpleType::atomic(
            BuiltIn::Date,
        )))));
        let complex = Arc::new(complex);
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<r><d>2000-01-01</d></r>"),
        )
        .expect("instance");
        for named_owner in [false, true] {
            let mut schema = Schema::new();
            let mut root = compiled.elements.values().next().expect("root").clone();
            root.type_ref = if named_owner {
                schema
                    .complex_types_ns
                    .insert(expanded_key(Some("urn:type"), "C"), Arc::clone(&complex));
                TypeRef::Named {
                    ns: Some("urn:type".into()),
                    local: "C".into(),
                    linked: ReferenceId::default(),
                }
            } else {
                TypeRef::Inline(Box::new(TypeDef::Complex(Arc::clone(&complex))))
            };
            schema.complex_types_ns.insert(
                expanded_key(Some("urn:type"), "Other"),
                Arc::clone(&compiled.complex_types["Other"]),
            );
            let mut unused = root.clone();
            unused.type_ref = TypeRef::Inline(Box::new(TypeDef::Simple(Arc::new(
                SimpleType::atomic(BuiltIn::String),
            ))));
            schema.elements.insert("r".into(), root);
            schema.elements.insert("unused".into(), unused);
            let root = document.document_element().expect("root").as_node();
            let mut checker = Checker::new(&schema, &document);
            checker.check_element(root, &schema.elements["r"], Path::Root("r"));
            assert!(
                checker.entries.is_empty(),
                "typed descendant assertion: {:?}",
                checker.entries
            );
        }
    }

    use super::super::model::Assertion;
    use super::super::model::Derivation;
    use super::super::model::ReferenceId;
    use super::super::model::{ExplicitTimezone, Facets, NotQName, OpenContentMode};
    use super::super::parse;
    use super::super::schema::expanded_key_compact;
    use super::content_model::*;
    use super::facets::*;
    use super::wildcards::*;
    use super::*;
    use alloc::sync::Arc as Rc;

    use crate::dom::ReadOnlyDocument as Document;
    use core::cmp::Ordering;

    #[test]
    fn campaign_unresolved_nested_simple_types_do_not_escape_resolution_admission() {
        let doc =
            Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>")).unwrap();
        let mut schema = Schema::new();
        schema.has_unresolved_types = true;
        let reference = SimpleRef::Inline(Arc::new(SimpleType {
            variety: SimpleVariety::Union(vec![SimpleRef::Named("Missing".into())]),
            ..SimpleType::atomic(BuiltIn::String)
        }));
        let checker = Checker::new(&schema, &doc);
        assert!(matches!(
            checker.resolve_simple(&reference).variety,
            SimpleVariety::Atomic(BuiltIn::Unsupported)
        ));
        let declaration = AttributeDecl {
            name: "a".into(),
            namespace: None,
            simple: reference,
            simple_namespace: None,
            required: false,
            prohibited: false,
            fixed: None,
            default: None,
            inheritable: false,
        };
        assert!(matches!(
            checker.resolve_attribute_simple(&declaration).variety,
            SimpleVariety::Atomic(BuiltIn::Unsupported)
        ));
    }

    #[test]
    fn campaign_pending_keyrefs_share_one_membership_table_per_key_and_scope() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><c/></r>",
        ))
        .unwrap();
        let root = doc.root().as_node().child_elements().next().unwrap();
        let child = root.as_node().child_elements().next().unwrap();
        let schema = Schema::new();
        let mut checker = Checker::new(&schema, &doc);
        for scope in [root.as_node().handle(), child.as_node().handle()] {
            checker
                .global_key_sets
                .insert(("key".into(), ScopeHandle::new(scope)), vec![vec![]]);
            for name in ["first", "second"] {
                checker.pending_keyrefs.push((
                    "key".into(),
                    name.into(),
                    scope,
                    vec![vec![]],
                    "/r".into(),
                ));
            }
        }
        KEYREF_MEMBERSHIP_BUILDS.with(|count| count.set(0));
        checker.check_pending_keyrefs();
        assert_eq!(checker.entries.len(), 0);
        assert_eq!(KEYREF_MEMBERSHIP_BUILDS.with(Cell::get), 2);
    }

    #[test]
    fn campaign_operational_failure_reporting_keeps_only_the_first_resource_finding() {
        let doc =
            Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>")).unwrap();
        let schema = Schema::new();
        let mut checker = Checker::new(&schema, &doc);
        checker.err(
            ValidationErrorCategory::ResourceLimit,
            Path::Root("r"),
            "first",
        );
        checker.err(ValidationErrorCategory::Type, Path::Root("r"), "ignored");
        checker.err(
            ValidationErrorCategory::ResourceLimit,
            Path::Root("r"),
            "also ignored",
        );
        assert_eq!(checker.messages(), ["/r: first"]);
        let mut checker = Checker::new(&schema, &doc);
        checker.record_xpath_failure(&crate::Error::resource_limit(crate::Position::START));
        checker.err(ValidationErrorCategory::Type, Path::Root("r"), "ignored");
        checker.err(
            ValidationErrorCategory::ResourceLimit,
            Path::Root("r"),
            "reported",
        );
        assert_eq!(checker.messages(), ["/r: reported"]);
        let mut checker = Checker::new(&schema, &doc);
        checker.record_xpath_failure(&crate::Error::well_formedness(crate::Position::START));
        checker.err(ValidationErrorCategory::Type, Path::Root("r"), "ordinary");
        assert_eq!(checker.messages(), ["/r: ordinary"]);
    }

    #[test]
    fn campaign_empty_entity_values_do_not_create_identity_findings() {
        let doc =
            Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>")).unwrap();
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let schema = Schema::new();
        let mut checker = Checker::new(&schema, &doc);
        checker.record_id_value(IdKind::Entity, " \t ", Path::Root("r"), root);
        assert_eq!(checker.entries.len(), 0);
        checker.record_id_value(IdKind::Entity, "missing", Path::Root("r"), root);
        assert_eq!(checker.entries.len(), 1);
    }

    #[test]
    fn campaign_unresolved_idref_paths_reserve_every_name_and_separator_exactly_once() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<outer><middle><leaf/></middle></outer>",
        ))
        .unwrap();
        let outer = doc.root().as_node().child_elements().next().unwrap();
        let middle = outer.as_node().child_elements().next().unwrap();
        let leaf = middle.as_node().child_elements().next().unwrap().as_node();
        let schema = Schema::new();
        let mut checker = Checker::new(&schema, &doc);
        checker.idref_refs.push(("missing".into(), leaf.handle()));
        IDREF_PATH_CAPACITY.with(|capacity| capacity.set(0));
        checker.check_id_references();
        assert_eq!(checker.entries.len(), 1);
        assert_eq!(checker.entries[0].path(), Some("/outer/middle/leaf"));
        assert_eq!(
            IDREF_PATH_CAPACITY.with(Cell::get),
            "/outer/middle/leaf".len()
        );
        assert_eq!(checker.idref_refs.len(), 0);
    }

    #[test]
    #[cfg(feature = "std")]
    fn campaign_linked_root_assessment_borrows_constraint_metadata() {
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r" type="xs:string"><xs:unique name="U"><xs:selector xpath="."/><xs:field xpath="."/></xs:unique></xs:element></xs:schema>"#;
        let schema = parse::compile(source, &|_| None).unwrap();
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r>x</r>",
        ))
        .unwrap();
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        assert_eq!(schema.element_by(None, "r").unwrap().constraints.len(), 1);
        for linked in [true, false] {
            let _ = reference_links::tests::measure(linked, || {
                let mut checker = Checker::new(&schema, &doc);
                ROOT_DECLARATION_COPIES.with(|copies| copies.set(0));
                checker.check_root(root);
                assert!(checker.entries.is_empty(), "{:?}", checker.entries);
                assert_eq!(
                    ROOT_DECLARATION_COPIES.with(Cell::get),
                    usize::from(!linked)
                );
            });
        }
    }

    #[test]
    fn campaign_nameless_external_root_does_not_match_a_fallback_declaration() {
        let schema = parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="xyzzy" type="xs:string"/></xs:schema>"#,
            &|_| None,
        ).unwrap();
        let doc = crate::xsd::schema_size::mutation_source(23);
        let root = NodeRef::from_position(&doc, 1);
        let mut checker = Checker::new(&schema, &doc);
        checker.check_root(root);
        assert_eq!(checker.entries.len(), 1);
        assert_eq!(
            checker.entries[0].category(),
            ValidationErrorCategory::MissingDeclaration
        );
    }

    #[test]
    fn campaign_resource_failure_does_not_consume_pending_idrefs() {
        let schema = parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r" type="xs:string"/></xs:schema>"#,
            &|_| None,
        ).unwrap();
        let doc =
            Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>")).unwrap();
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let mut checker = Checker::new(&schema, &doc);
        checker.idref_refs.push(("missing".into(), root.handle()));
        checker.err(
            ValidationErrorCategory::ResourceLimit,
            Path::Root("r"),
            "work budget exhausted",
        );
        checker.check_root(root);
        assert_eq!(checker.entries.len(), 1);
        assert_eq!(
            checker.entries[0].category(),
            ValidationErrorCategory::ResourceLimit
        );
        assert_eq!(checker.idref_refs.len(), 1);
    }

    fn assertion(test: &str) -> Assertion {
        Assertion {
            test: test.to_string().into(),
            namespaces: Rc::default(),
            default_ns: None,
        }
    }

    #[test]
    fn reference_memos_recheck_names_when_a_transient_address_is_reused() {
        let schema = Schema::new();
        let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let checker = Checker::new(&schema, &doc);
        let mut references: Vec<_> = (0..=reference_memo::INDEX_THRESHOLD)
            .map(|_| TypeRef::Named {
                ns: Some(XSD_NS.into()),
                local: "string".into(),
                linked: ReferenceId::default(),
            })
            .collect();
        for reference in &references {
            assert!(matches!(
                checker.resolve_type(reference),
                ResolvedType::Simple(_)
            ));
        }
        references[0] = TypeRef::Named {
            ns: Some(XSD_NS.into()),
            local: "int".into(),
            linked: ReferenceId::default(),
        };
        let ResolvedType::Simple(actual) = checker.resolve_type(&references[0]) else {
            panic!("expected simple type");
        };
        let ResolvedType::Simple(expected) = checker.resolve_named_type(Some(XSD_NS), "int") else {
            panic!("expected simple type");
        };
        assert!(Rc::ptr_eq(&actual, &expected));
        let mut simple: Vec<_> = (0..=reference_memo::INDEX_THRESHOLD)
            .map(|_| SimpleRef::Named("xs:string".into()))
            .collect();
        for reference in &simple {
            checker.resolve_simple(reference);
        }
        simple[0] = SimpleRef::Named("xs:int".into());
        assert!(Rc::ptr_eq(&checker.resolve_simple(&simple[0]), &expected));
    }

    fn schema_with_declared() -> Schema {
        let mut schema = Schema::new();
        schema.target_namespace = Some("urn:t".to_string().into());
        schema.elements.insert(
            expanded_key(Some("urn:t"), "known"),
            ElementDecl {
                name: "known".to_string().into(),
                namespace: Some("urn:t".to_string().into()),
                type_ref: TypeRef::named_local("xs:string"),
                implicit_any_type: false,
                nillable: false,
                is_abstract: false,
                fixed: None,
                default: None,
                substitution_group: Vec::new(),
                block: DerivationSet::default(),
                constraints: Vec::new(),
                alternatives: Vec::new(),
                reference: false,
                recursive: false,
            },
        );
        schema
    }

    #[test]
    fn low_level_wildcards_and_simple_helpers_cover_all_variants() {
        let schema = schema_with_declared();
        let any = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Strict,
            not_qnames: Vec::new(),
        };
        let other = Wildcard {
            namespace: WildcardNs::Other,
            process: ProcessContents::Lax,
            not_qnames: Vec::new(),
        };
        let list = Wildcard {
            namespace: WildcardNs::List(vec![Some("urn:x".to_string()), None]),
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        let not_list = Wildcard {
            namespace: WildcardNs::NotList(vec![Some("urn:t".to_string()), None]),
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        assert!(wildcard_allows(&any, None, Some("urn:t")));
        assert!(wildcard_allows(&other, Some("urn:x"), Some("urn:t")));
        assert!(!wildcard_allows(&other, None, Some("urn:t")));
        assert!(!wildcard_allows(&other, Some("urn:t"), Some("urn:t")));
        assert!(wildcard_allows(&list, None, Some("urn:t")));
        assert!(wildcard_allows(&list, Some("urn:x"), Some("urn:t")));
        assert!(!wildcard_allows(&list, Some("urn:y"), Some("urn:t")));
        assert!(wildcard_allows(&not_list, Some("urn:y"), Some("urn:t")));
        assert!(!wildcard_allows(&not_list, Some("urn:t"), Some("urn:t")));

        let blocked_qname = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Skip,
            not_qnames: vec![NotQName::QName(expanded_key(Some("urn:t"), "known"))],
        };
        assert!(!wildcard_allows_key(
            &blocked_qname,
            &expanded_key(Some("urn:t"), "known"),
            &schema,
            WildKind::Element,
            &BTreeSet::new(),
        ));
        assert!(wildcard_allows_key(
            &blocked_qname,
            &expanded_key(Some("urn:t"), "other"),
            &schema,
            WildKind::Element,
            &BTreeSet::new(),
        ));
        let blocked_defined = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Skip,
            not_qnames: vec![NotQName::Defined, NotQName::DefinedSibling],
        };
        assert!(!wildcard_allows_key(
            &blocked_defined,
            &expanded_key(Some("urn:t"), "known"),
            &schema,
            WildKind::Element,
            &BTreeSet::new(),
        ));
        assert!(wildcard_allows_key(
            &blocked_defined,
            &expanded_key(Some("urn:t"), "unknown"),
            &schema,
            WildKind::Element,
            &BTreeSet::new(),
        ));

        assert!(wildcards_overlap(&any, &list, &schema));
        assert!(wildcards_overlap(&other, &other, &schema));
        assert!(wildcards_overlap(&list, &other, &schema));
        assert!(wildcards_overlap(
            &list,
            &Wildcard {
                namespace: WildcardNs::List(vec![Some("urn:x".to_string())]),
                process: ProcessContents::Skip,
                not_qnames: Vec::new(),
            },
            &schema
        ));
        assert!(!wildcards_overlap(
            &Wildcard {
                namespace: WildcardNs::List(vec![Some("urn:a".to_string())]),
                process: ProcessContents::Skip,
                not_qnames: Vec::new(),
            },
            &Wildcard {
                namespace: WildcardNs::List(vec![Some("urn:b".to_string())]),
                process: ProcessContents::Skip,
                not_qnames: Vec::new(),
            },
            &schema
        ));

        assert_eq!(apply_white_space(WhiteSpace::Preserve, " a\tb "), " a\tb ");
        assert_eq!(apply_white_space(WhiteSpace::Replace, "a\tb\nc"), "a b c");
        assert_eq!(apply_white_space(WhiteSpace::Collapse, " a\t b\n"), "a b");
        assert_eq!(
            effective_white_space(&SimpleType::atomic(BuiltIn::String)),
            WhiteSpace::Preserve
        );
        assert_eq!(
            effective_white_space(&SimpleType::atomic(BuiltIn::NormalizedString)),
            WhiteSpace::Replace
        );
        assert_eq!(
            effective_white_space(&SimpleType::atomic(BuiltIn::Int)),
            WhiteSpace::Collapse
        );
        assert_eq!(kind_word(&ConstraintKind::Unique), "unique");
        assert_eq!(kind_word(&ConstraintKind::Key), "key");
        assert_eq!(
            kind_word(&ConstraintKind::KeyRef("k".to_string().into())),
            "keyref"
        );
    }

    #[test]
    fn low_level_atomic_facets_cover_ranges_digits_qnames_and_assertions() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:p="urn:p" xmlns:xs="http://www.w3.org/2001/XMLSchema"><n>5</n></r>"#,
        ))
        .unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let child = root
            .child_elements()
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();

        let mut f = Facets {
            enumeration: vec!["true".to_string().into()],
            ..Facets::default()
        };
        assert!(validate_atomic(BuiltIn::Boolean, &f, "1", Some(root), &doc, true).is_ok());
        assert!(validate_atomic(BuiltIn::Boolean, &f, "false", Some(root), &doc, true).is_err());

        f = Facets {
            length: Some(2),
            min_length: Some(1),
            max_length: Some(3),
            patterns: vec![vec![super::super::regex::Regex::compile("[A-Z]+")]],
            ..Facets::default()
        };
        assert!(validate_atomic(BuiltIn::String, &f, "AB", Some(root), &doc, true).is_ok());
        assert!(validate_atomic(BuiltIn::String, &f, "A", Some(root), &doc, true).is_err());
        assert!(validate_atomic(BuiltIn::String, &f, "ABCD", Some(root), &doc, true).is_err());
        assert!(validate_atomic(BuiltIn::String, &f, "A1", Some(root), &doc, true).is_err());

        assert!(
            validate_atomic(
                BuiltIn::QName,
                &Facets::default(),
                "p:name",
                Some(root),
                &doc,
                true
            )
            .is_ok()
        );
        assert!(
            validate_atomic(
                BuiltIn::QName,
                &Facets::default(),
                "u:name",
                Some(root),
                &doc,
                true
            )
            .is_err()
        );
        assert!(value_equal(
            &SimpleType::atomic(BuiltIn::QName),
            "p:a",
            "p:a",
            Some(root),
            &doc
        ));

        for (base, good, low, high) in [
            (BuiltIn::Decimal, "5.50", "5.49", "5.51"),
            (BuiltIn::Double, "5.5", "5.4", "5.6"),
            (BuiltIn::Date, "2026-07-15", "2026-07-14", "2026-07-16"),
            (BuiltIn::Time, "12:00:00", "11:59:59", "12:00:01"),
            (
                BuiltIn::DateTimeStamp,
                "2026-07-15T12:00:00Z",
                "2026-07-15T11:59:59Z",
                "2026-07-15T12:00:01Z",
            ),
            (BuiltIn::GYear, "2026", "2025", "2027"),
            (BuiltIn::GMonth, "--07", "--06", "--08"),
            (BuiltIn::GDay, "---15", "---14", "---16"),
            (BuiltIn::GYearMonth, "2026-07", "2026-06", "2026-08"),
            (BuiltIn::GMonthDay, "--07-15", "--07-14", "--07-16"),
        ] {
            let facets = Facets {
                min_inclusive: Some(low.to_string().into()),
                max_inclusive: Some(high.to_string().into()),
                min_exclusive: Some(low.to_string().into()),
                max_exclusive: Some(high.to_string().into()),
                ..Facets::default()
            };
            assert!(
                validate_atomic(base, &facets, good, Some(root), &doc, true).is_ok(),
                "{base:?} accepted {good}"
            );
            assert!(check_range(base, low, &facets).is_err());
            assert!(check_range(base, high, &facets).is_err());
        }

        let digits = Facets {
            total_digits: Some(3),
            fraction_digits: Some(2),
            ..Facets::default()
        };
        assert!(validate_atomic(BuiltIn::Decimal, &digits, "1.20", Some(root), &doc, true).is_ok());
        assert!(
            validate_atomic(BuiltIn::Decimal, &digits, "1234", Some(root), &doc, true).is_err()
        );
        assert!(
            validate_atomic(BuiltIn::Decimal, &digits, "1.234", Some(root), &doc, true).is_err()
        );
        assert!(check_digits(&digits, "not-decimal").is_ok());
        assert_eq!(value_length(BuiltIn::HexBinary, "0A0B"), 2);
        assert_eq!(value_length(BuiltIn::Base64Binary, "TWE="), 2);
        assert_eq!(value_length(BuiltIn::Base64Binary, "bad"), 3);

        let asserted = Facets {
            assertions: vec![assertion("number($value) = 5")],
            ..Facets::default()
        };
        assert!(
            check_simple_assertions(
                &asserted,
                Some(crate::dom::NodeRef::new(&doc, child)),
                &doc,
                &Value::Str("5".to_string())
            )
            .is_ok()
        );
        let mut namespaced = assertion("number($value) = 5");
        Arc::make_mut(&mut namespaced.namespaces).insert("p".into(), "urn:p".into());
        assert!(
            check_simple_assertions(
                &Facets {
                    assertions: vec![namespaced],
                    ..Facets::default()
                },
                Some(crate::dom::NodeRef::new(&doc, child)),
                &doc,
                &Value::Str("5".to_string())
            )
            .is_ok()
        );
        let false_asserted = Facets {
            assertions: vec![assertion("number($value) = 6")],
            ..Facets::default()
        };
        assert!(
            check_simple_assertions(
                &false_asserted,
                Some(crate::dom::NodeRef::new(&doc, child)),
                &doc,
                &Value::Str("5".to_string())
            )
            .is_err()
        );
        // A simpleType assertion that references the (absent) context item is a dynamic error.
        let focus_asserted = Facets {
            assertions: vec![assertion("number(.) = 5")],
            ..Facets::default()
        };
        assert!(
            check_simple_assertions(
                &focus_asserted,
                Some(crate::dom::NodeRef::new(&doc, child)),
                &doc,
                &Value::Str("5".to_string())
            )
            .is_err()
        );
        let invalid_asserted = Facets {
            assertions: vec![assertion("[")],
            ..Facets::default()
        };
        assert!(
            check_simple_assertions(
                &invalid_asserted,
                Some(crate::dom::NodeRef::new(&doc, child)),
                &doc,
                &Value::Str("5".to_string())
            )
            .is_err()
        );
        assert!(
            check_simple_assertions(&asserted, None, &doc, &Value::Str("5".to_string())).is_ok()
        );

        assert!(value_equal(
            &SimpleType::atomic(BuiltIn::Boolean),
            "1",
            "true",
            Some(root),
            &doc
        ));
        assert!(value_equal(
            &SimpleType::atomic(BuiltIn::Decimal),
            "+001.230",
            "1.23",
            Some(root),
            &doc
        ));
        assert_eq!(canonical_decimal("-000.000"), "0");
        assert_eq!(compare_decimal("bad", "worse"), Ordering::Less);
        assert_eq!(parse_xsd_float("INF"), Some(f64::INFINITY));
        assert!(parse_xsd_float("NaN").unwrap().is_nan());
        assert!(parse_xsd_float("not").is_none());
    }

    #[test]
    // These reach `schema_errors` through the internal API, so they pin its behaviour but say nothing
    // about whether public Schema validation can still arrive there. The public-path counterparts live
    // in `tests/xsd/substitution_groups.rs`, `tests/xsd/complex_types.rs`, and
    // `tests/xsd/content_models.rs`. DESIGN.md §12.3 gives the reachability classification.
    fn schema_error_checker_covers_final_substitution_and_upa_paths() {
        let no_resolve = |_loc: &str| None;
        let missing_head = parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:o="urn:other">
          <xs:import namespace="urn:other"/>
          <xs:element name="member" type="xs:string" substitutionGroup="o:missing"/>
        </xs:schema>"#,
            &no_resolve,
        )
        .unwrap();
        assert!(
            schema_errors(&missing_head, false, false)
                .iter()
                .any(|e| e.contains("not declared"))
        );

        // A head that blocks substitution is NOT a schema error for the member (it only prevents
        // substitution at instance time).
        let blocked = parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="head" type="xs:string" block="substitution"/>
          <xs:element name="member" type="xs:string" substitutionGroup="head"/>
        </xs:schema>"#,
            &no_resolve,
        )
        .unwrap();
        assert!(
            !schema_errors(&blocked, false, false)
                .iter()
                .any(|e| e.contains("substitute"))
        );

        // A complex type final for extension is rejected at compile time.
        let finaled = parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="Base" final="extension"><xs:sequence/></xs:complexType>
          <xs:complexType name="Derived">
            <xs:complexContent><xs:extension base="Base"/></xs:complexContent>
          </xs:complexType>
        </xs:schema>"#,
            &no_resolve,
        )
        .unwrap_err();
        assert!(finaled.contains("'final' for extension"));

        // Overlapping wildcards in a choice remain a UPA violation when the schema contains imports.
        let wildcard_upa = parse::compile(
            r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:import namespace="urn:other"/>
          <xs:element name="root"><xs:complexType><xs:choice>
            <xs:any namespace="##any" processContents="skip"/>
            <xs:any namespace="##any" processContents="skip"/>
          </xs:choice></xs:complexType></xs:element>
        </xs:schema>"###,
            &no_resolve,
        )
        .unwrap_err();
        assert!(wildcard_upa.contains("Unique Particle"));
    }

    fn decl(name: &str) -> ElementDecl {
        ElementDecl {
            name: name.to_string().into(),
            namespace: None,
            type_ref: TypeRef::named_local("xs:string"),
            implicit_any_type: false,
            nillable: false,
            is_abstract: false,
            fixed: None,
            default: None,
            substitution_group: Vec::new(),
            block: DerivationSet::default(),
            constraints: Vec::new(),
            alternatives: Vec::new(),
            reference: false,
            recursive: false,
        }
    }

    fn expanded_type_ref(namespace: Option<&str>, local: &str) -> TypeRef {
        TypeRef::Named {
            ns: namespace.map(Arc::from),
            local: local.into(),
            linked: ReferenceId::default(),
        }
    }

    fn particle(name: &str, min: u32, max: MaxOccurs) -> Particle {
        Particle {
            term: Term::Element(decl(name)),
            min_occurs: min,
            max_occurs: max,
        }
    }

    #[test]
    fn schema_correctness_helpers_cover_derivation_and_glushkov_edges() {
        let list = SimpleType {
            variety: SimpleVariety::List(Box::new(SimpleRef::Named("xs:int".to_string().into()))),
            facets: Facets::default(),
            id_kind: IdKind::None,
            base: None,
        };
        let union = SimpleType {
            variety: SimpleVariety::Union(vec![SimpleRef::Named("xs:int".to_string().into())]),
            facets: Facets::default(),
            id_kind: IdKind::None,
            base: None,
        };
        assert!(simple_type_compatible(&list, &list));
        assert!(simple_type_compatible(&union, &union));
        assert!(!simple_type_compatible(&list, &union));

        let mut schema = Schema::new();
        schema
            .simple_types
            .insert("List".to_string(), Rc::new(list.clone()));
        schema
            .simple_types
            .insert("Union".to_string(), Rc::new(union.clone()));
        schema.complex_types.insert(
            "Base".to_string(),
            Rc::new(ComplexType {
                attributes: Vec::new(),
                attribute_wildcard: None,
                content: Content::Empty,
                mixed: false,
                is_abstract: false,
                derivation: None,
                final_: DerivationSet::default(),
                block: DerivationSet::default(),
                assertions: Vec::new(),
                open_content: None,
            }),
        );
        schema.complex_types.insert(
            "Mid".to_string(),
            Rc::new(ComplexType {
                attributes: Vec::new(),
                attribute_wildcard: None,
                content: Content::Empty,
                mixed: false,
                is_abstract: false,
                derivation: Some(Derivation {
                    method: DerivationMethod::Extension,
                    base: "Base".to_string().into(),
                }),
                final_: DerivationSet::default(),
                block: DerivationSet::default(),
                assertions: Vec::new(),
                open_content: None,
            }),
        );
        schema.complex_types.insert(
            "Leaf".to_string(),
            Rc::new(ComplexType {
                attributes: Vec::new(),
                attribute_wildcard: None,
                content: Content::Empty,
                mixed: false,
                is_abstract: false,
                derivation: Some(Derivation {
                    method: DerivationMethod::Restriction,
                    base: "Mid".to_string().into(),
                }),
                final_: DerivationSet::default(),
                block: DerivationSet::default(),
                assertions: Vec::new(),
                open_content: None,
            }),
        );

        assert!(type_validly_derives(
            &schema,
            &TypeRef::named_local("Leaf"),
            &TypeRef::named_local("Base")
        ));
        assert!(type_validly_derives(
            &schema,
            &TypeRef::named_local("List"),
            &TypeRef::named_local("List")
        ));
        assert!(!type_validly_derives(
            &schema,
            &TypeRef::named_local("List"),
            &TypeRef::named_local("Base")
        ));
        assert!(!complex_derives_from(&schema, "Base", "Missing"));
        assert!(!complex_derives_from(&schema, "Missing", "Base"));
        assert_eq!(
            type_ref_name(&TypeRef::Inline(Box::new(TypeDef::Simple(Rc::new(list))))),
            None
        );

        let seq_follow_collision = Group {
            compositor: Compositor::Sequence,
            particles: vec![
                particle("a", 0, MaxOccurs::Bounded(1)),
                particle("b", 0, MaxOccurs::Bounded(1)),
                particle("a", 1, MaxOccurs::Bounded(1)),
            ],
        };
        let mut errors = Vec::new();
        check_upa(&schema, &seq_follow_collision, "Seq", &mut errors, false);
        assert!(errors.iter().any(|e| e.contains("Seq")));

        let all_group = Group {
            compositor: Compositor::All,
            particles: vec![
                particle("a", 1, MaxOccurs::Bounded(2)),
                particle("b", 0, MaxOccurs::Unbounded),
            ],
        };
        let mut g = Glushkov::new(&schema, false);
        let frag = g.build_group(&all_group);
        assert!(!frag.nullable);
        assert!(!frag.first.is_empty());
        assert!(!frag.last.is_empty());

        let empty_choice = Group {
            compositor: Compositor::Choice,
            particles: Vec::new(),
        };
        let frag = Glushkov::new(&schema, false).build_group(&empty_choice);
        assert!(frag.nullable);
    }

    #[test]
    fn complex_derivation_walk_reaches_a_base_behind_every_named_type() {
        const DEPTH: usize = 100;
        let mut schema = Schema::new();
        for level in 0..=DEPTH {
            schema.complex_types.insert(
                format!("T{level}"),
                Rc::new(ComplexType {
                    attributes: Vec::new(),
                    attribute_wildcard: None,
                    content: Content::Empty,
                    mixed: false,
                    is_abstract: false,
                    derivation: (level > 0).then(|| Derivation {
                        method: DerivationMethod::Extension,
                        base: format!("T{}", level - 1).into(),
                    }),
                    final_: DerivationSet::default(),
                    block: DerivationSet::default(),
                    assertions: Vec::new(),
                    open_content: None,
                }),
            );
        }
        assert!(complex_derives_from(&schema, &format!("T{DEPTH}"), "T0"));
        assert!(!complex_derives_from(&schema, "T0", &format!("T{DEPTH}")));
    }

    #[test]
    fn checker_private_method_edges_are_covered_directly() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
            xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xsi:type="Same" xsi:nil="true"><child/><a/><b/><foreign xmlns="urn:f"/></root>"#,
        ))
        .unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let mut schema = Schema::new();
        schema.complex_types.insert(
            "ComplexSimpleName".to_string(),
            Rc::new(ComplexType {
                attributes: Vec::new(),
                attribute_wildcard: None,
                content: Content::Empty,
                mixed: false,
                is_abstract: false,
                derivation: None,
                final_: DerivationSet::default(),
                block: DerivationSet::default(),
                assertions: Vec::new(),
                open_content: None,
            }),
        );
        schema.complex_types.insert(
            "Same".to_string(),
            Rc::new(ComplexType {
                attributes: Vec::new(),
                attribute_wildcard: None,
                content: Content::Empty,
                mixed: false,
                is_abstract: false,
                derivation: None,
                final_: DerivationSet::default(),
                block: DerivationSet::default(),
                assertions: Vec::new(),
                open_content: None,
            }),
        );
        let mut checker = Checker::new(&schema, &doc);

        let resolved =
            checker.resolve_simple(&SimpleRef::Named("ComplexSimpleName".to_string().into()));
        assert!(matches!(
            resolved.variety,
            SimpleVariety::Atomic(BuiltIn::Unsupported)
        ));

        let mut nil_decl = decl("root");
        nil_decl.nillable = true;
        checker.check_element(root, &nil_decl, Path::Root("root"));
        assert!(
            checker
                .messages()
                .iter()
                .any(|e| e.contains("must be empty"))
        );
        checker.entries.clear();

        let mut inline_decl = decl("root");
        inline_decl.type_ref = TypeRef::Inline(Box::new(TypeDef::Simple(Rc::new(
            SimpleType::atomic(BuiltIn::String),
        ))));
        checker.check_xsi_type(root, &inline_decl, "anything", Path::Root("root"));
        // An xsi:type that does not resolve to a declared type is an error (cvc-elt.4.2).
        assert!(
            checker
                .messages()
                .iter()
                .any(|e| e.contains("does not resolve"))
        );
        checker.entries.clear();

        let same_decl = ElementDecl {
            type_ref: expanded_type_ref(Some(XSD_NS), "string"),
            ..decl("root")
        };
        checker.check_xsi_type(root, &same_decl, "xs:string", Path::Root("root"));
        assert_eq!(checker.entries.len(), 0);

        let complex_fixed = ElementDecl {
            fixed: Some("x".to_string().into()),
            type_ref: TypeRef::named_local("Same"),
            ..decl("root")
        };
        checker.check_fixed(root, &complex_fixed, Path::Root("root"));
        assert_eq!(checker.entries.len(), 0);

        let assert_ct = ComplexType {
            assertions: vec![assertion(":"), assertion("$missing")],
            ..ur_any_type()
        };
        checker.check_asserts(root, &assert_ct, None, Path::Root("root"));
        assert!(
            checker
                .messages()
                .iter()
                .any(|e| e.contains("invalid xs:assert"))
        );
        assert!(
            checker
                .messages()
                .iter()
                .any(|e| e.contains("XPath failed"))
        );
        checker.entries.clear();

        let alt_decl = ElementDecl {
            alternatives: vec![
                crate::xsd::validate::model::TypeAlternative {
                    test: Some("$missing".to_string().into()),
                    type_ref: TypeRef::named_local("Nope"),
                    namespaces: Rc::default(),
                    default_ns: None,
                },
                crate::xsd::validate::model::TypeAlternative {
                    test: Some(":".to_string().into()),
                    type_ref: TypeRef::named_local("Nope"),
                    namespaces: Rc::default(),
                    default_ns: None,
                },
                crate::xsd::validate::model::TypeAlternative {
                    test: None,
                    type_ref: TypeRef::named_local("Same"),
                    namespaces: Rc::default(),
                    default_ns: None,
                },
            ],
            ..decl("root")
        };
        assert!(matches!(
            checker.select_alternative_type(root, &alt_decl, Path::Root("root")),
            Some(TypeRef::Named { local, .. }) if local == "Same"
        ));
        // A *malformed* `xs:alternative` test (compile error) is recorded as an alternative error;
        // a well-formed test that raises a dynamic error is silently non-selecting (see
        // `select_alternative_type`).
        assert!(checker.messages().iter().any(|e| e.contains("alternative")));
        checker.entries.clear();

        let group = Group {
            compositor: Compositor::Sequence,
            particles: vec![
                particle("a", 0, MaxOccurs::Bounded(1)),
                Particle {
                    term: Term::Group(Group {
                        compositor: Compositor::Choice,
                        particles: vec![particle("b", 0, MaxOccurs::Bounded(1))],
                    }),
                    min_occurs: 0,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ],
        };
        let children: Vec<_> = root
            .child_elements()
            .map(|element| element.as_node().handle())
            .map(|c| {
                let local = doc.local_name(c).unwrap_or("");
                let key = expanded_key_compact(doc.namespace_uri(c), local);
                (c, local, key)
            })
            .collect();
        assert!(checker.group_can_match_key(&group, &expanded_key(None, "a")));
        assert!(checker.term_can_match_key(&Term::Group(group.clone()), &expanded_key(None, "b")));
        assert!(checker.match_group(&group, &children[1..3], 0).is_some());
        let open = OpenContent {
            mode: OpenContentMode::Suffix,
            wildcard: Wildcard {
                namespace: WildcardNs::Other,
                process: ProcessContents::Skip,
                not_qnames: Vec::new(),
            },
        };
        assert!(checker.open_content_structural_match(&group, &children[1..], &open));
    }

    #[test]
    fn checker_direct_helpers_cover_remaining_branches() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<root xmlns:p="urn:p" xmlns:f="urn:f" attr="bad" f:foreign="x">
            <known>ok</known><member/><a/><z/>
        </root>"#,
        ))
        .unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let attr = root
            .as_element()
            .into_iter()
            .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
            .find(|a| a.local_name() == Some("attr"))
            .unwrap();
        let known = root
            .child_elements()
            .map(|element| element.as_node().handle())
            .find(|c| doc.local_name(*c) == Some("known"))
            .unwrap();
        let mut schema = schema_with_declared();
        schema
            .elements
            .insert(expanded_key(None, "known"), decl("known"));
        schema
            .elements
            .insert(expanded_key(None, "member"), decl("member"));
        schema.substitutions.insert(
            expanded_key(None, "head"),
            BTreeSet::from([expanded_key(None, "member")]),
        );
        schema.complex_types.insert(
            "Abstract".to_string(),
            Rc::new(ComplexType {
                attributes: Vec::new(),
                attribute_wildcard: None,
                content: Content::Empty,
                mixed: false,
                is_abstract: true,
                derivation: None,
                final_: DerivationSet::default(),
                block: DerivationSet::default(),
                assertions: Vec::new(),
                open_content: None,
            }),
        );
        schema.complex_types.insert(
            "Base".to_string(),
            Rc::new(ComplexType {
                attributes: Vec::new(),
                attribute_wildcard: None,
                content: Content::Empty,
                mixed: false,
                is_abstract: false,
                derivation: None,
                final_: DerivationSet::default(),
                block: DerivationSet::default(),
                assertions: Vec::new(),
                open_content: None,
            }),
        );
        schema.complex_types.insert(
            "Derived".to_string(),
            Rc::new(ComplexType {
                attributes: Vec::new(),
                attribute_wildcard: None,
                content: Content::Empty,
                mixed: false,
                is_abstract: false,
                derivation: Some(Derivation {
                    method: DerivationMethod::Extension,
                    base: "Base".to_string().into(),
                }),
                final_: DerivationSet::default(),
                block: DerivationSet::default(),
                assertions: Vec::new(),
                open_content: None,
            }),
        );
        schema.complex_types.insert(
            "Derived2".to_string(),
            Rc::new(ComplexType {
                attributes: Vec::new(),
                attribute_wildcard: None,
                content: Content::Empty,
                mixed: false,
                is_abstract: false,
                derivation: Some(Derivation {
                    method: DerivationMethod::Restriction,
                    base: "Derived".to_string().into(),
                }),
                final_: DerivationSet::default(),
                block: DerivationSet::default(),
                assertions: Vec::new(),
                open_content: None,
            }),
        );
        let mut checker = Checker::new(&schema, &doc);

        let inline_decl = ElementDecl {
            type_ref: TypeRef::Inline(Box::new(TypeDef::Simple(Rc::new(SimpleType::atomic(
                BuiltIn::String,
            ))))),
            ..decl("root")
        };
        checker.check_xsi_type(root, &inline_decl, "Abstract", Path::Root("root"));
        assert!(checker.messages().iter().any(|e| e.contains("abstract")));
        checker.entries.clear();
        assert_eq!(
            checker.derivation_method("Derived", "Base"),
            Some(DerivationMethod::Extension)
        );
        assert_eq!(
            checker.derivation_method("Derived2", "Base"),
            Some(DerivationMethod::Restriction)
        );

        let c = IdentityConstraint {
            name: "bad_selector".to_string().into(),
            key: "bad_selector".into(),
            kind: ConstraintKind::Unique,
            selector: "$missing".to_string().into(),
            fields: vec![".".to_string().into()],
            selector_namespaces: Rc::default(),
            field_namespaces: vec![Rc::default()],
            selector_default_ns: None,
            field_default_ns: vec![None],
        };
        checker.check_identity_constraints(root, &[c], Path::Root("root"));
        assert!(
            checker
                .messages()
                .iter()
                .any(|e| e.contains("selector XPath"))
        );
        checker.entries.clear();
        let c = IdentityConstraint {
            name: "bad_field".to_string().into(),
            key: "bad_field".into(),
            kind: ConstraintKind::Unique,
            selector: "*".to_string().into(),
            fields: vec!["$missing".to_string().into()],
            selector_namespaces: Rc::default(),
            field_namespaces: vec![Rc::default()],
            selector_default_ns: None,
            field_default_ns: vec![None],
        };
        checker.check_identity_constraints(root, &[c], Path::Root("root"));
        assert!(checker.messages().iter().any(|e| e.contains("field XPath")));
        checker.entries.clear();

        checker.psvi = Some(super::super::Psvi::default());
        checker.check_attribute_value(
            attr,
            &AttributeDecl {
                name: "attr".to_string().into(),
                namespace: None,
                simple_namespace: None,
                simple: SimpleRef::Inline(Rc::new(SimpleType::atomic(BuiltIn::Boolean))),
                required: false,
                fixed: Some("true".to_string().into()),
                prohibited: false,
                default: None,
                inheritable: false,
            },
            Path::Child(&Path::Root("root"), "q"),
        );
        assert!(
            checker
                .messages()
                .iter()
                .any(|e| e.contains("attribute 'attr'"))
        );
        checker.entries.clear();
        checker.psvi = None;

        checker.reject_undeclared_attributes(root, None, None, Path::Root("root"));
        assert!(
            checker
                .messages()
                .iter()
                .any(|e| e.contains("foreign namespace"))
        );
        checker.entries.clear();

        let nested_choice = Group {
            compositor: Compositor::Choice,
            particles: vec![Particle {
                term: Term::Group(Group {
                    compositor: Compositor::Sequence,
                    particles: vec![particle("present", 2, MaxOccurs::Bounded(3))],
                }),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        };
        let counts = BTreeMap::from([(expanded_key_compact(None, "present"), 1_u32)]);
        checker.diagnose(&nested_choice, &counts, Path::Root("root"));
        assert!(checker.messages().iter().any(|e| e.contains("fewer")));
        assert!(!checker.particle_present(
            &Particle {
                term: Term::Any(Wildcard {
                    namespace: WildcardNs::Any,
                    process: ProcessContents::Skip,
                    not_qnames: Vec::new(),
                }),
                min_occurs: 0,
                max_occurs: MaxOccurs::Unbounded,
            },
            &counts
        ));
        checker.entries.clear();

        let mut by_name = BTreeMap::new();
        let mut wildcards = Vec::new();
        let mut head = decl("head");
        head.block.substitution = false;
        checker.flatten(
            &Group {
                compositor: Compositor::Sequence,
                particles: vec![Particle {
                    term: Term::Element(head),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                }],
            },
            &mut by_name,
            &mut wildcards,
        );
        assert!(by_name.contains_key(&expanded_key(None, "member")));

        let strict = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Strict,
            not_qnames: Vec::new(),
        };
        let lax = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Lax,
            not_qnames: Vec::new(),
        };
        checker.validate_wildcard_child(
            &lax,
            crate::dom::NodeRef::new(&doc, known),
            "known",
            Path::Child(&Path::Root("root"), "known"),
            Path::Root("root"),
        );
        checker.validate_wildcard_child(
            &strict,
            crate::dom::NodeRef::new(&doc, known),
            "missing",
            Path::Child(&Path::Root("root"), "missing"),
            Path::Root("root"),
        );
        assert!(
            checker
                .messages()
                .iter()
                .any(|e| e.contains("strict wildcard"))
        );
        checker.entries.clear();

        assert!(checker.term_can_match_key(&Term::Any(strict.clone()), &expanded_key(None, "x")));
        let choice = Group {
            compositor: Compositor::Choice,
            particles: vec![
                particle("nope", 0, MaxOccurs::Bounded(1)),
                particle("a", 1, MaxOccurs::Bounded(1)),
            ],
        };
        let children: Vec<_> = root
            .child_elements()
            .map(|element| element.as_node().handle())
            .map(|c| {
                let local = doc.local_name(c).unwrap_or("");
                let key = expanded_key_compact(doc.namespace_uri(c), local);
                (c, local, key)
            })
            .collect();
        assert!(checker.match_group(&choice, &children[2..], 0).is_some());
        let mut blocked = decl("head");
        blocked.block.substitution = true;
        assert!(!checker.element_particle_matches(&blocked, &expanded_key(None, "member"), root));

        let mut st = SimpleType::atomic(BuiltIn::String);
        st.facets.white_space = Some(WhiteSpace::Replace);
        assert_eq!(effective_white_space(&st), WhiteSpace::Replace);
        assert!(
            checker
                .check_list_enumeration(
                    &Facets {
                        enumeration: vec!["a".to_string().into()],
                        ..Facets::default()
                    },
                    &SimpleType::atomic(BuiltIn::String),
                    &["b"],
                    None
                )
                .is_err()
        );
        assert!(
            check_length(
                &Facets {
                    min_length: Some(2),
                    ..Facets::default()
                },
                1
            )
            .is_err()
        );
        assert!(value_equal(
            &SimpleType {
                variety: SimpleVariety::List(Box::new(SimpleRef::Inline(Rc::new(
                    SimpleType::atomic(BuiltIn::String),
                )))),
                facets: Facets::default(),
                id_kind: IdKind::None,
                base: None,
            },
            "a",
            "a",
            Some(root),
            &doc
        ));
        assert_eq!(
            canonical_atomic(BuiltIn::Boolean, "maybe", Some(root), &doc),
            "maybe"
        );
        assert_eq!(
            canonical_atomic(BuiltIn::QName, "local", Some(root), &doc),
            "|local"
        );
        assert_eq!(
            canonical_atomic(BuiltIn::QName, "xml:lang", Some(root), &doc),
            "http://www.w3.org/XML/1998/namespace|lang"
        );
        assert_eq!(
            canonical_atomic(BuiltIn::QName, "p:name", Some(root), &doc),
            "urn:p|name"
        );
        assert_eq!(
            canonical_atomic(BuiltIn::QName, "missing:name", Some(root), &doc),
            "missing:name"
        );
        assert!(compare_ordered(BuiltIn::String, "a", "b").is_none());
        assert_eq!(canonical_decimal("-001.2300"), "-1.23");
        assert!(BigDecimal::parse(".").is_none());
        assert!(
            BigDecimal::parse("-1.20")
                .unwrap()
                .cmp(&BigDecimal::parse("-1.2").unwrap())
                .is_eq()
        );
        assert!(
            BigDecimal::parse("1")
                .unwrap()
                .cmp(&BigDecimal::parse("0.001").unwrap())
                .is_gt()
        );
        assert_eq!(
            compare_calendar(BuiltIn::Date, "2024-01-01Z", "2024-01-01+01:00"),
            Ordering::Greater
        );
        assert_eq!(
            compare_calendar(BuiltIn::Date, "2024-01-01Z", "2024-01-01-01:00"),
            Ordering::Less
        );
        assert!(
            DerivationSet {
                extension: false,
                restriction: true,
                substitution: false,
                all: false,
            }
            .blocks(DerivationMethod::Restriction)
        );

        assert!(!type_validly_derives(
            &schema,
            &TypeRef::Inline(Box::new(TypeDef::Complex(Rc::new(ComplexType {
                attributes: Vec::new(),
                attribute_wildcard: None,
                content: Content::Empty,
                mixed: false,
                is_abstract: false,
                derivation: None,
                final_: DerivationSet::default(),
                block: DerivationSet::default(),
                assertions: Vec::new(),
                open_content: None,
            })))),
            &TypeRef::named_local("Abstract"),
        ));
        assert!(matches!(
            resolve_type_in_schema(
                &schema,
                &TypeRef::Inline(Box::new(TypeDef::Simple(Rc::new(SimpleType::atomic(
                    BuiltIn::String
                )))))
            ),
            ResolvedType::Simple(_)
        ));
        assert!(!complex_derives_from(&schema, "unknown", "base"));
        let mut cyclic_schema = Schema::new();
        cyclic_schema.complex_types.insert(
            "Loop".to_string(),
            Rc::new(ComplexType {
                attributes: Vec::new(),
                attribute_wildcard: None,
                content: Content::Empty,
                mixed: false,
                is_abstract: false,
                derivation: Some(Derivation {
                    method: DerivationMethod::Extension,
                    base: "Loop".to_string().into(),
                }),
                final_: DerivationSet::default(),
                block: DerivationSet::default(),
                assertions: Vec::new(),
                open_content: None,
            }),
        );
        cyclic_schema.substitutions.insert(
            expanded_key(None, "h"),
            BTreeSet::from([expanded_key(None, "h")]),
        );
        assert_eq!(
            cyclic_schema
                .substitutable_names(&expanded_key(None, "h"))
                .len(),
            1
        );
        assert!(!complex_derives_from(&cyclic_schema, "Loop", "Base"));
        let cyclic_doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let cyclic_checker = Checker::new(&cyclic_schema, &cyclic_doc);
        assert!(cyclic_checker.derivation_method("Loop", "Base").is_none());

        let mut errors = Vec::new();
        check_upa(
            &schema,
            &Group {
                compositor: Compositor::Sequence,
                particles: vec![
                    particle("a", 1, MaxOccurs::Bounded(2)),
                    particle("a", 1, MaxOccurs::Bounded(1)),
                ],
            },
            "T",
            &mut errors,
            false,
        );
        assert_ne!(errors.len(), 0);

        let mut blocked_leaf = decl("head");
        blocked_leaf.block.substitution = true;
        let mut g = Glushkov::new(&schema, false);
        let frag = g.build_term(&Term::Element(blocked_leaf));
        assert_eq!(frag.first.len(), 1);

        let text_doc =
            Document::parse(StringEventReader::from_str("<root>text<a/></root>")).unwrap();
        let text_root = crate::dom::NodeRef::new(
            &text_doc,
            text_doc.document_element_handle().unwrap().as_node(),
        );
        let text_checker_schema = Schema::new();
        let mut text_checker = Checker::new(&text_checker_schema, &text_doc);
        let _ = text_checker.check_complex_element(
            text_root,
            &ComplexType {
                attributes: Vec::new(),
                attribute_wildcard: None,
                content: Content::Elements(Group {
                    compositor: Compositor::Sequence,
                    particles: Vec::new(),
                }),
                mixed: false,
                is_abstract: false,
                derivation: None,
                final_: DerivationSet::default(),
                block: DerivationSet::default(),
                assertions: Vec::new(),
                open_content: None,
            },
            None,
            Path::Root("root"),
        );
        assert!(
            text_checker
                .messages()
                .iter()
                .any(|e| e.contains("element declared empty but has character content"))
        );
    }

    #[test]
    fn checker_remaining_private_edges_have_behavioral_assertions() {
        let doc = Document::parse(StringEventReader::from_str(r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:p="urn:p" xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <field xsi:nil="true"/><named attr="x"><inner/></named><q p:a="p:v">p:v</q><typed xsi:type="SimpleContent">p:v</typed><complexx xsi:type="Plain"/><empty> </empty>
        </root>"#))
    .unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let field = root
            .child_elements()
            .map(|element| element.as_node().handle())
            .find(|n| doc.local_name(*n) == Some("field"))
            .unwrap();
        let named = root
            .child_elements()
            .map(|element| element.as_node().handle())
            .find(|n| doc.local_name(*n) == Some("named"))
            .unwrap();
        let q = root
            .child_elements()
            .map(|element| element.as_node().handle())
            .find(|n| doc.local_name(*n) == Some("q"))
            .unwrap();
        let typed = root
            .child_elements()
            .map(|element| element.as_node().handle())
            .find(|n| doc.local_name(*n) == Some("typed"))
            .unwrap();
        let complexx = root
            .child_elements()
            .map(|element| element.as_node().handle())
            .find(|n| doc.local_name(*n) == Some("complexx"))
            .unwrap();
        let named_attr = doc
            .cursor_attributes(named)
            .find(|a| doc.local_name(*a) == Some("attr"))
            .unwrap();
        let inner = doc
            .child_elements(named)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let q_attr = doc
            .cursor_attributes(q)
            .find(|a| doc.local_name(*a) == Some("a"))
            .unwrap();

        let mut schema = Schema::new();
        schema.simple_types.insert(
            "Listy".to_string(),
            Rc::new(SimpleType {
                variety: SimpleVariety::List(Box::new(SimpleRef::Named(
                    expanded_key(Some(XSD_NS), "string").into(),
                ))),
                facets: Facets::default(),
                id_kind: IdKind::None,
                base: None,
            }),
        );
        schema.simple_types.insert(
            "Uniony".to_string(),
            Rc::new(SimpleType {
                variety: SimpleVariety::Union(vec![SimpleRef::Named(
                    expanded_key(Some(XSD_NS), "int").into(),
                )]),
                facets: Facets::default(),
                id_kind: IdKind::None,
                base: None,
            }),
        );
        schema.simple_types.insert(
            "NestedUnion".to_string(),
            Rc::new(SimpleType {
                variety: SimpleVariety::Union(vec![SimpleRef::Named(
                    expanded_key(None, "Uniony").into(),
                )]),
                facets: Facets::default(),
                id_kind: IdKind::None,
                base: None,
            }),
        );
        schema.simple_type_bases.insert(
            expanded_key(None, "Tiny"),
            expanded_key(Some(XSD_NS), "int"),
        );
        schema.simple_types.insert(
            "Tiny".to_string(),
            Rc::new(SimpleType::atomic(BuiltIn::Int)),
        );
        schema.complex_types.insert(
            "SimpleContent".to_string(),
            Rc::new(ComplexType {
                attributes: vec![AttributeDecl {
                    name: "a".to_string().into(),
                    namespace: Some("urn:p".to_string().into()),
                    simple_namespace: None,
                    simple: SimpleRef::Named("xs:QName".to_string().into()),
                    required: false,
                    fixed: None,
                    prohibited: false,
                    default: None,
                    inheritable: false,
                }],
                attribute_wildcard: None,
                content: Content::Simple(SimpleRef::Named("xs:QName".to_string().into())),
                mixed: false,
                is_abstract: false,
                derivation: None,
                final_: DerivationSet::default(),
                block: DerivationSet::default(),
                assertions: Vec::new(),
                open_content: None,
            }),
        );
        schema.complex_types.insert(
            "Plain".to_string(),
            Rc::new(ComplexType {
                attributes: Vec::new(),
                attribute_wildcard: None,
                content: Content::Empty,
                mixed: false,
                is_abstract: false,
                derivation: None,
                final_: DerivationSet::default(),
                block: DerivationSet::default(),
                assertions: Vec::new(),
                open_content: None,
            }),
        );
        schema.complex_types.insert(
            "ExtAny".to_string(),
            Rc::new(ComplexType {
                attributes: Vec::new(),
                attribute_wildcard: None,
                content: Content::Empty,
                mixed: false,
                is_abstract: false,
                derivation: Some(Derivation {
                    method: DerivationMethod::Extension,
                    base: expanded_key(Some(XSD_NS), "anyType").into(),
                }),
                final_: DerivationSet::default(),
                block: DerivationSet::default(),
                assertions: Vec::new(),
                open_content: None,
            }),
        );
        schema.elements.insert(
            expanded_key(None, "field"),
            ElementDecl {
                nillable: true,
                type_ref: TypeRef::named_local("Plain"),
                ..decl("field")
            },
        );
        schema.elements.insert(
            expanded_key(None, "named"),
            ElementDecl {
                type_ref: TypeRef::named_local("Listy"),
                ..decl("named")
            },
        );
        schema.elements.insert(
            expanded_key(None, "q"),
            ElementDecl {
                type_ref: TypeRef::named_local("SimpleContent"),
                ..decl("q")
            },
        );
        schema.elements.insert(
            expanded_key(None, "typed"),
            ElementDecl {
                type_ref: TypeRef::named_local("Plain"),
                ..decl("typed")
            },
        );
        schema.elements.insert(
            expanded_key(None, "complexx"),
            ElementDecl {
                type_ref: TypeRef::named_local("Plain"),
                ..decl("complexx")
            },
        );
        schema.elements.insert(
            expanded_key(None, "empty"),
            ElementDecl {
                type_ref: TypeRef::named_local("SimpleContent"),
                ..decl("empty")
            },
        );
        let components = &mut *schema;
        components.simple_types_ns.extend(
            components
                .simple_types
                .iter()
                .map(|(name, st)| (expanded_key(None, name), Rc::clone(st))),
        );
        components.complex_types_ns.extend(
            components
                .complex_types
                .iter()
                .map(|(name, ct)| (expanded_key(None, name), Rc::clone(ct))),
        );
        let mut checker = Checker::new(&schema, &doc);

        checker.record_id_value(IdKind::None, "ignored", Path::Root("root"), root);
        checker.record_id_value(IdKind::Id, "id1", Path::Root("root"), root);
        checker.record_id_value(IdKind::Ids, "id1 id2", Path::Root("root"), root);
        checker.record_id_value(IdKind::IdRef, " id3 ", Path::Root("root"), root);
        checker.record_id_value(IdKind::IdRefs, "id4 id5", Path::Root("root"), root);
        checker.record_id_value(IdKind::Entity, "missingEntity", Path::Root("root"), root);
        checker.record_id_value(IdKind::Entities, "e1 e2", Path::Root("root"), root);
        assert!(checker.id_owner.contains_key("id1"));
        assert!(checker.id_owner.contains_key("id2"));
        assert_eq!(checker.idref_refs.len(), 3);
        assert!(
            checker
                .messages()
                .iter()
                .filter(|e| e.contains("ENTITY"))
                .count()
                >= 3
        );
        checker.entries.clear();

        checker.pending_keyrefs.push((
            "missingKey".to_string().into(),
            "kr".to_string().into(),
            root.handle(),
            vec![Vec::new()],
            "/root".to_string(),
        ));
        checker.check_pending_keyrefs();
        // A keyref whose referred key has no table fails closed: the tuple cannot match anything.
        assert_eq!(checker.entries.len(), 1);
        assert!(checker.messages()[0].contains("keyref 'kr' has no matching key"));
        checker.entries.clear();

        assert_eq!(
            checker.field_type_tag(crate::dom::NodeRef::new(&doc, field)),
            super::identity_constraints::IdentityFieldType::Nilled
        );
        assert_eq!(
            checker.field_type_tag(crate::dom::NodeRef::new(&doc, named)),
            super::identity_constraints::IdentityFieldType::Named("Listy".into())
        );
        assert_eq!(
            Checker::expand_qname_field_value(crate::dom::NodeRef::new(&doc, q_attr), "p:v"),
            super::identity_constraints::IdentityFieldValue::QName {
                namespace: "urn:p".into(),
                local: "v".into(),
            }
        );
        assert_eq!(
            checker.field_atomic_builtin(crate::dom::NodeRef::new(&doc, q)),
            Some(BuiltIn::QName)
        );
        assert_eq!(
            checker.field_type_tag(crate::dom::NodeRef::new(&doc, q)),
            super::identity_constraints::IdentityFieldType::Atomic(BuiltIn::QName.value_space())
        );
        assert_eq!(
            checker.field_atomic_builtin(crate::dom::NodeRef::new(&doc, q_attr)),
            Some(BuiltIn::QName)
        );
        assert!(checker.field_simple_type(root).is_none());
        assert!(
            checker
                .field_simple_type(crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()))
                .is_none()
        );
        assert!(
            checker
                .field_simple_type(crate::dom::NodeRef::new(&doc, field))
                .is_none()
        );
        assert!(
            checker
                .field_simple_type(crate::dom::NodeRef::new(&doc, named_attr))
                .is_none()
        );
        assert!(
            checker
                .resolve_field_element_type(crate::dom::NodeRef::new(&doc, inner))
                .is_none()
        );
        assert!(!checker.field_element_confidently_complex(crate::dom::NodeRef::new(&doc, typed)));
        assert!(
            checker.field_element_confidently_complex(crate::dom::NodeRef::new(&doc, complexx))
        );
        assert!(
            checker
                .field_default_value(crate::dom::NodeRef::new(&doc, q), "a/b", &Context::new())
                .is_none()
        );

        // Literal boundary values pin the hardening limit independently of the constant.
        for (depth, expect_error) in [(255_usize, false), (256, true)] {
            let mut depth_checker = Checker::new(&schema, &doc);
            depth_checker.depth = depth;
            depth_checker.check_element(root, &decl("root"), Path::Root("root"));
            let hit = depth_checker
                .messages()
                .iter()
                .any(|e| e.contains("maximum element nesting depth"));
            assert_eq!(
                hit, expect_error,
                "validation depth guard fired wrongly at depth {depth}"
            );
        }
        assert_eq!(
            MAX_NATIVE_VALIDATION_DEPTH, 256,
            "the literal boundary cases above are written for the native-recursion ceiling"
        );

        let mut nil_checker = Checker::new(&schema, &doc);
        nil_checker.check_element(
            crate::dom::NodeRef::new(&doc, field),
            schema.element_by(None, "field").unwrap(),
            Path::Child(&Path::Root("root"), "field"),
        );
        assert_eq!(nil_checker.entries.len(), 0);

        let mut open_checker = Checker::new(&schema, &doc);
        let _ = open_checker.check_complex_element(
            crate::dom::NodeRef::new(&doc, q),
            &ComplexType {
                attributes: Vec::new(),
                attribute_wildcard: None,
                content: Content::Empty,
                mixed: false,
                is_abstract: false,
                derivation: None,
                final_: DerivationSet::default(),
                block: DerivationSet::default(),
                assertions: Vec::new(),
                open_content: Some(OpenContent {
                    mode: OpenContentMode::Suffix,
                    wildcard: Wildcard {
                        namespace: WildcardNs::Any,
                        process: ProcessContents::Skip,
                        not_qnames: Vec::new(),
                    },
                }),
            },
            None,
            Path::Root("root"),
        );
        assert!(
            open_checker
                .messages()
                .iter()
                .any(|e| e.contains("empty but has text content"))
        );

        assert_eq!(
            checker
                .wildcard_governing_type(
                    crate::dom::NodeRef::new(&doc, named),
                    &expanded_key(None, "named")
                )
                .and_then(|reference| type_ref_key(&reference)),
            Some(expanded_key(None, "Listy"))
        );
        assert!(
            checker
                .wildcard_governing_type(root, &expanded_key(None, "root"))
                .is_none()
        );
        let unbounded = Particle {
            term: Term::Element(decl("many")),
            min_occurs: 0,
            max_occurs: MaxOccurs::Unbounded,
        };
        let counts = BTreeMap::from([(expanded_key_compact(None, "many"), 2_u32)]);
        checker.diagnose(
            &Group {
                compositor: Compositor::Sequence,
                particles: vec![unbounded],
            },
            &counts,
            Path::Root("root"),
        );
        assert_eq!(checker.entries.len(), 0);

        let block = DerivationSet {
            restriction: true,
            ..DerivationSet::default()
        };
        let mut any_simple_decl = decl("empty");
        any_simple_decl.type_ref = expanded_type_ref(Some(XSD_NS), "anySimpleType");
        checker.check_xsi_type(
            crate::dom::NodeRef::new(&doc, q),
            &any_simple_decl,
            "xs:anyType",
            Path::Child(&Path::Root("root"), "q"),
        );
        assert!(
            checker
                .messages()
                .iter()
                .any(|e| e.contains("anySimpleType"))
        );
        checker.entries.clear();
        any_simple_decl.block = block;
        checker.check_xsi_type(
            crate::dom::NodeRef::new(&doc, q),
            &any_simple_decl,
            "xs:string",
            Path::Child(&Path::Root("root"), "q"),
        );
        assert!(checker.messages().iter().any(|e| e.contains("Restriction")));
        checker.entries.clear();
        let mut any_type_decl = decl("empty");
        any_type_decl.type_ref = expanded_type_ref(Some(XSD_NS), "anyType");
        any_type_decl.block = block;
        checker.check_xsi_type(
            crate::dom::NodeRef::new(&doc, q),
            &any_type_decl,
            "ExtAny",
            Path::Child(&Path::Root("root"), "q"),
        );
        assert_eq!(checker.entries.len(), 0);

        let mut any_atomic_decl = decl("empty");
        any_atomic_decl.type_ref = expanded_type_ref(Some(XSD_NS), "anyAtomicType");
        any_atomic_decl.block = block;
        checker.check_xsi_type(
            crate::dom::NodeRef::new(&doc, q),
            &any_atomic_decl,
            "xs:string",
            Path::Child(&Path::Root("root"), "q"),
        );
        assert!(checker.messages().iter().any(|e| e.contains("Restriction")));
        checker.entries.clear();
        checker.check_xsi_type(
            crate::dom::NodeRef::new(&doc, q),
            &any_atomic_decl,
            "Listy",
            Path::Child(&Path::Root("root"), "q"),
        );
        assert!(
            checker
                .messages()
                .iter()
                .any(|e| e.contains("anyAtomicType"))
        );
        checker.entries.clear();
        let complex_decl = ElementDecl {
            type_ref: TypeRef::named_local("SimpleContent"),
            ..decl("q")
        };
        checker.check_xsi_type(
            crate::dom::NodeRef::new(&doc, q),
            &complex_decl,
            "xs:string",
            Path::Child(&Path::Root("root"), "q"),
        );
        assert_ne!(checker.entries.len(), 0);
        checker.entries.clear();

        assert_eq!(
            checker.union_member_kind(
                &expanded_key(Some(XSD_NS), "int"),
                &expanded_key(None, "NestedUnion")
            ),
            Some(true)
        );
        assert_eq!(
            checker.union_member_kind(
                &expanded_key(None, "Tiny"),
                &expanded_key(None, "NestedUnion")
            ),
            Some(false)
        );
        assert_eq!(
            checker.union_member_kind(&expanded_key(None, "Tiny"), &expanded_key(None, "Uniony")),
            Some(false)
        );
        assert_eq!(
            checker.union_admits_xsi_type("int", &SimpleType::atomic(BuiltIn::String), 0),
            None
        );
        let restricted_union = SimpleType {
            variety: SimpleVariety::Union(vec![SimpleRef::Named(
                expanded_key(Some(XSD_NS), "int").into(),
            )]),
            facets: Facets {
                enumeration: vec!["1".to_string().into()],
                ..Facets::default()
            },
            id_kind: IdKind::None,
            base: None,
        };
        assert_eq!(
            checker.union_admits_xsi_type("int", &restricted_union, 0),
            None
        );
        assert!(!checker.complex_chain_to_anytype_has_restriction("Missing"));
        assert!(!checker.complex_chain_to_anytype_has_restriction("ExtAny"));
        assert!(checker.type_derives_from(
            &expanded_key(None, "Tiny"),
            &expanded_key(Some(XSD_NS), "decimal")
        ));
        assert!(!checker.type_derives_from(
            &expanded_key(None, "Tiny"),
            &expanded_key(None, "unknownBase")
        ));
        let mut chain_schema = Schema::new();
        chain_schema
            .simple_type_bases
            .insert(expanded_key(None, "A"), expanded_key(None, "B"));
        chain_schema
            .simple_type_bases
            .insert(expanded_key(None, "B"), expanded_key(None, "C"));
        let chain_checker = Checker::new(&chain_schema, &doc);
        assert!(
            !chain_checker.type_derives_from(&expanded_key(None, "A"), &expanded_key(None, "D"))
        );
        assert!(
            chain_checker.type_derives_from(&expanded_key(None, "A"), &expanded_key(None, "C"))
        );
        assert!(
            checker
                .chain_blocked_method("Missing", "Base", block)
                .is_none()
        );
        assert!(
            checker
                .chain_blocked_method("Derived", "Base", DerivationSet::default())
                .is_none()
        );

        let bad_selector = IdentityConstraint {
            name: "bad_selector_syntax".to_string().into(),
            key: "bad_selector_syntax".into(),
            kind: ConstraintKind::Unique,
            selector: ":".to_string().into(),
            fields: vec![".".to_string().into()],
            selector_namespaces: Rc::default(),
            field_namespaces: vec![Rc::default()],
            selector_default_ns: None,
            field_default_ns: vec![None],
        };
        checker.check_identity_constraints(root, &[bad_selector], Path::Root("root"));
        assert!(
            checker
                .messages()
                .iter()
                .any(|e| e.contains("invalid selector"))
        );
        checker.entries.clear();
        let bad_field = IdentityConstraint {
            name: "bad_field_syntax".to_string().into(),
            key: "bad_field_syntax".into(),
            kind: ConstraintKind::Unique,
            selector: "*".to_string().into(),
            fields: vec![":".to_string().into()],
            selector_namespaces: Rc::default(),
            field_namespaces: vec![Rc::default()],
            selector_default_ns: None,
            field_default_ns: vec![None],
        };
        checker.check_identity_constraints(root, &[bad_field], Path::Root("root"));
        assert!(
            checker
                .messages()
                .iter()
                .any(|e| e.contains("invalid field"))
        );
        checker.entries.clear();

        assert!(
            validate_atomic(
                BuiltIn::AnyUri,
                &Facets::default(),
                r"bad\uri",
                Some(root),
                &doc,
                false
            )
            .is_err()
        );
        assert!(
            validate_atomic(
                BuiltIn::GYear,
                &Facets::default(),
                "0000",
                Some(root),
                &doc,
                false
            )
            .is_err()
        );
        assert!(
            check_explicit_timezone(
                BuiltIn::String,
                "plain",
                &Facets {
                    explicit_timezone: Some(ExplicitTimezone::Required),
                    ..Facets::default()
                }
            )
            .is_ok()
        );
        assert!(value_has_timezone("12:00:00+05:30"));
        assert!(!value_has_timezone("12:00"));
        assert_eq!(canonical_double("NaN"), "NaN");
        assert_eq!(canonical_double("+INF"), "INF");
        assert_eq!(canonical_double("-INF"), "-INF");
        assert_eq!(canonical_double("not-float"), "not-float");
        assert!(duration_partial_cmp("P1M", "P30D").is_none());
        assert_eq!(calendar_instant(BuiltIn::GMonth, "--05"), None);
        assert_eq!(calendar_instant(BuiltIn::Time, "12:00:00.badZ"), None);
        assert!(builtin_derives_from(
            BuiltIn::UnsignedByte,
            BuiltIn::Integer
        ));
        for derived in [
            BuiltIn::Long,
            BuiltIn::NonNegativeInteger,
            BuiltIn::NonPositiveInteger,
            BuiltIn::PositiveInteger,
            BuiltIn::UnsignedLong,
            BuiltIn::NegativeInteger,
            BuiltIn::UnsignedInt,
            BuiltIn::UnsignedShort,
            BuiltIn::YearMonthDuration,
            BuiltIn::DateTimeStamp,
        ] {
            assert!(
                builtin_derives_from(derived, BuiltIn::Decimal)
                    || builtin_derives_from(derived, BuiltIn::Integer)
                    || builtin_derives_from(derived, BuiltIn::Duration)
                    || builtin_derives_from(derived, BuiltIn::DateTime)
            );
        }
        assert!(!builtin_derives_from(BuiltIn::String, BuiltIn::Integer));
        assert!(!builtin_derives_from(BuiltIn::Integer, BuiltIn::String));
        assert_eq!(
            compare_calendar(BuiltIn::GYearMonth, "2024-05", "2024-06"),
            Ordering::Less
        );
        assert_eq!(
            compare_calendar(BuiltIn::GMonthDay, "--05-02", "--05-03"),
            Ordering::Less
        );

        let mut final_schema = Schema::new();
        final_schema.complex_types.insert(
            "BaseFinal".to_string(),
            Rc::new(ComplexType {
                final_: DerivationSet {
                    extension: true,
                    restriction: false,
                    substitution: false,
                    all: false,
                },
                ..ur_any_type()
            }),
        );
        final_schema.complex_types.insert(
            "DerivedFinal".to_string(),
            Rc::new(ComplexType {
                derivation: Some(Derivation {
                    method: DerivationMethod::Extension,
                    base: "BaseFinal".to_string().into(),
                }),
                ..ur_any_type()
            }),
        );
        assert!(
            schema_errors(&final_schema, false, false)
                .iter()
                .any(|e| e.contains("BaseFinal"))
        );
    }

    #[test]
    fn checker_last_private_edge_paths_have_assertions() {
        let doc = Document::parse(StringEventReader::from_str(r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:p="urn:p">
          <one/><two/><inline/><plain xsi:type="xs:string"/><month>--05Z</month><q>p:n</q>
        </root>"#))
    .unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let inline = root
            .child_elements()
            .map(|element| element.as_node().handle())
            .find(|n| doc.local_name(*n) == Some("inline"))
            .unwrap();
        let plain = root
            .child_elements()
            .map(|element| element.as_node().handle())
            .find(|n| doc.local_name(*n) == Some("plain"))
            .unwrap();
        let mut schema = Schema::new();
        schema.elements.insert(
            expanded_key(None, "inline"),
            ElementDecl {
                type_ref: TypeRef::Inline(Box::new(TypeDef::Simple(Rc::new(SimpleType::atomic(
                    BuiltIn::String,
                ))))),
                ..decl("inline")
            },
        );
        schema.complex_types.insert(
            "Loop".to_string(),
            Rc::new(ComplexType {
                derivation: Some(Derivation {
                    method: DerivationMethod::Extension,
                    base: "Loop".to_string().into(),
                }),
                ..ur_any_type()
            }),
        );
        schema
            .simple_type_bases
            .insert("SA".to_string(), "SA".to_string());
        schema.elements.insert(
            expanded_key(None, "inlineMember"),
            ElementDecl {
                type_ref: TypeRef::Inline(Box::new(TypeDef::Complex(Rc::new(ComplexType {
                    derivation: Some(Derivation {
                        method: DerivationMethod::Extension,
                        base: "Base".to_string().into(),
                    }),
                    ..ur_any_type()
                })))),
                ..decl("inlineMember")
            },
        );
        schema.elements.insert(
            expanded_key(None, "inlineMemberNoDer"),
            ElementDecl {
                type_ref: TypeRef::Inline(Box::new(TypeDef::Complex(Rc::new(ur_any_type())))),
                ..decl("inlineMemberNoDer")
            },
        );
        schema.elements.insert(
            expanded_key(None, "inlineSimpleMember"),
            ElementDecl {
                type_ref: TypeRef::Inline(Box::new(TypeDef::Simple(Rc::new(SimpleType::atomic(
                    BuiltIn::String,
                ))))),
                ..decl("inlineSimpleMember")
            },
        );
        let mut checker = Checker::new(&schema, &doc);

        let inline_complex_decl = ElementDecl {
            type_ref: TypeRef::Inline(Box::new(TypeDef::Complex(Rc::new(ur_any_type())))),
            ..decl("plain")
        };
        checker.check_xsi_type(
            crate::dom::NodeRef::new(&doc, plain),
            &inline_complex_decl,
            "xs:string",
            Path::Child(&Path::Root("root"), "plain"),
        );
        assert!(
            checker
                .messages()
                .iter()
                .any(|e| e.contains("simple xsi:type"))
        );
        checker.entries.clear();

        assert_eq!(checker.union_member_kind("int", "MissingUnion"), None);
        assert!(!checker.complex_chain_to_anytype_has_restriction("Loop"));
        assert!(
            checker
                .chain_blocked_method("Loop", "Base", DerivationSet::default())
                .is_none()
        );
        assert!(!checker.type_derives_from("SA", "SB"));
        assert_eq!(
            checker
                .wildcard_governing_type(
                    crate::dom::NodeRef::new(&doc, inline),
                    &expanded_key(None, "inline")
                )
                .and_then(|reference| type_ref_key(&reference)),
            None
        );
        let mut head = decl("missingHead");
        head.type_ref = TypeRef::named_local("Base");
        assert!(!checker.substitution_derivation_blocked(&head, &expanded_key(None, "missing")));
        assert!(
            !checker
                .substitution_derivation_blocked(&head, &expanded_key(None, "inlineSimpleMember"))
        );
        let mut inline_head = decl("inlineHead");
        inline_head.type_ref = TypeRef::Inline(Box::new(TypeDef::Simple(Rc::new(
            SimpleType::atomic(BuiltIn::String),
        ))));
        assert!(
            !checker
                .substitution_derivation_blocked(&inline_head, &expanded_key(None, "inlineMember"))
        );
        assert!(
            !checker
                .substitution_derivation_blocked(&head, &expanded_key(None, "inlineMemberNoDer"))
        );

        let notation = SimpleType::atomic(BuiltIn::Notation);
        assert!(
            checker
                .validate_simple(&notation, "missing", None)
                .unwrap_err()
                .contains("NOTATION")
        );
        assert!(find_child_element_decl(&Content::Empty, "x", None).is_none());
        let mut maxes = BTreeMap::new();
        accumulate_max_occurrences(
            &Group {
                compositor: Compositor::Sequence,
                particles: vec![Particle {
                    term: Term::Any(Wildcard {
                        namespace: WildcardNs::Any,
                        process: ProcessContents::Skip,
                        not_qnames: Vec::new(),
                    }),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                }],
            },
            Some(1),
            &mut maxes,
        );
        assert!(maxes.is_empty());
        assert!(particle_matches_empty(&Particle {
            term: Term::Element(decl("optional")),
            min_occurs: 0,
            max_occurs: MaxOccurs::Bounded(1),
        }));
        assert!(gregorian_instant(BuiltIn::GMonth, "--05Z").is_some());
        assert_eq!(gregorian_instant(BuiltIn::String, "xZ"), None);

        let schema2 = Schema::new();
        let complex_inline = TypeRef::Inline(Box::new(TypeDef::Complex(Rc::new(ur_any_type()))));
        assert!(!type_validly_derives(
            &schema2,
            &complex_inline,
            &TypeRef::Inline(Box::new(TypeDef::Complex(Rc::new(ur_any_type()))))
        ));
        let union_with_inline = SimpleType {
            variety: SimpleVariety::Union(vec![SimpleRef::Inline(Rc::new(SimpleType::atomic(
                BuiltIn::String,
            )))]),
            facets: Facets::default(),
            id_kind: IdKind::None,
            base: None,
        };
        assert!(!simple_derives_from_union_member(
            &schema2,
            &TypeRef::named_local("xs:string"),
            &union_with_inline
        ));
    }

    #[test]
    fn reported_private_coverage_edges_have_behavioral_assertions() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
            xmlns:p="urn:p" xsi:type="Same" inherited="yes">
            text<child/><unknown/>
        </root>"#,
        ))
        .unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let child = root
            .child_elements()
            .map(|element| element.as_node().handle())
            .find(|n| doc.local_name(*n) == Some("child"))
            .unwrap();
        let unknown = root
            .child_elements()
            .map(|element| element.as_node().handle())
            .find(|n| doc.local_name(*n) == Some("unknown"))
            .unwrap();
        let inherited = root
            .as_element()
            .into_iter()
            .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
            .find(|n| n.local_name() == Some("inherited"))
            .unwrap();

        let mut schema = Schema::new();
        for name in ["Base", "Derived"] {
            schema.simple_types.insert(
                name.to_string(),
                Rc::new(SimpleType::atomic(BuiltIn::String)),
            );
        }
        schema
            .simple_type_bases
            .insert(expanded_key(None, "Derived"), expanded_key(None, "Base"));
        schema.complex_types.insert(
            "Same".to_string(),
            Rc::new(ComplexType {
                content: Content::Empty,
                ..ur_any_type()
            }),
        );
        schema.complex_types.insert(
            "Mid".to_string(),
            Rc::new(ComplexType {
                derivation: Some(Derivation {
                    method: DerivationMethod::Extension,
                    base: expanded_key(None, "BaseComplex").into(),
                }),
                ..ur_any_type()
            }),
        );
        schema.complex_types.insert(
            "Mixed".to_string(),
            Rc::new(ComplexType {
                mixed: true,
                ..ur_any_type()
            }),
        );
        schema.elements.insert(
            expanded_key(None, "root"),
            ElementDecl {
                type_ref: expanded_type_ref(Some(XSD_NS), "string"),
                ..decl("root")
            },
        );
        schema.elements.insert(
            expanded_key(None, "typed"),
            ElementDecl {
                type_ref: TypeRef::named_local("Same"),
                ..decl("typed")
            },
        );
        schema.elements.insert(
            expanded_key(None, "inlineMember"),
            ElementDecl {
                type_ref: TypeRef::Inline(Box::new(TypeDef::Complex(Rc::new(ComplexType {
                    derivation: Some(Derivation {
                        method: DerivationMethod::Restriction,
                        base: expanded_key(None, "Mid").into(),
                    }),
                    ..ur_any_type()
                })))),
                ..decl("inlineMember")
            },
        );
        let components = &mut *schema;
        components.simple_types_ns.extend(
            components
                .simple_types
                .iter()
                .map(|(name, st)| (expanded_key(None, name), Rc::clone(st))),
        );
        components.complex_types_ns.extend(
            components
                .complex_types
                .iter()
                .map(|(name, ct)| (expanded_key(None, name), Rc::clone(ct))),
        );

        let mut checker = Checker::new(&schema, &doc);
        checker.record_id_value(IdKind::Id, "", Path::Root("root"), root);
        assert!(checker.id_owner.is_empty());

        checker.inherited_attrs.push(inherited.handle());
        checker.check_asserts(
            root,
            &ComplexType {
                assertions: vec![Assertion {
                    test: "true()".to_string().into(),
                    namespaces: Rc::default(),
                    default_ns: Some("urn:p".to_string().into()),
                }],
                ..ur_any_type()
            },
            None,
            Path::Root("root"),
        );
        assert_eq!(checker.entries.len(), 0);

        let alt_decl = ElementDecl {
            alternatives: vec![crate::xsd::validate::model::TypeAlternative {
                test: Some("true()".to_string().into()),
                type_ref: TypeRef::named_local("Same"),
                namespaces: Rc::default(),
                default_ns: Some("urn:p".to_string().into()),
            }],
            ..decl("root")
        };
        assert!(
            checker
                .select_alternative_type(root, &alt_decl, Path::Root("root"))
                .is_some()
        );

        assert_eq!(
            checker.field_type_tag(crate::dom::NodeRef::new(&doc, unknown)),
            super::identity_constraints::IdentityFieldType::Untyped
        );
        assert_eq!(
            Checker::expand_qname_field_value(root, "local"),
            super::identity_constraints::IdentityFieldValue::QName {
                namespace: "".into(),
                local: "local".into(),
            }
        );
        assert!(
            checker
                .field_default_value(root, "@missing", &Context::new())
                .is_none()
        );

        let inline_complex = ElementDecl {
            type_ref: TypeRef::Inline(Box::new(TypeDef::Complex(Rc::new(ur_any_type())))),
            ..decl("root")
        };
        checker.check_xsi_type_against_untyped_or_inline(
            &inline_complex,
            &expanded_key(Some(XSD_NS), "string"),
            "xs:string",
            Path::Root("root"),
        );
        assert!(
            checker
                .messages()
                .iter()
                .any(|e| e.contains("simple xsi:type"))
        );
        checker.entries.clear();

        let blocked_simple = ElementDecl {
            type_ref: TypeRef::named_local("Base"),
            block: DerivationSet {
                restriction: true,
                ..DerivationSet::default()
            },
            ..decl("root")
        };
        checker.check_xsi_type(root, &blocked_simple, "Derived", Path::Root("root"));
        assert!(checker.messages().iter().any(|e| e.contains("Restriction")));
        checker.entries.clear();

        let union = SimpleType {
            variety: SimpleVariety::Union(vec![SimpleRef::Named("xs:int".to_string().into())]),
            facets: Facets::default(),
            id_kind: IdKind::None,
            base: None,
        };
        assert!(!checker.fixed_value_equal(&union, "bad", "also-bad", Some(root), None));

        checker.check_fixed(
            root,
            &ElementDecl {
                fixed: Some("fixed".to_string().into()),
                type_ref: TypeRef::named_local("Mixed"),
                ..decl("root")
            },
            Path::Root("root"),
        );
        assert!(
            checker
                .messages()
                .iter()
                .any(|e| e.contains("no child elements"))
        );
        checker.entries.clear();

        let _ = checker.check_complex_element(
            root,
            &ComplexType {
                content: Content::Elements(Group {
                    compositor: Compositor::Sequence,
                    particles: vec![particle("child", 1, MaxOccurs::Bounded(1))],
                }),
                mixed: false,
                ..ur_any_type()
            },
            None,
            Path::Root("root"),
        );
        assert!(
            checker
                .messages()
                .iter()
                .any(|e| e.contains("element-only content"))
        );
        checker.entries.clear();

        assert_eq!(
            checker
                .wildcard_governing_type(root, &expanded_key(None, "typed"))
                .and_then(|reference| type_ref_key(&reference)),
            Some(expanded_key(None, "Same"))
        );

        let mut head = decl("head");
        head.type_ref = TypeRef::named_local("BaseComplex");
        head.block.extension = true;
        assert!(
            checker.substitution_derivation_blocked(&head, &expanded_key(None, "inlineMember"))
        );

        assert!(
            check_explicit_timezone(
                BuiltIn::Date,
                "2024-01-01Z",
                &Facets {
                    explicit_timezone: Some(ExplicitTimezone::Prohibited),
                    ..Facets::default()
                }
            )
            .is_err()
        );
        let asserted = Facets {
            assertions: vec![Assertion {
                test: "true()".to_string().into(),
                namespaces: Rc::default(),
                default_ns: Some("urn:p".to_string().into()),
            }],
            ..Facets::default()
        };
        assert!(
            check_simple_assertions(
                &asserted,
                Some(root),
                &doc,
                &Value::Str("value".to_string())
            )
            .is_ok()
        );

        let nested_element = Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                term: Term::Group(Group {
                    compositor: Compositor::Sequence,
                    particles: vec![particle("child", 1, MaxOccurs::Bounded(1))],
                }),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        };
        assert!(find_element_in_group(&nested_element, "child", None).is_some());
        assert!(find_element_in_group(&nested_element, "missing", None).is_none());

        for compositor in [Compositor::Sequence, Compositor::All, Compositor::Choice] {
            assert!(particle_matches_empty(&Particle {
                term: Term::Group(Group {
                    compositor,
                    particles: vec![particle("optional", 0, MaxOccurs::Bounded(1))],
                }),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }));
        }

        assert_eq!(
            canonical_g_year_month(BuiltIn::GYear, "2024Z"),
            Some("2024|None|Z0".to_string())
        );
        assert_eq!(canonical_time("12:00:00"), Some("L43200|".to_string()));
        assert!(
            canonical_datetime(BuiltIn::Date, "2024-01-02").is_some_and(|v| v.starts_with('L'))
        );
        assert_eq!(duration_partial_cmp("P1D", "PT24H"), Some(Ordering::Equal));
        assert_eq!(canonical_double("-0"), "0");
        assert_eq!(
            compare_calendar(BuiltIn::GDay, "---15Z", "---16Z"),
            Ordering::Less
        );
        assert!(gregorian_instant(BuiltIn::GYear, "2024Z").is_some());
        assert!(gregorian_instant(BuiltIn::GYearMonth, "2024-05Z").is_some());
        assert!(gregorian_instant(BuiltIn::GMonthDay, "--05-02Z").is_some());
        assert!(type_validly_derives(
            &schema,
            &TypeRef::named_local("Base"),
            &TypeRef::named_local("Base")
        ));

        let huge = Group {
            compositor: Compositor::Sequence,
            particles: (0..4001)
                .map(|i| particle(&format!("p{i}"), 1, MaxOccurs::Bounded(1)))
                .collect(),
        };
        let mut upa_errors = Vec::new();
        check_upa(&schema, &huge, "Huge", &mut upa_errors, false);
        assert_eq!(upa_errors.len(), 0);

        assert_eq!(doc.local_name(child), Some("child"));
    }

    #[test]
    fn final_reported_private_branches_are_executed() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<root xmlns:xs="http://www.w3.org/2001/XMLSchema"><empty/></root>"#,
        ))
        .unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let empty = root
            .child_elements()
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let mut schema = Schema::new();
        schema
            .complex_types
            .insert("Complex".to_string(), Rc::new(ur_any_type()));
        let mut checker = Checker::new(&schema, &doc);

        assert!(matches!(
            checker.resolve_named_type(None, "Complex"),
            ResolvedType::Complex(_)
        ));
        assert!(matches!(
            checker.resolve_named_type(None, "string"),
            ResolvedType::Simple(_)
        ));
        let ResolvedType::Complex(ur) = checker.resolve_named_type(None, "anyType") else {
            panic!("an undeclared no-namespace anyType is the ur-type");
        };
        assert!(Rc::ptr_eq(&ur, &checker.ur_any_type()));
        let unprefixed = checker.resolve_attribute_simple(&AttributeDecl {
            name: "a".to_string().into(),
            namespace: None,
            simple_namespace: None,
            simple: SimpleRef::Named("string".into()),
            required: false,
            fixed: None,
            prohibited: false,
            default: None,
            inheritable: false,
        });
        assert!(matches!(
            unprefixed.variety,
            SimpleVariety::Atomic(BuiltIn::String)
        ));
        checker.check_xsi_type_against_untyped_or_inline(
            &ElementDecl {
                type_ref: TypeRef::named_local("Complex"),
                ..decl("root")
            },
            "string",
            "xs:string",
            Path::Root("root"),
        );
        assert!(
            checker
                .messages()
                .iter()
                .any(|e| e.contains("simple xsi:type"))
        );
        checker.entries.clear();

        checker.check_fixed(
            crate::dom::NodeRef::new(&doc, empty),
            &ElementDecl {
                fixed: Some("defaulted".to_string().into()),
                type_ref: TypeRef::named_local("xs:string"),
                ..decl("empty")
            },
            Path::Child(&Path::Root("root"), "empty"),
        );
        assert_eq!(checker.entries.len(), 0);

        assert_eq!(
            compare_calendar(BuiltIn::GYear, "2024Z", "2025Z"),
            Ordering::Less
        );
        assert_eq!(
            compare_calendar(BuiltIn::GYear, "2025", "2024"),
            Ordering::Greater
        );
        assert!(type_validly_derives(
            &schema,
            &TypeRef::named_local("Complex"),
            &TypeRef::named_local("xs:anyType")
        ));
    }

    #[test]
    fn mutant_check_root_guard_qname_type_in_scope() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
               xsi:type="NoSuchTypeEverDeclared"/>"#,
        ))
        .unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let schema = Schema::new();
        let mut checker = Checker::new(&schema, &doc);
        checker.check_root(root);
        assert!(
            checker
                .messages()
                .iter()
                .any(|e| e.contains("no top-level element declaration")),
            "expected no-declaration error for undeclared root with unknown xsi:type, got: {:?}",
            checker.messages(),
        );
    }

    #[test]
    fn mutant_check_element_depth_decrements_correctly() {
        let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let schema = Schema::new();
        let mut checker = Checker::new(&schema, &doc);
        assert_eq!(checker.depth, 0);
        checker.check_element(root, &decl("root"), Path::Root("root"));
        assert_eq!(
            checker.depth, 0,
            "depth must be restored to 0 after check_element finishes"
        );
        checker.entries.clear();
        checker.check_element(root, &decl("root"), Path::Root("root"));
        assert_eq!(checker.depth, 0, "depth must still be 0 after second call");
    }

    #[test]
    fn mutant_check_asserts_inherited_attrs_guard_not_empty() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<root xmlns:p="urn:p" p:inh="hello"/>"#,
        ))
        .unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let inh = root
            .as_element()
            .into_iter()
            .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
            .find(|a| a.local_name() == Some("inh"))
            .unwrap();
        let schema = Schema::new();
        let mut checker = Checker::new(&schema, &doc);

        checker.check_asserts(
            root,
            &ComplexType {
                assertions: vec![assertion("true()")],
                ..ur_any_type()
            },
            None,
            Path::Root("root"),
        );
        assert_eq!(checker.entries.len(), 0);

        checker.inherited_attrs.push(inh.handle());
        checker.check_asserts(
            root,
            &ComplexType {
                assertions: vec![assertion("true()")],
                ..ur_any_type()
            },
            None,
            Path::Root("root"),
        );
        assert_eq!(checker.entries.len(), 0);
        checker.check_asserts(
            root,
            &ComplexType {
                assertions: vec![assertion("false()")],
                ..ur_any_type()
            },
            None,
            Path::Root("root"),
        );
        assert!(
            checker
                .messages()
                .iter()
                .any(|e| e.contains("evaluated to false")),
            "false() assertion must report an error even with inherited_attrs present"
        );
    }

    #[test]
    fn mutant_inheritable_attr_nodes_requires_both_ns_and_name() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<root xmlns:p="urn:p" p:target="v1" p:other="v2" target="v3"/>"#,
        ))
        .unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);

        let ct = ComplexType {
            attributes: vec![AttributeDecl {
                name: "target".to_string().into(),
                namespace: Some("urn:p".to_string().into()),
                simple_namespace: None,
                simple: SimpleRef::Named("xs:string".to_string().into()),
                required: false,
                fixed: None,
                prohibited: false,
                default: None,
                inheritable: true,
            }],
            ..ur_any_type()
        };
        let result = checker.inheritable_attr_nodes(root, &ct, &mut false);
        // Only p:target must appear — not p:other (right ns, wrong name) nor the unnamespaced
        // target (right name, wrong/no namespace).
        assert_eq!(
            result.len(),
            1,
            "only the exactly-matching p:target attribute should be collected"
        );
        let found_ns = doc.namespace_uri(result[0]);
        let found_name = doc.local_name(result[0]);
        assert_eq!(found_ns, Some("urn:p"));
        assert_eq!(found_name, Some("target"));
    }

    #[test]
    fn mutant_complex_content_chain_returns_correct_value() {
        let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);

        // Element content → must return exactly ["untypedAtomic"] (not empty, not "xyzzy", etc.).
        let ct_elem = ComplexType {
            content: Content::Elements(Group {
                compositor: Compositor::Sequence,
                particles: Vec::new(),
            }),
            ..ur_any_type()
        };
        let chain = checker.complex_content_chain(&ct_elem);
        assert_eq!(
            *chain,
            ["untypedAtomic"],
            "element content must yield [\"untypedAtomic\"]"
        );

        // Simple content → must return a non-empty, non-untypedAtomic chain.
        let ct_simple = ComplexType {
            content: Content::Simple(SimpleRef::Named("xs:string".to_string().into())),
            ..ur_any_type()
        };
        let chain2 = checker.complex_content_chain(&ct_simple);
        assert!(
            !chain2.is_empty()
                && *chain2 != ["untypedAtomic"]
                && *chain2 != ["xyzzy"]
                && *chain2 != [""],
            "simple content must yield a real type chain, got {:?}",
            chain2
        );
    }

    #[test]
    fn mutant_expand_qname_field_value_element_uses_self_as_context() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<root><child xmlns:q="urn:q">q:val</child></root>"#,
        ))
        .unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let child = root
            .child_elements()
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let schema = Schema::new();
        let _checker = Checker::new(&schema, &doc);

        // The child element declares xmlns:q="urn:q"; root does not.  For an *element* node the
        // element itself is the resolution context, so "q" must resolve to "urn:q".
        let expanded =
            Checker::expand_qname_field_value(crate::dom::NodeRef::new(&doc, child), "q:val");
        assert_eq!(
            expanded,
            super::identity_constraints::IdentityFieldValue::QName {
                namespace: "urn:q".into(),
                local: "val".into(),
            },
            "element node must resolve prefixes using its own namespace bindings"
        );
    }

    #[test]
    fn mutant_field_simple_type_attribute_uses_both_ns_and_name() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<root xmlns:p="urn:p" bar="2"/>"#,
        ))
        .unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        // Find the unnamespaced "bar" attribute.
        let bar_attr = root
            .as_element()
            .into_iter()
            .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
            .find(|a| a.local_name() == Some("bar"))
            .unwrap();

        let mut schema = Schema::new();
        schema.elements.insert(
            expanded_key(None, "root"),
            ElementDecl {
                type_ref: TypeRef::named_local("RootType"),
                ..decl("root")
            },
        );
        schema.complex_types.insert(
            "RootType".to_string(),
            Rc::new(ComplexType {
                attributes: vec![
                    // Wrong namespace, right name — only matches with `||`.
                    AttributeDecl {
                        name: "bar".to_string().into(),
                        namespace: Some("urn:p".to_string().into()),
                        simple_namespace: None,
                        simple: SimpleRef::Named("xs:integer".to_string().into()),
                        required: false,
                        fixed: None,
                        prohibited: false,
                        default: None,
                        inheritable: false,
                    },
                    // Correct: no namespace, name "bar".
                    AttributeDecl {
                        name: "bar".to_string().into(),
                        namespace: None,
                        simple_namespace: None,
                        simple: SimpleRef::Named("xs:string".to_string().into()),
                        required: false,
                        fixed: None,
                        prohibited: false,
                        default: None,
                        inheritable: false,
                    },
                ],
                ..ur_any_type()
            }),
        );
        let checker = Checker::new(&schema, &doc);
        let st = checker.field_simple_type(bar_attr);
        assert!(
            st.is_some(),
            "bar attribute must have a resolved simple type"
        );
        assert!(
            matches!(st.unwrap().variety, SimpleVariety::Atomic(BuiltIn::String)),
            "bar should resolve to xs:string (no-namespace decl), not xs:integer (wrong-ns decl)"
        );
    }

    #[test]
    fn mutant_field_default_value_operators() {
        let doc = Document::parse(StringEventReader::from_str(r#"<root><child/></root>"#)).unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let mut schema = Schema::new();
        let fixed_attr = AttributeDecl {
            name: "k".into(),
            namespace: None,
            simple: SimpleRef::Named("xs:string".into()),
            simple_namespace: None,
            required: false,
            prohibited: false,
            fixed: Some("fixedVal".to_string().into()),
            default: None,
            inheritable: false,
        };
        let child_decl = ElementDecl {
            type_ref: TypeRef::named_local("ChildType"),
            ..decl("child")
        };
        schema.elements.insert(
            expanded_key(None, "root"),
            ElementDecl {
                type_ref: TypeRef::named_local("RootType"),
                ..decl("root")
            },
        );
        schema.complex_types.insert(
            "ChildType".to_string(),
            Rc::new(ComplexType {
                attributes: vec![fixed_attr.clone()],
                ..ur_any_type()
            }),
        );
        schema.complex_types.insert(
            "RootType".to_string(),
            Rc::new(ComplexType {
                attributes: vec![fixed_attr],
                content: Content::Elements(Group {
                    compositor: Compositor::Sequence,
                    particles: vec![Particle {
                        term: Term::Element(child_decl),
                        min_occurs: 0,
                        max_occurs: MaxOccurs::Bounded(1),
                    }],
                }),
                ..ur_any_type()
            }),
        );
        let checker = Checker::new(&schema, &doc);

        assert_eq!(
            checker
                .field_default_value(root, "@k", &Context::new())
                .as_deref(),
            Some("fixedVal"),
            "fixed-only attribute must yield its fixed value as default"
        );
        assert_eq!(
            checker
                .field_default_value(root, "./@k", &Context::new())
                .as_deref(),
            Some("fixedVal"),
            "a leading ./ must be stripped before attribute lookup"
        );
        assert_eq!(
            checker
                .field_default_value(root, "child/@k", &Context::new())
                .as_deref(),
            Some("fixedVal"),
            "descendant attribute default path must resolve against the child element's type"
        );
        assert!(
            checker
                .field_default_value(root, "child", &Context::new())
                .is_none(),
            "non-attribute child element path must return None"
        );
        assert!(
            checker
                .field_default_value(root, "a/b", &Context::new())
                .is_none(),
            "non-attribute path with '/' must return None"
        );
        assert!(
            checker
                .field_default_value(root, "x@y", &Context::new())
                .is_none(),
            "field path with embedded '@' must return None"
        );
        assert!(
            checker
                .field_default_value(root, ".", &Context::new())
                .is_none(),
            "field path '.' must return None"
        );
    }

    #[test]
    fn mutant_check_xsi_type_fixed_attribute_and_conditions() {
        // Only the exact XSI type declaration participates in fixed-value checking.
        let doc = Document::parse(StringEventReader::from_str(
            r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
               xmlns:xs="http://www.w3.org/2001/XMLSchema"
               xsi:type="xs:string"/>"#,
        ))
        .unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let mut schema = Schema::new();
        // A complex type whose xsi:type attribute declaration is fixed to "xs:integer".
        schema.complex_types.insert(
            "Base".to_string(),
            Rc::new(ComplexType {
                attributes: vec![
                    // Same namespace, different local name.
                    AttributeDecl {
                        name: "nil".to_string().into(),
                        namespace: Some(XSI_NS.to_string().into()),
                        simple_namespace: None,
                        simple: SimpleRef::Named("xs:string".to_string().into()),
                        required: false,
                        fixed: None,
                        prohibited: false,
                        default: None,
                        inheritable: false,
                    },
                    // Correct xsi:type attribute with fixed value "xs:integer".
                    AttributeDecl {
                        name: "type".to_string().into(),
                        namespace: Some(XSI_NS.to_string().into()),
                        simple_namespace: None,
                        simple: SimpleRef::Named("xs:QName".to_string().into()),
                        required: false,
                        fixed: Some("xs:integer".to_string().into()),
                        prohibited: false,
                        default: None,
                        inheritable: false,
                    },
                ],
                ..ur_any_type()
            }),
        );
        let base_decl = ElementDecl {
            type_ref: TypeRef::named_local("Base"),
            ..decl("root")
        };
        let mut checker = Checker::new(&schema, &doc);
        // xsi:type "xs:string" does NOT match fixed "xs:integer" → must report a fixed-value error.
        checker.check_xsi_type(root, &base_decl, "xs:string", Path::Root("root"));
        assert!(
            checker.messages().iter().any(|e| e.contains("fixed value")),
            "mismatching xsi:type must produce a fixed-value error, got {:?}",
            checker.messages()
        );
    }

    #[test]
    fn mutant_check_xsi_type_blocking_or_assignments() {
        // Blocking constraints accumulate across the declared type chain.
        let doc = Document::parse(StringEventReader::from_str(
            r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
               xsi:type="Derived"/>"#,
        ))
        .unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let mut schema = Schema::new();
        // "Base" is block=extension; the element decl's own block is empty.
        schema.complex_types.insert(
            "Base".to_string(),
            Rc::new(ComplexType {
                block: DerivationSet {
                    extension: true,
                    restriction: false,
                    substitution: false,
                    all: false,
                },
                ..ur_any_type()
            }),
        );
        schema.complex_types.insert(
            "Derived".to_string(),
            Rc::new(ComplexType {
                derivation: Some(Derivation {
                    method: DerivationMethod::Extension,
                    base: "Base".to_string().into(),
                }),
                block: DerivationSet::default(),
                ..ur_any_type()
            }),
        );
        let base_decl = ElementDecl {
            type_ref: TypeRef::named_local("Base"),
            block: DerivationSet::default(), // element own block is clear
            ..decl("root")
        };
        let mut checker = Checker::new(&schema, &doc);
        checker.check_xsi_type(root, &base_decl, "Derived", Path::Root("root"));
        assert!(
            checker
                .messages()
                .iter()
                .any(|e| { e.contains("xsi:type substitution by Extension is blocked") }),
            "xsi:type Derived must be blocked because Base is block=extension; got {:?}",
            checker.messages()
        );
    }

    #[test]
    fn mutant_union_admits_xsi_type_depth_limit_and_recursion_counter() {
        let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);

        // A plain (no-facet) union with one named member "xs:int".
        let union_st = SimpleType {
            variety: SimpleVariety::Union(vec![SimpleRef::Named(
                expanded_key(Some(XSD_NS), "int").into(),
            )]),
            facets: Facets::default(),
            id_kind: IdKind::None,
            base: None,
        };

        // At depth=0 a member type should be found.
        assert_eq!(
            checker.union_admits_xsi_type(&expanded_key(Some(XSD_NS), "int"), &union_st, 0),
            Some(true),
            "direct union member must be found at depth 0"
        );

        // Depth 33 exceeds the recursion limit.
        assert_eq!(
            checker.union_admits_xsi_type(&expanded_key(Some(XSD_NS), "int"), &union_st, 33),
            None,
            "depth > 32 must return None immediately"
        );
        // Depth 32 still permits one iteration.
        assert_eq!(
            checker.union_admits_xsi_type(&expanded_key(Some(XSD_NS), "int"), &union_st, 32),
            Some(true),
            "depth == 32 is still within the allowed range"
        );

        let inline_then_named = SimpleType {
            variety: SimpleVariety::Union(vec![
                SimpleRef::Inline(Rc::new(SimpleType::atomic(BuiltIn::String))),
                SimpleRef::Named(expanded_key(Some(XSD_NS), "int").into()),
            ]),
            facets: Facets::default(),
            id_kind: IdKind::None,
            base: None,
        };
        assert_eq!(
            checker.union_admits_xsi_type(
                &expanded_key(Some(XSD_NS), "int"),
                &inline_then_named,
                0
            ),
            Some(true),
            "an inline member must be skipped rather than terminating the member scan"
        );
        assert_eq!(
            checker.union_admits_xsi_type(&expanded_key(None, "unrelated"), &inline_then_named, 0),
            None,
            "an unrelated type must not be reported as a derived union member"
        );
    }

    #[test]
    fn mutant_complex_chain_to_anytype_has_restriction_guard() {
        let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let mut schema = Schema::new();
        // "Restricted" directly restricts anyType.
        schema.complex_types.insert(
            "Restricted".to_string(),
            Rc::new(ComplexType {
                derivation: Some(Derivation {
                    method: DerivationMethod::Restriction,
                    base: "xs:anyType".to_string().into(),
                }),
                ..ur_any_type()
            }),
        );
        // "Extended" extends anyType (not a restriction).
        schema.complex_types.insert(
            "Extended".to_string(),
            Rc::new(ComplexType {
                derivation: Some(Derivation {
                    method: DerivationMethod::Extension,
                    base: "xs:anyType".to_string().into(),
                }),
                ..ur_any_type()
            }),
        );
        // "ImplicitRestriction" has no derivation → implicit restriction of anyType.
        schema.complex_types.insert(
            "ImplicitRestriction".to_string(),
            Rc::new(ComplexType {
                derivation: None,
                ..ur_any_type()
            }),
        );
        let checker = Checker::new(&schema, &doc);

        // Explicit restriction → must return true.
        assert!(
            checker.complex_chain_to_anytype_has_restriction("Restricted"),
            "explicit restriction of anyType must return true"
        );
        // Implicit restriction (no derivation) → must also return true.
        assert!(
            checker.complex_chain_to_anytype_has_restriction("ImplicitRestriction"),
            "implicit restriction (no derivation clause) must return true"
        );
        // Extension → must return false.
        assert!(
            !checker.complex_chain_to_anytype_has_restriction("Extended"),
            "extension of anyType must return false"
        );
    }

    #[test]
    fn mutant_check_fixed_empty_text_conditions() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<root xmlns:p="urn:p"><simple>wrong</simple><mixed>wrong</mixed></root>"#,
        ))
        .unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let simple_elem = root
            .child_elements()
            .map(|element| element.as_node().handle())
            .find(|n| doc.local_name(*n) == Some("simple"))
            .unwrap();
        let mixed_elem = root
            .child_elements()
            .map(|element| element.as_node().handle())
            .find(|n| doc.local_name(*n) == Some("mixed"))
            .unwrap();

        let schema = Schema::new();
        let mut checker = Checker::new(&schema, &doc);

        // Simple-type element with text "wrong" but fixed="correct" → should err.
        let simple_fixed = ElementDecl {
            fixed: Some("correct".to_string().into()),
            type_ref: TypeRef::named_local("xs:string"),
            ..decl("simple")
        };
        checker.check_fixed(
            crate::dom::NodeRef::new(&doc, simple_elem),
            &simple_fixed,
            Path::Child(&Path::Root("root"), "simple"),
        );
        assert!(
            checker.messages().iter().any(|e| e.contains("fixed value")),
            "simple-type element with wrong text must fail fixed check"
        );
        checker.entries.clear();

        // Mixed-type element with text "wrong" but fixed="correct" → should err.
        let mut schema2 = Schema::new();
        schema2.complex_types.insert(
            "Mixed".to_string(),
            Rc::new(ComplexType {
                mixed: true,
                ..ur_any_type()
            }),
        );
        let mixed_fixed = ElementDecl {
            fixed: Some("correct".to_string().into()),
            type_ref: TypeRef::named_local("Mixed"),
            ..decl("mixed")
        };
        let mut checker2 = Checker::new(&schema2, &doc);
        checker2.check_fixed(
            crate::dom::NodeRef::new(&doc, mixed_elem),
            &mixed_fixed,
            Path::Child(&Path::Root("root"), "mixed"),
        );
        assert!(
            checker2
                .messages()
                .iter()
                .any(|e| e.contains("fixed value")),
            "mixed-type element with wrong text must fail fixed check"
        );
    }

    #[test]
    fn mutant_check_simple_element_default_condition() {
        // Present text takes precedence over a declared default.
        let doc = Document::parse(StringEventReader::from_str(
            r#"<root><e>not-an-int</e></root>"#,
        ))
        .unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let elem = root
            .child_elements()
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let schema = Schema::new();
        let mut checker = Checker::new(&schema, &doc);

        let int_type = Rc::new(SimpleType::atomic(BuiltIn::Integer));
        // With default="0" (a valid integer): the text "not-an-int" must still be validated.
        checker.check_simple_element(
            crate::dom::NodeRef::new(&doc, elem),
            &int_type,
            Some(&"0".into()),
            Path::Child(&Path::Root("root"), "e"),
        );
        assert!(
            checker
                .messages()
                .iter()
                .any(|e| e.contains(r#""not-an-int" is not a valid Integer"#)),
            "an element with invalid text must fail even when a valid default is supplied"
        );
    }

    #[test]
    fn mutant_has_any_character_content_and_condition() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<root><!-- comment --></root>"#,
        ))
        .unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let schema = Schema::new();
        let _checker = Checker::new(&schema, &doc);
        // A comment is not text/CData, so the result must be false.
        assert!(
            !Checker::has_any_character_content(root),
            "a comment-only element must not be considered to have character content"
        );

        // An element with actual text must return true.
        let doc2 = Document::parse(StringEventReader::from_str(r#"<root>text</root>"#)).unwrap();
        let root2 =
            crate::dom::NodeRef::new(&doc2, doc2.document_element_handle().unwrap().as_node());
        let _checker2 = Checker::new(&schema, &doc2);
        assert!(
            Checker::has_any_character_content(root2),
            "a text-content element must be considered to have character content"
        );

        // An element with only empty text nodes must return false.
        let doc3 = Document::parse(StringEventReader::from_str(r#"<root></root>"#)).unwrap();
        let root3 =
            crate::dom::NodeRef::new(&doc3, doc3.document_element_handle().unwrap().as_node());
        let _checker3 = Checker::new(&schema, &doc3);
        assert!(
            !Checker::has_any_character_content(root3),
            "an empty element must not be considered to have character content"
        );
    }

    #[test]
    fn mutant_check_attributes_prohibited_guard() {
        let doc =
            Document::parse(StringEventReader::from_str(r#"<root prohibited="yes"/>"#)).unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let schema = Schema::new();
        let mut checker = Checker::new(&schema, &doc);

        let ct = ComplexType {
            attributes: vec![AttributeDecl {
                name: "prohibited".to_string().into(),
                namespace: None,
                simple_namespace: None,
                simple: SimpleRef::Named("xs:string".to_string().into()),
                required: false,
                fixed: None,
                prohibited: true,
                default: None,
                inheritable: false,
            }],
            attribute_wildcard: None,
            content: Content::Empty,
            mixed: false,
            is_abstract: false,
            derivation: None,
            final_: DerivationSet::default(),
            block: DerivationSet::default(),
            assertions: Vec::new(),
            open_content: None,
        };
        checker.check_attributes(root, &ct, Path::Root("root"));
        // A prohibited attribute present in the instance falls through to the undeclared check.
        // With no wildcard, it must be reported as undeclared (not as a value error).
        assert!(
            checker
                .messages()
                .iter()
                .any(|e| e.contains("undeclared attribute 'prohibited'")),
            "a prohibited attribute must be reported; got {:?}",
            checker.messages()
        );
        // There must be NO "required attribute" error (prohibited attrs are not required).
        assert!(
            !checker.messages().iter().any(|e| e.contains("required")),
            "a prohibited attribute must not produce a 'required' error"
        );
    }

    #[test]
    fn mutant_check_at_most_one_id_attribute_conditions() {
        let doc =
            Document::parse(StringEventReader::from_str(r#"<root id1="a" id2="b"/>"#)).unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let schema = Schema::new();
        let mut checker = Checker::new(&schema, &doc);

        let ct = ComplexType {
            attributes: vec![
                AttributeDecl {
                    name: "id1".to_string().into(),
                    namespace: None,
                    simple_namespace: None,
                    simple: SimpleRef::Named("xs:ID".to_string().into()),
                    required: false,
                    fixed: None,
                    prohibited: false,
                    default: None,
                    inheritable: false,
                },
                AttributeDecl {
                    name: "id2".to_string().into(),
                    namespace: None,
                    simple_namespace: None,
                    simple: SimpleRef::Named("xs:ID".to_string().into()),
                    required: false,
                    fixed: None,
                    prohibited: false,
                    default: None,
                    inheritable: false,
                },
            ],
            attribute_wildcard: None,
            content: Content::Empty,
            mixed: false,
            is_abstract: false,
            derivation: None,
            final_: DerivationSet::default(),
            block: DerivationSet::default(),
            assertions: Vec::new(),
            open_content: None,
        };
        // Two ID attributes → must report an error.
        checker.check_at_most_one_id_attribute(root, &ct, Path::Root("root"));
        assert!(
            checker
                .messages()
                .iter()
                .any(|e| e.contains("ID") || e.contains("id")),
            "two ID attributes must produce an error; got {:?}",
            checker.messages()
        );
        checker.entries.clear();

        // One ID attribute → must NOT report an error.
        let ct_one = ComplexType {
            attributes: vec![AttributeDecl {
                name: "id1".to_string().into(),
                namespace: None,
                simple_namespace: None,
                simple: SimpleRef::Named("xs:ID".to_string().into()),
                required: false,
                fixed: None,
                prohibited: false,
                default: None,
                inheritable: false,
            }],
            ..ct.clone()
        };
        checker.check_at_most_one_id_attribute(root, &ct_one, Path::Root("root"));
        assert!(
            checker.entries.is_empty(),
            "one ID attribute must not produce an error; got {:?}",
            checker.messages()
        );
    }

    #[test]
    fn mutant_builtin_id_kind_entities_arm() {
        assert_eq!(builtin_id_kind("ENTITIES"), IdKind::Entities);
        assert_eq!(builtin_id_kind("xs:ENTITIES"), IdKind::Entities);
        // Other arms must still work.
        assert_eq!(builtin_id_kind("ID"), IdKind::Id);
        assert_eq!(builtin_id_kind("IDREF"), IdKind::IdRef);
        assert_eq!(builtin_id_kind("IDREFS"), IdKind::IdRefs);
        assert_eq!(builtin_id_kind("ENTITY"), IdKind::Entity);
        assert_eq!(builtin_id_kind("string"), IdKind::None);
    }

    #[test]
    fn mutant_is_xsd_error_ref_fn_value() {
        assert!(is_xsd_error_ref(&TypeRef::Named {
            ns: Some(XSD_NS.to_string().into()),
            local: "error".to_string().into(),
            linked: ReferenceId::default(),
        }));
        assert!(is_xsd_error_ref(&TypeRef::Named {
            ns: None,
            local: "error".to_string().into(),
            linked: ReferenceId::default(),
        }));
        // Must return false for other types.
        assert!(!is_xsd_error_ref(&TypeRef::Named {
            ns: Some(XSD_NS.to_string().into()),
            local: "string".to_string().into(),
            linked: ReferenceId::default(),
        }));
        assert!(!is_xsd_error_ref(&TypeRef::Named {
            ns: Some("urn:other".to_string().into()),
            local: "error".to_string().into(),
            linked: ReferenceId::default(),
        }));
    }

    #[test]
    fn compiled_xpath_distinguishes_equal_length_expressions_at_one_address() {
        // Reusing one buffer models allocator address reuse. Equal-length expressions retain the same
        // address and length but must occupy distinct cache entries (XSTS 1.1 CTA/cta0014).
        let doc = Document::parse(StringEventReader::from_str("<root type='time'/>")).unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);

        let mut expr = String::from("@type='date'");
        let addr = expr.as_ptr() as usize;
        let date = checker.compiled_xpath(&expr).unwrap();

        expr.replace_range(.., "@type='time'");
        assert_eq!(
            expr.as_ptr() as usize,
            addr,
            "the equal-length replacement must reuse the buffer for this to test anything"
        );
        let time = checker.compiled_xpath(&expr).unwrap();

        assert!(
            !Rc::ptr_eq(&date, &time),
            "two different expressions sharing an address must not share a cache entry"
        );
        // The `time` expression must actually be the one evaluated: it matches this instance and the
        // stale `date` entry does not.
        let matches = |xp: &XPath| {
            xp.evaluate_with(root, &Context::new())
                .is_ok_and(|v| v.to_boolean())
        };
        assert!(
            matches(&time),
            "the recompiled expression must be `@type='time'`, which this instance satisfies"
        );
        assert!(
            !matches(&date),
            "the earlier expression must remain `@type='date'`, which this instance does not satisfy"
        );
    }

    #[test]
    fn union_verdicts_share_plain_values_but_retain_assertion_and_qname_contexts() {
        let doc = Document::parse(StringEventReader::from_str(
            "<root><a xmlns:p='urn:one'/><b/></root>",
        ))
        .unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let a = root.child_elements().next().unwrap().as_node();
        let b = root.child_elements().nth(1).unwrap().as_node();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);
        let plain = SimpleRef::Inline(Rc::new(SimpleType::atomic(BuiltIn::Integer)));
        for _ in 0..24 {
            assert!(checker.union_member_matches(&plain, "1", Some(a)));
            assert!(checker.union_member_matches(&plain, "1", Some(b)));
        }
        assert_eq!(
            checker.union_cache.borrow().get(&plain, None, "1", None),
            Some(true)
        );

        let asserted = SimpleRef::Inline(Rc::new(SimpleType {
            variety: SimpleVariety::Atomic(BuiltIn::Integer),
            facets: Facets {
                assertions: vec![assertion("$value > 0")],
                ..Facets::default()
            },
            id_kind: IdKind::None,
            base: None,
        }));
        assert!(checker.union_member_matches(&asserted, "-1", None));
        assert!(!checker.union_member_matches(&asserted, "-1", Some(a)));
        assert!(checker.union_member_matches(&asserted, "-1", None));

        let qualified = SimpleRef::Inline(Rc::new(SimpleType::atomic(BuiltIn::QName)));
        assert!(checker.union_member_matches(&qualified, "p:item", Some(a)));
        assert!(!checker.union_member_matches(&qualified, "p:item", Some(b)));
        assert!(checker.union_member_matches(&qualified, "p:item", Some(a)));
    }

    #[test]
    fn union_context_classification_handles_a_shared_member_dag() {
        let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);
        let mut st = Rc::new(SimpleType::atomic(BuiltIn::Integer));
        for _ in 0..22 {
            st = Rc::new(SimpleType {
                variety: SimpleVariety::Union(vec![
                    SimpleRef::Inline(Rc::clone(&st)),
                    SimpleRef::Inline(Rc::clone(&st)),
                ]),
                facets: Facets::default(),
                id_kind: IdKind::None,
                base: None,
            });
        }
        assert!(checker.union_member_matches(&SimpleRef::Inline(st), "1", None));
    }

    #[test]
    fn simple_type_assertions_share_the_checker_xpath_cache_and_preserve_compile_errors() {
        let doc = Document::parse(StringEventReader::from_str("<root><a/><b/></root>")).unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let mut children = root
            .child_elements()
            .map(|element| element.as_node().handle());
        let a = children.next().unwrap();
        let b = children.next().unwrap();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);

        let mut cached_assertion = assertion("$value > 0");
        cached_assertion.default_ns = Some("urn:default".into());
        let simple_type = Rc::new(SimpleType {
            variety: SimpleVariety::Atomic(BuiltIn::Integer),
            facets: Facets {
                assertions: vec![cached_assertion],
                ..Facets::default()
            },
            id_kind: IdKind::None,
            base: None,
        });
        assert!(
            checker
                .validate_simple_cached(&simple_type, "1", Some(crate::dom::NodeRef::new(&doc, a)))
                .is_ok()
        );
        assert!(
            checker
                .validate_simple_cached(&simple_type, "2", Some(crate::dom::NodeRef::new(&doc, b)))
                .is_ok()
        );
        assert!(
            checker
                .validate_simple_cached(&simple_type, "3", None)
                .is_ok(),
            "a value constraint without an instance node skips simple assertions"
        );
        assert_eq!(
            checker.xpath_cache.borrow().len(),
            1,
            "one schema expression must compile once per checker"
        );

        let malformed = Rc::new(SimpleType {
            variety: SimpleVariety::Atomic(BuiltIn::Integer),
            facets: Facets {
                assertions: vec![assertion("(")],
                ..Facets::default()
            },
            id_kind: IdKind::None,
            base: None,
        });
        let first = checker
            .validate_simple_cached(&malformed, "1", Some(crate::dom::NodeRef::new(&doc, a)))
            .unwrap_err();
        let second = checker
            .validate_simple_cached(&malformed, "2", Some(crate::dom::NodeRef::new(&doc, b)))
            .unwrap_err();
        assert_eq!(first, "invalid xs:assertion XPath");
        assert_eq!(second, first);
        assert_eq!(
            checker.xpath_cache.borrow().len(),
            1,
            "compile failures remain uncached"
        );
    }

    #[test]
    fn atomic_list_and_union_enumeration_keys_are_cached_by_simple_type() {
        let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);

        let atomic = Rc::new(SimpleType {
            variety: SimpleVariety::Atomic(BuiltIn::Decimal),
            facets: Facets {
                enumeration: vec!["1.00".into(), "2.0".into()],
                ..Facets::default()
            },
            id_kind: IdKind::None,
            base: None,
        });
        assert!(
            checker
                .validate_simple_cached(&atomic, "+01.0", Some(root))
                .is_ok()
        );

        let list = Rc::new(SimpleType {
            variety: SimpleVariety::List(Box::new(SimpleRef::Inline(Rc::new(SimpleType::atomic(
                BuiltIn::Integer,
            ))))),
            facets: Facets {
                enumeration: vec!["1 2".into(), "3 4".into()],
                ..Facets::default()
            },
            id_kind: IdKind::None,
            base: None,
        });
        assert!(
            checker
                .validate_simple_cached(&list, "+01 02", Some(root))
                .is_ok()
        );

        let union = Rc::new(SimpleType {
            variety: SimpleVariety::Union(vec![
                SimpleRef::Named("xs:integer".into()),
                SimpleRef::Named("xs:boolean".into()),
            ]),
            facets: Facets {
                enumeration: vec!["2".into(), "false".into()],
                ..Facets::default()
            },
            id_kind: IdKind::None,
            base: None,
        });
        assert!(
            checker
                .validate_simple_cached(&union, "+02", Some(root))
                .is_ok()
        );
        assert!(
            checker
                .validate_simple_cached(&union, "0", Some(root))
                .is_ok()
        );
        assert!(
            checker
                .validate_simple_cached(&union, "3", Some(root))
                .unwrap_err()
                .contains("not one of the enumerated values")
        );

        let union_of_list = Rc::new(SimpleType {
            variety: SimpleVariety::Union(vec![SimpleRef::Inline(Rc::new(SimpleType {
                variety: SimpleVariety::List(Box::new(SimpleRef::Inline(Rc::new(
                    SimpleType::atomic(BuiltIn::Integer),
                )))),
                facets: Facets::default(),
                id_kind: IdKind::None,
                base: None,
            }))]),
            facets: Facets {
                enumeration: vec!["1 2".into()],
                ..Facets::default()
            },
            id_kind: IdKind::None,
            base: None,
        });
        assert!(
            checker
                .validate_simple_cached(&union_of_list, "1 2", Some(root))
                .is_ok()
        );
        assert_eq!(
            checker.atomic_enumeration_cache.borrow().len()
                + checker.list_enumeration_cache.borrow().len()
                + checker.union_enumeration_cache.borrow().len(),
            4
        );

        assert!(
            checker
                .validate_simple_cached(&atomic, "2.00", Some(root))
                .is_ok()
        );
        assert!(
            checker
                .validate_simple_cached(&list, "3 +04", Some(root))
                .is_ok()
        );
        assert_eq!(
            checker.atomic_enumeration_cache.borrow().len()
                + checker.list_enumeration_cache.borrow().len()
                + checker.union_enumeration_cache.borrow().len(),
            4,
            "repeated values must reuse the four type-level key sets"
        );
    }

    #[test]
    fn qname_and_notation_enumerations_do_not_reuse_instance_context_keys() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<root><a xmlns:p="urn:a"/><b xmlns:p="urn:b"/></root>"#,
        ))
        .unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let mut children = root
            .child_elements()
            .map(|element| element.as_node().handle());
        let a = children.next().unwrap();
        let b = children.next().unwrap();
        let mut schema = Schema::new();
        for ns in ["urn:a", "urn:b"] {
            schema.notations_ns.insert(expanded_key(Some(ns), "n"));
            schema.notations_ns.insert(expanded_key(Some(ns), "other"));
        }
        schema.notations.insert("n".into());
        schema.notations.insert("other".into());
        let checker = Checker::new(&schema, &doc);
        let enumeration = |lexical: &str| {
            vec![crate::xsd::validate::model::EnumerationValue {
                lexical: lexical.into(),
                namespaces: Arc::new(BTreeMap::from([("p".into(), "urn:a".into())])),
            }]
        };

        let qname = Rc::new(SimpleType {
            variety: SimpleVariety::Atomic(BuiltIn::QName),
            facets: Facets {
                enumeration: enumeration("p:item"),
                ..Facets::default()
            },
            id_kind: IdKind::None,
            base: None,
        });
        assert!(
            checker
                .validate_simple_cached(&qname, "p:item", Some(crate::dom::NodeRef::new(&doc, a)))
                .is_ok()
        );
        assert!(
            checker
                .validate_simple_cached(&qname, "p:item", Some(crate::dom::NodeRef::new(&doc, b)))
                .is_err()
        );

        let qname_list = Rc::new(SimpleType {
            variety: SimpleVariety::List(Box::new(SimpleRef::Inline(Rc::new(SimpleType::atomic(
                BuiltIn::QName,
            ))))),
            facets: Facets {
                enumeration: enumeration("p:item"),
                ..Facets::default()
            },
            id_kind: IdKind::None,
            base: None,
        });
        assert!(
            checker
                .validate_simple_cached(
                    &qname_list,
                    "p:item",
                    Some(crate::dom::NodeRef::new(&doc, a))
                )
                .is_ok()
        );
        assert!(
            checker
                .validate_simple_cached(
                    &qname_list,
                    "p:item",
                    Some(crate::dom::NodeRef::new(&doc, b))
                )
                .is_err()
        );

        let qname_union = Rc::new(SimpleType {
            variety: SimpleVariety::Union(vec![
                SimpleRef::Named("xs:integer".into()),
                SimpleRef::Inline(Rc::new(SimpleType::atomic(BuiltIn::QName))),
            ]),
            facets: Facets {
                enumeration: enumeration("p:item"),
                ..Facets::default()
            },
            id_kind: IdKind::None,
            base: None,
        });
        assert!(
            checker
                .validate_simple_cached(
                    &qname_union,
                    "p:item",
                    Some(crate::dom::NodeRef::new(&doc, a))
                )
                .is_ok()
        );
        assert!(
            checker
                .validate_simple_cached(
                    &qname_union,
                    "p:item",
                    Some(crate::dom::NodeRef::new(&doc, b))
                )
                .is_err()
        );
        assert!(
            checker
                .validate_simple_cached(
                    &qname_union,
                    "p:other",
                    Some(crate::dom::NodeRef::new(&doc, a))
                )
                .unwrap_err()
                .contains("not one of the enumerated values")
        );

        let notation = Rc::new(SimpleType {
            variety: SimpleVariety::Atomic(BuiltIn::Notation),
            facets: Facets {
                enumeration: enumeration("p:n"),
                ..Facets::default()
            },
            id_kind: IdKind::None,
            base: None,
        });
        assert!(
            checker
                .validate_simple_cached(&notation, "p:n", Some(crate::dom::NodeRef::new(&doc, a)))
                .is_ok()
        );
        assert!(
            checker
                .validate_simple_cached(&notation, "p:n", Some(crate::dom::NodeRef::new(&doc, b)))
                .is_err()
        );
        assert!(
            checker
                .validate_simple_cached(
                    &notation,
                    "p:other",
                    Some(crate::dom::NodeRef::new(&doc, a))
                )
                .unwrap_err()
                .contains("not one of the enumerated values")
        );
        assert!(
            checker.atomic_enumeration_cache.borrow().is_empty()
                && checker.list_enumeration_cache.borrow().is_empty()
                && checker.union_enumeration_cache.borrow().is_empty(),
            "instance-context QName/NOTATION keys must not enter the type-only cache"
        );
    }

    #[test]
    fn nested_all_and_open_content_group_artifacts_are_pointer_cached() {
        let doc = Document::parse(StringEventReader::from_str("<root><b/><a/></root>")).unwrap();
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let children: Vec<_> = root
            .child_elements()
            .map(|element| element.as_node().handle())
            .map(|node| {
                let local = doc.local_name(node).unwrap();
                (node, local, expanded_key_compact(None, local))
            })
            .collect();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);
        let nested = Group {
            compositor: Compositor::All,
            particles: vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        };
        let outer = Group {
            compositor: Compositor::All,
            particles: vec![Particle {
                term: Term::Group(nested),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        };

        assert_eq!(checker.match_group(&outer, &children, 0), Some(2));
        assert_eq!(checker.match_group(&outer, &children, 0), Some(2));
        assert_eq!(checker.all_particles_cache.borrow().len(), 1);

        let first = checker.open_content_max_occurrences(&outer);
        let second = checker.open_content_max_occurrences(&outer);
        assert!(Rc::ptr_eq(&first, &second));
        assert_eq!(checker.open_content_max_cache.borrow().len(), 1);
    }

    #[test]
    fn diagnostic_byte_cap_and_idref_budget_and_truncation_guards() {
        let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let root = doc.document_element_handle().unwrap().as_node();
        let schema = Schema::new();
        let huge = "x".repeat(MAX_DIAGNOSTIC_BYTES);

        // Diagnostic byte cap on an empty entry list records a ResourceLimit error.
        let mut checker = Checker::new(&schema, &doc);
        checker.err(ValidationErrorCategory::Type, Path::Root("r"), &huge);
        assert!(checker.resource_failed());
        assert_eq!(
            checker.entries[0].category(),
            ValidationErrorCategory::ResourceLimit
        );

        // Diagnostic byte cap after an earlier entry truncates without adding a new entry.
        let mut checker = Checker::new(&schema, &doc);
        checker.err(ValidationErrorCategory::Type, Path::Root("r"), "first");
        checker.err(ValidationErrorCategory::Type, Path::Root("r"), &huge);
        assert!(checker.diagnostics_truncated);
        assert_eq!(checker.entries.len(), 1);

        // check_id_references stops when validation work runs out on the outer ref loop.
        let mut checker = Checker::new(&schema, &doc);
        checker.idref_refs.push(("missing".into(), root));
        checker.validation_work.set(0);
        checker.check_id_references();
        assert!(checker.resource_failed());

        // check_id_references skips diagnostics once truncated.
        let mut checker = Checker::new(&schema, &doc);
        checker.diagnostics_truncated = true;
        checker.idref_refs.push(("missing".into(), root));
        checker.check_id_references();
        assert_eq!(checker.entries.len(), 0);

        // check_id_references stops when a single unmatched IDREF overflows MAX_DIAGNOSTIC_BYTES.
        let mut checker = Checker::new(&schema, &doc);
        checker.idref_refs.push((huge.into(), root));
        checker.idref_refs.push(("second".into(), root));
        checker.check_id_references();
        assert!(checker.resource_failed());
        assert_eq!(checker.entries.len(), 1);
    }

    #[test]
    fn keyref_and_bubbled_key_table_budget_boundaries_abort_cleanly() {
        // Direct key table with unmatched keyref: sweep validation_work to cover every guard in
        // check_pending_keyrefs (outer reserve, direct table reserve, lookup index, error reserve).
        let direct_schema = parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:element name="root">
                   <xs:complexType>
                     <xs:sequence>
                       <xs:element name="k" maxOccurs="unbounded">
                         <xs:complexType><xs:attribute name="id" type="xs:string"/></xs:complexType>
                       </xs:element>
                       <xs:element name="ref">
                         <xs:complexType><xs:attribute name="to" type="xs:string"/></xs:complexType>
                       </xs:element>
                     </xs:sequence>
                   </xs:complexType>
                   <xs:key name="K"><xs:selector xpath="k"/><xs:field xpath="@id"/></xs:key>
                   <xs:keyref name="R" refer="K"><xs:selector xpath="ref"/><xs:field xpath="@to"/></xs:keyref>
                 </xs:element>
               </xs:schema>"#,
            &|_| None,
        )
        .unwrap();
        let direct_doc = Document::parse(StringEventReader::from_str(
            r#"<root><k id="present_key"/><ref to="missing_key_value"/></root>"#,
        ))
        .unwrap();
        let direct_root = crate::dom::NodeRef::new(
            &direct_doc,
            direct_doc.document_element_handle().unwrap().as_node(),
        );
        let direct_decl = direct_schema.element_by(None, "root").unwrap();
        let mut saw_failure = false;
        let mut saw_mismatch = false;
        for limit in 0..=2000 {
            let mut checker = Checker::new(&direct_schema, &direct_doc);
            checker.check_element(direct_root, direct_decl, Path::Root("root"));
            assert!(!checker.resource_failed());
            checker.validation_work.set(limit);
            checker.check_pending_keyrefs();
            if checker.resource_failed() {
                saw_failure = true;
            } else if checker
                .entries
                .iter()
                .any(|e| e.message().contains("has no matching key"))
            {
                saw_mismatch = true;
                break;
            }
        }
        assert!(saw_failure && saw_mismatch);

        // Bubbled key table (keys on leaf siblings under mid, keyref on root): sweep
        // validation_work to hit every budget guard inside bubbled_key_table (table scan,
        // ancestor walk, entries reserve, tuple indexing, edge grouping, tuple merge).
        let bubbled_schema = parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:element name="root">
                   <xs:complexType>
                     <xs:sequence>
                       <xs:element name="mid">
                         <xs:complexType>
                           <xs:sequence>
                             <xs:element name="leaf" maxOccurs="unbounded">
                               <xs:complexType>
                                 <xs:sequence>
                                   <xs:element name="k" maxOccurs="unbounded">
                                     <xs:complexType><xs:attribute name="id" type="xs:string"/></xs:complexType>
                                   </xs:element>
                                 </xs:sequence>
                               </xs:complexType>
                               <xs:key name="K"><xs:selector xpath="k"/><xs:field xpath="@id"/></xs:key>
                               <xs:key name="K2"><xs:selector xpath="k"/><xs:field xpath="@id"/></xs:key>
                             </xs:element>
                           </xs:sequence>
                         </xs:complexType>
                       </xs:element>
                       <xs:element name="ref">
                         <xs:complexType><xs:attribute name="to" type="xs:string"/></xs:complexType>
                       </xs:element>
                     </xs:sequence>
                   </xs:complexType>
                   <xs:keyref name="R" refer="K"><xs:selector xpath="ref"/><xs:field xpath="@to"/></xs:keyref>
                   <xs:keyref name="R2" refer="K2"><xs:selector xpath="ref"/><xs:field xpath="@to"/></xs:keyref>
                 </xs:element>
               </xs:schema>"#,
            &|_| None,
        )
        .unwrap();
        let bubbled_doc = Document::parse(StringEventReader::from_str(
            r#"<root><mid><leaf><k id="alpha"/><k id="dup"/></leaf><leaf><k id="beta"/><k id="dup"/></leaf></mid><ref to="alpha"/></root>"#,
        ))
        .unwrap();
        let bubbled_root = crate::dom::NodeRef::new(
            &bubbled_doc,
            bubbled_doc.document_element_handle().unwrap().as_node(),
        );
        let bubbled_decl = bubbled_schema.element_by(None, "root").unwrap();
        let mut saw_bubbled_failure = false;
        let mut saw_bubbled_ok = false;
        for limit in 0..=10000 {
            let mut checker = Checker::new(&bubbled_schema, &bubbled_doc);
            checker.check_element(bubbled_root, bubbled_decl, Path::Root("root"));
            assert!(!checker.resource_failed());
            checker.validation_work.set(limit);
            checker.check_pending_keyrefs();
            if checker.resource_failed() {
                saw_bubbled_failure = true;
            } else if checker.entries.is_empty() {
                saw_bubbled_ok = true;
                break;
            }
        }
        assert!(saw_bubbled_failure && saw_bubbled_ok);
    }

    #[test]
    fn campaign_checker_initial_limits_work_budget_and_diagnostic_caps() {
        let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);
        assert_eq!(checker.active_identity_scopes, 0);
        assert_eq!(checker.automaton_build_work.get(), usize::MAX);
        assert_eq!(checker.automaton_table_entries.get(), usize::MAX);
        let psvi_checker = Checker::new_with_psvi(&schema, &doc);
        assert_eq!(psvi_checker.active_identity_scopes, 0);

        // Exact work boundary: available == cost succeeds and leaves 0; available < cost zeroes work.
        checker.validation_work.set(5);
        assert!(checker.charge_validation_work(5));
        assert_eq!(checker.validation_work.get(), 0);
        assert!(!checker.resource_failed());

        checker.validation_work.set(5);
        assert!(!checker.charge_validation_work(6));
        assert_eq!(checker.validation_work.get(), 0);
        assert!(checker.resource_failed());

        // Diagnostic entry cap: MAX_DIAGNOSTIC_ENTRIES entries fit; the next truncates.
        let mut capped = Checker::new(&schema, &doc);
        for _ in 0..MAX_DIAGNOSTIC_ENTRIES {
            capped.err(ValidationErrorCategory::Type, Path::Root("r"), "x");
        }
        assert_eq!(capped.entries.len(), MAX_DIAGNOSTIC_ENTRIES);
        assert!(!capped.diagnostics_truncated);
        capped.err(ValidationErrorCategory::Type, Path::Root("r"), "over");
        assert_eq!(capped.entries.len(), MAX_DIAGNOSTIC_ENTRIES);
        assert!(capped.diagnostics_truncated);
        // Once truncated, even with fewer entries, ordinary diagnostics stay dropped while ResourceLimit still records.
        capped.entries.clear();
        capped.err(ValidationErrorCategory::Type, Path::Root("r"), "dropped");
        assert_eq!(capped.entries.len(), 0);
        capped.err(
            ValidationErrorCategory::ResourceLimit,
            Path::Root("r"),
            "still reported",
        );
        assert_eq!(capped.messages(), ["/r: still reported"]);

        // Diagnostic byte cap: exact MAX_DIAGNOSTIC_BYTES fits and updates diagnostic_bytes; +1 fails with exact message.
        let mut exact_bytes = Checker::new(&schema, &doc);
        let entry_overhead = 2 + 1; // "/r".len() + "x".len()
        exact_bytes.diagnostic_bytes = MAX_DIAGNOSTIC_BYTES - entry_overhead;
        exact_bytes.err(ValidationErrorCategory::Type, Path::Root("r"), "x");
        assert_eq!(exact_bytes.diagnostic_bytes, MAX_DIAGNOSTIC_BYTES);
        assert!(!exact_bytes.resource_failed());
        assert_eq!(exact_bytes.entries.len(), 1);
        // At MAX_DIAGNOSTIC_BYTES, ResourceLimit bypasses the byte cap and records its own message.
        exact_bytes.err(
            ValidationErrorCategory::ResourceLimit,
            Path::Root("r"),
            "explicit limit",
        );
        assert_eq!(exact_bytes.messages(), ["/r: x", "/r: explicit limit"]);

        let mut over_bytes = Checker::new(&schema, &doc);
        over_bytes.diagnostic_bytes = MAX_DIAGNOSTIC_BYTES - entry_overhead + 1;
        over_bytes.err(ValidationErrorCategory::Type, Path::Root("r"), "x");
        assert!(over_bytes.resource_failed());
        assert_eq!(
            over_bytes.entries[0].message(),
            "XSD validation diagnostic size limit exceeded"
        );
    }

    #[test]
    fn campaign_check_id_references_work_truncation_cache_and_resource_exit() {
        let doc = Document::parse(StringEventReader::from_str("<root><leaf/></root>")).unwrap();
        let root = NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let leaf = root.child_elements().next().unwrap().as_node();
        let schema = Schema::new();

        // Exact per-reference work for resolved IDs and restore_resource_failure on exhaustion.
        let mut ok = Checker::new(&schema, &doc);
        ok.id_owner.insert("id1".into(), root.handle());
        ok.idref_refs = vec![("id1".into(), root.handle()), ("id1".into(), root.handle())];
        ok.validation_work.set(2);
        ok.check_id_references();
        assert_eq!(ok.validation_work.get(), 0);
        assert!(!ok.resource_failed());
        assert_eq!(ok.entries.len(), 0);

        let mut fail_outer = Checker::new(&schema, &doc);
        fail_outer.id_owner.insert("id1".into(), root.handle());
        fail_outer.idref_refs = vec![("id1".into(), root.handle()), ("id1".into(), root.handle())];
        fail_outer.validation_work.set(1);
        fail_outer.check_id_references();
        assert!(fail_outer.resource_failed());
        assert_eq!(fail_outer.entries.len(), 1);
        assert_eq!(
            fail_outer.entries[0].category(),
            ValidationErrorCategory::ResourceLimit
        );

        // Truncated diagnostics still charge 1 per ref and skip the ancestor path walk.
        let mut trunc = Checker::new(&schema, &doc);
        trunc.diagnostics_truncated = true;
        trunc.idref_refs = vec![("m1".into(), leaf.handle()), ("m2".into(), leaf.handle())];
        trunc.validation_work.set(2);
        trunc.check_id_references();
        assert_eq!(trunc.validation_work.get(), 0);
        assert!(!trunc.resource_failed());

        // Path walk charges 1 per node (leaf, root, document = 3) + 1 outer = 4; second ref reuses cached path (+1 = 5).
        let mut walk = Checker::new(&schema, &doc);
        walk.idref_refs = vec![("m1".into(), leaf.handle()), ("m2".into(), leaf.handle())];
        walk.validation_work.set(5);
        walk.check_id_references();
        assert_eq!(walk.validation_work.get(), 0);
        assert!(!walk.resource_failed());
        assert_eq!(walk.entries.len(), 2);

        let mut fail_walk = Checker::new(&schema, &doc);
        fail_walk.idref_refs = vec![("m1".into(), leaf.handle())];
        fail_walk.validation_work.set(2);
        fail_walk.check_id_references();
        assert!(fail_walk.resource_failed());
        assert_eq!(fail_walk.entries.len(), 1);
        assert_eq!(
            fail_walk.entries[0].category(),
            ValidationErrorCategory::ResourceLimit
        );

        // Diagnostic byte exhaustion during the first unresolved ref stops immediately without charging the second.
        let mut byte_stop = Checker::new(&schema, &doc);
        byte_stop.diagnostic_bytes = MAX_DIAGNOSTIC_BYTES - 1;
        byte_stop.idref_refs = vec![("m1".into(), leaf.handle()), ("m2".into(), leaf.handle())];
        byte_stop.validation_work.set(100);
        byte_stop.check_id_references();
        assert!(byte_stop.resource_failed());
        assert_eq!(byte_stop.validation_work.get(), 96);
    }

    #[test]
    fn campaign_check_pending_keyrefs_exact_budgets_and_resource_guards() {
        let doc = Document::parse(StringEventReader::from_str(
            "<root><mid><leaf/></mid></root>",
        ))
        .unwrap();
        let root = NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let leaf = root
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();

        let mk_field = super::identity_constraints::UniqueIdentityField::test_atomic;

        // Direct same-scope keyref: exact bytes, entries, and work for every reserve/index call.
        let refer = "key"; // len = 3 -> refer.len() + 1 = 4 bytes, 1 entry
        let mk_matched = || vec![mk_field("aa")];
        let mk_missing = || vec![mk_field("bb")];
        let missing_cost = mk_missing()[0].comparison_work();
        let idx_tuple_bytes =
            mem::size_of::<&super::identity_constraints::UniqueIdentityField>() + 64;
        // Reserves: refer (4, 1) + table (64, 1) + index matched (idx_tuple_bytes, 1)
        //         + index missing (idx_tuple_bytes, 1) + missing diag (missing_cost * 8, 1)
        let base_bytes = (refer.len() + 1) + 64 + idx_tuple_bytes * 2 + missing_cost * 8;
        let base_entries = 1 + 1 + 1 + 1 + mk_missing().len();

        let run_direct = |bytes: usize, entries: usize, work: u64| {
            let mut schema = Schema::new();
            schema.identity_tuple_bytes = bytes;
            schema.identity_tuple_entries = entries;
            let mut checker = Checker::new(&schema, &doc);
            checker.validation_work.set(work);
            checker.global_key_sets.insert(
                (refer.into(), ScopeHandle::new(root.handle())),
                vec![mk_matched()],
            );
            checker.pending_keyrefs.push((
                refer.into(),
                "kr".into(),
                root.handle(),
                vec![mk_missing()],
                "/root".into(),
            ));
            checker.check_pending_keyrefs();
            (
                checker.resource_failed(),
                checker
                    .entries
                    .iter()
                    .map(super::super::validation_errors::ValidationError::category)
                    .collect::<Vec<_>>(),
                checker.validation_work.get(),
            )
        };

        // Exact bytes and entries succeed with an IdentityConstraint finding.
        let (failed, cats, rem) = run_direct(base_bytes, base_entries, 100_000);
        assert!(!failed);
        assert_eq!(cats, vec![ValidationErrorCategory::IdentityConstraint]);
        let exact_work = 100_000 - rem;

        // Exact work succeeds; exact_work - 1 fails with ResourceLimit.
        let (failed_exact_w, cats_exact_w, rem_exact_w) =
            run_direct(base_bytes, base_entries, exact_work);
        assert!(!failed_exact_w);
        assert_eq!(
            cats_exact_w,
            vec![ValidationErrorCategory::IdentityConstraint]
        );
        assert_eq!(rem_exact_w, 0);

        let (failed_low_w, cats_low_w, _) = run_direct(base_bytes, base_entries, exact_work - 1);
        assert!(failed_low_w);
        assert_eq!(cats_low_w, Vec::new());

        // Exact bytes - 1 and exact entries - 1 fail with ResourceLimit.
        assert!(run_direct(base_bytes - 1, base_entries, 100_000).0);
        assert!(run_direct(base_bytes, base_entries - 1, 100_000).0);

        // Failing each individual reserve stage independently:
        // Stage 1 (L911): refer reserve fails at bytes = 3 (needs 4) or entries = 0 (needs 1).
        assert!(run_direct(3, 100, 100_000).0);
        assert!(run_direct(100, 0, 100_000).0);
        // Stage 2 (L933): table reserve fails at bytes = 4 + 63 = 67 (needs 68).
        assert!(run_direct(4 + 63, 100, 100_000).0);
        // Stage 3 (L938): index work for direct table entry fails before L955.
        let refer_work = (refer.len() + 1) + 1;
        let table_reserve_work = 64 + 1;
        assert!(
            run_direct(
                base_bytes,
                base_entries,
                (refer_work + table_reserve_work) as u64
            )
            .0
        );
        // Stage 4 (L955): index work for keyref tuple fails after direct table succeeds.
        let mut probe_schema = Schema::new();
        probe_schema.identity_tuple_bytes = base_bytes;
        probe_schema.identity_tuple_entries = base_entries;
        let probe = Checker::new(&probe_schema, &doc);
        probe.validation_work.set(100_000);
        assert!(probe.identity_index_tuple(&mk_matched(), 0));
        let table_index_work = 100_000 - probe.validation_work.get();
        assert!(
            run_direct(
                base_bytes,
                base_entries,
                (refer_work + table_reserve_work) as u64 + table_index_work,
            )
            .0
        );

        // Stage 5 (L950): bubbled_key_table fails (setting resource_failed while returning an empty Set so position == 0 != usize::MAX).
        let mut b_schema = Schema::new();
        b_schema.identity_tuple_bytes = refer.len() + 1; // passes L911, fails inside bubbled_key_table ancestor reserve
        b_schema.identity_tuple_entries = 10;
        let mut b_checker = Checker::new(&b_schema, &doc);
        b_checker.global_key_sets.insert(
            (refer.into(), ScopeHandle::new(leaf.handle())),
            vec![mk_matched()],
        );
        b_checker.pending_keyrefs.push((
            refer.into(),
            "kr".into(),
            root.handle(),
            vec![mk_missing()],
            "/root".into(),
        ));
        b_checker.check_pending_keyrefs();
        assert!(b_checker.resource_failed());
        assert_eq!(b_checker.entries.len(), 0);
    }

    #[test]
    fn campaign_bubbled_key_table_xsd11_shadowing_ancestors_and_merge_budgets() {
        let doc = Document::parse(StringEventReader::from_str(
            "<root><left><mid><leaf/></mid></left><right><other/></right></root>",
        ))
        .unwrap();
        let root = NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let mut root_children = root.child_elements();
        let left = root_children.next().unwrap().as_node();
        let right = root_children.next().unwrap().as_node();
        let mid = left.child_elements().next().unwrap().as_node();
        let leaf = mid.child_elements().next().unwrap().as_node();
        let other = right.child_elements().next().unwrap().as_node();

        let mk_atomic = super::identity_constraints::UniqueIdentityField::test_atomic;

        // 1. xsd11 = true unwraps 1-item list fields (kills L992 parameter.default_shadow).
        let mk_list =
            || super::identity_constraints::UniqueIdentityField::test_list(vec![mk_atomic("v")]);
        let mut tables: Map<
            (CompactString, ScopeHandle),
            Vec<Vec<super::identity_constraints::UniqueIdentityField>>,
        > = Map::default();
        tables.insert(
            ("K".into(), ScopeHandle::new(leaf.handle())),
            vec![vec![mk_list()]],
        );
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);
        let bubbled_11 = checker.bubbled_key_table(&tables, "K", mid.handle(), true);
        let list_probe = [mk_list()];
        let expected_11 = super::identity_constraints::match_tuple(&list_probe, true);
        assert!(bubbled_11.contains(&expected_11));
        assert!(
            !bubbled_11.contains(&vec![&list_probe[0]]),
            "xsd11 = true must unwrap singleton list fields"
        );

        // 2. Non-matching key name is skipped (L1001) and non-descendant scope is rejected (L1014, L1035).
        let mut skip_tables = Map::default();
        skip_tables.insert(
            ("OTHER".into(), ScopeHandle::new(leaf.handle())),
            vec![vec![mk_atomic("wrong")]],
        );
        skip_tables.insert(
            ("K".into(), ScopeHandle::new(other.handle())),
            vec![vec![mk_atomic("sibling")]],
        );
        let skip_checker = Checker::new(&schema, &doc);
        skip_checker.validation_work.set(100_000);
        let empty = skip_checker.bubbled_key_table(&skip_tables, "K", left.handle(), false);
        assert!(empty.is_empty());
        assert!(!skip_checker.resource_failed());
        // Exact work for non-matching key + non-descendant ancestor walk (no tuple reserve/index/merge):
        // "OTHER" (5 + 1 = 6) + "K" (1 + 1 = 2) + 3 ancestor steps other->right->root->doc (3 * (65 + 1) = 198).
        let expected_skip_work = (5 + 1 + 1 + 1 + 3 * (1 + 64 + 1)) as u64;
        assert_eq!(
            100_000 - skip_checker.validation_work.get(),
            expected_skip_work
        );
        // Exact key-charge check: "OTHER" charges 6, "K" charges 2, plus 3 ancestor reserves.
        let tiny_key = Checker::new(&schema, &doc);
        tiny_key.validation_work.set(5); // less than "OTHER".len() + 1 = 6
        let _ = tiny_key.bubbled_key_table(&skip_tables, "K", left.handle(), false);
        assert!(tiny_key.resource_failed());

        // 3. Intermediate shadowing stops ancestor walk immediately (L1030, L1031, L1035).
        let mut shadow_tables = Map::default();
        shadow_tables.insert(
            ("K".into(), ScopeHandle::new(mid.handle())),
            vec![vec![mk_atomic("from_mid")]],
        );
        shadow_tables.insert(
            ("K".into(), ScopeHandle::new(leaf.handle())),
            vec![vec![mk_atomic("from_leaf")]],
        );
        // Exact bytes for shadowing:
        // - mid->left: 1 ancestor step (65, 1) + entries reserve (64, 1) + index_tuple (ptr + 64, 1)
        //              + edge reserve (64, 1) + merge reserve (ptr + 64, 1)
        // - leaf->mid: hits shadow on step 1 -> ONLY 1 ancestor step (65, 1), NOT 2!
        let tuple_ptr_bytes = mem::size_of::<&super::identity_constraints::UniqueIdentityField>();
        let exact_bytes = (1 + 64) + 64 + (tuple_ptr_bytes + 64) + 64 + (tuple_ptr_bytes + 64);
        let exact_entries = 1 + 1 + 1 + 1 + 1;
        let shadow_bytes = exact_bytes + (1 + 64);
        let shadow_entries = exact_entries + 1;
        let mut shadow_schema = Schema::new();
        shadow_schema.identity_tuple_bytes = shadow_bytes;
        shadow_schema.identity_tuple_entries = shadow_entries;
        let shadow_checker = Checker::new(&shadow_schema, &doc);
        let shadowed_res =
            shadow_checker.bubbled_key_table(&shadow_tables, "K", left.handle(), false);
        assert!(!shadow_checker.resource_failed());
        let mid_tuple = [mk_atomic("from_mid")];
        let leaf_tuple = [mk_atomic("from_leaf")];
        assert!(shadowed_res.contains(&vec![&mid_tuple[0]]));
        assert!(!shadowed_res.contains(&vec![&leaf_tuple[0]]));

        // 4. Exact budgets on single-step bubble (mid -> left): L998, L1016, L1038, L1043, L1063, L1064, L1080-L1089.
        let mut one_table = Map::default();
        one_table.insert(
            ("K".into(), ScopeHandle::new(mid.handle())),
            vec![vec![mk_atomic("hello")]],
        );

        let run_one = |bytes: usize, entries: usize, work: u64| {
            let mut s = Schema::new();
            s.identity_tuple_bytes = bytes;
            s.identity_tuple_entries = entries;
            let c = Checker::new(&s, &doc);
            c.validation_work.set(work);
            let out = c.bubbled_key_table(&one_table, "K", left.handle(), false);
            (c.resource_failed(), out.len(), c.validation_work.get())
        };

        let (f, len, rem) = run_one(exact_bytes, exact_entries, 100_000);
        assert!(!f);
        assert_eq!(len, 1);
        let exact_work = 100_000 - rem;

        // Exact work boundary and -1 failure (kills L998, L1043, L1063, L1080, L1081, L1082).
        let (f_w, len_w, rem_w) = run_one(exact_bytes, exact_entries, exact_work);
        assert!(!f_w);
        assert_eq!(len_w, 1);
        assert_eq!(rem_w, 0);
        assert!(run_one(exact_bytes, exact_entries, exact_work - 1).0);

        // Exact bytes - 1 and entries - 1 fail (kills L1016, L1038, L1064, L1088, L1089).
        assert!(run_one(exact_bytes - 1, exact_entries, 100_000).0);
        assert!(run_one(exact_bytes, exact_entries - 1, 100_000).0);

        // Isolate each stage failure cleanly:
        // - L1016 ancestor reserve (needs 65 bytes): 64 fails
        assert!(run_one(64, exact_entries, 100_000).0);
        // - L1038 entries reserve (needs 65 + 64 = 129 bytes): 128 fails
        assert!(run_one(128, exact_entries, 100_000).0);
        // - L1064 edge reserve (needs 129 + (ptr + 64) + 64): -1 fails
        assert!(run_one(129 + (tuple_ptr_bytes + 64) + 63, exact_entries, 100_000).0);
        // - L1063 identity_compare failure while reserve would succeed:
        //   work = key_charge (2) + ancestor_reserve (66) + entries_reserve (65) + index_tuple_work
        let probe = Checker::new(&schema, &doc);
        probe.validation_work.set(100_000);
        assert!(probe.identity_index_tuple(&[mk_atomic("hello")], 0));
        let idx_work = 100_000 - probe.validation_work.get();
        let before_group_cmp = 2 + 66 + 65 + idx_work;
        assert!(run_one(exact_bytes, exact_entries, before_group_cmp).0);
        // - L1081 merge identity_compare failure while reserve would succeed:
        let group_cmp = (mem::size_of::<NodeHandle>() + 1) as u64;
        let before_merge_cmp = before_group_cmp + group_cmp + 65;
        let tuple_field_cost = mk_atomic("hello").cost();
        let expected_merge_cmp = (tuple_field_cost * 3 + 1) as u64;
        let expected_merge_res = (tuple_ptr_bytes + 64 + 1) as u64;
        assert_eq!(
            exact_work,
            before_merge_cmp + expected_merge_cmp + expected_merge_res,
            "exact bubbled_key_table work must pin key charge, group compare, fold init, and 3x merge compare"
        );
        assert!(run_one(exact_bytes, exact_entries, before_merge_cmp).0);
        // - L1081 merge reserve failure after merge identity_compare succeeds (bytes = exact_bytes - 1, work = exact_work).
        assert!(run_one(exact_bytes - 1, exact_entries, exact_work).0);

        // 5. Conflicted key in a third child skips only that tuple (`continue`), not remaining keys (`break`).
        let conflict_doc =
            Document::parse(StringEventReader::from_str("<root><c1/><c2/><c3/></root>")).unwrap();
        let conflict_root = NodeRef::new(
            &conflict_doc,
            conflict_doc.document_element_handle().unwrap().as_node(),
        );
        let mut children = conflict_root.child_elements();
        let c1 = children.next().unwrap().as_node();
        let c2 = children.next().unwrap().as_node();
        let c3 = children.next().unwrap().as_node();
        let child_tuples = |tag: &str| {
            let mut tuples: Vec<_> = (0..20)
                .map(|i| vec![mk_atomic(&format!("dup_{i}"))])
                .collect();
            for i in 0..20 {
                tuples.push(vec![mk_atomic(&format!("keep_{tag}_{i}"))]);
            }
            tuples
        };
        let mut conflict_tables = Map::default();
        conflict_tables.insert(
            ("K".into(), ScopeHandle::new(c1.handle())),
            child_tuples("c1"),
        );
        conflict_tables.insert(
            ("K".into(), ScopeHandle::new(c2.handle())),
            child_tuples("c2"),
        );
        conflict_tables.insert(
            ("K".into(), ScopeHandle::new(c3.handle())),
            child_tuples("c3"),
        );
        let conflict_checker = Checker::new(&schema, &conflict_doc);
        let merged = conflict_checker.bubbled_key_table(
            &conflict_tables,
            "K",
            conflict_root.handle(),
            false,
        );
        assert!(!conflict_checker.resource_failed());
        assert_eq!(merged.len(), 60);
        for tag in ["c1", "c2", "c3"] {
            for i in 0..20 {
                let expected = [mk_atomic(&format!("keep_{tag}_{i}"))];
                assert!(
                    merged.contains(&vec![&expected[0]]),
                    "missing non-conflicted tuple keep_{tag}_{i}"
                );
            }
        }
    }

    #[test]
    fn bubbled_key_table_continues_past_non_reaching_scopes() {
        let xml = format!(
            "<root><left>{}</left><right>{}</right></root>",
            "<m/>".repeat(16),
            "<o/>".repeat(16),
        );
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let root = NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
        let mut root_children = root.child_elements();
        let left = root_children.next().unwrap().as_node();
        let right = root_children.next().unwrap().as_node();
        let mk_atomic = super::identity_constraints::UniqueIdentityField::test_atomic;

        let mut tables: Map<
            (CompactString, ScopeHandle),
            Vec<Vec<super::identity_constraints::UniqueIdentityField>>,
        > = Map::default();
        for (i, child) in left.child_elements().enumerate() {
            tables.insert(
                ("K".into(), ScopeHandle::new(child.as_node().handle())),
                vec![vec![mk_atomic(&format!("in_{i}"))]],
            );
        }
        for (i, child) in right.child_elements().enumerate() {
            tables.insert(
                ("K".into(), ScopeHandle::new(child.as_node().handle())),
                vec![vec![mk_atomic(&format!("out_{i}"))]],
            );
        }

        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);
        let bubbled = checker.bubbled_key_table(&tables, "K", left.handle(), false);
        assert!(!checker.resource_failed());
        assert_eq!(bubbled.len(), 16);
        for i in 0..16 {
            let expected = [mk_atomic(&format!("in_{i}"))];
            assert!(bubbled.contains(&vec![&expected[0]]), "missing in_{i}");
        }
    }
}
