//! DTD parsing and declaration validation.

use super::external_subset_scan::ExternalSubsetScan;
use super::retry::ScanKind;
use super::scanner::advance_past_ascii_whitespace;
use super::{ExternalId, Parser};
use crate::Atom;
use crate::Error;
use crate::XmlText;
use crate::chars::version_agnostic_plain_literal_run;
use crate::reader::att_decl::AttDecl;
use crate::reader::chars;
use crate::reader::content_model::ContentModel;
use crate::reader::content_particle::{ContentParticle, ParticleKind};
use crate::reader::entity_event::EntityEvent;
use crate::reader::helpers::{
    ParseResult, add, advance, both, check_conditional_pe_nesting, check_pe_nesting,
    collapse_spaces, event_into_owned, first_char_len, is_pubid_char, lt, needs_line_normalization,
    normalize_line_endings, process_conditional_sections, read_quoted_literal,
    strip_text_declaration, text_declaration_is_11,
};
use crate::reader::occurrence::Occurrence;
use crate::reader::options::DtdPolicy;
use crate::reader::parse_failure::ParseFailure;
use crate::reader::scan;
use crate::reader::secure_collections::{Set as SecureSet, set_with_capacity};
use crate::reader::table_indexes::LINEAR_SCAN_LIMIT;
use crate::{DoctypeInfo, XmlEvent};
use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem;

/// Hard ceiling on `contentspec` nesting, independent of
/// [`ReaderOptions::max_depth`](crate::stream::ReaderOptions::max_depth).
///
/// `parse_cp` (and `ContentParticle`'s derived `Clone`/`Drop`) recurse once per nesting level, and
/// each level costs a couple of kilobytes of stack. Honouring a raised `max_depth` here can
/// overflow a thread's native stack and cause an uncatchable `SIGABRT`. Real content models nest a
/// handful of levels; 256 leaves three orders of magnitude of head-room over anything legitimate
/// while keeping the worst case comfortably inside a 2 MiB stack.
const MAX_CONTENT_MODEL_DEPTH: usize = 256;

/// The least DTD work charged for each parameter-entity inclusion, so references to empty or
/// tiny entities still consume the allowance in proportion to their count.
const PE_REFERENCE_MIN_WORK: usize = 16;

impl Parser {
    pub(super) fn charge_dtd_work(&self, amount: usize) -> ParseResult<()> {
        let remaining = self
            .dtd_work_remaining
            .get()
            .checked_sub(amount)
            .ok_or_else(|| self.err_ctx(Error::resource_limit, "DTD work limit exceeded"))?;
        self.dtd_work_remaining.set(remaining);
        Ok(())
    }

    fn charge_doctype_work(&self, input: &str) -> ParseResult<()> {
        let bytes = self.rest(input).as_bytes();
        let available = self.dtd_work_remaining.get().min(bytes.len());
        // Bound the extent scan itself before admitting another parsing pass.
        let extent = crate::reader::scan::doctype_extent(&bytes[..available], 2).map(|end| end + 3);
        let amount = match extent {
            Some(amount) => amount,
            None if available == bytes.len() => available,
            None => {
                return Err(self
                    .err_ctx(Error::resource_limit, "DTD work limit exceeded")
                    .into());
            }
        };
        self.charge_dtd_work(amount)
    }

    pub(super) fn parse_doctype<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
    ) -> ParseResult<XmlEvent<'b>> {
        if self.options.dtd() == DtdPolicy::Prohibit {
            return Err(self
                .err_ctx(Error::dtd_prohibited, "DTD processing is prohibited")
                .into());
        }
        self.charge_doctype_work(input)?;
        if self.saw_root {
            return Err(self
                .err_ctx(Error::malformed_doctype, "DOCTYPE after root")
                .into());
        }
        if self.saw_doctype {
            return Err(self
                .err_ctx(Error::malformed_doctype, "duplicate DOCTYPE")
                .into());
        }
        self.saw_doctype = true;
        // A retry after `NeedMore` or a resource request parses the whole DOCTYPE again.
        self.dtd_processing_instructions.clear();
        self.bump(9);
        self.require_ws(input, complete)?;
        let name = self.read_name(input, complete)?;
        self.doctype_name = Some(self.interner.try_intern(name)?);
        self.skip_ws(input);
        // The external-id keyword (`PUBLIC`/`SYSTEM`) may straddle a refill boundary. If the buffer
        // currently holds only a proper, non-empty prefix of one, request more input rather than
        // treating the partial keyword as a malformed DOCTYPE (async/streaming chunk-boundary case).
        if !complete {
            let rest = self.rest(input);
            if
            // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "The added empty/full-keyword cases also return NeedMore from the following required whitespace or end check; the parser transaction rolls back the cursor before any refill.")]
            (
                // #[gamma::skip(logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "The later prefix predicate limits this to empty or at-most-six-byte keyword prefixes; empty/full prefixes also immediately need more input and the cursor is rolled back.")]
                !rest.is_empty()
                    && lt(
                        rest.len(),
                        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The extra full six-byte keyword case immediately needs required whitespace on the unchanged path; both outcomes suspend and roll back without emitting an event.")]
                        6,
                    )
            ) && ("PUBLIC".starts_with(rest) || "SYSTEM".starts_with(rest))
            {
                return Err(ParseFailure::NeedMore);
            }
        }

        let mut public_id = None;
        let mut system_id = None;
        if self.starts_with(input, "PUBLIC") {
            self.bump(6);
            self.require_ws(input, complete)?;
            let pubid = self.read_quoted(input, complete)?;
            if !pubid.bytes().all(is_pubid_char) {
                return Err(self
                    .err_ctx(
                        Error::malformed_doctype,
                        "illegal character in public identifier",
                    )
                    .into());
            }
            public_id = Some(pubid);
            self.require_ws(input, complete)?;
            system_id = Some(self.read_quoted(input, complete)?);
            self.skip_ws(input);
        } else if self.starts_with(input, "SYSTEM") {
            self.bump(6);
            self.require_ws(input, complete)?;
            system_id = Some(self.read_quoted(input, complete)?);
            self.skip_ws(input);
        }
        if self.cur(input) == Some(b'[') {
            self.bump(1);
            self.parse_internal_subset(input, complete)?;
        }
        if self.cur(input) != Some(b'>') {
            return if self.cur(input).is_none() {
                Err(self.eof_or(Error::malformed_doctype, complete))
            } else {
                Err(self.err(Error::malformed_doctype).into())
            };
        }
        self.bump(1);
        // Process the external subset after the internal subset (internal declarations take
        // precedence), but only via an explicitly-supplied resolver (never fetched otherwise).
        if self.options.dtd() != DtdPolicy::Prohibit
            && let Some(sys) = system_id
        {
            self.has_external_subset = true;
            let location = self.resource_location(sys);
            let resolved = self.resolve_external(public_id, &location)?;
            if let Some(text) = resolved {
                self.saw_external_markup = true;
                self.with_resource_base(&location, |parser| {
                    parser.load_external_subset(input, &text)
                })?;
            }
        }
        // Now that the whole DTD (internal + external subset) is known, enforce the DTD-completeness
        // validity constraints that need every declaration to be visible.
        if self.options.dtd() == DtdPolicy::Validate {
            self.validate_notation_attribute_names()?;
            self.validate_attribute_defaults_legal()?;
            self.validate_id_attributes()?;
            self.validate_ndata_notations()?;
        }
        Ok(
            self.doctype_after_dtd_processing_instructions(XmlEvent::Doctype(DoctypeInfo {
                name: XmlText::Borrowed(name),
                public_id: public_id.map(XmlText::Borrowed),
                system_id: system_id.map(XmlText::Borrowed),
            })),
        )
    }

    /// Return the first kept DTD processing instruction and queue the rest before `doctype`, or
    /// return `doctype` when there is none.
    fn doctype_after_dtd_processing_instructions<'b>(
        &mut self,
        doctype: XmlEvent<'b>,
    ) -> XmlEvent<'b> {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "With no queued DTD processing instructions this alternate path enqueues and immediately pops the identical doctype; converting its text to owned data does not alter event content. Campaign: 13a972c75a16.")]
        self.dtd_processing_instructions.is_empty() {
            return doctype;
        }
        self.pending
            .extend(self.dtd_processing_instructions.drain(..));
        self.pending.push_back(event_into_owned(doctype).into());
        self.pop_pending_event()
            .expect("a DTD processing instruction is queued")
    }

    /// Parse a processing instruction in the DTD, and keep it for the application when
    /// `ReaderOptions::dtd_processing_instructions` is on.
    fn parse_dtd_pi(&mut self, input: &str, complete: bool) -> ParseResult<()> {
        let event = self.parse_pi(input, complete)?;
        if self.options.dtd_processing_instructions() {
            let base_uri = self
                .dtd_pi_origins
                .pop_front()
                .unwrap_or_else(|| self.dtd_origin.clone());
            self.dtd_processing_instructions.push(EntityEvent {
                event: event_into_owned(event),
                base_uri,
            });
        }
        Ok(())
    }

    pub(super) fn parse_internal_subset(&mut self, input: &str, complete: bool) -> ParseResult<()> {
        loop {
            self.skip_ws(input);
            match self.cur(input) {
                None => return Err(self.eof_or(Error::unexpected_eof, complete)),
                Some(b']') => {
                    self.bump(1);
                    return Ok(());
                }
                Some(b'%') => {
                    // DeclSep ::= PEReference | S - validate the reference syntax.
                    self.parse_pe_reference(input, complete)?;
                }
                Some(b'<') => {
                    if self.starts_with(input, "<!ENTITY") {
                        self.parse_entity_decl(input, complete)?;
                    } else if self.starts_with(input, "<!ATTLIST") {
                        self.parse_attlist_decl(input, complete)?;
                    } else if self.starts_with(input, "<!ELEMENT") {
                        self.parse_element_decl(input, complete)?;
                    } else if self.starts_with(input, "<!NOTATION") {
                        self.parse_notation_decl(input, complete)?;
                    } else if self.starts_with(input, "<!--") {
                        let _ = self.parse_comment(input, complete)?;
                    } else if self.starts_with(input, "<?") {
                        self.parse_dtd_pi(input, complete)?;
                    } else if self.starts_with(input, "<![") {
                        // Conditional sections are only permitted in the external subset.
                        return Err(self
                            .err_ctx(
                                Error::malformed_doctype,
                                "conditional section in internal subset",
                            )
                            .into());
                    } else {
                        // markupdecl ::= elementdecl | AttlistDecl | EntityDecl | NotationDecl | PI | Comment
                        if !complete && self.rest(input).len() < "<!NOTATION".len() {
                            return Err(ParseFailure::NeedMore);
                        }
                        return Err(self
                            .err_ctx(Error::malformed_doctype, "unknown markup declaration")
                            .into());
                    }
                }
                Some(_) => {
                    return Err(self
                        .err_ctx(Error::malformed_doctype, "unexpected character in DTD")
                        .into());
                }
            }
        }
    }

    /// Parse a parameter-entity reference `PEReference ::= '%' Name ';'` at a `DeclSep`
    /// position and expand it: a declared internal parameter entity contributes its markup
    /// declarations to the DTD. An undeclared parameter entity is left unexpanded (a
    /// non-validating processor is not required to report it).
    pub(super) fn parse_pe_reference(&mut self, input: &str, complete: bool) -> ParseResult<()> {
        self.bump(1); // '%'
        self.saw_pe_reference = true;
        let name = self.read_name(input, complete)?;
        if self.cur(input) != Some(b';') {
            return Err(self
                .err_ctx(Error::malformed_doctype, "PE reference missing ';'")
                .into());
        }
        self.bump(1);
        if let Some(value) = self.param_entity_value(name) {
            self.parse_dtd_fragment(input, &value, 0)?;
        } else if let Some((public, system)) = self.external_param_entity_id(name) {
            // An external parameter entity: read it, validate its text declaration, and
            // process its markup declarations (as external-subset markup).
            self.saw_external_pe = true;
            if let Some(text) = self.resolve_external(public.as_deref(), &system)? {
                self.check_entity_version(&text)?;
                let body = strip_text_declaration(&text)
                    .map_err(|msg| self.err_ctx(Error::malformed_doctype, msg))?;
                if self.has_illegal_literal_char(body) {
                    return Err(self
                        .err_ctx(
                            Error::well_formedness,
                            "illegal character in external parameter entity",
                        )
                        .into());
                }
                let body = self.normalize_external_body(body);
                self.with_resource_base(&system, |parser| {
                    parser.parse_external_markup(input, &body)
                })?;
            }
        } else {
            // An undeclared parameter entity may be declared in an unread external subset;
            // record that declarations might be missing (affects the Entity Declared WFC).
            self.saw_external_pe = true;
        }
        Ok(())
    }

    /// Parse the replacement text of a parameter entity as a sequence of markup declarations,
    /// with an isolated cursor so the surrounding parse is unaffected.
    pub(super) fn parse_dtd_fragment(
        &mut self,
        outer: &str,
        fragment: &str,
        depth: usize,
    ) -> ParseResult<()> {
        if depth > self.options.max_entity_depth() {
            return Err(self.err(Error::entity_limit_exceeded).into());
        }
        self.charge_entity_expansion(fragment.len())?;
        self.charge_dtd_work(fragment.len().max(PE_REFERENCE_MIN_WORK))?;
        self.with_fragment_cursor(outer, fragment, |parser| {
            parser.parse_dtd_decls(fragment, depth)
        })
    }

    /// Run `parse` over `fragment` with a cursor that starts at its first byte, then restore the
    /// cursor of the surrounding parse.
    fn with_fragment_cursor<T>(
        &mut self,
        outer: &str,
        fragment: &str,
        parse: impl FnOnce(&mut Self) -> ParseResult<T>,
    ) -> ParseResult<T> {
        // A fragment continues the line and column of the point it was included at, so that
        // becomes the base for the isolated cursor. It has to be resolved here, against the
        // *outer* input, because that is the last place the outer input is in hand.
        let (line, column) = self.resolve_inclusion_point(outer);
        let saved = (
            self.pos,
            self.base_offset,
            self.base_at,
            self.line_base,
            self.column_base,
            self.prev_base,
            self.inclusion_memo.take(),
        );
        self.pos = 0;
        self.base_offset = 0;
        self.base_at = 0;
        self.line_base = line;
        self.column_base = column;
        self.prev_base =
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "prev_base is used only to detect a preceding carriage return when counting CRLF; zero and one are both non-CR sentinels at the isolated fragment origin. Campaign: 6b9cf7eaede3.")]
        0;
        let result = parse(self).map_err(|failure| self.resolve_failure(fragment, failure));
        (
            self.pos,
            self.base_offset,
            self.base_at,
            self.line_base,
            self.column_base,
            self.prev_base,
            self.inclusion_memo,
        ) = saved;
        result
    }

    /// Process the external DTD subset: check its text declaration and characters, then parse
    /// its markup.
    fn load_external_subset(&mut self, outer: &str, text: &str) -> ParseResult<()> {
        self.charge_dtd_work(text.len())?;
        self.check_entity_version(text)?;
        let body = strip_text_declaration(text)
            .map_err(|msg| self.err_ctx(Error::malformed_doctype, msg))?;
        // Literal characters in the external subset must be legal for the referencing
        // document's XML version, excluding the XML 1.1 RestrictedChars (character
        // references, which are ASCII here, are expanded later).
        if self.has_illegal_literal_char(body) {
            return Err(self
                .err_ctx(
                    Error::well_formedness,
                    "illegal character in external subset",
                )
                .into());
        }
        let body = self.normalize_external_body(body);
        self.parse_external_markup(outer, &body)
    }

    /// Normalize end-of-line sequences in external DTD/PE text per XML §2.11.
    pub(super) fn normalize_external_body<'t>(&self, body: &'t str) -> Cow<'t, str> {
        if needs_line_normalization(body, self.doc_is_11) {
            Cow::Owned(normalize_line_endings(body, self.doc_is_11))
        } else {
            Cow::Borrowed(body)
        }
    }

    /// Parse external DTD text (the external subset, or the text of an external parameter
    /// entity): a single left-to-right pass registers parameter entities as they are declared
    /// and expands `%name;` references inline (so later declarations see earlier ones), then
    /// conditional sections are resolved and the remaining markup declarations are parsed.
    fn parse_external_markup(&mut self, outer: &str, body: &str) -> ParseResult<()> {
        let mut expanded = String::with_capacity(body.len());
        let previous = mem::replace(&mut self.in_external_subset, true);
        let previous_pi_origins = mem::take(&mut self.dtd_pi_origins);
        let mut scan = ExternalSubsetScan::default();
        let result = self
            .expand_external_subset(outer, body, 0, &mut scan, &mut expanded)
            .and_then(|()| {
                let validating = self.options.dtd() == DtdPolicy::Validate;
                if validating {
                    check_conditional_pe_nesting(&expanded)
                        .map_err(|msg| self.err_ctx(Error::well_formedness, msg))?;
                }
                let processed = process_conditional_sections(&expanded)
                    .map_err(|msg| self.err_ctx(Error::malformed_doctype, msg))?;
                check_pe_nesting(&processed, validating)
                    .map_err(|msg| self.err_ctx(Error::well_formedness, msg))?;
                let processed = Self::strip_pe_markers(&processed);
                self.parse_dtd_fragment(outer, &processed, 0)
            });
        self.in_external_subset = previous;
        self.dtd_pi_origins = previous_pi_origins;
        result
    }

    /// Enforce the version-compatibility constraint (XML 1.1 §4.3.4, §2.8): a parsed entity
    /// must not declare a *later* XML version than the document that references it, i.e. an
    /// XML 1.0 document may not include an XML 1.1 entity. (An XML 1.1 document may include a
    /// 1.0 entity, so the check is one-directional, per the 2nd-edition erratum.)
    pub(super) fn check_entity_version(&self, text: &str) -> ParseResult<()> {
        if text_declaration_is_11(text) == Some(true) && !self.doc_is_11 {
            return Err(self
                .err_ctx(
                    Error::well_formedness,
                    "external entity has a later XML version than the document",
                )
                .into());
        }
        Ok(())
    }

    /// One pass over external DTD text that appends it to `out`, with each parameter-entity
    /// declaration registered and removed, and each `%name;` reference in markup replaced by
    /// its replacement text between boundary markers.
    ///
    /// `scan` carries the IGNORE-section and literal state of the markup into nested
    /// replacement text; see [`ExternalSubsetScan`].
    #[rustfmt::skip]
    pub(super) fn expand_external_subset(
        &mut self,
        outer: &str,
        text: &str,
        depth: usize,
        scan: &mut ExternalSubsetScan,
        out: &mut String,
    ) -> ParseResult<()> {
        if depth > self.options.max_entity_depth() {
            return Err(self.err(Error::entity_limit_exceeded).into());
        }
        self.charge_dtd_work(text.len())?;
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "External-subset preallocation changes capacity only; output is appended identically.")]
        out.reserve(text.len());
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if let Some(next) = scan.copy_unprocessed(text, i, out) {
                // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "This mutation exceeded the run's memory budget.")]
                i = next;
                continue;
            }
            // Comments and processing instructions are copied verbatim; parameter-entity
            // references are not recognized inside them.
            let remaining = &text[i..];
            if remaining.starts_with("<!--") {
                let comment = remaining;
                let end = comment.find("-->").map_or(bytes.len(), |e| i + e + 3);
                out.push_str(&text[i..end]);
                // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "This mutation exceeded the run's memory budget.")]
                i = end;
                continue;
            }
            if remaining.starts_with("<?") {
                let pi = remaining;
                let end = pi
                    .find("?>")
                    .map_or(bytes.len(), |e| add(add(i, e), 2));
                out.push_str(&text[i..end]);
                // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "This mutation exceeded the run's memory budget.")]
                i = end;
                // The declarations are parsed after the expansion, when this location is lost.
                if
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "With DTD PI retention disabled the later PI parser emits nothing and never reads this origin queue; populating it changes only unused scratch storage.")]
                self.options.dtd_processing_instructions() {
                    self.dtd_pi_origins.push_back(self.dtd_origin.clone());
                }
                continue;
            }
            if text[i..].starts_with("<!ENTITY") {
                let mut j = i + 8;
                advance_past_ascii_whitespace(bytes, &mut j);
                // A parameter-entity declaration is parsed where it appears, by the parser of
                // the internal subset, so it binds before the markup that follows it.
                if j < bytes.len()
                    && bytes[j] == b'%'
                    && let Some(next) = bytes.get(j + 1)
                    && next.is_ascii_whitespace()
                {
                    // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
                    i = self.parse_external_pe_decl(outer, text, i)?;
                    continue;
                }
                // A general entity declaration is copied verbatim (quote-aware): parameter
                // references inside its literal value are included-in-literal and expanded
                // when the entity is registered, not here, so the literal's delimiters stay
                // intact.
                let mut scan = i +
                    // #[gamma::skip(literal.int_decrement, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "Every added byte lies in the verified <!ENTITY opener, which contains no quote or greater-than; scanning it reaches the same quote-aware declaration end.")]
                    8;
                let mut quote: Option<u8> = None;
                let end = loop {
                    // #[gamma::skip(loop.break_value_default, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
                    match bytes.get(scan) {
                        None => break bytes.len(),
                        Some(&ch) => {
                            match quote {
                                Some(q) if ch == q => quote =
                                    // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "Both Option::default and the inferred Default::default produce None for the quote.")]
                                    Option::default(),
                                None if ch == b'"' || ch == b'\'' => quote = Some(ch),
                                None if ch == b'>' => {
                                    // #[gamma::skip(loop.break_value_default, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
                                    break scan;
                                }
                                _ => {}
                            }
                            // #[gamma::skip(literal.int_decrement, stmt.delete_call, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
                            advance(&mut scan, 1);
                        }
                    }
                };
                // A declaration inside a literal is parsed where the literal's entity is
                // referenced, so only markup is resolved against this resource.
                if self.resource_base_uri.is_some() {
                    out.push_str(&self.rebase_external_entity_decl(&text[i..end]));
                } else {
                    out.push_str(&text[i..end]);
                }
                // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "This mutation exceeded the run's memory budget.")]
                i = end;
                continue;
            }
            // A parameter-entity reference `%name;`.
            if bytes[i] == b'%'
                && let Some(len) = self.expand_external_pe_reference(outer, &text[i..], depth, scan, out)?
            {
                i += len;
                continue;
            }
            let len = first_char_len(&text[i..]);
            out.push_str(&text[i..i + len]);
            // #[gamma::skip(stmt.delete_call, tag = "outofmem", reason = "Without advancing, external PE expansion appends the same character to out without bound.")]
            advance(&mut i, len);
        }
        Ok(())
    }

    /// Append the expansion of the parameter-entity reference `%name;` that begins `text` and
    /// return the reference's length in bytes, or `None` when `text` does not begin with a
    /// reference to a declared parameter entity whose text is available.
    ///
    /// An external parameter entity is fetched here, when a reference includes it, and its
    /// text is expanded against its own location.
    ///
    /// The name scan stops at the first character that cannot continue a name, so a run of `%`
    /// without `;` costs the caller one step per `%`.
    fn expand_external_pe_reference(
        &mut self,
        outer: &str,
        text: &str,
        depth: usize,
        scan: &mut ExternalSubsetScan,
        out: &mut String,
    ) -> ParseResult<Option<usize>> {
        let rest = &text[1..];
        let end = rest
            .find(|c: char| !chars::is_name_char(c))
            .unwrap_or(rest.len());
        let name = &rest[..end];
        // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "Empty names still fail is_valid_name; other invalid NameChar-only names cannot occur in the validated parameter-entity declaration tables and therefore still return None on lookup.")]
        if rest.as_bytes().get(name.len()) != Some(&b';')
            || name.is_empty()
            || !chars::is_valid_name(name)
        {
            return Ok(None);
        }
        let len = name.len() + 2;
        if let Some(value) = self.param_entity_value(name) {
            self.charge_entity_expansion(value.len())?;
            self.charge_dtd_work(PE_REFERENCE_MIN_WORK)?;
            self.include_external_pe_text(outer, &value, depth + 1, scan, out)?;
            return Ok(Some(len));
        }
        let Some((public, system)) = self.external_param_entity_id(name) else {
            return Ok(None);
        };
        self.saw_external_pe = true;
        let Some(resource) = self.resolve_external(public.as_deref(), &system)? else {
            return Ok(None);
        };
        self.check_entity_version(&resource)?;
        let body = strip_text_declaration(&resource)
            .map_err(|msg| self.err_ctx(Error::malformed_doctype, msg))?;
        if self.has_illegal_literal_char(body) {
            return Err(self
                .err_ctx(
                    Error::well_formedness,
                    "illegal character in external parameter entity",
                )
                .into());
        }
        let body = self.normalize_external_body(body);
        self.charge_entity_expansion(body.len())?;
        self.charge_dtd_work(PE_REFERENCE_MIN_WORK)?;
        self.with_resource_base(&system, |parser| {
            parser.include_external_pe_text(outer, &body, depth + 1, scan, out)
        })?;
        Ok(Some(len))
    }

    /// Append the expanded replacement text of a parameter entity referenced in markup between
    /// the boundary markers U+0001 and U+0002, with the leading and trailing space of §4.4.8.
    /// The nesting checks read the markers (WFC: PE Between Declarations, VC: Proper
    /// Declaration/PE Nesting), and they are stripped before the declarations are parsed.
    fn include_external_pe_text(
        &mut self,
        outer: &str,
        body: &str,
        depth: usize,
        scan: &mut ExternalSubsetScan,
        out: &mut String,
    ) -> ParseResult<()> {
        out.push_str("\u{1} ");
        self.expand_external_subset(outer, body, depth, scan, out)?;
        out.push_str(" \u{2}");
        Ok(())
    }

    /// Parse the parameter-entity declaration that begins at `at` in external DTD text with the
    /// declaration parser of the internal subset, and return the offset just past it.
    pub(super) fn parse_external_pe_decl(
        &mut self,
        outer: &str,
        text: &str,
        at: usize,
    ) -> ParseResult<usize> {
        let previous = mem::replace(&mut self.in_external_subset, true);
        let result = self.with_fragment_cursor(outer, text, |parser| {
            parser.pos = at;
            parser.parse_entity_decl(text, true)?;
            Ok(parser.pos)
        });
        self.in_external_subset = previous;
        result
    }

    #[cfg(test)]
    pub(super) fn flatten_external_text(&mut self, text: &str) -> ParseResult<String> {
        let mut out = String::new();
        self.expand_external_subset("", text, 0, &mut ExternalSubsetScan::default(), &mut out)?;
        Ok(out)
    }

    /// The external identifier `(public, system)` of parameter entity `name`, if its first
    /// declaration is external.
    pub(super) fn external_param_entity_id(
        &mut self,
        name: &str,
    ) -> Option<(Option<Box<str>>, Box<str>)> {
        let Self {
            external_param_entities,
            tables,
            ..
        } = self;
        tables
            .external_param_entities
            .find(external_param_entities, name, |(n, _, _)| n.as_ref())
            .map(|i| {
                let (_, public, system) = &external_param_entities[i];
                (public.clone(), system.clone())
            })
    }

    /// Whether `name` has no earlier general-entity declaration, whether internal, external
    /// parsed, or unparsed. The first declaration binds (§4.2).
    fn is_first_general_entity_declaration(&mut self, name: &str) -> bool {
        !self.is_internal_entity(name)
            && !self.is_external_entity(name)
            && !self.is_unparsed_entity(name)
    }

    /// Record the general entity `name` unless an earlier declaration binds (§4.2), and remember
    /// a declaration from external DTD text for the standalone-document WFC.
    fn store_internal_general_entity(&mut self, name: &str, value: Box<str>) {
        let first_declaration = self.is_first_general_entity_declaration(name);
        if first_declaration {
            self.entities.push((Box::from(name), value));
        }
        if first_declaration && self.in_external_subset {
            self.external_general_entities.push(Box::from(name));
        }
    }

    /// Whether `name` has no earlier parameter-entity declaration, internal or external. The
    /// first declaration binds (§4.2).
    fn is_first_param_entity_declaration(&mut self, name: &str) -> bool {
        let Self {
            param_entities,
            external_param_entities,
            tables,
            ..
        } = self;
        !tables
            .param_entities
            .contains(param_entities, name, |(n, _)| n.as_ref())
            && !tables.external_param_entities.contains(
                external_param_entities,
                name,
                |(n, _, _)| n.as_ref(),
            )
    }

    // Expansion flattens parameter resources before declaration parsing. Resolve system
    // literals while their source is still known, leaving the validating grammar unchanged.
    fn rebase_external_entity_decl(&self, declaration: &str) -> String {
        let unchanged = || String::from(declaration);
        let Some(rest) = declaration.strip_prefix("<!ENTITY") else {
            return unchanged();
        };
        let rest = rest.trim_start_matches(
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "trim_start_matches treats this character array as an unordered delimiter set.")]
            [' ', '\t', '\r', '\n'],
        );
        let Some(name_end) = rest.find(
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "find returns the earliest character belonging to this separator set, independent of array order.")]
            [' ', '\t', '\r', '\n'],
        ) else {
            return unchanged();
        };
        let rest = rest[name_end..].trim_start_matches(
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Whitespace trimming is independent of array order.")]
            [' ', '\t', '\r', '\n'],
        );
        let (public, rest) = if let Some(rest) = rest.strip_prefix("SYSTEM") {
            (false, rest)
        } else if let Some(rest) = rest.strip_prefix("PUBLIC") {
            (true, rest)
        } else {
            return unchanged();
        };
        if !rest.starts_with(
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "This array is a character-membership pattern for trimming/searching/contains, not an ordered parser; reversing it changes neither membership nor the selected input position. Campaign: e4b8188f1927.")]
            [' ', '\t', '\r', '\n'],
        ) {
            return unchanged();
        }
        let mut start = declaration.len()
            - rest
                .trim_start_matches(
                    // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "This array is a character-membership pattern for trimming/searching/contains, not an ordered parser; reversing it changes neither membership nor the selected input position. Campaign: 8ad8bca66bc1.")]
                    [' ', '\t', '\r', '\n'],
                )
                .len();
        if public {
            let Some((_, end)) = read_quoted_literal(declaration, start) else {
                return unchanged();
            };
            let rest = &declaration[end..];
            if !rest.starts_with(
                // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "This array is a character-membership pattern for trimming/searching/contains, not an ordered parser; reversing it changes neither membership nor the selected input position. Campaign: aa8e2fc1b9cb.")]
                [' ', '\t', '\r', '\n'],
            ) {
                return unchanged();
            }
            start = declaration.len()
                - rest
                    .trim_start_matches(
                        // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "This array is a character-membership pattern for trimming/searching/contains, not an ordered parser; reversing it changes neither membership nor the selected input position. Campaign: 610c48cde648.")]
                        [' ', '\t', '\r', '\n'],
                    )
                    .len();
        }
        let Some((system, end)) = read_quoted_literal(declaration, start) else {
            return unchanged();
        };
        let location = self
            .resource_location(system)
            .replace('"', "%22")
            .replace('\'', "%27");
        let mut result = String::from(&declaration[..=start]);
        result.push_str(&location);
        result.push_str(&declaration[end - 1..]);
        result
    }

    /// The replacement text of the first declaration of parameter entity `name`, if any.
    pub(super) fn param_entity_value(&mut self, name: &str) -> Option<Box<str>> {
        let Self {
            param_entities,
            tables,
            ..
        } = self;
        tables
            .param_entities
            .find(param_entities, name, |(n, _)| n.as_ref())
            .map(|i| param_entities[i].1.clone())
    }

    fn strip_pe_markers(text: &str) -> Cow<'_, str> {
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:30f8fe5fac37 The marker quick probe only skips a replacement that would remove no marker; broader probes copy the same bytes. Character-pattern array order changes no membership, splitting, or replacement.")]
        text.bytes().any(|byte|
        // #[gamma::skip(relational.eq_to_ne, tag = "equivalent", reason = "Dec10:2f01cb0d95e8 The marker quick probe only skips a replacement that would remove no marker; broader probes copy the same bytes. Character-pattern array order changes no membership, splitting, or replacement.")]
        byte == 1 ||
        // #[gamma::skip(relational.eq_to_ne, tag = "equivalent", reason = "Dec10:536550953088 The marker quick probe only skips a replacement that would remove no marker; broader probes copy the same bytes. Character-pattern array order changes no membership, splitting, or replacement.")]
        byte == 2)
        {
            Cow::Owned(text.replace(
                // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Dec10:f4a058aac14d The marker quick probe only skips a replacement that would remove no marker; broader probes copy the same bytes. Character-pattern array order changes no membership, splitting, or replacement.")]
                ['\u{1}', '\u{2}'],
                "",
            ))
        } else {
            Cow::Borrowed(text)
        }
    }

    /// Whether `text` holds a character that is not a legal literal in the document's XML
    /// version. Runs of characters that are legal in both versions pass without decoding.
    pub(super) fn has_illegal_literal_char(&self, text: &str) -> bool {
        let plain = version_agnostic_plain_literal_run(text.as_bytes());
        text[plain..]
            .chars()
            .any(|c| !chars::is_legal_literal_char(c, self.doc_is_11))
    }

    /// Parse markup declarations from a (complete) parameter-entity fragment.
    pub(super) fn parse_dtd_decls(&mut self, input: &str, depth: usize) -> ParseResult<()> {
        loop {
            self.skip_ws(input);
            match self.cur(input) {
                None => return Ok(()),
                Some(b'%') => {
                    self.bump(1);
                    let name = self.read_name(input, true)?;
                    if self.cur(input) != Some(b';') {
                        return Err(self
                            .err_ctx(Error::malformed_doctype, "PE reference missing ';'")
                            .into());
                    }
                    self.bump(1);
                    if let Some(value) = self.param_entity_value(name) {
                        // The expansion did not record the PIs of this text, so they take the
                        // current origin.
                        let origins = mem::take(&mut self.dtd_pi_origins);
                        let result = self.parse_dtd_fragment(input, &value, depth + 1);
                        self.dtd_pi_origins = origins;
                        result?;
                    }
                }
                Some(b'<') => {
                    if self.starts_with(input, "<!ENTITY") {
                        self.parse_entity_decl(input, true)?;
                    } else if self.starts_with(input, "<!ATTLIST") {
                        self.parse_attlist_decl(input, true)?;
                    } else if self.starts_with(input, "<!ELEMENT") {
                        self.parse_element_decl(input, true)?;
                    } else if self.starts_with(input, "<!NOTATION") {
                        self.parse_notation_decl(input, true)?;
                    } else if self.starts_with(input, "<!--") {
                        let _ = self.parse_comment(input, true)?;
                    } else if self.starts_with(input, "<?") {
                        self.parse_dtd_pi(input, true)?;
                    } else {
                        return Err(self
                            .err_ctx(
                                Error::malformed_doctype,
                                "unknown declaration in parameter entity",
                            )
                            .into());
                    }
                }
                Some(_) => {
                    return Err(self
                        .err_ctx(
                            Error::malformed_doctype,
                            "unexpected character in parameter entity",
                        )
                        .into());
                }
            }
        }
    }

    pub(super) fn parse_entity_decl(&mut self, input: &str, complete: bool) -> ParseResult<()> {
        self.bump(8); // '<!ENTITY'
        self.require_ws(input, complete)?;
        let is_pe = self.cur(input) == Some(b'%');
        if is_pe {
            self.bump(1); // '%'
            self.require_ws(input, complete)?;
        }
        let name = self.read_name(input, complete)?;
        // Under Namespaces in XML, entity names are NCNames (no colon).
        if self.options.namespaces() && name.contains(':') {
            return Err(self
                .err_ctx(Error::well_formedness, "colon in entity name")
                .into());
        }
        self.require_ws(input, complete)?;
        match self.cur(input) {
            None => return Err(self.eof_or(Error::malformed_doctype, complete)),
            Some(b'"' | b'\'') => {
                // EntityValue.
                let raw = self.read_quoted(input, complete)?;
                // PE references may occur in an entity value only in the external subset
                // (WFC: PEs in Internal Subset).
                self.validate_entity_value(raw, self.in_external_subset)?;
                // Construct the replacement text (§4.5): expand parameter-entity references
                // (included in literal, external ones read via the resolver) in the external
                // subset, then normalize line endings and expand character references. General
                // entity references are left for expansion when the entity is referenced.
                let value = if
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "The entity-value validator already rejects internal-subset percent references; without a percent the PE expansion only copies the same raw value before the unchanged replacement builder.")]
                both(self.in_external_subset, raw.contains('%')) {
                    let expanded = self.expand_entity_value_pes(raw)?;
                    self.build_entity_replacement(&expanded)?
                } else {
                    self.build_entity_replacement(raw)?
                };
                if is_pe {
                    let value =
                        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "build_entity_replacement has validated every numeric reference in this same value; inclusion only replaces these already-valid references and has no quota or other fallible path.")]
                        self.include_param_entity_char_refs(&value)?;
                    if self.is_first_param_entity_declaration(name) {
                        self.param_entities
                            .push((Box::from(name), value.into_boxed_str()));
                    }
                } else {
                    self.store_internal_general_entity(name, value);
                }
            }
            Some(_) => {
                // ExternalID (`SYSTEM`/`PUBLIC`), with an optional `NDATA` notation for a
                // general (non-parameter) unparsed entity.
                let (public, system) = self.parse_external_id(input, complete, false)?;
                // Without the public-only form, an external ID always has a system literal.
                let system = system.unwrap_or_default();
                // General entity declarations in external DTD text were rebased when the text
                // was flattened. Parameter-entity declarations are parsed where they appear.
                let system = if self.in_external_subset && !is_pe {
                    system
                } else {
                    self.resource_location(&system).into_boxed_str()
                };
                let mut unparsed = false;
                if !is_pe {
                    // Look ahead for `S 'NDATA' S Name`.
                    let before_ws = self.pos;
                    self.skip_ws(input);
                    let had_ws = self.pos > before_ws;
                    if self.starts_with_or_need_more(input, "NDATA", complete)? {
                        if !had_ws {
                            return Err(self
                                .err_ctx(
                                    Error::malformed_doctype,
                                    "whitespace required before NDATA",
                                )
                                .into());
                        }
                        self.bump(5);
                        self.require_ws(input, complete)?;
                        let notation = self.read_name(input, complete)?;
                        self.ndata_notations.push(Box::from(notation));
                        unparsed = true;
                    }
                    if self.is_first_general_entity_declaration(name) {
                        if unparsed {
                            self.unparsed_entities.push((Box::from(name), system));
                        } else {
                            self.external_entities
                                .push((Box::from(name), public, system));
                        }
                    }
                } else if self.is_first_param_entity_declaration(name) {
                    self.external_param_entities
                        .push((Box::from(name), public, system));
                }
            }
        }
        self.skip_ws(input);
        match self.cur(input) {
            Some(b'>') => self.bump(1),
            None => return Err(self.eof_or(Error::malformed_doctype, complete)),
            Some(_) => {
                return Err(self
                    .err_ctx(Error::malformed_doctype, "malformed entity declaration")
                    .into());
            }
        }
        Ok(())
    }

    /// Parse a notation declaration:
    /// `'<!NOTATION' S Name S (ExternalID | PublicID) S? '>'`.
    pub(super) fn parse_notation_decl(&mut self, input: &str, complete: bool) -> ParseResult<()> {
        self.bump(10); // '<!NOTATION'
        self.require_ws(input, complete)?;
        let name = self.read_name(input, complete)?;
        // Under Namespaces in XML, notation names are NCNames (no colon).
        if self.options.namespaces() && name.contains(':') {
            return Err(self
                .err_ctx(Error::well_formedness, "colon in notation name")
                .into());
        }
        let notation: Box<str> = Box::from(name);
        self.require_ws(input, complete)?;
        // A NotationDecl may use a bare `PublicID` (PUBLIC + pubid, no system literal).
        let _ = self.parse_external_id(input, complete, true)?;
        self.skip_ws(input);
        match self.cur(input) {
            Some(b'>') => self.bump(1),
            None => return Err(self.eof_or(Error::malformed_doctype, complete)),
            Some(_) => {
                return Err(self
                    .err_ctx(Error::malformed_doctype, "malformed notation declaration")
                    .into());
            }
        }
        let already_declared = {
            let Self {
                notations, tables, ..
            } = self;
            tables
                .notations
                .contains(notations, &notation, |n| n.as_ref())
        };
        if !already_declared {
            self.notations.push(notation);
        }
        Ok(())
    }

    /// Parse an `ExternalID` / `PublicID`:
    /// `'SYSTEM' S SystemLiteral | 'PUBLIC' S PubidLiteral S SystemLiteral`.
    /// When `allow_public_only` (notation declarations) the trailing `SystemLiteral` may
    /// be omitted after `PUBLIC`.
    pub(super) fn parse_external_id(
        &mut self,
        input: &str,
        complete: bool,
        allow_public_only: bool,
    ) -> ParseResult<ExternalId> {
        if self.starts_with(input, "SYSTEM") {
            self.bump(6);
            self.require_ws(input, complete)?;
            let system = self.read_quoted(input, complete)?;
            Ok((None, Some(Box::from(system))))
        } else if self.starts_with(input, "PUBLIC") {
            self.bump(6);
            self.require_ws(input, complete)?;
            let pubid = self.read_quoted(input, complete)?; // PubidLiteral
            if !pubid.bytes().all(is_pubid_char) {
                return Err(self
                    .err_ctx(
                        Error::malformed_doctype,
                        "illegal character in public identifier",
                    )
                    .into());
            }
            let public: Box<str> = Box::from(pubid);
            if allow_public_only {
                // Optional SystemLiteral after the public id. Nothing but the cursor changes
                // while probing, so a positional mark suffices (see `parse_entity_decl`).
                let probe = self.mark();
                self.skip_ws(input);
                if matches!(self.cur(input), Some(b'"' | b'\'')) {
                    let system = self.read_quoted(input, complete)?;
                    Ok((Some(public), Some(Box::from(system))))
                } else {
                    self.reset_to(probe);
                    Ok((Some(public), None))
                }
            } else {
                self.require_ws(input, complete)?;
                let system = self.read_quoted(input, complete)?;
                Ok((Some(public), Some(Box::from(system))))
            }
        } else {
            // The keyword may be split across a chunk boundary in streaming mode.
            let rest = self.rest(input);
            if !complete && ("SYSTEM".starts_with(rest) || "PUBLIC".starts_with(rest)) {
                return Err(ParseFailure::NeedMore);
            }
            Err(self
                .err_ctx(Error::malformed_doctype, "expected SYSTEM or PUBLIC")
                .into())
        }
    }

    /// Validate an `EntityValue`: `'"' ([^%&"] | PEReference | Reference)* '"'`. A bare
    /// `&` or `%` that does not open a well-formed reference is not well-formed. When
    /// `allow_pe` is false (internal subset) a `%` parameter-entity reference is itself
    /// disallowed (WFC: PEs in Internal Subset).
    pub(super) fn validate_entity_value(&self, raw: &str, allow_pe: bool) -> ParseResult<()> {
        let bytes = raw.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'&' => {
                    let rest = &raw[i + 1..];
                    let semi = rest.find(';').ok_or_else(|| {
                        self.err_ctx(
                            Error::malformed_doctype,
                            "unterminated reference in entity value",
                        )
                    })?;
                    let refname = &rest[..semi];
                    let valid = if let Some(num) = refname.strip_prefix('#') {
                        if let Some(hex) = num.strip_prefix('x') {
                            !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit())
                        } else {
                            !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit())
                        }
                    } else {
                        chars::is_valid_name(refname)
                    };
                    if !valid {
                        return Err(self
                            .err_ctx(
                                Error::malformed_doctype,
                                "invalid reference in entity value",
                            )
                            .into());
                    }
                    // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "Entity-value validation must advance beyond the reference it just checked.")]
                    advance(
                        &mut i,
                        add(
                            add(
                                // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "A zero reference-opening width leaves the validated trailing semicolon for the ordinary-byte branch, which consumes it without changing validation.")]
                                1, semi,
                            ),
                            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "A zero closing width leaves only the already-validated reference's semicolon, which the ordinary-byte branch consumes identically.")]
                            1,
                        ),
                    );
                }
                b'%' => {
                    if !allow_pe {
                        return Err(self
                            .err_ctx(
                                Error::malformed_doctype,
                                "PE reference in internal-subset entity value",
                            )
                            .into());
                    }
                    let rest = &raw[i + 1..];
                    let semi = rest.find(';').ok_or_else(|| {
                        self.err_ctx(
                            Error::malformed_doctype,
                            "unterminated PE reference in entity value",
                        )
                    })?;
                    if !chars::is_valid_name(&rest[..semi]) {
                        return Err(self
                            .err_ctx(
                                Error::malformed_doctype,
                                "invalid PE reference in entity value",
                            )
                            .into());
                    }
                    // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "PE-value validation must advance beyond the reference it just checked.")]
                    advance(
                        &mut i,
                        add(
                            add(
                                // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "A zero PE-opening width leaves the validated trailing semicolon to the ordinary-byte branch; the reference body has already been checked.")]
                                1, semi,
                            ),
                            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Leaving the validated PE semicolon for the ordinary-byte stride changes neither errors nor accepted entity-value characters.")]
                            1,
                        ),
                    );
                }
                _ => advance(
                    &mut i,
                    // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero ordinary-character stride never finishes entity-value validation.")]
                    1,
                ),
            }
        }
        Ok(())
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one flat state machine over the AttDef* production"
    )]
    pub(super) fn parse_attlist_decl(&mut self, input: &str, complete: bool) -> ParseResult<()> {
        self.bump(9);
        self.require_ws(input, complete)?;
        let elem_name = self.read_name(input, complete)?;
        let (elem_prefix, elem_local) = self
            .split_name(elem_name)
            .ok_or_else(|| self.err_ctx(Error::invalid_name, elem_name))?;
        let elem_qname_atom = self.interner.try_intern(elem_name)?;
        let elem_atom = if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "For an unprefixed element elem_local equals the full name already interned above, so this additional try_intern returns the same existing atom without capacity growth or failure.")]
        elem_prefix.is_some() {
            self.interner.try_intern(elem_local)?
        } else {
            elem_qname_atom
        };
        loop {
            // AttlistDecl ::= '<!ATTLIST' S Name AttDef* S? '>'; each AttDef begins with S.
            let before_ws = self.pos;
            self.skip_ws(input);
            let had_ws = self.pos > before_ws;
            match self.cur(input) {
                Some(b'>') => {
                    self.bump(1);
                    return Ok(());
                }
                None => return Err(self.eof_or(Error::unexpected_eof, complete)),
                Some(_) => {
                    if !had_ws {
                        return Err(self
                            .err_ctx(
                                Error::malformed_doctype,
                                "whitespace required before attribute definition",
                            )
                            .into());
                    }
                }
            }
            let attr_name = self.read_name(input, complete)?;
            let (_, attr_local) = self
                .split_name(attr_name)
                .ok_or_else(|| self.err_ctx(Error::invalid_name, attr_name))?;
            self.require_ws(input, complete)?;
            let attr_type = self.read_att_type(input, complete)?;
            self.require_ws(input, complete)?;
            let mut fixed = false;
            let mut required = false;
            let mut default = None;
            let mut value_offset = None;
            if self.starts_with(input, "#FIXED") {
                fixed = true;
                self.bump(6);
                self.require_ws(input, complete)?;
                (default, value_offset) = self.read_default_value(input, complete, attr_type)?;
            } else if self.starts_with(input, "#REQUIRED") {
                self.bump(9);
                required = true;
            } else if self.starts_with(input, "#IMPLIED") {
                self.bump(8);
            } else if matches!(self.cur(input), Some(b'"' | b'\'')) {
                (default, value_offset) = self.read_default_value(input, complete, attr_type)?;
            } else {
                let could_be_default_keyword = if complete {
                    false
                } else {
                    let rest = self.rest(input);
                    "#FIXED".starts_with(rest)
                        || "#REQUIRED".starts_with(rest)
                        || "#IMPLIED".starts_with(rest)
                };
                return if could_be_default_keyword {
                    Err(ParseFailure::NeedMore)
                } else {
                    Err(self.err(Error::malformed_doctype).into())
                };
            }
            let attr_atom = self.interner.try_intern(attr_local)?;
            let attr_qname_atom = self.interner.try_intern(attr_name)?;
            // XML §3.3: when the same attribute of the same element type is declared more than
            // once, the first declaration binds and the rest are ignored, so a duplicate
            // declaration must be discarded rather than stored (which would let `att_decls` grow
            // without bound and slow down every later per-element scan).
            let already_declared = {
                let Self {
                    att_decls, tables, ..
                } = self;
                tables
                    .att_decls
                    .find(att_decls, elem_name, attr_name)
                    .is_some()
            };
            if already_declared {
                continue;
            }
            self.att_decls.push(AttDecl {
                element_full: Box::from(elem_name),
                element_qname: elem_qname_atom,
                element: elem_atom,
                attribute_full: Box::from(attr_name),
                attribute_qname: attr_qname_atom,
                attribute: attr_atom,
                value: default,
                value_offset,
                fixed,
                is_id: attr_type == "ID" || attr_name == "xml:id",
                tokenized: attr_type != "CDATA",
                att_type: AttDecl::type_name(attr_type),
                required,
                external: self.in_external_subset,
            });
        }
    }

    /// Read a quoted default value. The offset of the literal in `input` is kept only when the
    /// literal is already the normalized value, so a start tag can borrow it.
    fn read_default_value(
        &mut self,
        input: &str,
        complete: bool,
        attr_type: &str,
    ) -> ParseResult<(Option<Box<str>>, Option<usize>)> {
        let raw_default = self.read_quoted(input, complete)?;
        let mut value = self.decode_value_owned(raw_default)?;
        if attr_type != "CDATA" {
            value = collapse_spaces(&value);
        }
        let offset = (value == raw_default).then(|| self.pos - 1 - raw_default.len());
        Ok((Some(Box::<str>::from(value)), offset))
    }

    /// Attribute Default Legal VC (XML 1.0 §3.3.2): a declared default attribute value must be
    /// legal for the attribute's type (a valid name token, a declared unparsed entity, an allowed
    /// enumeration/notation token, etc.) (W3C attr11-16).
    pub(super) fn validate_attribute_defaults_legal(&self) -> ParseResult<()> {
        for d in &self.att_decls {
            let Some(default) = d.value.as_ref() else {
                continue;
            };
            let ty = d.att_type.as_ref();
            let ws =
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Dec10:bff5edbdb811 The marker quick probe only skips a replacement that would remove no marker; broader probes copy the same bytes. Character-pattern array order changes no membership, splitting, or replacement.")]
            [' ', '\t', '\n', '\r'];
            let tokens = || default.split(ws).filter(|t| !t.is_empty());
            let ok = match ty {
                "NMTOKEN" => {
                    let v = default.trim_matches(ws);
                    !v.is_empty() && v.chars().all(chars::is_name_char)
                }
                "NMTOKENS" => {
                    tokens().next().is_some()
                        && tokens().all(|t| t.chars().all(chars::is_name_char))
                }
                "IDREF" | "ENTITY" => chars::is_valid_name(default.trim_matches(ws)),
                "IDREFS" | "ENTITIES" => {
                    tokens().next().is_some() && tokens().all(chars::is_valid_name)
                }
                _ if ty.starts_with('(') || ty.starts_with("NOTATION") => {
                    let group = ty.trim_start_matches("NOTATION");
                    let v = default.trim_matches(ws);
                    group
                        .trim()
                        .trim_start_matches('(')
                        .trim_end_matches(')')
                        .split('|')
                        .map(str::trim)
                        .any(|t| t == v)
                }
                _ => true,
            };
            if !ok {
                return Err(self
                    .err_ctx(
                        Error::well_formedness,
                        "default attribute value is not legal for its declared type",
                    )
                    .into());
            }
        }
        Ok(())
    }

    /// Notation Declared VC (XML 1.0 §4.7): the notation named in an `NDATA` unparsed-entity
    /// declaration must be a declared notation (W3C inv-dtd02).
    fn validate_ndata_notations(&mut self) -> ParseResult<()> {
        for i in 0..self.ndata_notations.len() {
            let declared = {
                let Self {
                    ndata_notations,
                    notations,
                    tables,
                    ..
                } = self;
                tables
                    .notations
                    .contains(notations, &ndata_notations[i], |n| n.as_ref())
            };
            if !declared {
                return Err(self
                    .err_ctx(
                        Error::well_formedness,
                        "an NDATA entity references an undeclared notation",
                    )
                    .into());
            }
        }
        Ok(())
    }

    /// ID attribute validity constraints (XML 1.0 §3.3.1): an element type may carry at most one
    /// attribute of type ID, and an ID attribute's default must be `#IMPLIED` or `#REQUIRED` (never
    /// `#FIXED` or a plain default value) (W3C id03, id05).
    pub(super) fn validate_id_attributes(&mut self) -> ParseResult<()> {
        for d in &self.att_decls {
            if d.att_type.as_ref() == "ID" && d.value.is_some() {
                return Err(self
                    .err_ctx(
                        Error::well_formedness,
                        "an ID attribute must be declared #IMPLIED or #REQUIRED",
                    )
                    .into());
            }
        }
        // Two ID declarations for the same element type conflict unless they redeclare the same
        // attribute. The per-element index keeps duplicate checks linear.
        let mut conflict = false;
        {
            let Self {
                att_decls, tables, ..
            } = self;
            let mut i = att_decls
                .iter()
                .enumerate()
                .next()
                .map(|(index, _)| index)
                .unwrap_or_default();
            while i < att_decls.len() && !conflict {
                let element = att_decls[i].element_full.as_ref();
                if att_decls[i].att_type.as_ref() == "ID" {
                    let name = att_decls[i].attribute_full.as_ref();
                    conflict = match tables.att_decls.get(att_decls, element) {
                        Some(entry) => entry
                            .ids
                            .iter()
                            .any(|&j| att_decls[j].attribute_full.as_ref() != name),
                        None => att_decls[
                            // #[gamma::skip(range.exclusive_to_inclusive, tag = "equivalent", reason = "Including the current declaration adds only an entry whose attribute name equals name and therefore fails the unchanged inequality.")]
                            ..i]
                            .iter()
                            .any(|e| {
                                let same_element_id = e.att_type.as_ref() == "ID"
                                    && e.element_full.as_ref() == element;
                                // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Declarations are deduplicated by element and attribute name; a previous declaration for this element cannot have the current attribute name.")]
                                same_element_id && e.attribute_full.as_ref() != name
                            }),
                    };
                }
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The ID declaration loop must consume each declaration.")]
                i +=
                    // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero declaration stride repeats the same ID attribute.")]
                    1;
            }
        }
        if conflict {
            return Err(self
                .err_ctx(
                    Error::well_formedness,
                    "an element type may have at most one ID attribute",
                )
                .into());
        }
        Ok(())
    }

    /// Notation Attributes VC (XML 1.0 §3.3.1): every notation name in a `NOTATION`-type attribute
    /// declaration must be a declared notation. Checked once the whole DTD is known, since a
    /// notation may be declared after the ATTLIST that references it (W3C attr04, attr05, attr06).
    fn validate_notation_attribute_names(&mut self) -> ParseResult<()> {
        for d in &self.att_decls {
            let Some(group) = d.att_type.as_ref().strip_prefix("NOTATION") else {
                continue;
            };
            let inner = group.trim().trim_start_matches('(').trim_end_matches(')');
            for name in inner.split('|') {
                let name = name.trim();
                let declared = {
                    let Self {
                        notations, tables, ..
                    } = self;
                    tables.notations.contains(notations, name, |n| n.as_ref())
                };
                if
                // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "The parsed NOTATION Name group always has nonempty, syntactically valid members; removing the nonempty recheck cannot change an admitted declaration. Campaign: 01e88df7d8d9.")]
                !name.is_empty() && !declared {
                    return Err(self
                        .err_ctx(
                            Error::well_formedness,
                            "NOTATION attribute references an undeclared notation",
                        )
                        .into());
                }
            }
        }
        Ok(())
    }

    pub(super) fn read_att_type<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
    ) -> ParseResult<&'b str> {
        let start = self.pos;
        if self.cur(input) == Some(b'(') {
            // Enumerated type: '(' S? Nmtoken (S? '|' S? Nmtoken)* S? ')'.
            self.parse_enumeration(input, complete, false)?;
            return Ok(&input[start..self.pos]);
        }
        let name = self.read_name(input, complete)?;
        match name {
            "CDATA" | "ID" | "IDREF" | "IDREFS" | "ENTITY" | "ENTITIES" | "NMTOKEN"
            | "NMTOKENS" => Ok(name),
            "NOTATION" => {
                // 'NOTATION' S '(' S? Name (S? '|' S? Name)* S? ')'.
                self.require_ws(input, complete)?;
                match self.cur(input) {
                    Some(b'(') => {}
                    None => return Err(self.eof_or(Error::malformed_doctype, complete)),
                    Some(_) => {
                        return Err(self
                            .err_ctx(Error::malformed_doctype, "NOTATION requires a name group")
                            .into());
                    }
                }
                self.parse_enumeration(input, complete, true)?;
                Ok(&input[start..self.pos])
            }
            _ => Err(self
                .err_ctx(Error::malformed_doctype, "invalid attribute type")
                .into()),
        }
    }

    /// Parse an enumerated / NOTATION name group: `'(' S? tok (S? '|' S? tok)* S? ')'`.
    /// For NOTATION (`names_only`) the tokens are `Name`s; for an enumerated type they are
    /// `Nmtoken`s. Rejects comma separators and empty tokens (which are `not-wf`).
    pub(super) fn parse_enumeration(
        &mut self,
        input: &str,
        complete: bool,
        names_only: bool,
    ) -> ParseResult<()> {
        self.bump(1); // consume '('
        let mut seen: Vec<&str> = Vec::new();
        let mut seen_set: Option<SecureSet<&str>> = None;
        loop {
            self.skip_ws(input);
            let start = self.pos;
            if names_only {
                let _ = self.read_name(input, complete)?;
            } else {
                self.read_nmtoken(input, complete)?;
            }
            // No Duplicate Tokens VC (XML 1.0 2nd-edition errata E2): an enumerated or NOTATION
            // attribute declaration may not repeat a token (W3C rmt-e2e-2a/2b, rmt-e2e-15a-c).
            let token = &input[start..self.pos];
            let duplicate = if let Some(set) = seen_set.as_mut() {
                !set.insert(token)
            } else if seen.contains(&token) {
                true
            } else {
                seen.push(token);
                // #[gamma::skip(cond.always_false, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                // #[gamma::skip(cond.always_true, cond.negate, relational.gt_to_ge, relational.gt_to_lt, tag = "equivalent", reason = "Promoting seen tokens from linear scan to a hash set is a lookup-strategy threshold; both paths check membership against the same token set.")]
                if seen.len() > LINEAR_SCAN_LIMIT {
                    let mut set = set_with_capacity(
                        // #[gamma::skip(arith.mul_to_add, arith.mul_to_div, tag = "equivalent", reason = "Initial hash set capacity is a preallocation hint only.")]
                        seen.len()
                            *
                            // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_zero, tag = "equivalent", reason = "Initial hash set capacity multiplier is a preallocation hint only.")]
                            2,
                    );
                    for &item in &seen {
                        let _ = set.insert(item);
                    }
                    // #[gamma::skip(stmt.delete_assign, assign_value.default, tag = "equivalent", reason = "Caching the promoted hash set only speeds up later lookups; without it the linear scan checks the same seen vector.")]
                    seen_set =
                        // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Caching the promoted hash set only speeds up later lookups; without it the linear scan checks the same seen vector.")]
                        Some(set);
                }
                false
            };
            if duplicate && self.options.dtd() == DtdPolicy::Validate {
                return Err(self
                    .err_ctx(
                        Error::well_formedness,
                        "duplicate token in an enumerated/NOTATION attribute declaration",
                    )
                    .into());
            }
            self.skip_ws(input);
            match self.cur(input) {
                Some(b'|') => self.bump(1),
                Some(b')') => {
                    self.bump(1);
                    return Ok(());
                }
                None => return Err(self.eof_or(Error::malformed_doctype, complete)),
                Some(_) => {
                    return Err(self
                        .err_ctx(Error::malformed_doctype, "invalid token separator")
                        .into());
                }
            }
        }
    }

    /// Consume one `Nmtoken` (one or more `NameChar`s).
    pub(super) fn read_nmtoken(&mut self, input: &str, complete: bool) -> ParseResult<()> {
        let rest = self.rest(input);
        let mut end = 0;
        for (i, c) in rest.char_indices() {
            if chars::is_name_char(c) {
                end = i + c.len_utf8();
            } else {
                break;
            }
        }
        if end == 0 {
            return Err(self.eof_or(Error::malformed_doctype, complete));
        }
        if end == rest.len() && !complete {
            return Err(ParseFailure::NeedMore);
        }
        self.bump(end);
        Ok(())
    }

    /// Require at least one whitespace character (`S`).
    pub(super) fn require_ws(&mut self, input: &str, complete: bool) -> ParseResult<()> {
        match self.cur(input) {
            Some(_) if self.ws_len_at(input, self.pos) > 0 => {
                self.skip_ws(input);
                Ok(())
            }
            None => Err(self.eof_or(Error::malformed_doctype, complete)),
            Some(_) => Err(self
                .err_ctx(Error::malformed_doctype, "whitespace required")
                .into()),
        }
    }

    /// Parse an element type declaration: `'<!ELEMENT' S Name S contentspec S? '>'`.
    pub(super) fn parse_element_decl(&mut self, input: &str, complete: bool) -> ParseResult<()> {
        self.bump(9); // '<!ELEMENT'
        self.require_ws(input, complete)?;
        let name = self.read_name(input, complete)?;
        let name_atom = self.interner.try_intern(name)?;
        self.require_ws(input, complete)?;
        let model = self.parse_contentspec(input, complete)?;
        self.skip_ws(input);
        if self.cur(input) != Some(b'>') {
            return Err(self.eof_or(Error::malformed_doctype, complete));
        }
        self.bump(1);
        // First declaration wins for matching; a duplicate is a validity error (Unique Element
        // Type Declaration VC, §3.2) but not a well-formedness error (W3C el04).
        let already_declared = {
            let Self {
                element_models,
                tables,
                ..
            } = self;
            tables
                .element_models
                .find(element_models, name_atom, |(n, _, _)| *n)
                .is_some()
        };
        if already_declared {
            if self.options.dtd() == DtdPolicy::Validate {
                return Err(self
                    .err_ctx(
                        Error::well_formedness,
                        "element type is declared more than once",
                    )
                    .into());
            }
        } else {
            self.element_models
                .push((name_atom, model, self.in_external_subset));
        }
        Ok(())
    }

    /// Parse a `contentspec`: `'EMPTY' | 'ANY' | Mixed | children`, returning its model.
    pub(super) fn parse_contentspec(
        &mut self,
        input: &str,
        complete: bool,
    ) -> ParseResult<ContentModel> {
        if self.starts_with(input, "EMPTY") {
            self.bump(5);
            return Ok(ContentModel::Empty);
        }
        if self.starts_with(input, "ANY") {
            self.bump(3);
            return Ok(ContentModel::Any);
        }
        if self.cur(input) != Some(b'(') {
            return Err(self.eof_or(Error::malformed_doctype, complete));
        }
        // Distinguish Mixed (`(#PCDATA ...`) from children by looking past `(` S? for the
        // first significant byte; only `#PCDATA` begins with `#`.
        let rest = self.rest(input).as_bytes();
        let mut j = 1;
        while j < rest.len() && matches!(rest[j], b' ' | b'\t' | b'\r' | b'\n') {
            // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The content-spec scanner must consume separators after the opening parenthesis.")]
            advance(
                &mut j,
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero separator stride leaves the content-spec scanner stationary.")]
                1,
            );
        }
        if j >= rest.len() {
            // Not enough buffered past `(` to decide yet.
            return Err(self.eof_or(Error::malformed_doctype, complete));
        }
        if rest[j] == b'#' {
            self.parse_mixed(input, complete)
        } else {
            Ok(ContentModel::Children(self.parse_cp(input, complete, 0)?))
        }
    }

    /// Parse a `Mixed` content model, returning `Mixed(names)` (or `Mixed(empty)` for
    /// `(#PCDATA)`).
    pub(super) fn parse_mixed(&mut self, input: &str, complete: bool) -> ParseResult<ContentModel> {
        self.bump(1); // '('
        self.skip_ws(input);
        if !self.starts_with(input, "#PCDATA") {
            // The keyword may simply not be fully buffered yet.
            if !complete {
                return Err(ParseFailure::NeedMore);
            }
            return Err(self
                .err_ctx(Error::malformed_doctype, "invalid mixed content model")
                .into());
        }
        self.bump(7); // '#PCDATA'
        let mut names: Vec<Atom> = Vec::new();
        let mut seen_set: Option<SecureSet<Atom>> = None;
        loop {
            self.skip_ws(input);
            match self.cur(input) {
                Some(b'|') => {
                    self.bump(1);
                    self.skip_ws(input);
                    let name = self.read_name(input, complete)?;
                    let atom = self.interner.try_intern(name)?;
                    let duplicate = if let Some(set) = seen_set.as_mut() {
                        !set.insert(atom)
                    } else {
                        names.contains(&atom)
                    };
                    if duplicate {
                        // No Duplicate Types VC (§3.2.2): a Mixed content model may not list an
                        // element type more than once (W3C ibm-invalid-P51).
                        if self.options.dtd() == DtdPolicy::Validate {
                            return Err(self
                                .err_ctx(
                                    Error::well_formedness,
                                    "duplicate element type in a mixed content model",
                                )
                                .into());
                        }
                    } else {
                        names.push(atom);
                        // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, logical.and_remove_left, logical.and_remove_right, logical.and_to_or, option.is_none_to_is_some, relational.gt_to_ge, relational.gt_to_lt, tag = "equivalent", reason = "Promoting mixed-model element names from linear scan to a hash set is a lookup-strategy threshold; names always stores the exact same unique atom set.")]
                        if seen_set.is_none() && names.len() > LINEAR_SCAN_LIMIT {
                            let mut set = set_with_capacity(
                                // #[gamma::skip(arith.mul_to_add, arith.mul_to_div, tag = "equivalent", reason = "Initial hash set capacity is a preallocation hint only.")]
                                names.len()
                                    *
                                    // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_zero, tag = "equivalent", reason = "Initial hash set capacity multiplier is a preallocation hint only.")]
                                    2,
                            );
                            for &item in &names {
                                let _ = set.insert(item);
                            }
                            // #[gamma::skip(stmt.delete_assign, assign_value.default, tag = "equivalent", reason = "Caching the promoted hash set only speeds up later lookups; without it the linear scan checks the same names vector.")]
                            seen_set =
                                // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Caching the promoted hash set only speeds up later lookups; without it the linear scan checks the same names vector.")]
                                Some(set);
                        }
                    }
                }
                Some(b')') => {
                    self.bump(1);
                    if self.cur(input) == Some(b'*') {
                        self.bump(1);
                        return Ok(ContentModel::Mixed(names));
                    }
                    // A trailing `*` may not have been buffered yet.
                    if self.cur(input).is_none() && !complete {
                        return Err(ParseFailure::NeedMore);
                    }
                    // `(#PCDATA)` may omit the `*`; a name list must not.
                    return if names.is_empty() {
                        Ok(ContentModel::Mixed(names))
                    } else {
                        Err(self
                            .err_ctx(Error::malformed_doctype, "mixed content must end with ')*'")
                            .into())
                    };
                }
                None => return Err(self.eof_or(Error::malformed_doctype, complete)),
                Some(_) => {
                    return Err(self
                        .err_ctx(Error::malformed_doctype, "invalid mixed content model")
                        .into());
                }
            }
        }
    }

    /// Parse one content particle (`cp`): a name or a `(seq|choice)` group, each with an
    /// optional occurrence indicator. Recursion is depth-bounded so a deeply nested model
    /// cannot overflow the stack.
    pub(super) fn parse_cp(
        &mut self,
        input: &str,
        complete: bool,
        depth: usize,
    ) -> ParseResult<ContentParticle> {
        if depth > self.options.max_depth().min(MAX_CONTENT_MODEL_DEPTH) {
            return Err(self
                .err_ctx(Error::malformed_doctype, "content model nested too deeply")
                .into());
        }
        self.skip_ws(input);
        if self.cur(input) == Some(b'(') {
            self.bump(1);
            let mut items: Vec<ContentParticle> = Vec::new();
            let mut separator: Option<u8> = None;
            items.push(self.parse_cp(input, complete, depth + 1)?);
            loop {
                self.skip_ws(input);
                match self.cur(input) {
                    Some(sep @ (b',' | b'|')) => {
                        match separator {
                            None => separator = Some(sep),
                            Some(prev) if prev == sep => {}
                            Some(_) => {
                                return Err(self
                                    .err_ctx(
                                        Error::malformed_doctype,
                                        "mixed sequence and choice separators",
                                    )
                                    .into());
                            }
                        }
                        self.bump(1);
                        items.push(self.parse_cp(input, complete, depth + 1)?);
                    }
                    Some(b')') => {
                        self.bump(1);
                        break;
                    }
                    None => return Err(self.eof_or(Error::malformed_doctype, complete)),
                    Some(_) => {
                        return Err(self
                            .err_ctx(Error::malformed_doctype, "expected a separator or ')'")
                            .into());
                    }
                }
            }
            let occ = self.consume_occurrence(input);
            let kind = if separator == Some(b'|') {
                ParticleKind::Choice(items)
            } else {
                ParticleKind::Seq(items)
            };
            Ok(ContentParticle { kind, occ })
        } else {
            match self.cur(input) {
                Some(b)
                    if chars::is_name_start(b as char) ||
                    // #[gamma::skip(relational.ge_to_gt, tag = "equivalent", reason = "0x80 cannot begin a character in valid UTF-8; the guard routes the same first bytes to the unchanged read_name validation.")]
                    b >=
                        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "0x80 cannot begin valid UTF-8 and every non-ASCII lead is at least 0xC2; increasing this threshold to 0x81 changes no valid lead or ASCII route.")]
                        0x80 =>
                {
                    let name = self.read_name(input, complete)?;
                    let atom = self.interner.try_intern(name)?;
                    let occ = self.consume_occurrence(input);
                    Ok(ContentParticle {
                        kind: ParticleKind::Name(atom),
                        occ,
                    })
                }
                None => Err(self.eof_or(Error::malformed_doctype, complete)),
                Some(_) => Err(self
                    .err_ctx(Error::malformed_doctype, "expected a content particle")
                    .into()),
            }
        }
    }

    /// Consume an optional occurrence indicator (`?`, `*`, `+`) that must immediately
    /// follow a content particle with no intervening whitespace.
    fn consume_occurrence(&mut self, input: &str) -> Occurrence {
        match self.cur(input) {
            Some(b'?') => {
                self.bump(1);
                Occurrence::Optional
            }
            Some(b'*') => {
                self.bump(1);
                Occurrence::Star
            }
            Some(b'+') => {
                self.bump(1);
                Occurrence::Plus
            }
            _ => Occurrence::One,
        }
    }

    pub(super) fn read_quoted<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
    ) -> ParseResult<&'b str> {
        let quote = self
            .cur(input)
            .ok_or_else(|| self.eof_or(Error::unexpected_eof, complete))?;
        if quote != b'"' && quote != b'\'' {
            return Err(self.err(Error::malformed_tag).into());
        }
        self.bump(1);
        let rest = self.rest(input);
        let end = memchr::memchr(quote, rest.as_bytes())
            .ok_or_else(|| self.eof_or(Error::unexpected_eof, complete))?;
        let value = &rest[..end];
        self.bump(end + 1);
        Ok(value)
    }

    /// Read a start-tag attribute value. Normally the value must be quoted; in `recover` mode an
    /// unquoted value is salvaged by reading up to the next whitespace or the tag's `>`/`/`.
    #[cfg(test)]
    pub(super) fn read_attr_value<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
    ) -> ParseResult<&'b str> {
        self.read_attr_value_scanned(input, complete)
            .map(|(value, _)| value)
    }

    // A false decode flag also rules out '<', avoiding another scan of ordinary values.
    pub(super) fn read_attr_value_scanned<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
    ) -> ParseResult<(&'b str, bool)> {
        match self.cur(input) {
            Some(quote @ (b'"' | b'\'')) => {
                self.bump(1);
                let start = self.pos;
                let Some((len, needs_decode)) =
                    scan::quoted_value(input.as_bytes(), start, quote, self.doc_is_11)
                else {
                    self.check_lexical_len(input.len() - start)?;
                    if !complete {
                        self.wait_for_scan(
                            input,
                            start,
                            ScanKind::Delimited {
                                needle: if quote == b'"' { "\"" } else { "'" },
                                text_limit: false,
                            },
                        );
                    }
                    return Err(self.eof_or(Error::unexpected_eof, complete));
                };
                self.check_lexical_len(len)?;
                let value = &input[start..start + len];
                self.bump(len + 1);
                Ok((value, needs_decode))
            }
            Some(_) if self.options.recover() => {
                let start = self.pos;
                let bytes = input.as_bytes();
                let mut i = start;
                let mut needs_decode = false;
                while i < bytes.len()
                    && self.ws_len_at(input, i) == 0
                    && bytes[i] != b'>'
                    && bytes[i] != b'/'
                {
                    needs_decode |= matches!(bytes[i], b'&' | b'<' | b'\t' | b'\n' | b'\r')
                        ||
                            // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Conservatively decoding XML 1.0 Unicode preserves the same attribute value; character and reference triggers are unchanged.")]
                            (self.doc_is_11 &&
                                // #[gamma::skip(relational.ge_to_gt, tag = "equivalent", reason = "A 0x80 continuation byte follows a lead byte already setting needs_decode, so excluding that continuation changes no accumulated flag.")]
                                bytes[i] >=
                                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "A 0x80 continuation byte follows a lead byte already setting needs_decode, so excluding it changes no accumulated flag.")]
                                    0x80);
                    // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The DTD attribute literal scanner must consume the current byte.")]
                    advance(
                        &mut i,
                        // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero quoted-literal stride repeats the same byte.")]
                        1,
                    );
                }
                if i == bytes.len() && !complete {
                    return Err(ParseFailure::NeedMore);
                }
                let value = &input[start..i];
                self.bump(i - start);
                Ok((value, needs_decode))
            }
            Some(_) => Err(self.err(Error::malformed_tag).into()),
            None => Err(self.eof_or(Error::unexpected_eof, complete)),
        }
    }
}

#[cfg(test)]
mod gamma_dtd_entity_tests {
    #![expect(
        clippy::needless_pass_by_value,
        clippy::panic,
        reason = "deterministic mutation-test oracle"
    )]

    use super::{ExternalSubsetScan, MAX_CONTENT_MODEL_DEPTH, PE_REFERENCE_MIN_WORK, Parser};
    use crate::Atom;
    use crate::reader::att_decl::AttDecl;
    use crate::reader::parse_failure::ParseFailure;
    use crate::reader::table_indexes::LINEAR_SCAN_LIMIT;
    use crate::stream::{DtdPolicy, ReaderOptions};
    use alloc::borrow::Cow;
    use alloc::boxed::Box;
    use alloc::format;
    use alloc::string::String;
    use alloc::vec::Vec;
    use core::fmt::Write as _;

    #[test]
    fn interrupted_campaign_external_parameter_references_reject_later_xml_versions() {
        let mut parser = Parser::new(ReaderOptions::default());
        parser
            .external_param_entities
            .push(("p".into(), None, "p.ent".into()));
        parser.provide_resource(
            "p.ent",
            Some("<?xml version='1.1' encoding='UTF-8'?><!ELEMENT r EMPTY>"),
        );
        assert!(matches!(
            parser.parse_pe_reference("%p;", true),
            Err(ParseFailure::Error(_))
        ));
    }

    #[test]
    fn interrupted_campaign_fragment_work_is_exact_and_external_parses_restore_outer_state() {
        let mut parser = Parser::new(ReaderOptions::default());
        parser.dtd_work_remaining.set(PE_REFERENCE_MIN_WORK);
        assert!(parser.parse_dtd_fragment("", "", 0).is_ok());
        assert_eq!(parser.dtd_work_remaining.get(), 0);

        let parser = Parser::new(ReaderOptions::default());
        parser.dtd_work_remaining.set(1);
        let error = concrete_error(parser.charge_doctype_work("<!DOCTYPE r ["));
        assert_eq!(error.context(), Some("DTD work limit exceeded"));

        let mut parser = Parser::new(ReaderOptions::default());
        parser.dtd_pi_origins.push_back(Some("outer.dtd".into()));
        assert!(
            parser
                .parse_external_markup("", "<!ELEMENT r EMPTY>")
                .is_ok()
        );
        assert_eq!(
            parser.dtd_pi_origins.front().and_then(Option::as_deref),
            Some("outer.dtd")
        );
        assert!(!parser.in_external_subset);
        assert!(
            parser
                .parse_external_pe_decl("", "<!ENTITY % p 'value'>", 0)
                .is_ok()
        );
        assert!(!parser.in_external_subset);

        let mut parser = Parser::new(ReaderOptions::default());
        assert!(matches!(
            parser.parse_internal_subset("<!-- invalid -- comment -->]", true),
            Err(ParseFailure::Error(_))
        ));
        parser.dtd_work_remaining.set(0);
        assert!(matches!(
            parser.load_external_subset("", "<!ELEMENT r EMPTY>"),
            Err(ParseFailure::Error(_))
        ));
    }

    #[test]
    fn interrupted_campaign_quoted_values_distinguish_eof_from_retry_and_require_notation_spacing()
    {
        for complete in [false, true] {
            let mut parser = Parser::new(ReaderOptions::default());
            assert_eq!(
                matches!(
                    parser.read_quoted("'unfinished", complete),
                    Err(ParseFailure::NeedMore)
                ),
                !complete
            );
            let mut parser = Parser::new(ReaderOptions::default());
            assert_eq!(
                matches!(
                    parser.read_default_value("'unfinished", complete, "CDATA"),
                    Err(ParseFailure::NeedMore)
                ),
                !complete
            );
            let mut parser = Parser::new(ReaderOptions::default());
            assert_eq!(
                matches!(
                    parser.parse_external_id("SYSTEM 'unfinished", complete, false),
                    Err(ParseFailure::NeedMore)
                ),
                !complete
            );
        }
        let mut parser = Parser::new(ReaderOptions::default());
        assert!(
            parser
                .parse_notation_decl("<!NOTATION n PUBLIC 'id' \t>", true)
                .is_ok()
        );
        let mut parser = Parser::new(ReaderOptions::default().with_namespaces(false));
        assert!(
            parser
                .parse_notation_decl("<!NOTATION p:n PUBLIC 'id'>", true)
                .is_ok()
        );
        let mut parser = Parser::new(ReaderOptions::default());
        assert!(matches!(
            parser.parse_notation_decl("<!NOTATION n", true),
            Err(ParseFailure::Error(_))
        ));
        let mut parser = Parser::new(ReaderOptions::default());
        assert!(matches!(
            parser.read_att_type("NOTATION", true),
            Err(ParseFailure::Error(_))
        ));
        let mut parser = Parser::new(ReaderOptions::default());
        assert!(parser.parse_enumeration("(a | b \t)", true, false).is_ok());
        let mut parser = Parser::new(ReaderOptions::default());
        assert!(parser.read_nmtoken("token)", false).is_ok());
        let mut parser = Parser::new(ReaderOptions::default());
        assert!(matches!(
            parser.parse_contentspec("(#PCDATA)", true),
            Ok(crate::reader::content_model::ContentModel::Mixed(_))
        ));
    }

    #[test]
    fn interrupted_campaign_default_and_notation_validation_continue_past_unrelated_declarations() {
        let mut parser = Parser::new(ReaderOptions::default());
        let first = att_decl(&mut parser, "r", "first", "CDATA");
        let mut invalid = att_decl(&mut parser, "r", "second", "NMTOKEN");
        invalid.value = Some("invalid token".into());
        parser.att_decls.extend([first, invalid]);
        assert!(matches!(
            parser.validate_attribute_defaults_legal(),
            Err(ParseFailure::Error(_))
        ));

        let mut parser = Parser::new(ReaderOptions::default());
        let first = att_decl(&mut parser, "r", "first", "CDATA");
        let second = att_decl(&mut parser, "r", "second", "NOTATION (a|b)");
        parser.att_decls.extend([first, second]);
        assert!(matches!(
            parser.validate_notation_attribute_names(),
            Err(ParseFailure::Error(_))
        ));
        parser.notations.extend([Box::from("a"), Box::from("b")]);
        assert!(parser.validate_notation_attribute_names().is_ok());
    }

    #[test]
    fn interrupted_campaign_external_identifiers_accept_each_required_separator() {
        for space in ['\t', '\r', '\n'] {
            for public in [false, true] {
                let mut parser = Parser::new(ReaderOptions::default());
                parser.resource_base_uri = Some(String::from("https://example.test/base/"));
                let id = if public {
                    format!("PUBLIC{space}'public'{space}")
                } else {
                    format!("SYSTEM{space}")
                };
                let declaration = format!("<!ENTITY{space}e{space}{id}'part.xml'>");
                assert_eq!(
                    parser.rebase_external_entity_decl(&declaration),
                    format!("<!ENTITY{space}e{space}{id}'https://example.test/base/part.xml'>")
                );
            }
        }
        for (quote, escaped) in [('"', "%22"), ('\'', "%27")] {
            let mut parser = Parser::new(ReaderOptions::default());
            parser.resource_base_uri = Some(format!("https://example.test/a{quote}/"));
            assert_eq!(
                parser.rebase_external_entity_decl("<!ENTITY e SYSTEM 'part.xml'>"),
                format!("<!ENTITY e SYSTEM 'https://example.test/a{escaped}/part.xml'>")
            );
        }
    }

    #[test]
    fn interrupted_campaign_pe_markers_are_removed_individually() {
        for (text, expected) in [
            ("a\u{1}b", "ab"),
            ("a\u{2}b", "ab"),
            ("\u{1}a\u{2}", "a"),
            ("plain", "plain"),
        ] {
            assert_eq!(Parser::strip_pe_markers(text), expected);
        }
        let mut parser = Parser::new(ReaderOptions::default());
        parser.doc_is_11 = true;
        assert!(
            parser
                .check_entity_version("<?xml version='1.1' encoding='UTF-8'?>text")
                .is_ok()
        );
    }

    #[test]
    fn normalize_external_body_handles_plain_and_line_endings() {
        let parser10 = Parser::new(ReaderOptions::default());
        assert!(matches!(
            parser10.normalize_external_body("plain"),
            Cow::Borrowed("plain")
        ));
        assert_eq!(parser10.normalize_external_body("a\r\nb").as_ref(), "a\nb");

        let mut parser11 = Parser::new(ReaderOptions::default());
        parser11.doc_is_11 = true;
        assert!(matches!(
            parser11.normalize_external_body("plain"),
            Cow::Borrowed("plain")
        ));
        assert_eq!(
            parser11.normalize_external_body("a\u{85}b").as_ref(),
            "a\nb"
        );
    }

    #[test]
    fn general_entity_declaration_ignores_redeclaration_after_unparsed_entity() {
        let mut parser = Parser::new(ReaderOptions::default());
        let doc = "<!DOCTYPE r [<!NOTATION n SYSTEM 'n'><!ENTITY e SYSTEM 's' NDATA n><!ENTITY e 'internal'>]><r/>";
        assert!(parser.parse_doctype(doc, true).is_ok());
        assert!(parser.is_unparsed_entity("e"));
        assert!(!parser.is_first_general_entity_declaration("e"));
        assert_eq!(parser.entities.len(), 0);
    }

    #[test]
    fn mixed_content_model_deduplicates_after_hash_set_promotion() {
        let mut unique = String::from("<!ELEMENT r (#PCDATA");
        for i in 0..=LINEAR_SCAN_LIMIT + 2 {
            let _ = write!(unique, "|a{i}");
        }
        unique.push_str(")*>");

        let mut parser = Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
        assert!(parser.parse_element_decl(&unique, true).is_ok());
        assert_eq!(parser.element_models.len(), 1);

        let mut dup = String::from("<!ELEMENT r (#PCDATA");
        for i in 0..=LINEAR_SCAN_LIMIT + 1 {
            let _ = write!(dup, "|a{i}");
        }
        dup.push_str("|a0)*>");

        let mut parser = Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
        let err = concrete_error(parser.parse_element_decl(&dup, true));
        assert!(
            err.context()
                .is_some_and(|msg| msg.contains("duplicate element type"))
        );
    }

    #[test]
    fn read_attr_value_scanned_enforces_exact_lexical_limit() {
        let mut parser = Parser::new(ReaderOptions::default().with_max_lexical_len(4));
        parser.pos = 5;
        assert!(matches!(
            parser.read_attr_value("xxxxx\"1234", false),
            Err(ParseFailure::NeedMore)
        ));

        let mut parser = Parser::new(ReaderOptions::default().with_max_lexical_len(4));
        parser.pos = 5;
        let err = concrete_error(parser.read_attr_value("xxxxx\"12345", false));
        assert_eq!(err.category(), crate::ErrorCategory::ResourceLimit);

        let mut parser = Parser::new(ReaderOptions::default().with_max_lexical_len(4));
        assert_eq!(parser.read_attr_value("\"1234\"", true).ok(), Some("1234"));

        let mut parser = Parser::new(ReaderOptions::default().with_max_lexical_len(4));
        let err = concrete_error(parser.read_attr_value("\"12345\"", true));
        assert_eq!(err.category(), crate::ErrorCategory::ResourceLimit);
    }

    fn assert_error<T>(result: Result<T, ParseFailure>) {
        assert!(matches!(result, Err(ParseFailure::Error(_))));
    }

    // coverage:off -- test assertion helper rejects success and suspension; its fixtures require concrete errors.
    fn concrete_error<T>(result: Result<T, ParseFailure>) -> crate::Error {
        result
            .err()
            .and_then(|failure| match failure {
                ParseFailure::Error(error) => Some(*error),
                ParseFailure::NeedMore | ParseFailure::NeedResource { .. } => None,
            })
            .expect("expected a concrete error")
    }
    // coverage:on

    fn error_context<T>(result: Result<T, ParseFailure>) -> Option<String> {
        concrete_error(result).context().map(String::from)
    }

    #[test]
    fn replay_external_flattening_preserves_literal_state_across_copied_markup() {
        for text in [
            "<!ATTLIST r <!--x--> a CDATA '%p;'>",
            "<!ATTLIST r <?pi?> a CDATA '%p;'>",
            "<!ENTITY e '>%p;'>",
            "<!ENTITY'>%p;'>",
        ] {
            let mut parser = Parser::new(ReaderOptions::default());
            parser.param_entities.push((Box::from("p"), Box::from("Q")));
            let flattened = parser
                .flatten_external_text(text)
                .unwrap_or_else(|_| panic!("flattening must preserve declaration diagnostics"));
            assert_eq!(flattened, text, "{text}");
        }
    }

    #[test]
    fn replay_external_rebasing_handles_each_xml_separator_and_keeps_baseless_system_literals() {
        for separator in [" ", "\t", "\r", "\n"] {
            let mut parser = Parser::new(ReaderOptions::default());
            parser.resource_base_uri = Some("https://example.test/dir/source.dtd".into());
            let declaration = format!("<!ENTITY{separator} e SYSTEM 'entity.ent'>");
            let expected =
                format!("<!ENTITY{separator} e SYSTEM 'https://example.test/dir/entity.ent'>");
            assert_eq!(parser.rebase_external_entity_decl(&declaration), expected);
            let declaration = format!("<!ENTITY e{separator}SYSTEM 'entity.ent'>");
            let expected =
                format!("<!ENTITY e{separator}SYSTEM 'https://example.test/dir/entity.ent'>");
            assert_eq!(parser.rebase_external_entity_decl(&declaration), expected);
        }
        let mut parser = Parser::new(ReaderOptions::default());
        let declaration = "<!ENTITY e SYSTEM \"a'b\">";
        assert_eq!(
            parser
                .flatten_external_text(declaration)
                .unwrap_or_else(|_| panic!("a baseless system declaration copies")),
            declaration
        );
    }

    #[test]
    fn campaign_parameter_references_charge_exact_work_and_return_resource_errors() {
        for external in [false, true] {
            for allowance in [PE_REFERENCE_MIN_WORK - 1, PE_REFERENCE_MIN_WORK] {
                let mut parser = Parser::new(ReaderOptions::default().with_max_dtd_work(allowance));
                if external {
                    parser.external_param_entities.push((
                        Box::from("p"),
                        None,
                        Box::from("system"),
                    ));
                    parser.provide_resource("system", Some(""));
                } else {
                    parser.param_entities.push((Box::from("p"), Box::from("")));
                }
                let result = parser.expand_external_pe_reference(
                    "",
                    "%p;",
                    0,
                    &mut ExternalSubsetScan::default(),
                    &mut String::new(),
                );
                if allowance < PE_REFERENCE_MIN_WORK {
                    assert!(
                        matches!(result, Err(ParseFailure::Error(error)) if error.category() == crate::ErrorCategory::ResourceLimit)
                    );
                } else {
                    assert!(matches!(result, Ok(Some(3))));
                    assert_eq!(parser.dtd_work_remaining.get(), 0);
                }
            }
        }
        for (resource, budget) in [("<?xml version='1.1' encoding='utf-8'?>", 100), ("xx", 1)] {
            let mut parser =
                Parser::new(ReaderOptions::default().with_entity_expansion_limit(budget));
            parser
                .external_param_entities
                .push((Box::from("p"), None, Box::from("system")));
            parser.provide_resource("system", Some(resource));
            assert!(matches!(
                parser.expand_external_pe_reference(
                    "",
                    "%p;",
                    0,
                    &mut ExternalSubsetScan::default(),
                    &mut String::new()
                ),
                Err(ParseFailure::Error(_))
            ));
        }
        let mut parser = Parser::new(ReaderOptions::default());
        assert!(matches!(
            parser.parse_pe_reference("%", true),
            Err(ParseFailure::Error(_))
        ));
        assert!(matches!(
            parser.parse_external_id("nonsense", false, false),
            Err(ParseFailure::Error(_))
        ));
        let mut parser = Parser::new(ReaderOptions::default().with_recover(true));
        assert_eq!(
            parser
                .read_attr_value_scanned("unquoted", true)
                .unwrap_or_else(|_| panic!("complete recovered values must not suspend")),
            ("unquoted", false)
        );
        let mut parser = Parser::new(ReaderOptions::default());
        assert!(parser.parse_mixed("(#PCDATA)>", false).is_ok());
        assert_eq!(parser.pos, 9);
    }
    #[test]
    fn campaign_deferred_parameter_reference_restores_following_pi_origin() {
        let mut parser =
            Parser::new(ReaderOptions::default().with_dtd_processing_instructions(true));
        parser.provide_resource("https://example.test/inner.dtd", Some("<?after?>"));
        parser.with_resource_base("https://example.test/outer.dtd", |parser| {
            parser.parse_external_markup(
                "",
                "%p;<!ENTITY % p ''><!ENTITY % ext SYSTEM 'https://example.test/inner.dtd'>%ext;",
            )
        }).unwrap_or_else(|_| panic!("the declaration pass must preserve the deferred reference and following PI origin"));
        assert_eq!(parser.dtd_processing_instructions.len(), 1);
        assert_eq!(
            parser.dtd_processing_instructions[0].base_uri.as_deref(),
            Some("https://example.test/inner.dtd")
        );
    }

    #[test]
    fn replay_dtd_work_and_nested_declaration_limits_are_structured_errors() {
        let mut parser = Parser::new(ReaderOptions::default().with_max_dtd_work(2));
        let error = concrete_error(parser.flatten_external_text("abc"));
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        let mut parser = Parser::new(ReaderOptions::default().with_max_entity_depth(1));
        parser
            .param_entities
            .push((Box::from("p"), Box::from("<!ELEMENT r EMPTY>")));
        let error = concrete_error(parser.parse_dtd_decls("%p;", 1));
        assert!(error.is_entity_limit_exceeded());
    }

    #[test]
    fn replay_dtd_required_literals_and_attribute_separators_fail_without_panicking() {
        let mut parser = Parser::new(ReaderOptions::default());
        let error = concrete_error(parser.parse_doctype("<!DOCTYPE r PUBLIC 'public' x>", true));
        assert!(error.is_malformed_tag());
        let mut parser = Parser::new(ReaderOptions::default());
        let error = concrete_error(parser.parse_attlist_decl("<!ATTLIST r a>", true));
        assert_eq!(error.context(), Some("whitespace required"));
    }

    #[test]
    fn replay_parse_policy_does_not_enforce_multiple_id_attribute_validity() {
        let mut parser = Parser::new(ReaderOptions::default());
        assert!(matches!(
            parser.parse_doctype(
                "<!DOCTYPE r [<!ATTLIST r a ID #IMPLIED b ID #IMPLIED>]>",
                true
            ),
            Ok(crate::XmlEvent::Doctype(_))
        ));
    }

    #[test]
    fn replay_external_parameter_replacement_is_checked_after_inclusion_in_a_literal() {
        let mut parser = Parser::new(ReaderOptions::default());
        parser.in_external_subset = true;
        parser
            .external_param_entities
            .push((Box::from("p"), None, Box::from("p.ent")));
        parser.provide_resource("p.ent", Some("&#0;"));
        let error = concrete_error(parser.parse_entity_decl("<!ENTITY e '%p;'>", true));
        assert!(error.is_invalid_entity_reference());
    }

    #[test]
    fn replay_parsed_external_entities_and_nonnamespace_entity_names_keep_their_classification() {
        let mut parser = Parser::new(ReaderOptions::default());
        parser
            .parse_entity_decl("<!ENTITY e SYSTEM 's'>", true)
            .unwrap_or_else(|_| panic!("a parsed external declaration is legal"));
        parser.provide_resource("s", Some("text"));
        let mut events = Vec::new();
        parser
            .expand_general_entity("e", &mut events)
            .unwrap_or_else(|_| panic!("a parsed external entity is not NDATA"));
        assert!(matches!(&events[0].event, crate::XmlEvent::Text(text) if text.as_str() == "text"));

        let mut parser = Parser::new(ReaderOptions::default().with_namespaces(false));
        parser
            .parse_entity_decl("<!ENTITY a:b 'value'>", true)
            .unwrap_or_else(|_| {
                panic!("a colon is an ordinary XML Name character without namespaces")
            });
        let mut out = String::new();
        parser
            .expand_entity("a:b", &mut out, 0, &mut Vec::new())
            .unwrap_or_else(|_| panic!("the declared name resolves"));
        assert_eq!(out, "value");
    }

    #[test]
    fn replay_content_particles_distinguish_unicode_names_and_invalid_delimiters() {
        let mut parser = Parser::new(ReaderOptions::default());
        let particle = parser
            .parse_cp("א", true, 0)
            .unwrap_or_else(|_| panic!("a Hebrew NameStart character is a content particle"));
        assert!(matches!(particle.kind, super::ParticleKind::Name(atom)
            if parser.interner.resolve(atom) == "א"));
        let mut parser = Parser::new(ReaderOptions::default());
        assert!(concrete_error(parser.parse_cp("·", true, 0)).is_invalid_name());
        let mut parser = Parser::new(ReaderOptions::default());
        let error = concrete_error(parser.parse_cp("\u{7f}", true, 0));
        assert!(error.is_malformed_doctype());
        assert_eq!(error.context(), Some("expected a content particle"));
    }

    #[test]
    fn replay_parameter_reference_validation_does_not_skip_the_following_reference() {
        let parser = Parser::new(ReaderOptions::default());
        let error = concrete_error(parser.validate_entity_value("%p;&bad", true));
        assert!(error.is_malformed_doctype());
        assert_eq!(
            error.context(),
            Some("unterminated reference in entity value")
        );
    }

    #[test]
    fn entity_rebasing_preserves_malformed_declarations_for_grammar_diagnostics() {
        let mut parser = Parser::new(ReaderOptions::default());
        parser.resource_base_uri = Some("https://example.test/dir/source.dtd".into());
        for declaration in [
            "",
            "<!ELEMENT r EMPTY>",
            "<!ENTITY",
            "<!ENTITY name",
            "<!ENTITY e 'literal'>",
            "<!ENTITY e SYSTEM'child.xml'>",
            "<!ENTITY e PUBLIC broken>",
            "<!ENTITY e PUBLIC 'pubid''child.xml'>",
            "<!ENTITY e SYSTEM missing>",
        ] {
            assert_eq!(parser.rebase_external_entity_decl(declaration), declaration);
        }
        for (declaration, expected) in [
            (
                "<!ENTITY e SYSTEM 'child.xml'>",
                "<!ENTITY e SYSTEM 'https://example.test/dir/child.xml'>",
            ),
            (
                "<!ENTITY e PUBLIC 'pubid' 'child.xml'>",
                "<!ENTITY e PUBLIC 'pubid' 'https://example.test/dir/child.xml'>",
            ),
        ] {
            assert_eq!(parser.rebase_external_entity_decl(declaration), expected);
        }
    }

    fn att_decl(parser: &mut Parser, element: &str, name: &str, ty: &str) -> AttDecl {
        let element_atom = parser.interner.intern(element);
        let attr_atom = parser.interner.intern(name);
        AttDecl {
            element_full: Box::from(element),
            element_qname: element_atom,
            element: element_atom,
            attribute_full: Box::from(name),
            attribute_qname: attr_atom,
            attribute: attr_atom,
            value: None,
            value_offset: None,
            fixed: false,
            is_id: ty == "ID",
            tokenized: ty != "CDATA",
            att_type: AttDecl::type_name(ty),
            required: false,
            external: false,
        }
    }

    #[test]
    fn gamma_dtd_entity_doctype_complete_prefix_and_external_state() {
        for suffix in ["S", "SY", "P", "PUBLI"] {
            let input = format!("<!DOCTYPE r {suffix}");
            let mut parser = Parser::new(ReaderOptions::default());
            assert_error(parser.parse_doctype(&input, true));
        }

        let mut parser = Parser::new(ReaderOptions::default());
        parser.provide_resource("system", Some("<!ELEMENT r EMPTY>"));
        parser
            .parse_doctype("<!DOCTYPE r SYSTEM 'system'>", true)
            .unwrap_or_else(|_| panic!("external subset failed"));
        assert!(parser.has_external_subset);
        assert!(parser.saw_external_markup);
        assert!(!parser.in_external_subset);
        assert_eq!(parser.element_models.len(), 1);
        assert!(parser.element_models[0].2);

        let mut parser = Parser::new(
            ReaderOptions::default()
                .with_max_entity_depth(0)
                .with_entity_expansion_limit(100),
        );
        parser.provide_resource("system", Some("<!ELEMENT r EMPTY>"));
        parser
            .parse_doctype("<!DOCTYPE r SYSTEM 'system'>", true)
            .unwrap_or_else(|_| panic!("external subset boundary failed"));
        assert_eq!(parser.entity_budget.get(), 100 - "<!ELEMENT r EMPTY>".len());
        assert!(parser.element_models[0].2);

        let nested_body = "<!ENTITY % p '<!ELEMENT r EMPTY>'>%p;";
        let mut parser = Parser::new(ReaderOptions::default().with_entity_expansion_limit(100));
        parser.provide_resource("system", Some(nested_body));
        parser
            .parse_doctype("<!DOCTYPE r SYSTEM 'system'>", true)
            .unwrap_or_else(|_| panic!("nested external subset failed"));
        assert_eq!(parser.entity_budget.get(), 62);
    }

    #[test]
    fn gamma_dtd_entity_parameter_reference_state_and_limits() {
        let declaration = "<!ELEMENT r EMPTY>";
        let mut parser = Parser::new(
            ReaderOptions::default()
                .with_max_entity_depth(0)
                .with_entity_expansion_limit(100),
        );
        parser
            .param_entities
            .push((Box::from("p"), Box::from(declaration)));
        parser
            .parse_pe_reference("%p;", true)
            .unwrap_or_else(|_| panic!("depth-zero parameter entity failed"));
        assert!(parser.saw_pe_reference);
        assert_eq!(parser.entity_budget.get(), 100 - declaration.len());
        assert_eq!(parser.element_models.len(), 1);

        let mut parser = Parser::new(ReaderOptions::default());
        parser
            .parse_pe_reference("%unknown;", true)
            .unwrap_or_else(|_| panic!("undeclared PE should be tolerated"));
        assert!(parser.saw_external_pe);
    }

    #[test]
    fn gamma_dtd_entity_external_parameter_reference_table() {
        for (policy, body, ok) in [
            (DtdPolicy::Parse, "<!ELEMENT r EMPTY>", true),
            (DtdPolicy::Parse, "a\0", false),
            (DtdPolicy::Validate, "<!ELEMENT r EMPTY>", true),
        ] {
            let mut parser = Parser::new(
                ReaderOptions::default()
                    .with_dtd(policy)
                    .with_entity_expansion_limit(200),
            );
            parser
                .external_param_entities
                .push((Box::from("p"), None, Box::from("system")));
            parser.provide_resource("system", Some(body));
            assert_eq!(parser.parse_pe_reference("%p;", true).is_ok(), ok);
            assert!(parser.saw_external_pe);
            assert!(!parser.in_external_subset);
        }

        let mut parser = Parser::new(
            ReaderOptions::default()
                .with_max_entity_depth(0)
                .with_entity_expansion_limit(100),
        );
        parser.in_external_subset = true;
        parser
            .external_param_entities
            .push((Box::from("p"), None, Box::from("system")));
        parser.provide_resource("system", Some("<!ELEMENT r EMPTY>"));
        parser
            .parse_pe_reference("%p;", true)
            .unwrap_or_else(|_| panic!("boundary external PE failed"));
        assert!(parser.in_external_subset);
        assert_eq!(parser.entity_budget.get(), 100 - "<!ELEMENT r EMPTY>".len());
        assert_eq!(parser.element_models.len(), 1);
        assert!(parser.element_models[0].2);

        let mut parser = Parser::new(ReaderOptions::default());
        parser
            .external_param_entities
            .push((Box::from("p"), None, Box::from("system")));
        parser.provide_resource("system", Some("a\0"));
        assert_eq!(
            error_context(parser.parse_pe_reference("%p;", true)).as_deref(),
            Some("illegal character in external parameter entity")
        );

        let mut parser = Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Parse));
        parser
            .param_entities
            .push((Box::from("open"), Box::from("<![")));
        parser
            .external_param_entities
            .push((Box::from("p"), None, Box::from("system")));
        parser.provide_resource("system", Some("%open;INCLUDE[ <!ELEMENT r EMPTY> ]]>"));
        parser
            .parse_pe_reference("%p;", true)
            .unwrap_or_else(|_| panic!("non-validating conditional PE failed"));

        let mut parser = Parser::new(ReaderOptions::default().with_entity_expansion_limit(5));
        parser
            .param_entities
            .push((Box::from("inner"), Box::from("1234")));
        parser
            .external_param_entities
            .push((Box::from("p"), None, Box::from("system")));
        parser.provide_resource("system", Some("%inner;%inner;"));
        assert_error(parser.parse_pe_reference("%p;", true));
        assert_eq!(parser.entity_budget.get(), 1);

        let mut parser = Parser::new(ReaderOptions::default());
        parser
            .external_param_entities
            .push((Box::from("p"), None, Box::from("system")));
        parser.provide_resource("system", Some("<!ELEMENT r EMPTY>"));
        parser
            .parse_pe_reference("%p;", true)
            .unwrap_or_else(|_| panic!("external declaration attribution failed"));
        assert!(parser.element_models[0].2);
    }

    #[test]
    fn gamma_dtd_entity_fragment_budget_depth_and_restore() {
        let mut parser = Parser::new(
            ReaderOptions::default()
                .with_max_entity_depth(0)
                .with_entity_expansion_limit(100),
        );
        parser.pos = 2;
        parser.base_offset = 12;
        parser.base_at = 2;
        parser.line_base = 4;
        parser.column_base = 5;
        parser.prev_base = b'x';
        let saved = (
            parser.pos,
            parser.base_offset,
            parser.base_at,
            parser.line_base,
            parser.column_base,
            parser.prev_base,
        );
        parser.entity_budget.set(20);
        parser
            .parse_dtd_fragment("xx", "<!ELEMENT r EMPTY>", 0)
            .unwrap_or_else(|_| panic!("fragment failed"));
        assert_eq!(parser.entity_budget.get(), 2);
        assert_eq!(
            (
                parser.pos,
                parser.base_offset,
                parser.base_at,
                parser.line_base,
                parser.column_base,
                parser.prev_base,
            ),
            saved
        );

        parser.entity_budget.set(100);
        assert_error(parser.parse_dtd_fragment("xx", "", 1));

        let mut parser = Parser::new(ReaderOptions::default().with_max_entity_depth(1));
        parser
            .param_entities
            .push((Box::from("p"), Box::from("<!ELEMENT r EMPTY>")));
        parser.entity_budget.set(100);
        parser
            .parse_dtd_fragment("", "%p;", 0)
            .unwrap_or_else(|_| panic!("nested fragment boundary failed"));
        assert_eq!(parser.element_models.len(), 1);
    }

    #[test]
    fn gamma_dtd_entity_external_subset_expansion_table() {
        for (input, expected) in [
            ("<!--%p;-->", "<!--%p;-->"),
            ("<?pi %p;?>", "<?pi %p;?>"),
            ("<!ENTITY e '%p;'>", "<!ENTITY e '%p;'>"),
            ("é", "é"),
            ("%p; é", "\u{1} EXPANDED \u{2} é"),
            ("%unknown; é", "%unknown; é"),
            ("%p? é", "%p? é"),
            ("%1bad; é", "%1bad; é"),
            ("%; é", "%; é"),
        ] {
            let mut parser = Parser::new(ReaderOptions::default());
            parser
                .param_entities
                .push((Box::from("p"), Box::from("EXPANDED")));
            parser.entity_budget.set(100);
            assert_eq!(
                parser
                    .flatten_external_text(input)
                    .unwrap_or_else(|_| panic!("subset expansion failed")),
                expected,
                "{input:?}"
            );
        }

        let mut parser = Parser::new(
            ReaderOptions::default()
                .with_max_entity_depth(2)
                .with_entity_expansion_limit(100),
        );
        parser.param_entities.push((Box::from("p"), Box::from("X")));
        parser.entity_budget.set(2);
        assert_eq!(
            parser
                .flatten_external_text("%p;")
                .unwrap_or_else(|_| panic!("parameter expansion failed")),
            "\u{1} X \u{2}"
        );
        assert_eq!(parser.entity_budget.get(), 1);

        parser
            .param_entities
            .push((Box::from("q"), Box::from("%p;")));
        parser.entity_budget.set(10);
        assert_eq!(
            parser
                .flatten_external_text("%q;")
                .unwrap_or_else(|_| panic!("nested parameter expansion failed")),
            "\u{1} \u{1} X \u{2} \u{2}"
        );

        let mut parser = Parser::new(ReaderOptions::default().with_max_entity_depth(1));
        parser.entity_budget.set(100);
        assert_eq!(
            parser
                .flatten_external_text("<!ENTITY % p 'x'>")
                .unwrap_or_else(|_| panic!("PE declaration depth boundary failed")),
            ""
        );
        assert_eq!(parser.param_entities[0].1.as_ref(), "x");
    }

    #[test]
    fn gamma_dtd_entity_external_subset_declaration_boundaries() {
        let mut parser = Parser::new(ReaderOptions::default().with_max_name_len("é".len()));
        parser.entity_budget.set(100);
        let unicode = "<!ENTITY % é 'x'>Z";
        let end = parser
            .parse_external_pe_decl("", unicode, 0)
            .unwrap_or_else(|_| panic!("Unicode declaration failed"));
        assert_eq!(end, unicode.len() - 1);
        assert_eq!(parser.param_entities[0].0.as_ref(), "é");

        let mut parser = Parser::new(ReaderOptions::default());
        parser.entity_budget.set(100);
        parser
            .parse_external_pe_decl("", "<!ENTITY % p '&#x85;'>Z", 0)
            .unwrap_or_else(|_| panic!("character-reference declaration failed"));
        assert_eq!(parser.param_entities[0].1.as_ref(), "\u{85}");

        for (options, declaration) in [
            (
                ReaderOptions::default().with_max_name_len(1),
                "<!ENTITY % ab 'x'>",
            ),
            (ReaderOptions::default(), "<!ENTITY % p 'x'"),
            (ReaderOptions::default(), "<!ENTITY % p BOGUS 'x'>"),
        ] {
            let mut parser = Parser::new(options);
            parser.entity_budget.set(100);
            assert_error(parser.parse_external_pe_decl("", declaration, 0));
        }

        let mut parser = Parser::new(ReaderOptions::default().with_entity_expansion_limit(8));
        parser.provide_resource("s", Some("resolved"));
        parser.entity_budget.set(8);
        let declared = parser
            .flatten_external_text("<!ENTITY % p SYSTEM 's'>")
            .unwrap_or_else(|_| panic!("SYSTEM parameter entity failed"));
        assert_eq!(declared, "");
        assert!(!parser.saw_external_pe);
        assert_eq!(parser.entity_budget.get(), 8);
        assert_eq!(
            parser
                .flatten_external_text("%p;")
                .unwrap_or_else(|_| panic!("SYSTEM parameter reference failed")),
            "\u{1} resolved \u{2}"
        );
        assert!(parser.saw_external_pe);
        assert_eq!(parser.entity_budget.get(), 0);

        let mut parser = Parser::new(ReaderOptions::default().with_max_entity_depth(1));
        parser.provide_resource("s", Some("&#x85;"));
        parser.entity_budget.set(100);
        assert_eq!(
            parser
                .flatten_external_text("<!ENTITY % p SYSTEM 's'>%p;")
                .unwrap_or_else(|_| panic!("external depth-boundary reference failed")),
            "\u{1} &#x85; \u{2}"
        );
    }

    #[test]
    fn gamma_dtd_entity_declaration_dispatch_reports_complete_errors() {
        for declaration in [
            "<!ENTITY",
            "<!ATTLIST",
            "<!ELEMENT",
            "<!NOTATION",
            "<!--",
            "<?pi",
        ] {
            let mut parser = Parser::new(ReaderOptions::default());
            parser.entity_budget.set(100);
            assert_error(parser.parse_dtd_decls(declaration, 0));
        }
    }

    #[test]
    fn gamma_dtd_entity_entity_declaration_and_reference_boundaries() {
        let parser = Parser::new(ReaderOptions::default());
        for raw in ["&amp;&;", "%good;%bad"] {
            assert_error(parser.validate_entity_value(raw, true));
        }

        for declaration in [
            "<!ENTITY",
            "<!ENTITY e",
            "<!ENTITY e ",
            "<!ENTITY e SYSTEM",
            "<!ENTITY e 'x'",
        ] {
            let mut parser = Parser::new(ReaderOptions::default());
            assert_error(parser.parse_entity_decl(declaration, true));
        }

        let mut parser = Parser::new(ReaderOptions::default());
        parser
            .parse_entity_decl("<!ENTITY e 'first'>", true)
            .unwrap_or_else(|_| panic!("first entity declaration failed"));
        parser.pos = 0;
        parser.in_external_subset = true;
        parser
            .parse_entity_decl("<!ENTITY e 'second'>", true)
            .unwrap_or_else(|_| panic!("duplicate entity declaration failed"));
        assert_eq!(parser.entities.len(), 1);
        assert_eq!(parser.entities[0].1.as_ref(), "first");
        assert_eq!((parser.external_general_entities).len(), 0);

        let mut parser = Parser::new(ReaderOptions::default());
        parser.in_external_subset = true;
        parser
            .parse_entity_decl("<!ENTITY % p '&#x85;'>", true)
            .unwrap_or_else(|_| panic!("parameter entity character reference failed"));
        assert_eq!(parser.param_entities[0].1.as_ref(), "\u{85}");
    }

    #[test]
    fn gamma_dtd_entity_external_id_results_and_cursor_table() {
        for (input, allow_public_only, public, system, pos) in [
            ("SYSTEM 's'", false, None, Some("s"), 10),
            ("PUBLIC 'p' 's'", false, Some("p"), Some("s"), 14),
            ("PUBLIC 'p'", true, Some("p"), None, 10),
            ("PUBLIC 'p'   >", true, Some("p"), None, 10),
        ] {
            let mut parser = Parser::new(ReaderOptions::default());
            let (actual_public, actual_system) = parser
                .parse_external_id(input, true, allow_public_only)
                .unwrap_or_else(|_| panic!("external id failed"));
            assert_eq!(actual_public.as_deref(), public);
            assert_eq!(actual_system.as_deref(), system);
            assert_eq!(parser.pos, pos);
        }
    }

    #[test]
    fn gamma_dtd_entity_attlist_defaults_and_incomplete_table() {
        for (declaration, expected) in [
            ("<!ATTLIST r a CDATA ' a   b '>", " a   b "),
            ("<!ATTLIST r a NMTOKENS ' a   b '>", "a b"),
            ("<!ATTLIST r a NMTOKENS #FIXED ' a   b '>", "a b"),
        ] {
            let mut parser = Parser::new(ReaderOptions::default());
            parser
                .parse_attlist_decl(declaration, true)
                .unwrap_or_else(|_| panic!("ATTLIST failed"));
            assert_eq!(parser.att_decls[0].value.as_deref(), Some(expected));
        }

        for declaration in [
            "<!ATTLIST r",
            "<!ATTLIST r a CDATA #FI",
            "<!ATTLIST r a CDATA #IMPLIED",
        ] {
            let mut parser = Parser::new(ReaderOptions::default());
            assert_error(parser.parse_attlist_decl(declaration, true));
        }
    }

    #[test]
    fn gamma_dtd_entity_id_conflict_uses_any_indexed_declaration() {
        let mut parser = Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
        for index in 0..20 {
            let ty = if index == 0 || index == 19 {
                "ID"
            } else {
                "CDATA"
            };
            let name = format!("a{index}");
            let decl = att_decl(&mut parser, "r", &name, ty);
            parser.att_decls.push(decl);
        }
        assert_error(parser.validate_id_attributes());
    }

    #[test]
    fn gamma_dtd_entity_attribute_type_and_whitespace_error_table() {
        for operation in 0..3 {
            let mut parser = Parser::new(ReaderOptions::default());
            match operation {
                0 => assert_error(parser.read_att_type("(a|b", true)),
                1 => assert_error(parser.read_nmtoken("", true)),
                _ => assert_error(parser.require_ws("", true)),
            }
        }

        let mut parser = Parser::new(ReaderOptions::default());
        assert_eq!(
            parser
                .read_att_type("(a|b) rest", true)
                .unwrap_or_else(|_| panic!("attribute enumeration failed")),
            "(a|b)"
        );
        assert_eq!(parser.pos, 5);

        let mut parser = Parser::new(ReaderOptions::default());
        assert_error(parser.read_att_type("(a|b ", true));

        let mut parser = Parser::new(ReaderOptions::default());
        let error = concrete_error(parser.read_att_type("NOTATION ", true));
        assert_eq!(error.position().byte_offset, "NOTATION ".len());
    }

    #[test]
    fn gamma_dtd_entity_content_model_limit_boundaries() {
        for (depth, ok) in [
            (MAX_CONTENT_MODEL_DEPTH - 1, true),
            (MAX_CONTENT_MODEL_DEPTH, true),
            (MAX_CONTENT_MODEL_DEPTH + 1, false),
        ] {
            let mut parser = Parser::new(ReaderOptions::default().with_max_depth(usize::MAX));
            assert_eq!(parser.parse_cp("a ", true, depth).is_ok(), ok);
        }

        for input in ["(a)", "(a,b)"] {
            let mut parser =
                Parser::new(ReaderOptions::default().with_max_depth(MAX_CONTENT_MODEL_DEPTH));
            assert!(
                parser
                    .parse_cp(input, true, MAX_CONTENT_MODEL_DEPTH - 1)
                    .is_ok(),
                "{input:?}"
            );
        }

        let mut parser = Parser::new(ReaderOptions::default().with_max_depth(1));
        assert!(parser.parse_contentspec("(a)", true).is_ok());

        for declaration in ["<!ELEMENT r", "<!ELEMENT r ANY"] {
            let mut parser = Parser::new(ReaderOptions::default());
            assert_error(parser.parse_element_decl(declaration, true));
        }
    }

    #[test]
    fn gamma_dtd_entity_attribute_scan_decode_flags() {
        for (recover, xml11, input, expected_value, expected_decode) in [
            (false, false, "'plain'", "plain", false),
            (false, false, "'a&amp;b'", "a&amp;b", true),
            (false, false, "'a<b'", "a<b", true),
            (true, false, "plain>", "plain", false),
            (true, false, "a&amp;b>", "a&amp;b", true),
            (true, false, "a<b>", "a<b", true),
        ] {
            let mut parser = Parser::new(ReaderOptions::default().with_recover(recover));
            parser.doc_is_11 = xml11;
            let (value, needs_decode) = parser
                .read_attr_value_scanned(input, true)
                .unwrap_or_else(|_| panic!("attribute scan failed"));
            assert_eq!(value, expected_value);
            assert_eq!(needs_decode, expected_decode);
        }

        for recover in [false, true] {
            let mut parser = Parser::new(ReaderOptions::default().with_recover(recover));
            parser.doc_is_11 = true;
            let input = if recover { "é>" } else { "'é'" };
            let (_, needs_decode) = parser
                .read_attr_value_scanned(input, true)
                .unwrap_or_else(|_| panic!("XML 1.1 attribute scan failed"));
            assert!(needs_decode);
        }

        for (input, expected) in [("a>", false), ("\u{7f}>", false)] {
            let mut parser = Parser::new(ReaderOptions::default().with_recover(true));
            parser.doc_is_11 = true;
            let (_, needs_decode) = parser
                .read_attr_value_scanned(input, true)
                .unwrap_or_else(|_| panic!("XML 1.1 ASCII attribute scan failed"));
            assert_eq!(needs_decode, expected, "{input:?}");
        }

        let mut parser = Parser::new(ReaderOptions::default());
        parser.doc_is_11 = true;
        let (_, needs_decode) = parser
            .read_attr_value_scanned("'a'", true)
            .unwrap_or_else(|_| panic!("quoted XML 1.1 ASCII scan failed"));
        assert!(!needs_decode);

        let mut parser = Parser::new(ReaderOptions::default());
        assert_error(parser.read_attr_value_scanned("", true));
    }

    #[test]
    fn gamma_dtd_entity_notation_and_default_validation_table() {
        let cases = [
            ("NMTOKEN", "bad?", false),
            ("NMTOKENS", "good bad", true),
            ("IDREF", "name", true),
            ("IDREFS", "good 1bad", false),
            ("(red|green)", "green", true),
            ("(red|green)", "blue", false),
        ];
        for (ty, value, valid) in cases {
            let mut parser = Parser::new(ReaderOptions::default());
            let mut declaration = att_decl(&mut parser, "r", "a", ty);
            declaration.value = Some(Box::from(value));
            parser.att_decls.push(declaration);
            assert_eq!(
                parser.validate_attribute_defaults_legal().is_ok(),
                valid,
                "{ty} {value:?}"
            );
        }

        let mut parser = Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
        assert_error(parser.parse_notation_decl("<!NOTATION n SYSTEM 's'", true));

        let mut parser = Parser::new(ReaderOptions::default());
        parser
            .parse_notation_decl("<!NOTATION n SYSTEM 's'>", true)
            .unwrap_or_else(|_| panic!("first notation failed"));
        parser.pos = 0;
        parser
            .parse_notation_decl("<!NOTATION n SYSTEM 's'>", true)
            .unwrap_or_else(|_| panic!("duplicate notation failed"));
        assert_eq!(parser.notations.len(), 1);
    }

    #[test]
    fn gamma_dtd_entity_fragment_error_kind_is_concrete() {
        let mut parser = Parser::new(ReaderOptions::default());
        parser.pos = 2;
        parser.base_at = 1;
        parser.base_offset = 40;
        parser.line_base = 3;
        parser.column_base = 7;
        parser.prev_base = b'\r';
        parser.entity_budget.set(100);
        let error = concrete_error(parser.parse_dtd_fragment("x\n", "\n<", 0));
        assert!(error.is_malformed_doctype(), "{error:?}");
        assert_eq!(error.position().byte_offset, 1);
        assert_eq!(error.position().line, 5);
        assert_eq!(error.position().column, 1);

        let mut parser = Parser::new(ReaderOptions::default());
        parser.pos = 2;
        parser.base_at = 0;
        parser.base_offset = 40;
        parser.line_base = 3;
        parser.column_base = 7;
        parser.entity_budget.set(100);
        let error = concrete_error(parser.parse_dtd_fragment("xx", "<", 0));
        assert_eq!(error.position().byte_offset, 0);
        assert_eq!(error.position().line, 3);
        assert_eq!(error.position().column, 9);
    }

    #[test]
    fn gamma_dtd_entity_atoms_for_unprefixed_attlist_match() {
        let mut parser = Parser::new(ReaderOptions::default());
        parser
            .parse_attlist_decl("<!ATTLIST r a CDATA #IMPLIED>", true)
            .unwrap_or_else(|_| panic!("ATTLIST failed"));
        assert_eq!(
            parser.att_decls[0].element,
            parser.att_decls[0].element_qname
        );
        assert_ne!(parser.att_decls[0].element, Atom::EMPTY);
    }
}
