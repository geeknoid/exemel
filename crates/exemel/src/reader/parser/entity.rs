//! Entity-reference expansion and text decoding.

use super::Parser;
use super::retry::ScanKind;
use super::scanner::next_decode_trigger;
use super::text_run::{TextRun, TextTrigger};
use crate::Error;
use crate::XmlEvent;
use crate::reader::chars;
use crate::reader::helpers::{
    ParseResult, add, advance, event_into_owned, first_char_len, needs_line_normalization,
    needs_xml11_line_normalization, normalize_line_endings, strip_text_declaration,
};
use crate::reader::parse_failure::ParseFailure;
use crate::reader::scan;
use crate::{XmlText, decode_predefined_entity};
use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem;
use memchr::memmem;

impl Parser {
    pub(super) fn charge_entity_expansion(&self, amount: usize) -> ParseResult<()> {
        let remaining = self
            .entity_budget
            .get()
            .checked_sub(amount)
            .ok_or_else(|| self.err(Error::entity_limit_exceeded))?;
        self.entity_budget.set(remaining);
        Ok(())
    }

    fn push_expanded_char(&self, out: &mut String, c: char) -> ParseResult<()> {
        self.charge_entity_expansion(1)?;
        self.check_decoded_append(out.len(), c.len_utf8())?;
        out.push(c);
        Ok(())
    }

    fn check_decoded_append(&self, current: usize, added: usize) -> ParseResult<()> {
        if current > self.options.max_text_len()
            || added > self.options.max_text_len().saturating_sub(current)
        {
            return Err(self
                .err_ctx(Error::resource_limit, "text length limit exceeded")
                .into());
        }
        Ok(())
    }

    pub(super) fn validate_references_in_attr_raw(&mut self, raw: &str) -> ParseResult<()> {
        let mut i = 0;
        while let Some(rel) = raw[i..].find('&') {
            advance(&mut i, rel);
            let rest = &raw[i + 1..];
            let semi = rest
                .find(';')
                .ok_or_else(|| self.err(Error::invalid_entity_reference))?;
            let ent = &rest[..semi];
            if let Some(num) = ent.strip_prefix('#') {
                chars::decode_numeric_char_ref(num, self.doc_is_11)
                    .ok_or_else(|| self.err_ctx(Error::invalid_entity_reference, ent))?;
            } else if decode_predefined_entity(ent).is_some() {
                // predefined
            } else if !chars::is_valid_name(ent) {
                return Err(self.err_ctx(Error::invalid_entity_reference, ent).into());
            } else {
                self.validate_general_entity_reference(ent, true)?;
            }
            // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
            advance(
                &mut i,
                add(
                    add(
                        // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Advancing one fewer byte resumes at the already-consumed semicolon. The following ampersand search cannot match that semicolon, so it finds the same next reference and validates the same names without changing output. Campaign: 01bbfb8a9dba.")]
                        1, semi,
                    ),
                    // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Advancing one fewer byte resumes at the already-consumed semicolon. The following ampersand search cannot match that semicolon, so it finds the same next reference and validates the same names without changing output. Campaign: 5323846e5151.")]
                    1,
                ),
            );
        }
        Ok(())
    }

    /// `true` if `name` names a declared unparsed (NDATA) entity.
    pub(super) fn is_unparsed_entity(&mut self, name: &str) -> bool {
        let Self {
            unparsed_entities,
            tables,
            ..
        } = self;
        tables
            .unparsed_entities
            .contains(unparsed_entities, name, |(n, _)| n.as_ref())
    }

    /// `true` if `name` names a declared internal general entity.
    pub(super) fn is_internal_entity(&mut self, name: &str) -> bool {
        let Self {
            entities, tables, ..
        } = self;
        tables
            .entities
            .contains(entities, name, |(n, _)| n.as_ref())
    }

    /// The replacement text of the declared internal general entity `name`, if any.
    fn internal_entity_index(&mut self, name: &str) -> Option<usize> {
        let Self {
            entities, tables, ..
        } = self;
        tables.entities.find(entities, name, |(n, _)| n.as_ref())
    }

    /// `true` if `name` was declared in the external subset or an external parameter entity.
    fn is_externally_declared_entity(&mut self, name: &str) -> bool {
        let Self {
            external_general_entities,
            tables,
            ..
        } = self;
        tables
            .external_general_entities
            .contains(external_general_entities, name, |n| n.as_ref())
    }

    /// `true` if `name` names a declared external parsed entity.
    pub(super) fn is_external_entity(&mut self, name: &str) -> bool {
        let Self {
            external_entities,
            tables,
            ..
        } = self;
        tables
            .external_entities
            .contains(external_entities, name, |(n, _, _)| n.as_ref())
    }

    /// The public and system identifiers of the declared external parsed entity `name`, if any.
    fn external_entity_ids(&mut self, name: &str) -> Option<(Option<Box<str>>, Box<str>)> {
        let Self {
            external_entities,
            tables,
            ..
        } = self;
        let idx = tables
            .external_entities
            .find(external_entities, name, |(n, _, _)| n.as_ref())?;
        let (_, public, system) = &external_entities[idx];
        Some((public.clone(), system.clone()))
    }

    pub(super) fn validate_general_entity_reference(
        &mut self,
        name: &str,
        in_attribute: bool,
    ) -> ParseResult<()> {
        if self.is_unparsed_entity(name) {
            return Err(self
                .err_ctx(
                    Error::invalid_entity_reference,
                    "reference to unparsed entity",
                )
                .into());
        }
        if self.is_internal_entity(name) {
            if self.standalone && self.is_externally_declared_entity(name) {
                return Err(self
                    .err_ctx(
                        Error::well_formedness,
                        "reference to externally-declared entity in a standalone document",
                    )
                    .into());
            }
            return Ok(());
        }
        if self.is_external_entity(name) {
            if in_attribute {
                return Err(self
                    .err_ctx(
                        Error::well_formedness,
                        "reference to external entity in attribute value",
                    )
                    .into());
            }
            if self.standalone {
                return Err(self
                    .err_ctx(
                        Error::well_formedness,
                        "reference to external entity in standalone document",
                    )
                    .into());
            }
            return Ok(());
        }
        let external_decls_maybe_unread = self.has_external_subset || self.saw_external_pe;
        if self.standalone
            || (!external_decls_maybe_unread && (self.is_validating() || !self.saw_pe_reference))
        {
            return Err(self.err_ctx(Error::invalid_entity_reference, name).into());
        }
        Ok(())
    }

    #[expect(
        clippy::inline_always,
        reason = "check text limits in the consuming parser path"
    )]
    #[inline(always)]
    pub(super) fn check_text_len(&self, raw: &str) -> ParseResult<()> {
        if raw.len() > self.options.max_text_len() {
            Err(self
                .err_ctx(Error::resource_limit, "text length limit exceeded")
                .into())
        } else {
            Ok(())
        }
    }

    /// Validate a run of character data: length plus the §2.4 constraint that the literal
    /// sequence `]]>` may not appear (it must be written `]]&gt;` outside a CDATA section).
    #[expect(
        clippy::inline_always,
        reason = "keep text limits and the prepared bracket check in the text-event path"
    )]
    #[inline(always)]
    pub(super) fn check_char_data(&self, raw: &str) -> ParseResult<()> {
        self.check_text_len(raw)?;
        if
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Removing the no-right-bracket shortcut runs the full character-data terminator scan on text already known not to contain a right bracket; it cannot find the forbidden terminator. Campaign: ce05d7715f0c.")]
        !self.no_right_bracket
            && memchr::memchr(b']', raw.as_bytes())
                .is_some_and(|at| memmem::find(&raw.as_bytes()[at..], b"]]>").is_some())
        {
            return Err(self
                .err_ctx(Error::well_formedness, "']]>' in character data")
                .into());
        }
        Ok(())
    }

    pub(super) fn normalize_borrowed<'b>(&self, raw: &'b str) -> XmlText<'b> {
        if !self.literal_line_ends && needs_line_normalization(raw, self.doc_is_11) {
            XmlText::Owned(normalize_line_endings(raw, self.doc_is_11).into_boxed_str())
        } else {
            XmlText::Borrowed(raw)
        }
    }

    pub(super) fn decode_value_owned(&mut self, raw: &str) -> ParseResult<String> {
        match self.decode_impl(raw, true)? {
            Cow::Borrowed(s) => Ok(String::from(s)),
            Cow::Owned(s) => Ok(s),
        }
    }

    pub(super) fn decode<'b>(
        &mut self,
        raw: &'b str,
        in_attribute: bool,
    ) -> ParseResult<XmlText<'b>> {
        match self.decode_impl(raw, in_attribute)? {
            Cow::Borrowed(s) => Ok(XmlText::Borrowed(s)),
            Cow::Owned(s) => Ok(XmlText::Owned(s.into_boxed_str())),
        }
    }

    /// Decode a text run with the triggers that [`Parser::scan_text_run`] recorded for it.
    pub(super) fn decode_text_run<'b>(
        &mut self,
        raw: &'b str,
        run: &TextRun,
        triggers: &[TextTrigger],
    ) -> ParseResult<XmlText<'b>> {
        if let (false, Some(_), Some((references, capacity))) =
            (self.doc_is_11, run.first_decode, run.predefined_output)
        {
            if references > self.entity_budget.get() {
                // Match the per-reference path's exhausted quota on a failed run.
                self.entity_budget.set(0);
                return Err(self.err(Error::entity_limit_exceeded).into());
            }
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The preceding references > entity_budget guard returns before this call on exhaustion. The unchanged checked subtraction of exactly references from the unchanged Cell therefore succeeds. Campaign: 93faeec828d5.")]
            self.charge_entity_expansion(references)?;
            let mut text = String::with_capacity(capacity);
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "decode_triggers is called only for XML 1.0 TextRuns whose predefined_output remains Some. The scanner sets this to None for every non-predefined reference, and all predefined references were prepaid together. The fallback handles only validated predefined names and carriage returns, so neither decoding call can fail. Campaign: 1d54af0f42be.")]
            self.decode_triggers(raw, triggers, &mut text)?;
            return Ok(XmlText::Owned(text.into_boxed_str()));
        }
        self.decode(raw, false)
    }

    /// Decode XML 1.0 text whose triggers are all paid for, starting with the recorded
    /// `triggers`. The run past the last recorded trigger is searched as without them.
    fn decode_triggers(
        &mut self,
        raw: &str,
        triggers: &[TextTrigger],
        out: &mut String,
    ) -> ParseResult<()> {
        let mut pos = 0;
        for trigger in triggers {
            let at = trigger.at as usize;
            out.push_str(&raw[pos..at]);
            pos = at + usize::from(trigger.len);
            if trigger.byte == b'\r' && !self.literal_line_ends {
                // `\r\n` is one line ending, not two.
                if raw.as_bytes().get(pos) == Some(&b'\n') {
                    pos += 1;
                }
                out.push('\n');
            } else {
                out.push(char::from(trigger.byte));
            }
        }
        if let Some(offset) = scan::find_byte2(b'&', b'\r', &raw.as_bytes()[pos..]) {
            *out =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "decode_triggers is called only for XML 1.0 TextRuns whose predefined_output remains Some. The scanner sets this to None for every non-predefined reference, and all predefined references were prepaid together. The fallback handles only validated predefined names and carriage returns, so neither decoding call can fail. Campaign: b7d673a0f291.")]
            self.decode_text_from(raw, pos, pos + offset, mem::take(out), true)?;
            return Ok(());
        }
        out.push_str(&raw[pos..]);
        Ok(())
    }

    pub(super) fn decode_impl<'b>(
        &mut self,
        raw: &'b str,
        in_attribute: bool,
    ) -> ParseResult<Cow<'b, str>> {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The XML 1.0 text shortcut and the general decoder use the same ampersand/carriage-return triggers, expansion quota, line-ending rules and output; disabling the shortcut only changes allocation and scanning strategy.")]
        !in_attribute && !self.doc_is_11 {
            // XML 1.0 text acts only on `&` and `\r`.
            return match scan::find_byte2(b'&', b'\r', raw.as_bytes()) {
                Some(first) => self.decode_text(raw, first).map(Cow::Owned),
                None => Ok(Cow::Borrowed(raw)),
            };
        }
        let needs = if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Using the attribute trigger precheck for text only adds conservative tab/LF triggers; the actual decoder still receives the unchanged in_attribute flag and copies these bytes unchanged.")]
        in_attribute {
            // Attribute values are short and need four triggers (`&` plus tab/LF/CR for
            // whitespace normalization), which don't fit a single memchr; a scalar scan is
            // fine at this length.
            raw.bytes()
                .any(|b| b == b'&' || b == b'\t' || b == b'\n' || b == b'\r')
                || (
                    // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Forcing decoding of trigger-free XML 1.1 attributes copies the same bytes; only the owned allocation instead of the borrowed shortcut changes.")]
                    self.doc_is_11 && needs_xml11_line_normalization(raw)
                )
        } else {
            // Text runs can be long; find the first `&` or `\r` in one vectorized pass.
            memchr::memchr2(b'&', b'\r', raw.as_bytes()).is_some()
                || (
                    // #[gamma::skip(logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "These prechecks only add conservative decode candidates; next_decode_trigger still uses the actual XML version and leaves XML 1.0 NEL/LS or trigger-free text unchanged.")]
                    self.doc_is_11 && needs_xml11_line_normalization(raw)
                )
        };
        if !needs {
            if in_attribute {
                self.check_decoded_append(0, raw.len())?;
            }
            return Ok(Cow::Borrowed(raw));
        }
        let mut out = String::with_capacity(
            // #[gamma::skip(iter.min_to_max, tag = "equivalent", reason = "Initial String capacity is a preallocation hint only.")]
            raw.len().min(self.options.max_text_len()),
        );
        // Copy the verbatim spans between triggers in bulk rather than a character at a time: the
        // characters this loop must act on are rare even in a value that contains one.
        let mut pos = 0;
        while let Some(i) = next_decode_trigger(raw, pos, in_attribute, self.doc_is_11) {
            self.check_decoded_append(out.len(), i - pos)?;
            out.push_str(&raw[pos..i]);
            let c = raw[i..]
                .chars()
                .next()
                .expect("a trigger index is a char boundary within `raw`");
            // #[gamma::skip(cond.always_false, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
            if c != '&' {
                self.check_decoded_append(
                    out.len(),
                    // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "After pushing the single normalized byte, the very next check_decoded_append at the next trigger or after the loop immediately checks out.len() > max_text_len and returns the same ResourceLimit error.")]
                    1,
                )?;
            }
            match c {
                '&' => {
                    let rest = &raw[i + 1..];
                    let semi = rest
                        .find(';')
                        .ok_or_else(|| self.err(Error::invalid_entity_reference))?;
                    let ent = &rest[..semi];
                    self.expand_entity(ent, &mut out, 0, &mut Vec::new())?;
                    pos = i + 1 + semi + 1;
                }
                '\r' if self.literal_line_ends => {
                    out.push(if in_attribute { ' ' } else { '\r' });
                    // #[gamma::skip(arith.add_to_mul, literal.int_decrement, stmt.delete_assign, tag = "outofmem", reason = "This mutation exceeded the run's memory budget.")]
                    pos = i + 1;
                }
                '\r' => {
                    // #[gamma::skip(arith.add_to_mul, literal.int_decrement, stmt.delete_assign, tag = "outofmem", reason = "Without advancing past CR, decode_impl repeatedly pushes into out until hitting memory/text limits.")]
                    pos = i + 1;
                    // `\r\n` (and, in XML 1.1, `\r\u{85}`) is one line ending, not two.
                    // #[gamma::skip(assign.add_to_sub, tag = "outofmem", reason = "Stepping backward on CRLF/CR-NEL repeats decoding and grows out without bound.")]
                    match raw[pos..].chars().next() {
                        Some(n @ '\n') => pos += n.len_utf8(),
                        Some(n @ '\u{85}') if self.doc_is_11 => pos += n.len_utf8(),
                        _ => {}
                    }
                    out.push(if in_attribute { ' ' } else { '\n' });
                }
                '\n' | '\t' => {
                    debug_assert!(
                        in_attribute,
                        "only attribute values normalize tabs and newlines"
                    );
                    out.push(' ');
                    // #[gamma::skip(arith.add_to_mul, literal.int_decrement, stmt.delete_assign, tag = "outofmem", reason = "Without advancing past LF/TAB, decode_impl repeatedly pushes into out until hitting memory/text limits.")]
                    pos = i + 1;
                }
                _ => {
                    // `next_decode_trigger` reports no other trigger: what remains is NEL or LS.
                    debug_assert!(
                        self.doc_is_11 && matches!(c, '\u{85}' | '\u{2028}'),
                        "next_decode_trigger returned unsupported {c:?}"
                    );
                    out.push(if in_attribute { ' ' } else { '\n' });
                    // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Without advancing past NEL/LS, decode_impl repeatedly pushes into out until hitting memory/text limits.")]
                    pos = i + c.len_utf8();
                }
            }
        }
        self.check_decoded_append(out.len(), raw.len() - pos)?;
        out.push_str(&raw[pos..]);
        Ok(Cow::Owned(out))
    }

    /// Decode XML 1.0 text whose first `&` or `\r` is at `first`.
    fn decode_text(&mut self, raw: &str, first: usize) -> ParseResult<String> {
        self.decode_text_from(raw, 0, first, String::with_capacity(raw.len()), false)
    }

    /// Append XML 1.0 text from `pos` to `out`, where the next `&` or `\r` is at `trigger`.
    fn decode_text_from(
        &mut self,
        raw: &str,
        mut pos: usize,
        mut trigger: usize,
        mut out: String,
        prepaid: bool,
    ) -> ParseResult<String> {
        let bytes = raw.as_bytes();
        loop {
            out.push_str(&raw[pos..trigger]);
            if bytes[trigger] == b'&' {
                let name_start = trigger + 1;
                let semi = scan::find_byte(b';', &bytes[name_start..])
                    .ok_or_else(|| self.err(Error::invalid_entity_reference))?;
                let ent = &raw[name_start..name_start + semi];
                match decode_predefined_entity(ent) {
                    Some(c) if prepaid => out.push(c),
                    Some(c) => self.push_expanded_char(&mut out, c)?,
                    None => self.expand_entity(ent, &mut out, 0, &mut Vec::new())?,
                }
                pos = name_start + semi + 1;
            } else {
                debug_assert_eq!(
                    bytes[trigger], b'\r',
                    "the remaining trigger is a carriage return"
                );
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "A carriage-return trigger must be consumed or the decoder repeats it forever.")]
                pos =
                    // #[gamma::skip(arith.add_to_mul, assign_value.default, tag = "timeout", reason = "The next decode position must be past the carriage return, not at zero or the same trigger.")]
                    trigger +
                        // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero carriage-return stride repeats the same decode trigger.")]
                        1;
                if self.literal_line_ends {
                    out.push('\r');
                } else {
                    // `\r\n` is one line ending, not two.
                    if bytes.get(pos) == Some(&b'\n') {
                        // #[gamma::skip(assign.add_to_sub, tag = "timeout", reason = "Retreating across CRLF returns to the carriage-return trigger and repeats decoding.")]
                        pos += 1;
                    }
                    out.push('\n');
                }
            }
            match scan::find_byte2(b'&', b'\r', &bytes[pos..]) {
                Some(offset) => trigger = pos + offset,
                None => break,
            }
        }
        out.push_str(&raw[pos..]);
        Ok(out)
    }

    /// Whether a reference name (between `&` and `;`) denotes a general entity, as opposed
    /// to a character reference (`#…`) or one of the five predefined entities.
    fn is_general_entity_name(name: &str) -> bool {
        !name.starts_with('#') && decode_predefined_entity(name).is_none()
    }

    /// Length of the text run starting at `rest`, ending at the next `<` or the next general
    /// entity reference. Character references and predefined entities are folded into the
    /// run (skipped over) so they remain part of the surrounding `Text` event.
    #[expect(
        clippy::inline_always,
        reason = "keep undecoded text-run bounds in the event dispatcher"
    )]
    #[inline(always)]
    #[cfg(test)]
    pub(super) fn text_run(rest: &str) -> (usize, bool) {
        Self::text_run_with_reference_boundaries(rest, false)
    }

    #[inline]
    pub(super) fn text_run_with_reference_boundaries(
        rest: &str,
        preserve_references: bool,
    ) -> (usize, bool) {
        let run = Self::scan_text_run(rest, preserve_references, |_, _, _| {});
        (run.len, run.first_decode.is_some())
    }

    #[expect(
        clippy::inline_always,
        reason = "keep undecoded text runs in the consuming parser fast path"
    )]
    #[inline(always)]
    pub(super) fn scan_text_run(
        rest: &str,
        preserve_references: bool,
        mut record: impl FnMut(usize, usize, char),
    ) -> TextRun {
        let bytes = rest.as_bytes();
        let mut i = 0;
        let mut first_decode = None;
        let mut predefined =
            // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Disabling the prepaid predefined-reference optimization uses the same per-reference decoder and quota; failed runs exhaust the same quota and successful runs emit the same text.")]
            Some((0, 0));
        while bytes.get(i).is_some() {
            // Find markup, references, and line endings together. The caller can then skip
            // `decode`'s second search when this run contains neither `&` nor `\r`.
            let Some(off) = memchr::memchr3(b'<', b'&', b'\r', &bytes[i..]) else {
                return TextRun::new(rest.len(), first_decode, predefined);
            };
            i += off;
            match bytes[i] {
                b'<' => return TextRun::new(i, first_decode, predefined),
                b'\r' => {
                    first_decode.get_or_insert(i);
                    if let Some((_, saved)) = &mut predefined {
                        if
                        // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, relational.eq_to_ne, tag = "equivalent", reason = "This count only sizes the output allocation; decode_triggers independently checks and folds the actual CRLF bytes, and an extra saved byte cannot exceed the source length.")]
                        bytes.get(
                            // #[gamma::skip(arith.add_to_mul, tag = "equivalent", reason = "This CRLF probe only estimates output capacity; decode_triggers independently folds actual CRLF bytes.")]
                            i +
                                // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "This lookahead only estimates output capacity; actual CRLF decoding uses the unchanged raw bytes.")]
                                1) ==
                            // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Disabling this capacity-saving estimate does not change actual CRLF decoding.")]
                            Some(&b'\n')
                        {
                            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "saved only sizes the output allocation; actual CRLF decoding is independent.")]
                            *saved +=
                                // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "saved only sizes the output allocation; actual CRLF decoding is independent.")]
                                1;
                        }
                        record(i, i + 1, '\r');
                    }
                    // #[gamma::skip(stmt.delete_assign, assign.add_to_sub, tag = "timeout", reason = "The CR scanner must advance after recording this line ending.")]
                    i +=
                        // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero CR stride repeats the same line ending.")]
                        1;
                    continue;
                }
                _ => {}
            }
            debug_assert_eq!(bytes[i], b'&', "the remaining trigger is a reference");
            if preserve_references {
                return TextRun::new(i, first_decode, predefined);
            }
            let after = &rest[i + 1..];
            // Predefined names cannot contain markup. Numeric references still need the
            // bounded markup check before they can be folded into this text run.
            let skip = match scan::find_byte(b';', after.as_bytes()) {
                Some(s) => {
                    let name = &after[..s];
                    if let Some(ch) = decode_predefined_entity(name) {
                        Some((
                            s,
                            // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Disabling the predefined-reference shortcut uses the same ordinary reference decoder and expansion budget.")]
                            Some(ch),
                        ))
                    } else if name.starts_with('#') && !name.as_bytes().contains(&b'<') {
                        Some((s, None))
                    } else {
                        None
                    }
                }
                _ => None,
            };
            match skip {
                Some((s, decoded)) => {
                    first_decode.get_or_insert(i);
                    if let Some(ch) = decoded {
                        if let Some((references, saved)) = &mut predefined {
                            *references += 1;
                            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "saved only sizes the output allocation; recorded triggers still decode the same reference.")]
                            *saved +=
                                // #[gamma::skip(arith.add_to_mul, arith.add_to_sub, tag = "equivalent", reason = "This estimate only changes the output allocation capacity; recorded trigger extents and expansion charges are unchanged.")]
                                s +
                                    // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "This estimate only changes the output allocation capacity; recorded trigger extents are unchanged.")]
                                    1;
                            record(i, i + s + 2, ch);
                        }
                    } else {
                        predefined = None;
                    }
                    // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The entity reference scanner must consume the recognized reference.")]
                    advance(
                        &mut i,
                        add(
                            add(
                                // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "A one-byte earlier resume lands on the reference's semicolon, which is not a scan trigger and is consumed by the next memchr search.")]
                                1, s,
                            ),
                            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "A one-byte earlier resume lands on the reference's semicolon, which is not a scan trigger and is consumed by the next memchr search.")]
                            1,
                        ),
                    );
                }
                None => return TextRun::new(i, first_decode, predefined),
            }
        }
        TextRun::new(rest.len(), first_decode, predefined)
    }

    #[cfg(test)]
    pub(super) fn text_run_len(rest: &str) -> usize {
        Self::text_run(rest).0
    }

    /// Whether the `&` at the current position begins a general entity reference (rather than
    /// a character reference or predefined entity). `Err(NeedMore)` if the reference is not
    /// yet fully buffered.
    pub(super) fn is_general_ref_start(&self, input: &str, complete: bool) -> ParseResult<bool> {
        let after = &self.rest(input)[1..];
        match memchr::memchr(b';', after.as_bytes()) {
            // A `<` before the `;` means this `&` cannot start a reference. Only scan up to
            // the `;` so text scanning stays linear.
            Some(s) => {
                if after.as_bytes()[
                // #[gamma::skip(range.exclusive_to_inclusive, tag = "equivalent", reason = "Including the already located semicolon in the less-than probe cannot introduce a less-than byte. Campaign: 1b37c6081bae.")]
                ..s]
                    .contains(&b'<')
                {
                    Ok(false)
                } else {
                    Ok(Self::is_general_entity_name(&after[..s]))
                }
            }
            // No `;` yet: a `<` first rules out a reference; otherwise more input may follow.
            None => {
                if complete || after.as_bytes().contains(&b'<') {
                    Ok(false)
                } else {
                    self.check_text_len(self.rest(input))?;
                    self.wait_for_scan(input, self.pos, ScanKind::Reference);
                    Err(ParseFailure::NeedMore)
                }
            }
        }
    }

    /// Expand a general entity reference encountered in element content, queuing its events.
    /// Consumes the `&name;` at the current position. Returns `Ok(())`; the caller serves
    /// `self.pending`.
    pub(super) fn expand_general_entity_in_content(&mut self, input: &str) -> ParseResult<()> {
        let after = &self.rest(input)[1..];
        let semi =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Each production caller invokes this helper only after is_general_ref_start returned true on the unchanged input/cursor. That probe proves a terminating semicolon exists. Campaign: 9c8f7c46e7d8.")]
        after.find(';').ok_or(ParseFailure::NeedMore)?;
        let name = &after[..semi];
        if !chars::is_valid_name(name) {
            return Err(self.err(Error::invalid_entity_reference).into());
        }
        self.bump(1 + semi + 1);
        let mut events = mem::take(&mut self.entity_events);
        let res = self.expand_general_entity(name, &mut events);
        if res.is_ok() {
            #[expect(
                clippy::iter_with_drain,
                reason = "draining keeps the capacity of the reused buffer"
            )]
            self.pending.extend(events.drain(..));
        } else {
            events.clear();
        }
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "The taken entity_events Vec is drained into pending on success and cleared on error. Not restoring the empty reusable Vec loses only allocation capacity. Campaign: bc63d01916df.")]
        self.entity_events = events;
        res
    }

    pub(super) fn expand_general_entity_events_at_current(
        &mut self,
        input: &str,
    ) -> ParseResult<Vec<crate::reader::entity_event::EntityEvent>> {
        let after = &self.rest(input)[1..];
        let semi =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Each production caller invokes this helper only after is_general_ref_start returned true on the unchanged input/cursor. That probe proves a terminating semicolon exists. Campaign: 877adae23eb1.")]
        after.find(';').ok_or(ParseFailure::NeedMore)?;
        let name = &after[..semi];
        if !chars::is_valid_name(name) {
            return Err(self.err(Error::invalid_entity_reference).into());
        }
        self.bump(1 + semi + 1);
        let mut events = Vec::new();
        let res = self.expand_general_entity(name, &mut events);
        res?;
        Ok(events)
    }

    /// Resolve a general entity `name` and append its re-parsed events to `out`. Handles
    /// internal entities (re-parsed as content), external entities (read via the resolver,
    /// otherwise skipped in non-validating mode), and undeclared entities (a WFC error only
    /// when the processor has definitely seen every declaration).
    pub(super) fn expand_general_entity(
        &mut self,
        name: &str,
        out: &mut Vec<crate::reader::entity_event::EntityEvent>,
    ) -> ParseResult<()> {
        if self.entity_stack.contains(name) {
            return Err(self
                .err_ctx(
                    Error::invalid_entity_reference,
                    "recursive entity reference",
                )
                .into());
        }
        if self.is_unparsed_entity(name) {
            return Err(self
                .err_ctx(
                    Error::invalid_entity_reference,
                    "reference to unparsed entity",
                )
                .into());
        }
        if let Some(index) = self.internal_entity_index(name) {
            // WFC (§2.9): a standalone document may not reference an entity declared only in
            // the external subset or an external parameter entity.
            if self.standalone && self.is_externally_declared_entity(name) {
                return Err(self
                    .err_ctx(
                        Error::well_formedness,
                        "reference to externally-declared entity in a standalone document",
                    )
                    .into());
            }
            // The replacement text is copied into a reused buffer because re-parsing it needs
            // the parser mutably.
            let mut value = mem::take(&mut self.entity_text);
            value.clear();
            let result = self
                .include_entity_char_refs_into(&self.entities[index].1, true, &mut value)
                .and_then(|()| self.collect_entity_events_with_line_ends(&value, name, out, true));
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "The next internal-entity expansion clears this reusable string before filling it; dropping the cache only loses retained allocation capacity, never replacement text or events.")]
            self.entity_text = value;
            return result;
        }
        if let Some((public, system)) = self.external_entity_ids(name) {
            // A reference to an external entity in a standalone document is a WFC error.
            if self.standalone {
                return Err(self
                    .err_ctx(
                        Error::well_formedness,
                        "reference to external entity in standalone document",
                    )
                    .into());
            }
            let resolved = self.resolve_external(public.as_deref(), &system)?;
            if let Some(text) = resolved {
                self.check_entity_version(&text)?;
                // An external parsed entity may begin with a text declaration; validate and
                // skip it, then re-parse the body as content.
                let body = strip_text_declaration(&text)
                    .map_err(|msg| self.err_ctx(Error::well_formedness, msg))?;
                // The literal characters of an external entity must be legal `Char`s for the
                // entity's own version, excluding the XML 1.1 RestrictedChars (which must be
                // written as references). Character references within the body are expanded
                // later, so restricted characters produced that way are still allowed.
                let entity_is_11 = self.doc_is_11;
                if body
                    .chars()
                    .any(|c| !chars::is_legal_literal_char(c, entity_is_11))
                {
                    return Err(self
                        .err_ctx(
                            Error::well_formedness,
                            "illegal character in external entity",
                        )
                        .into());
                }
                let start = out.len();
                self.collect_entity_events_with_line_ends(body, name, out, false)?;
                let origin = Self::origin_uri(&mut self.entity_origin_uris, &system);
                let mut depth = 0usize;
                for event in &mut out[start..] {
                    match &event.event {
                        XmlEvent::StartElement { .. } => {
                            if depth == 0 && event.base_uri.is_none() {
                                event.base_uri = Some(Arc::clone(&origin));
                            }
                            depth += 1;
                        }
                        XmlEvent::EndElement { .. } => depth -= 1,
                        XmlEvent::ProcessingInstruction { .. }
                            if depth == 0 && event.base_uri.is_none() =>
                        {
                            event.base_uri = Some(Arc::clone(&origin));
                        }
                        _ => {}
                    }
                }
            }
            // Without a resolver a non-validating processor need not include the entity.
            self.charge_entity_expansion(1)?;
            return Ok(());
        }
        // Undeclared entity. It is a fatal error unless declarations may be hiding in
        // markup the processor need not have read (§4.1 Entity Declared): an external subset
        // or external parameter entity always relaxes the rule; an internal parameter-entity
        // reference relaxes it for a non-validating processor only.
        let external_decls_maybe_unread = self.has_external_subset || self.saw_external_pe;
        if self.standalone
            || (!external_decls_maybe_unread && (self.is_validating() || !self.saw_pe_reference))
        {
            return Err(self.err_ctx(Error::invalid_entity_reference, name).into());
        }
        self.charge_entity_expansion(1)?;
        Ok(())
    }

    /// Re-parse a general entity's replacement text as a balanced content fragment, returning
    /// its events. The replacement must match the `content` production on its own (WFC:
    /// Parsed Entities must be well-formed), so a leading end tag underflows and an unclosed
    /// element at the end is rejected.
    fn collect_entity_events(
        &mut self,
        replacement: &str,
        ent_name: &str,
        out: &mut Vec<crate::reader::entity_event::EntityEvent>,
    ) -> ParseResult<()> {
        self.charge_entity_expansion(replacement.len().max(1))?;
        if self.entity_stack.len() >= self.options.max_entity_depth() {
            return Err(self.err(Error::entity_limit_exceeded).into());
        }
        for c in replacement.chars() {
            if !chars::is_char(c, self.doc_is_11) {
                return Err(self
                    .err_ctx(Error::well_formedness, "illegal character in entity")
                    .into());
            }
        }

        // Save the cursor and parse the fragment at the current inclusion point. The
        // replacement text must be balanced on its own, but validation and namespaces are
        // those of the including context.
        let saved_pos = self.pos;
        let saved_line_base = self.line_base;
        let saved_column_base = self.column_base;
        let saved_prev_base = self.prev_base;
        let saved_base_at = self.base_at;
        let saved_base = self.base_offset;
        let saved_inclusion_memo = self.inclusion_memo.take();
        // Entity end tags are constrained by `parse_end_tag_above` to the suffix opened by this
        // replacement text. Therefore `open` and `ns_stack` can only gain a temporary suffix, and
        // the only in-place mutation below that boundary is appending child names to the current
        // validation frame.
        let base_open_len = self.open.len();
        let base_ns_len = self.ns_stack.len();
        let saved_depth = self.depth;
        let saved_pending_end = self.pending_end.take();
        let base_pending_len = self.pending.len();
        let base_validation_len = self.validation_stack.len();
        let base_validation_children_len = self.current_validation_children_len();
        let base_ids_declared_len = self.ids_declared.len();
        let base_idrefs_len = self.idrefs.len();
        let saved_xml_space = self.xml_space;

        self.reset_entity_position();
        self.entity_stack.push(ent_name);

        // Resolved here rather than at the event boundary: this is the last point at which
        // the replacement text the offset refers to is in scope.
        let result = self
            .collect_entity_loop(replacement, base_open_len, out)
            .map_err(|failure| self.resolve_failure(replacement, failure));

        self.entity_stack.pop();
        self.pos = saved_pos;
        self.line_base = saved_line_base;
        self.column_base = saved_column_base;
        self.prev_base = saved_prev_base;
        self.base_at = saved_base_at;
        self.base_offset = saved_base;
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "The fragment never computes a DTD inclusion memo; retaining None after restoring every outer coordinate recomputes the same inclusion position.")]
        self.inclusion_memo = saved_inclusion_memo;
        self.pending_end = saved_pending_end;

        if result.is_err() {
            debug_assert!(
                self.open.len() >= base_open_len,
                "a failed fragment cannot close outer elements"
            );
            debug_assert!(
                self.ns_stack.len() >= base_ns_len,
                "a failed fragment cannot pop outer namespace scopes"
            );
            debug_assert!(
                self.validation_stack.len() >= base_validation_len,
                "a failed fragment cannot pop outer validation frames"
            );
            self.open.truncate(base_open_len);
            self.ns_pop(self.ns_stack.len() - base_ns_len);
            self.depth = saved_depth;
            self.validation_stack.truncate(base_validation_len);
            if let (Some(frame), Some(children_len)) = (
                self.validation_stack.last_mut(),
                base_validation_children_len,
            ) {
                frame.children.truncate(children_len);
            }
            self.truncate_declared_ids(base_ids_declared_len);
            self.idrefs.truncate(base_idrefs_len);
            self.truncate_entity_pending(base_pending_len);
        } else {
            debug_assert_eq!(
                self.open.len(),
                base_open_len,
                "a parsed fragment closes every element it opens"
            );
            debug_assert_eq!(
                self.depth, saved_depth,
                "a parsed fragment restores the element depth"
            );
            debug_assert_eq!(
                self.ns_stack.len(),
                base_ns_len,
                "a parsed fragment pops every namespace scope it pushes"
            );
            debug_assert_eq!(
                self.validation_stack.len(),
                base_validation_len,
                "a parsed fragment pops every validation frame it pushes"
            );
        }
        self.xml_space = saved_xml_space;

        result
    }

    /// Re-parse entity text with `literal_line_ends` set for the duration, so a carriage
    /// return in an internal entity's replacement text (which can only come from `&#13;`)
    /// stays data, while one in an external entity is a line end.
    fn collect_entity_events_with_line_ends(
        &mut self,
        replacement: &str,
        ent_name: &str,
        out: &mut Vec<crate::reader::entity_event::EntityEvent>,
        literal_line_ends: bool,
    ) -> ParseResult<()> {
        let saved = mem::replace(&mut self.literal_line_ends, literal_line_ends);
        let result = self.collect_entity_events(replacement, ent_name, out);
        self.literal_line_ends = saved;
        result
    }

    #[cfg(test)]
    pub(super) fn collect_entity_events_vec(
        &mut self,
        replacement: &str,
        ent_name: &str,
    ) -> ParseResult<Vec<crate::reader::entity_event::EntityEvent>> {
        let mut out = Vec::new();
        self.collect_entity_events(replacement, ent_name, &mut out)?;
        Ok(out)
    }

    fn current_validation_children_len(&self) -> Option<usize> {
        self.validation_stack
            .last()
            .map(|frame| frame.children.len())
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "base_offset was set to the zero entity-local cursor immediately above"
    )]
    fn reset_entity_position(&mut self) {
        // Positions inside a general entity are relative to its replacement text, which starts
        // its own line one, column one.
        self.pos = 0;
        self.line_base = 1;
        self.column_base = 1;
        self.base_offset = self.pos;
        self.prev_base = self.base_offset as u8;
        self.base_at = self.pos;
    }

    fn truncate_entity_pending(&mut self, len: usize) {
        self.pending.truncate(len);
    }

    /// The shared base URI of the external resource at `uri`, for an event that it produced.
    pub(super) fn origin_uri(origins: &mut BTreeSet<Arc<str>>, uri: &str) -> Arc<str> {
        if let Some(origin) = origins.get(uri) {
            return Arc::clone(origin);
        }
        let origin: Arc<str> = uri.into();
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Dec10:79122fe44c54 Skipping the URI Arc cache insertion only allocates another equal URI Arc later; origin text, resolution, and resource/error semantics are unchanged.")]
        origins.insert(Arc::clone(&origin));
        origin
    }

    pub(super) fn pop_pending_event(&mut self) -> Option<XmlEvent<'static>> {
        let event = self.pending.pop_front()?;
        self.event_base_uri = event.base_uri;
        Some(event.event)
    }

    fn collect_entity_loop(
        &mut self,
        repl: &str,
        base_open_len: usize,
        out: &mut Vec<crate::reader::entity_event::EntityEvent>,
    ) -> ParseResult<()> {
        loop {
            if let Some((n, e)) = self.pending_end.take() {
                self.close_element_scope()?;
                out.push(
                    XmlEvent::EndElement {
                        name: n,
                        expanded: e,
                    }
                    .into(),
                );
            }
            let Some(b) = self.cur(repl) else {
                if self.open.len() != base_open_len {
                    return Err(self
                        .err_ctx(
                            Error::well_formedness,
                            "unclosed element in entity replacement text",
                        )
                        .into());
                }
                return Ok(());
            };
            let ev = if b == b'<' {
                match repl.as_bytes().get(self.pos + 1).copied() {
                    Some(b'?') => self.parse_pi(repl, true)?,
                    Some(b'!') => {
                        if self.starts_with(repl, "<!--") {
                            self.parse_comment(repl, true)?
                        } else if self.starts_with(repl, "<![CDATA[") {
                            self.parse_cdata(repl, true)?
                        } else {
                            return Err(self
                                .err_ctx(
                                    Error::well_formedness,
                                    "markup declaration in entity content",
                                )
                                .into());
                        }
                    }

                    Some(b'/') => {
                        if self.open.len() <= base_open_len {
                            return Err(self
                                .err_ctx(
                                    Error::well_formedness,
                                    "unbalanced end tag in entity replacement text",
                                )
                                .into());
                        }
                        match self.parse_end_tag_above(repl, true, base_open_len)? {
                            Some(event) => event,
                            None => continue,
                        }
                    }
                    Some(_) => self.parse_start_tag(repl, true)?,
                    None => return Err(self.err(Error::unexpected_eof).into()),
                }
            } else if b == b'&' &&
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "With complete=true the reference-start probe returns Ok(true/false) on every path; its only fallible waiting/limit path requires incomplete input.")]
                self.is_general_ref_start(repl, true)?
            {
                let after = &self.rest(repl)[1..];
                let semi =
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The preceding complete reference-start probe returns true only after finding this same semicolon, so ok_or cannot fail.")]
                    after.find(';').ok_or(ParseFailure::NeedMore)?;
                let sub = &after[..semi];
                if !chars::is_valid_name(sub) {
                    return Err(self.err(Error::invalid_entity_reference).into());
                }
                self.bump(1 + semi + 1);
                self.expand_general_entity(sub, out)?;
                continue;
            } else {
                self.parse_text(repl, true)?
            };
            out.push(event_into_owned(ev).into());
        }
    }

    /// Expand parameter-entity references in an entity's literal value (included in literal,
    /// §4.4.5). Replacement text is processed in place of its reference, so the references it
    /// holds are expanded too. Internal PEs use their stored replacement text; external PEs are
    /// read via the resolver (their text declaration, if any, is stripped), and one whose text
    /// is unavailable contributes nothing. Undeclared PEs are left verbatim.
    pub(super) fn expand_entity_value_pes(&mut self, raw: &str) -> ParseResult<String> {
        let mut out = String::with_capacity(raw.len());
        self.expand_entity_value_pes_into(raw, 0, &mut out)?;
        Ok(out)
    }

    /// Scan a parameter-entity reference name following `%`, stopping at `;`, the first
    /// non-`NameChar`, or once the name exceeds `max_name_len`.
    fn scan_pe_ref_name(&self, rest: &str) -> Option<usize> {
        let limit = self.options.max_name_len();
        for (idx, c) in rest.char_indices() {
            if c == ';' {
                return (idx > 0).then_some(idx);
            }
            if idx >= limit {
                return None;
            }
            if idx == 0 {
                if !chars::is_name_start(c) {
                    return None;
                }
            } else if !chars::is_name_char(c) {
                return None;
            }
        }
        None
    }

    /// Scan a numeric character reference body following `&` (must begin with `#`), stopping at
    /// `;`, `&`, or once the scan exceeds the bounded length.
    fn scan_char_ref_semi(&self, rest: &str) -> Option<usize> {
        let after_hash = rest.strip_prefix('#')?;
        let limit = self.options.max_name_len().max(16);
        for (idx, c) in after_hash.char_indices() {
            if c == ';' {
                return Some(1 + idx);
            }
            if c == '&' || idx >= limit {
                return None;
            }
        }
        None
    }

    #[rustfmt::skip]
    fn expand_entity_value_pes_into(&mut self, raw: &str, depth: usize, out: &mut String) -> ParseResult<()> {
        if depth > self.options.max_entity_depth() {
            return Err(self.err(Error::entity_limit_exceeded).into());
        }
        let bytes = raw.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%'
                && let Some(rel) = self.scan_pe_ref_name(&raw[i + 1..])
            {
                let name = &raw[i + 1..i + 1 + rel];
                if let Some(value) = self.param_entity_value(name) {
                    self.charge_entity_expansion(value.len())?;
                    self.charge_dtd_work(value.len())?;
                    self.expand_entity_value_pes_into(&value, depth + 1, out)?;
                } else if let Some((public, system)) = self.external_param_entity_id(name) {
                    if let Some(text) = self.resolve_external(public.as_deref(), &system)? {
                        let body = self.external_param_entity_literal_text(&text)?;
                        self.expand_entity_value_pes_into(&body, depth + 1, out)?;
                    }
                } else {
                    out.push_str(&raw[i..=i + 1 + rel]);
                } advance(&mut i, 1 + rel + 1);
                continue;
            }
            let len = first_char_len(&raw[i..]);
            out.push_str(&raw[i..i + len]);
            // #[gamma::skip(stmt.delete_call, tag = "outofmem", reason = "PE replacement expansion must consume copied characters or append the same character indefinitely.")]
            advance(&mut i, len);
        }
        Ok(())
    }

    /// Construct an entity's replacement text (§4.5): normalize line endings and replace
    /// character references with the referenced character, while leaving general-entity and
    /// parameter-entity references verbatim for expansion when the entity is used.
    pub(super) fn build_entity_replacement(&self, raw: &str) -> ParseResult<Box<str>> {
        let normalized = if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Without line endings requiring normalization, normalize_line_endings copies the identical replacement text.")]
        needs_line_normalization(raw, self.doc_is_11) {
            normalize_line_endings(raw, self.doc_is_11)
        } else {
            String::from(raw)
        };
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Without ampersands the fallback loop copies every normalized character unchanged.")]
        !normalized.contains('&') {
            return Ok(normalized.into_boxed_str());
        }
        let mut out = String::with_capacity(normalized.len());
        let mut it = normalized.char_indices().peekable();
        while let Some((idx, c)) = it.next() {
            if c != '&' {
                out.push(c);
                continue;
            }
            let rest = &normalized[idx + 1..];
            if let Some(semi) = self.scan_char_ref_semi(rest)
                && let Some(digits) = rest[..semi].strip_prefix('#')
            {
                let _ = chars::decode_numeric_char_ref(digits, self.doc_is_11)
                    .ok_or_else(|| self.err_ctx(Error::invalid_entity_reference, &rest[..semi]))?;
                out.push_str(&normalized[idx..=idx + 1 + semi]);
                let consume_to = idx + 1 + semi + 1;
                while let Some(&(j, _)) = it.peek() {
                    if j < consume_to {
                        // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The iterator must consume each character inside the reference.")]
                        it.next();
                    } else {
                        // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "timeout", reason = "Peeking beyond the reference must leave this loop without repeating the same character.")]
                        break;
                    }
                }
                continue;
            }
            // A general-entity or parameter-entity reference is left verbatim.
            out.push('&');
        }
        Ok(out.into_boxed_str())
    }

    /// The text of an external parameter entity included in a literal, without its text
    /// declaration and with §2.11 end-of-line normalization applied.
    fn external_param_entity_literal_text<'t>(&self, text: &'t str) -> ParseResult<Cow<'t, str>> {
        self.check_entity_version(text)?;
        let body = strip_text_declaration(text)
            .map_err(|msg| self.err_ctx(Error::well_formedness, msg))?;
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
        self.charge_dtd_work(body.len())?;
        Ok(body)
    }

    /// Expand character references in an entity's stored replacement text to their characters.
    ///
    /// When `preserve_line_separators` is set (the general-entity content path), a reference to
    /// NEL (U+0085) or LSEP (U+2028) is left verbatim so the subsequent content re-parse decodes
    /// it via `expand_entity` without applying §2.11 end-of-line normalization — such a character
    /// is character data, not an ignorable line ending (W3C ibm-1-1-valid-P46-ibm46i01/i02).
    #[cfg(test)]
    pub(super) fn include_entity_char_refs(
        &self,
        replacement: &str,
        preserve_line_separators: bool,
    ) -> ParseResult<String> {
        let mut out = String::with_capacity(replacement.len());
        self.include_entity_char_refs_into(replacement, preserve_line_separators, &mut out)?;
        Ok(out)
    }

    /// Append `replacement` with its character references replaced (see
    /// [`Self::include_entity_char_refs`]) to `out`.
    fn include_entity_char_refs_into(
        &self,
        replacement: &str,
        preserve_line_separators: bool,
        out: &mut String,
    ) -> ParseResult<()> {
        self.include_char_refs_into(
            replacement,
            |ch| preserve_line_separators && matches!(ch, '\u{85}' | '\u{2028}'),
            out,
        )
    }

    /// Expand character references in a parameter entity's literal value to their characters.
    ///
    /// A reference to U+0001 or U+0002 (XML 1.1) is left verbatim: those characters mark
    /// parameter-entity boundaries while DTD markup is expanded, and the reference is decoded
    /// where the replacement text is finally used.
    pub(super) fn include_param_entity_char_refs(&self, value: &str) -> ParseResult<String> {
        let mut out = String::with_capacity(value.len());
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec10:d40c2950f701 Its sole production caller has just built and validated the entity replacement with build_entity_replacement. Numeric references in this same value are already valid, and include_char_refs_into has no quota failure; this repeat cannot return Err.")]
        self.include_char_refs_into(value, |ch| matches!(ch, '\u{1}' | '\u{2}'), &mut out)?;
        Ok(out)
    }

    /// Append `replacement` to `out` with each valid character reference replaced by its
    /// character, except that a reference to a character for which `keep` holds is copied
    /// verbatim.
    fn include_char_refs_into(
        &self,
        replacement: &str,
        keep: impl Fn(char) -> bool,
        out: &mut String,
    ) -> ParseResult<()> {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Without a numeric-reference opener the fallback loop copies every replacement character unchanged.")]
        !scan::contains_pair(replacement.as_bytes(), b'&', b'#') {
            out.push_str(replacement);
            return Ok(());
        }
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Omitting String::reserve changes allocation timing only; the same subsequent push and push_str operations grow the string and preserve every byte. Campaign: 6c1b3140b992.")]
        out.reserve(replacement.len());
        let mut it = replacement.char_indices().peekable();
        while let Some((idx, c)) = it.next() {
            if c != '&' {
                out.push(c);
                continue;
            }
            let rest = &replacement[idx + 1..];
            if let Some(semi) = self.scan_char_ref_semi(rest)
                && let Some(digits) = rest[..semi].strip_prefix('#')
            {
                let ch = chars::decode_numeric_char_ref(digits, self.doc_is_11)
                    .ok_or_else(|| self.err_ctx(Error::invalid_entity_reference, &rest[..semi]))?;
                let consume_to = idx + 1 + semi + 1;
                if keep(ch) {
                    out.push_str(&replacement[idx..consume_to]);
                } else {
                    out.push(ch);
                }
                while let Some(&(j, _)) = it.peek() {
                    if j < consume_to {
                        // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
                        it.next();
                    } else {
                        // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
                        break;
                    }
                }
                continue;
            }
            out.push('&');
        }
        Ok(())
    }

    #[expect(
        clippy::too_many_lines,
        reason = "entity expansion handles all XML reference forms in one scanner"
    )]
    pub(super) fn expand_entity(
        &mut self,
        ent: &str,
        out: &mut String,
        depth: usize,
        stack: &mut Vec<String>,
    ) -> ParseResult<()> {
        if depth > self.options.max_entity_depth() {
            return Err(self.err(Error::entity_limit_exceeded).into());
        }
        if let Some(rest) = ent.strip_prefix('#') {
            // CharRef ::= '&#' [0-9]+ ';' | '&#x' [0-9a-fA-F]+ ';' - the hex marker is a
            // lowercase `x` only.
            let c = chars::decode_numeric_char_ref(rest, self.doc_is_11)
                .ok_or_else(|| self.err_ctx(Error::invalid_entity_reference, ent))?;
            // A character reference in an entity's replacement text was *baked* to its literal
            // character when the replacement text was built (§4.5). Re-processed in an attribute
            // value (depth > 0), a resulting `<` or `&` is a markup delimiter with no valid
            // interpretation and is not well-formed (XML WFC "No < in Attribute Values"; xmlconf
            // not-wf-sa-115 `&#38;`). A general-entity reference such as `&amp;` is *bypassed* by
            // §4.5 and handled below, so it may still legally denote literal-`&` data.
            if depth > 0 && matches!(c, '<' | '&') {
                return Err(self
                    .err_ctx(
                        Error::well_formedness,
                        "markup delimiter in attribute value from entity replacement",
                    )
                    .into());
            }
            // A character reference nested inside an entity's replacement text (depth > 0, only
            // reachable in attribute-value expansion) was baked to a literal character when the
            // replacement text was built (§4.5); attribute-value normalization (§3.3.3) then
            // turns such a literal white-space character into a space. A character reference
            // *directly* in the attribute literal (depth 0) is exempt and keeps its character.
            let c = if depth > 0 && matches!(c, '\t' | '\n' | '\r') {
                ' '
            } else {
                c
            };
            return self.push_expanded_char(out, c);
        }
        match ent.as_bytes() {
            // WFC "No < in Attribute Values": the replacement text of an entity referenced
            // (directly or indirectly) in an attribute value must not contain a `<`, so a nested
            // `&lt;` is an error. A nested `&amp;` is fine — it denotes a literal `&` *data*
            // character, which is permitted in an attribute value (XSTS IRI/iri-001, whose regex
            // entities embed `&amp;` from RFC 3986 sub-delims).
            [b'l', b't'] if depth > 0 => {
                return Err(self
                    .err_ctx(
                        Error::well_formedness,
                        "markup delimiter in attribute value from entity replacement",
                    )
                    .into());
            }
            [b'l', b't'] => return self.push_expanded_char(out, '<'),
            [b'g', b't'] => return self.push_expanded_char(out, '>'),
            [b'a', b'm', b'p'] => return self.push_expanded_char(out, '&'),
            [b'a', b'p', b'o', b's'] => return self.push_expanded_char(out, '\''),
            [b'q', b'u', b'o', b't'] => return self.push_expanded_char(out, '"'),
            _ => {}
        }
        // This path expands general entity references in attribute values (content
        // references are re-parsed separately). References to unparsed or external entities
        // are forbidden in attribute values, and a standalone document may not reference an
        // entity declared only in the external subset.
        if self.is_unparsed_entity(ent) {
            return Err(self
                .err_ctx(
                    Error::invalid_entity_reference,
                    "reference to unparsed entity",
                )
                .into());
        }
        if self.is_external_entity(ent) {
            return Err(self
                .err_ctx(
                    Error::well_formedness,
                    "reference to external entity in attribute value",
                )
                .into());
        }
        if self.standalone && self.is_externally_declared_entity(ent) {
            return Err(self
                .err_ctx(
                    Error::well_formedness,
                    "reference to externally-declared entity in a standalone document",
                )
                .into());
        }
        // WFC "No Recursion" (XML §4.1): a parsed entity must not reference itself directly or
        // indirectly. Detecting the cycle here (rather than letting the depth guard fire) reports
        // the spec-cited cause instead of an incidental resource-limit error (xmlconf not-wf-sa-075,
        // 079, 080 — the `e1→e2→e3→e1` cycle).
        if stack.iter().any(|s| s.as_str() == ent) {
            return Err(self.err_ctx(Error::invalid_entity_reference, ent).into());
        }
        // Charge every general entity expansion step regardless of whether it emits characters
        // (empty-leaf entity graphs or skipped undeclared entities).
        // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        self.charge_entity_expansion(1)?;
        let value = self
            .internal_entity_index(ent)
            .map(|idx| self.entities[idx].1.clone());
        let Some(value) = value else {
            // An undeclared entity is a WFC error only when all declarations are known.
            if self.standalone || (!self.has_external_subset && !self.saw_external_pe) {
                return Err(self.err_ctx(Error::invalid_entity_reference, ent).into());
            }
            return Ok(());
        };
        stack.push(ent.into());
        let mut inner = value.char_indices().peekable();
        while let Some((i, c)) = inner.next() {
            if c == '&' {
                let rest = &value[i + 1..];
                let semi = rest
                    .find(';')
                    .ok_or_else(|| self.err(Error::invalid_entity_reference))?;
                let sub = &rest[..semi];
                let consume_to = i + 1 + semi + 1;
                while let Some(&(j, _)) = inner.peek() {
                    if j < consume_to {
                        // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The peeked entity-reference character must be consumed before peeking again.")]
                        inner.next();
                    } else {
                        // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "timeout", reason = "Once peek reaches the first following character this loop must exit without consuming it.")]
                        break;
                    }
                }
                self.expand_entity(sub, out, depth + 1, stack)?;
            } else if c == '<' {
                // WFC "No < in Attribute Values": the replacement text of an entity referenced
                // in an attribute value must not contain a literal `<`.
                return Err(self
                    .err_ctx(
                        Error::well_formedness,
                        "'<' in attribute value from entity replacement",
                    )
                    .into());
            } else {
                let normalized = if matches!(c, '\t' | '\n' | '\r') {
                    ' '
                } else {
                    c
                };
                self.push_expanded_char(out, normalized)?;
            }
        }
        stack.pop();
        Ok(())
    }
}

#[cfg(test)]
mod gamma_dtd_entity_tests {
    #![expect(
        clippy::needless_pass_by_value,
        clippy::panic,
        reason = "deterministic mutation-test oracle"
    )]

    use super::Parser;
    use super::TextTrigger;
    use crate::Atom;
    use crate::XmlEvent;
    use crate::reader::parse_failure::ParseFailure;
    use crate::reader::validation_frame::ValidationFrame;
    use crate::stream::ReaderOptions;
    use alloc::borrow::Cow;
    use alloc::boxed::Box;
    use alloc::string::{String, ToString};
    use alloc::vec;
    use alloc::vec::Vec;

    #[test]
    fn attribute_entity_expansion_checks_utf8_bytes_before_appending() {
        let mut parser = Parser::new(ReaderOptions::default().with_max_text_len(2));
        let mut output = String::new();
        let result = parser.expand_entity("#x20AC", &mut output, 0, &mut Vec::new());
        assert!(matches!(result, Err(ParseFailure::Error(error))
            if error.category() == crate::ErrorCategory::ResourceLimit));
        assert_eq!(output, "");
    }

    #[test]
    fn dec10_external_parameter_literal_body_charges_the_entity_budget() {
        let parser = Parser::new(ReaderOptions::default().with_entity_expansion_limit(0));
        assert!(matches!(
            parser.external_param_entity_literal_text("body"),
            Err(ParseFailure::Error(error)) if error.is_entity_limit_exceeded()
        ));
    }

    #[test]
    fn interrupted_campaign_external_parameter_literals_reject_later_xml_versions_without_panicking()
     {
        let parser = Parser::new(ReaderOptions::default());
        assert!(matches!(
            parser.external_param_entity_literal_text("<?xml version='1.1' encoding='UTF-8'?>text"),
            Err(ParseFailure::Error(_))
        ));
    }

    fn assert_error<T>(result: Result<T, ParseFailure>) {
        assert!(matches!(result, Err(ParseFailure::Error(_))));
    }

    #[test]
    fn replay_carriage_return_nel_folding_respects_the_version_and_exact_cursor() {
        for (xml11, raw, attribute, expected) in [
            (false, "ab\r\u{85}c", true, "ab \u{85}c"),
            (true, "ab\r\u{85}c", true, "ab c"),
            (true, "ab\r\u{85}c", false, "ab\nc"),
        ] {
            let mut parser = Parser::new(ReaderOptions::default());
            parser.doc_is_11 = xml11;
            let text = parser
                .decode_impl(raw, attribute)
                .unwrap_or_else(|_| panic!("line-ending decoding must succeed"));
            assert_eq!(text.as_ref(), expected);
        }
    }

    #[test]
    fn replay_prepaid_fallback_references_do_not_spend_the_quota_twice() {
        let mut parser = Parser::new(ReaderOptions::default().with_entity_expansion_limit(0));
        let text = parser
            .decode_text_from("x&amp;y", 0, 1, String::new(), true)
            .unwrap_or_else(|_| panic!("the predefined reference is already paid"));
        assert_eq!(text, "x&y");
        assert_eq!(parser.entity_budget.get(), 0);
    }

    #[test]
    fn replay_nested_numeric_attribute_references_normalize_only_whitespace() {
        let mut parser = Parser::new(ReaderOptions::default());
        for (reference, depth, expected) in [("#65", 1, "A"), ("#9", 1, " "), ("#9", 0, "\t")] {
            let mut out = String::new();
            parser
                .expand_entity(reference, &mut out, depth, &mut Vec::new())
                .unwrap_or_else(|_| panic!("legal numeric references must expand"));
            assert_eq!(out, expected);
        }
    }

    #[test]
    fn replay_standalone_attribute_entities_distinguish_local_and_external_declarations() {
        for externally_declared in [false, true] {
            let mut parser = Parser::new(ReaderOptions::default());
            parser.standalone = true;
            parser.entities.push((Box::from("e"), Box::from("value")));
            parser.external_general_entities.push(Box::from("other"));
            if externally_declared {
                parser.external_general_entities.push(Box::from("e"));
            }
            let mut out = String::new();
            let result = parser.expand_entity("e", &mut out, 0, &mut Vec::new());
            if externally_declared {
                assert!(
                    matches!(result, Err(ParseFailure::Error(error)) if error.is_well_formedness())
                );
                assert_eq!(out, "");
            } else {
                result.unwrap_or_else(|_| panic!("an internal-subset declaration is legal"));
                assert_eq!(out, "value");
            }
        }
    }

    #[test]
    fn replay_unknown_entities_obey_every_independent_declaration_completeness_flag() {
        for bits in 0..32 {
            let standalone = bits & 1 != 0;
            let external_subset = bits & 2 != 0;
            let external_pe = bits & 4 != 0;
            let pe_reference = bits & 8 != 0;
            let validating = bits & 16 != 0;
            let mut parser = Parser::new(ReaderOptions::default().with_dtd(if validating {
                crate::stream::DtdPolicy::Validate
            } else {
                crate::stream::DtdPolicy::Parse
            }));
            parser.standalone = standalone;
            parser.has_external_subset = external_subset;
            parser.saw_external_pe = external_pe;
            parser.saw_pe_reference = pe_reference;
            let mut events = Vec::new();
            let result = parser.expand_general_entity("absent", &mut events);
            let required =
                standalone || (!(external_subset || external_pe) && (validating || !pe_reference));
            assert_eq!(
                matches!(result, Err(ParseFailure::Error(error)) if error.is_invalid_entity_reference()),
                required,
                "content declaration flags {bits}"
            );
            assert!(events.is_empty());
            let mut out = String::new();
            let result = parser.expand_entity("absent", &mut out, 0, &mut Vec::new());
            assert_eq!(
                matches!(result, Err(ParseFailure::Error(error)) if error.is_invalid_entity_reference()),
                standalone || !(external_subset || external_pe),
                "attribute declaration flags {bits}"
            );
            assert_eq!(out, "");
        }
    }

    #[test]
    fn replay_attribute_entity_cycles_report_the_cycle_before_the_depth_limit() {
        let mut parser = Parser::new(ReaderOptions::default().with_max_entity_depth(3));
        parser.entities.extend([
            (Box::from("e"), Box::from("&f;")),
            (Box::from("f"), Box::from("&e;")),
        ]);
        let result = parser.expand_entity("e", &mut String::new(), 0, &mut Vec::new());
        assert!(matches!(result, Err(ParseFailure::Error(error))
            if error.is_invalid_entity_reference() && error.context() == Some("e")));
    }

    #[test]
    fn replay_external_entities_propagate_version_declaration_and_literal_errors() {
        for (xml11, body, context) in [
            (false, "<?xml version='1.1' encoding='UTF-8'?>x", None),
            (false, "<?xml version='1.0'?>x", None),
            (true, "x\u{1}", Some("illegal character in external entity")),
        ] {
            let mut parser = Parser::new(ReaderOptions::default());
            parser.doc_is_11 = xml11;
            parser
                .external_entities
                .push((Box::from("e"), None, Box::from("entity.xml")));
            parser.provide_resource("entity.xml", Some(body));
            let result = parser.expand_general_entity("e", &mut Vec::new());
            let Err(ParseFailure::Error(error)) = result else {
                panic!("external entity errors must be propagated");
            };
            assert!(error.is_well_formedness());
            if let Some(context) = context {
                assert_eq!(error.context(), Some(context));
            }
        }
    }

    #[test]
    fn replay_nested_external_origins_preserve_inner_resources_and_leave_nested_pi_unmarked() {
        let mut parser = Parser::new(ReaderOptions::default());
        parser.external_entities.extend([
            (Box::from("outer"), None, Box::from("outer.xml")),
            (Box::from("inner"), None, Box::from("inner.xml")),
        ]);
        parser.provide_resource("inner.xml", Some("<?inner data?><s/>"));
        parser.provide_resource(
            "outer.xml",
            Some("&inner;<r><?nested data?></r><?top data?>"),
        );
        let mut events = Vec::new();
        parser
            .expand_general_entity("outer", &mut events)
            .unwrap_or_else(|_| panic!("balanced external replacements must expand"));
        assert_eq!(events.len(), 7);
        assert!(matches!(
            &events[0].event,
            XmlEvent::ProcessingInstruction { .. }
        ));
        assert!(matches!(&events[1].event, XmlEvent::StartElement { .. }));
        assert!(matches!(&events[3].event, XmlEvent::StartElement { .. }));
        assert!(matches!(
            &events[4].event,
            XmlEvent::ProcessingInstruction { .. }
        ));
        assert!(matches!(
            &events[6].event,
            XmlEvent::ProcessingInstruction { .. }
        ));
        let origins = events
            .iter()
            .map(|event| event.base_uri.as_deref())
            .collect::<Vec<_>>();
        assert_eq!(
            origins,
            [
                Some("inner.xml"),
                Some("inner.xml"),
                None,
                Some("outer.xml"),
                None,
                None,
                Some("outer.xml")
            ]
        );
    }

    #[test]
    fn replay_external_parameter_literal_expansion_charges_exact_nested_depth() {
        for nested in [false, true] {
            let mut parser = Parser::new(ReaderOptions::default().with_max_entity_depth(1));
            parser.external_param_entities.extend([
                (Box::from("p"), None, Box::from("p.ent")),
                (Box::from("q"), None, Box::from("q.ent")),
            ]);
            parser.provide_resource("p.ent", Some(if nested { "%q;" } else { "text" }));
            parser.provide_resource("q.ent", Some("text"));
            let result = parser.expand_entity_value_pes("%p;");
            if nested {
                assert!(
                    matches!(result, Err(ParseFailure::Error(error)) if error.is_entity_limit_exceeded())
                );
            } else {
                assert_eq!(
                    result.unwrap_or_else(|_| panic!("one external level fits")),
                    "text"
                );
            }
        }
    }

    #[test]
    fn replay_entity_fragments_accept_balanced_end_tags_but_never_wait_for_bad_references() {
        let mut parser = Parser::new(ReaderOptions::default());
        let mut events = Vec::new();
        parser
            .collect_entity_events("<s></s>", "e", &mut events)
            .unwrap_or_else(|_| panic!("the fragment closes its own element"));
        assert_eq!(events.len(), 2);
        assert!(matches!(&events[1].event, XmlEvent::EndElement { .. }));
        assert!(parser.open.is_empty());
        for fragment in ["&missing", "&bad?;"] {
            let mut parser = Parser::new(ReaderOptions::default());
            parser.has_external_subset = true;
            assert!(
                matches!(
                    parser.collect_entity_events(fragment, "e", &mut Vec::new()),
                    Err(ParseFailure::Error(error)) if error.is_invalid_entity_reference()
                ),
                "{fragment}"
            );
        }
    }

    #[test]
    fn scanned_text_matches_reference_decoding_and_quota_failures() {
        for raw in [
            "plain",
            "λ&amp;&lt;&gt;&quot;&apos;\r\nend",
            "a\r\nb\rc",
            "&amp;&#65;&lt;",
            "&amp;&#xZZ;",
            "&#x0;&amp;",
        ] {
            for limit in 0..=6 {
                let options = ReaderOptions::default().with_entity_expansion_limit(limit);
                let mut candidate = Parser::new(options);
                let mut reference = Parser::new(options);
                let mut triggers = Vec::new();
                let scanned = Parser::scan_text_run(raw, false, |at, end, ch| {
                    triggers.extend(TextTrigger::new(at, end, ch));
                });
                assert_eq!(scanned.len, raw.len());
                match (
                    candidate.decode_text_run(raw, &scanned, &triggers),
                    reference.decode(raw, false),
                ) {
                    (Ok(actual), Ok(expected)) => assert_eq!(actual.as_str(), expected.as_str()),
                    (Err(ParseFailure::Error(actual)), Err(ParseFailure::Error(expected))) => {
                        assert_eq!(actual.to_string(), expected.to_string());
                    }
                    _ => panic!("decoder disagreement for {raw:?}/{limit}"),
                }
                assert_eq!(
                    candidate.entity_budget.get(),
                    reference.entity_budget.get(),
                    "{raw:?}/{limit}"
                );
            }
        }
        let mut parser = Parser::new(ReaderOptions::default().with_entity_expansion_limit(5));
        let raw = "λ&amp;&lt;&gt;&quot;&apos;\r\nend";
        let mut triggers = Vec::new();
        let run = Parser::scan_text_run(raw, false, |at, end, ch| {
            triggers.extend(TextTrigger::new(at, end, ch));
        });
        assert_eq!(
            parser
                .decode_text_run(raw, &run, &triggers)
                .unwrap_or_else(|_| panic!("five references must fit"))
                .as_str(),
            "λ&<>\"'\nend"
        );
        assert_eq!(parser.entity_budget.get(), 0);
    }

    #[test]
    fn run_metadata_stops_before_preserved_and_general_references() {
        let raw = "λ&amp;&general;";
        let mut triggers = Vec::new();
        let folded = Parser::scan_text_run(raw, false, |at, end, ch| {
            triggers.extend(TextTrigger::new(at, end, ch));
        });
        assert_eq!(&raw[..folded.len], "λ&amp;");
        let mut parser = Parser::new(ReaderOptions::default().with_entity_expansion_limit(1));
        assert_eq!(
            parser
                .decode_text_run(&raw[..folded.len], &folded, &triggers)
                .unwrap_or_else(|_| panic!("one folded reference must fit"))
                .as_str(),
            "λ&"
        );
        assert_eq!(parser.entity_budget.get(), 0);

        triggers.clear();
        let preserved = Parser::scan_text_run(raw, true, |at, end, ch| {
            triggers.extend(TextTrigger::new(at, end, ch));
        });
        assert_eq!(&raw[..preserved.len], "λ");
        assert!(preserved.first_decode.is_none());
        assert!(triggers.is_empty());
        assert_eq!(
            parser
                .decode_text_run(&raw[..preserved.len], &preserved, &triggers)
                .unwrap_or_else(|_| panic!("preserved reference must not be charged"))
                .as_str(),
            "λ"
        );
    }

    #[test]
    fn budget_push_consumes_one_character_before_growth() {
        let parser = Parser::new(ReaderOptions::default().with_entity_expansion_limit(1));
        let mut out = String::new();
        parser
            .push_expanded_char(&mut out, 'λ')
            .unwrap_or_else(|_| panic!("one character must fit"));
        assert_eq!(parser.entity_budget.get(), 0);
        assert_error(parser.push_expanded_char(&mut out, 'x'));
        assert_eq!(out, "λ");
    }

    // coverage:off -- test assertion helper rejects success and suspension; its fixtures require concrete errors.
    fn error_context<T>(result: Result<T, ParseFailure>) -> Option<String> {
        result
            .err()
            .and_then(|failure| match failure {
                ParseFailure::Error(error) => Some(error),
                ParseFailure::NeedMore | ParseFailure::NeedResource { .. } => None,
            })
            .expect("expected a concrete error")
            .context()
            .map(String::from)
    }
    // coverage:on

    #[test]
    fn gamma_dtd_entity_reference_validation_table() {
        for (raw, valid) in [
            ("&amp;", true),
            ("&#65;", true),
            ("&;", false),
            ("&amp", false),
            ("&1bad;", false),
            ("&missing;", false),
        ] {
            let mut parser = Parser::new(ReaderOptions::default());
            assert_eq!(
                parser.validate_references_in_attr_raw(raw).is_ok(),
                valid,
                "{raw:?}"
            );
        }

        let mut parser = Parser::new(ReaderOptions::default());
        parser
            .unparsed_entities
            .push((Box::from("bad"), Box::from("system")));
        assert_error(parser.validate_references_in_attr_raw("&bad;"));

        let mut parser = Parser::new(ReaderOptions::default());
        parser
            .external_entities
            .push((Box::from("external"), None, Box::from("system")));
        assert_error(parser.validate_references_in_attr_raw("&external;"));
    }

    #[test]
    fn unterminated_references_fail_and_literal_carriage_returns_are_kept() {
        let invalid_reference = |result: Result<_, ParseFailure>| matches!(result, Err(ParseFailure::Error(error)) if error.is_invalid_entity_reference());
        let mut parser = Parser::new(ReaderOptions::default());
        assert!(invalid_reference(parser.decode_impl("a&b", false)));
        parser.entities.push((Box::from("e"), Box::from("&x")));
        assert!(invalid_reference(parser.decode_impl("&e;", true)));

        parser.literal_line_ends = true;
        let decoded = parser
            .decode_impl("a\rb&amp;", false)
            .unwrap_or_else(|_| panic!("literal carriage return decode failed"));
        assert_eq!(decoded.as_ref(), "a\rb&");
    }

    #[test]
    fn gamma_dtd_entity_decode_ownership_and_budget_table() {
        for (xml11, attribute, raw, expected, borrowed) in [
            (false, false, "plain", "plain", true),
            (false, false, "\u{85}", "\u{85}", true),
            (false, false, "\r\u{85}", "\n\u{85}", false),
            (false, true, "a\tb", "a b", false),
            (false, true, "\u{85}", "\u{85}", true),
        ] {
            let mut parser = Parser::new(ReaderOptions::default());
            parser.doc_is_11 = xml11;
            let decoded = parser
                .decode_impl(raw, attribute)
                .unwrap_or_else(|_| panic!("decode failed for {raw:?}"));
            assert_eq!(decoded.as_ref(), expected, "{raw:?}");
            assert_eq!(matches!(decoded, Cow::Borrowed(_)), borrowed, "{raw:?}");
        }

        let mut parser = Parser::new(ReaderOptions::default().with_entity_expansion_limit(7));
        assert_eq!(
            parser
                .decode_impl("&amp;", false)
                .unwrap_or_else(|_| panic!("entity decode failed"))
                .as_ref(),
            "&"
        );
        assert_eq!(parser.entity_budget.get(), 6);

        let parser = Parser::new(ReaderOptions::default());
        assert!(matches!(
            parser.normalize_borrowed("plain"),
            crate::XmlText::Borrowed("plain")
        ));
        assert!(matches!(
            parser.normalize_borrowed("a\rb"),
            crate::XmlText::Owned(_)
        ));
    }

    #[test]
    fn gamma_dtd_entity_xml11_decode_trigger_table() {
        for (attribute, raw, expected) in [
            (false, "\u{85}", "\n"),
            (false, "\u{2028}", "\n"),
            (true, "\u{85}", " "),
            (true, "\u{2028}", " "),
        ] {
            let mut parser = Parser::new(ReaderOptions::default());
            parser.doc_is_11 = true;
            let decoded = parser
                .decode_impl(raw, attribute)
                .unwrap_or_else(|_| panic!("XML 1.1 decode failed"));
            assert_eq!(decoded.as_ref(), expected);
        }
    }

    #[test]
    fn internal_entity_carriage_return_reference_is_data() {
        for xml11 in [false, true] {
            let mut parser = Parser::new(ReaderOptions::default());
            parser.doc_is_11 = xml11;
            parser.entity_budget.set(1000);
            parser.entities.push((
                Box::from("e"),
                Box::from(
                    "a&#13;&#10;b<x v='&#13;&#10;'/><![CDATA[&#13;&#10;]]><?p x&#13;&#10;?><!--&#13;&#10;-->",
                ),
            ));
            let mut events = Vec::new();
            parser
                .expand_general_entity("e", &mut events)
                .unwrap_or_else(|_| panic!("entity expansion failed"));
            assert!(!parser.literal_line_ends);
            let XmlEvent::Text(text) = &events[0].event else {
                panic!("expected text, got {:?}", events[0].event);
            };
            assert_eq!(text.as_str(), "a\r\nb");
            let XmlEvent::StartElement { attributes, .. } = &events[1].event else {
                panic!("expected a start tag, got {:?}", events[1].event);
            };
            assert_eq!(attributes[0].value.as_str(), "  ");
            assert!(matches!(&events[3].event, XmlEvent::CData(t) if t.as_str() == "\r\n"));
            assert!(matches!(
                &events[4].event,
                XmlEvent::ProcessingInstruction { data, .. } if data.as_str() == "x\r\n"
            ));
            assert!(matches!(&events[5].event, XmlEvent::Comment(t) if t.as_str() == "\r\n"));
        }

        let mut parser = Parser::new(ReaderOptions::default());
        parser.entity_budget.set(1000);
        parser
            .external_entities
            .push((Box::from("ext"), None, Box::from("ext.xml")));
        parser.entities.push((Box::from("e"), Box::from("&ext;")));
        parser.provide_resource("ext.xml", Some("a\r\nb\rc"));
        let mut events = Vec::new();
        parser
            .expand_general_entity("e", &mut events)
            .unwrap_or_else(|_| panic!("entity expansion failed"));
        assert!(matches!(&events[0].event, XmlEvent::Text(t) if t.as_str() == "a\nb\nc"));
    }

    #[test]
    fn gamma_dtd_entity_text_run_state_table() {
        for (raw, expected) in [
            ("plain", (5, false)),
            ("a\rb", (3, true)),
            ("a&amp;b", (7, true)),
            ("a&lt;b", (6, true)),
            ("a&gt;b", (6, true)),
            ("a&quot;b", (8, true)),
            ("a&apos;b", (8, true)),
            ("a&#65;b", (7, true)),
            ("a&#bogus;b", (10, true)),
            ("a&#x<bad;b", (1, false)),
            ("a&#<;b", (1, false)),
            ("a&amp<;b", (1, false)),
            ("a&amp", (1, false)),
            ("a&general;b", (1, false)),
            ("a<z", (1, false)),
        ] {
            assert_eq!(Parser::text_run(raw), expected, "{raw:?}");
        }
    }

    #[test]
    fn gamma_dtd_entity_content_expansion_updates_cursor_and_budget() {
        for events_api in [false, true] {
            let mut parser = Parser::new(ReaderOptions::default().with_entity_expansion_limit(20));
            parser.entities.push((Box::from("e"), Box::from("text")));
            if events_api {
                let events = parser
                    .expand_general_entity_events_at_current("&e;")
                    .unwrap_or_else(|_| panic!("event expansion failed"));
                assert_eq!(events.len(), 1);
            } else {
                parser
                    .expand_general_entity_in_content("&e;")
                    .unwrap_or_else(|_| panic!("content expansion failed"));
                assert_eq!(parser.pending.len(), 1);
            }
            assert_eq!(parser.pos, 3);
            assert_eq!(parser.entity_budget.get(), 16);
        }

        for events_api in [false, true] {
            let mut parser = Parser::new(ReaderOptions::default());
            let result = if events_api {
                parser
                    .expand_general_entity_events_at_current("&1;")
                    .map(|_| ())
            } else {
                parser.expand_general_entity_in_content("&1;")
            };
            assert_error(result);
            assert_eq!(parser.pos, 0);
        }
    }

    #[test]
    fn gamma_dtd_entity_collection_limit_boundaries() {
        let mut parser = Parser::new(ReaderOptions::default());
        parser.entity_budget.set(1);
        assert!(parser.collect_entity_events_vec("x", "e").is_ok());
        assert_eq!(parser.entity_budget.get(), 0);

        let mut parser = Parser::new(ReaderOptions::default().with_max_entity_depth(0));
        parser.entity_budget.set(1);
        assert_error(parser.collect_entity_events_vec("x", "e"));

        let mut parser = Parser::new(ReaderOptions::default().with_max_entity_depth(1));
        parser.entities.push((Box::from("e"), Box::from("&amp;")));
        let mut out = String::new();
        parser.entity_budget.set(10);
        parser
            .expand_entity("e", &mut out, 0, &mut Vec::new())
            .unwrap_or_else(|_| panic!("depth-one expansion failed"));
        assert_eq!(out, "&");
    }

    #[test]
    fn campaign_failed_recovering_entity_removes_synthetic_pending_events() {
        let mut parser = Parser::new(ReaderOptions::default().with_recover(true));
        assert_error(parser.collect_entity_events_vec("<a><b></a><", "e"));
        assert!(parser.pending.is_empty());
        assert!(parser.open.is_empty());
        assert_eq!(parser.ns_stack, [] as [(Option<Atom>, Atom); 0]);
    }

    #[test]
    fn campaign_general_entity_declaration_constraints() {
        for (standalone, external_subset, external_pe, pe_seen, validate, allowed) in [
            (false, false, false, false, false, false),
            (false, false, false, true, false, true),
            (false, false, true, true, true, true),
            (false, false, false, true, true, false),
            (true, true, false, false, false, false),
            (false, true, false, false, false, true),
        ] {
            let options = ReaderOptions::default().with_dtd(if validate {
                crate::stream::DtdPolicy::Validate
            } else {
                crate::stream::DtdPolicy::Parse
            });
            let mut parser = Parser::new(options);
            parser.standalone = standalone;
            parser.has_external_subset = external_subset;
            parser.saw_external_pe = external_pe;
            parser.saw_pe_reference = pe_seen;
            assert_eq!(
                parser
                    .validate_general_entity_reference("missing", false)
                    .is_ok(),
                allowed,
                "standalone={standalone}, subset={external_subset}, external PE={external_pe}, PE seen={pe_seen}, validation={validate}"
            );
        }
        for standalone in [false, true] {
            let mut parser = Parser::new(ReaderOptions::default());
            parser.standalone = standalone;
            parser.entities.push((Box::from("e"), Box::from("text")));
            parser.external_general_entities.push(Box::from("e"));
            assert_eq!(
                parser.validate_general_entity_reference("e", false).is_ok(),
                !standalone
            );
        }
    }

    #[test]
    fn gamma_dtd_entity_failed_collection_restores_all_state() {
        let mut parser = Parser::new(ReaderOptions::default());
        parser.pos = 17;
        parser.line_base = 8;
        parser.column_base = 9;
        parser.prev_base = b'x';
        parser.base_at = 6;
        parser.base_offset = 50;
        parser.depth = 4;
        parser.pending_end = Some((
            crate::QName::local(Atom::EMPTY),
            crate::ExpandedName::no_namespace(Atom::EMPTY),
        ));
        parser.xml_space = crate::reader::xml_space::XmlSpace::Preserve;
        parser
            .pending
            .push_back(XmlEvent::Text(crate::XmlText::Owned(Box::from("kept"))).into());

        parser.entity_budget.set(100);
        assert_error(parser.collect_entity_events_vec("<unclosed xml:space='default'>", "e"));
        assert_eq!(
            (
                parser.pos,
                parser.line_base,
                parser.column_base,
                parser.prev_base,
                parser.base_at,
                parser.base_offset,
                parser.depth,
                parser.xml_space,
                parser.pending.len(),
            ),
            (
                17,
                8,
                9,
                b'x',
                6,
                50,
                4,
                crate::reader::xml_space::XmlSpace::Preserve,
                1,
            )
        );
        assert!(parser.pending_end.is_some());
    }

    #[test]
    fn gamma_dtd_entity_reset_and_pending_hooks_are_exact() {
        let mut parser = Parser::new(ReaderOptions::default());
        parser.pos = 9;
        parser.line_base = 7;
        parser.column_base = 8;
        parser.base_offset = 6;
        parser.base_at = 5;
        parser.prev_base = 4;
        parser.reset_entity_position();
        assert_eq!(
            (
                parser.pos,
                parser.line_base,
                parser.column_base,
                parser.base_offset,
                parser.base_at,
                parser.prev_base,
            ),
            (0, 1, 1, 0, 0, 0)
        );

        for text in ["a", "b", "c"] {
            parser
                .pending
                .push_back(XmlEvent::Text(crate::XmlText::Owned(Box::from(text))).into());
        }
        parser.truncate_entity_pending(1);
        assert_eq!(parser.pending.len(), 1);
    }

    #[test]
    fn gamma_dtd_entity_validation_stack_uses_innermost_frame() {
        let mut parser = Parser::new(ReaderOptions::default());
        parser.validation_stack.push(ValidationFrame {
            name: Atom::EMPTY,
            children: vec![Atom::EMPTY],
            declared: false,
            allows_text: false,
            is_empty: false,
            external_element_content: false,
            records_children: true,
        });
        parser.validation_stack.push(ValidationFrame {
            name: Atom::EMPTY,
            children: vec![Atom::EMPTY, Atom::EMPTY],
            declared: false,
            allows_text: false,
            is_empty: false,
            external_element_content: false,
            records_children: true,
        });
        assert_eq!(parser.current_validation_children_len(), Some(2));
    }

    #[test]
    fn gamma_dtd_entity_fragment_dispatch_is_complete() {
        for replacement in [
            "<?pi",
            "<!--comment",
            "<![CDATA[data",
            "</missing",
            "<x></x",
            "<open",
        ] {
            let mut parser = Parser::new(ReaderOptions::default());
            parser.entity_budget.set(100);
            assert_error(parser.collect_entity_events_vec(replacement, "e"));
        }
    }

    #[test]
    fn gamma_dtd_entity_reference_copy_boundaries() {
        let parser = Parser::new(ReaderOptions::default());
        for (raw, expected) in [
            ("&#65;z", "&#65;z"),
            ("x&#x41;y", "x&#x41;y"),
            ("&general;", "&general;"),
            ("a\rb", "a\nb"),
        ] {
            assert_eq!(
                parser
                    .build_entity_replacement(raw)
                    .unwrap_or_else(|_| panic!("replacement build failed"))
                    .as_ref(),
                expected
            );
        }
        for (preserve, raw, expected) in [
            (false, "x&#65;y", "xAy"),
            (false, "&#x41;z", "Az"),
            (true, "x&#65;y", "xAy"),
        ] {
            assert_eq!(
                parser
                    .include_entity_char_refs(raw, preserve)
                    .unwrap_or_else(|_| panic!("character-reference inclusion failed")),
                expected
            );
        }
        assert_eq!(
            error_context(parser.build_entity_replacement("&#x110000;")).as_deref(),
            Some("#x110000")
        );
        assert_eq!(
            error_context(parser.include_entity_char_refs("&#x110000;", false)).as_deref(),
            Some("#x110000")
        );
    }

    #[test]
    fn gamma_dtd_entity_preserved_line_separator_reference_bounds() {
        let mut parser = Parser::new(ReaderOptions::default());
        parser.doc_is_11 = true;
        assert_eq!(
            parser
                .include_entity_char_refs("a&#x85;b", true)
                .unwrap_or_else(|_| panic!("preserved reference failed")),
            "a&#x85;b"
        );
        assert_eq!(
            parser
                .include_entity_char_refs("a&#x85;b", false)
                .unwrap_or_else(|_| panic!("expanded reference failed")),
            "a\u{85}b"
        );
    }

    #[test]
    fn decode_impl_and_append_enforce_exact_text_length_limits() {
        let mut parser = Parser::new(ReaderOptions::default().with_max_text_len(4));
        assert!(parser.check_decoded_append(4, 0).is_ok());
        assert_eq!(
            error_context(parser.check_decoded_append(5, 0)).as_deref(),
            Some("text length limit exceeded")
        );
        assert_eq!(
            error_context(parser.check_decoded_append(3, 2)).as_deref(),
            Some("text length limit exceeded")
        );

        // Unescaped attribute path checks exact max_text_len; plain text path borrows as-is.
        assert_eq!(
            parser
                .decode_impl("1234", true)
                .unwrap_or_else(|_| panic!("exact limit must succeed"))
                .as_ref(),
            "1234"
        );
        assert_eq!(
            error_context(parser.decode_impl("12345", true)).as_deref(),
            Some("text length limit exceeded")
        );
        assert_eq!(
            parser
                .decode_impl("12345", false)
                .unwrap_or_else(|_| panic!("plain non-attribute borrow skips attribute check"))
                .as_ref(),
            "12345"
        );
        parser.doc_is_11 = true;
        assert_eq!(
            parser
                .decode_impl("12345", false)
                .unwrap_or_else(|_| panic!(
                    "XML 1.1 plain non-attribute borrow skips attribute check"
                ))
                .as_ref(),
            "12345"
        );
        parser.doc_is_11 = false;

        // Pre-trigger, trigger, and trailing-slice append checks.
        assert_eq!(
            error_context(parser.decode_impl("12345&amp;", true)).as_deref(),
            Some("text length limit exceeded")
        );
        assert_eq!(
            error_context(parser.decode_impl("1234\r", true)).as_deref(),
            Some("text length limit exceeded")
        );
        assert_eq!(
            parser
                .decode_impl("123\r", true)
                .unwrap_or_else(|_| panic!("3 bytes + 1 normalized space fits limit 4"))
                .as_ref(),
            "123 "
        );
        assert_eq!(
            error_context(parser.decode_impl("a&amp;123", true)).as_deref(),
            Some("text length limit exceeded")
        );

        // Empty entity expansion at exact max_text_len must not fail the non-'&' 1-byte check.
        parser.entities.push((Box::from("empty"), Box::from("")));
        assert_eq!(
            parser
                .decode_impl("1234&empty;", true)
                .unwrap_or_else(|_| panic!("empty entity at limit must succeed"))
                .as_ref(),
            "1234"
        );

        // Multi-trigger span uses `i - pos`, not `i + pos`.
        let mut p5 = Parser::new(ReaderOptions::default().with_max_text_len(5));
        assert_eq!(
            p5.decode_impl("a&amp;bc&amp;", true)
                .unwrap_or_else(|_| panic!("5-byte decoded attribute must fit"))
                .as_ref(),
            "a&bc&"
        );
    }

    #[test]
    fn skipped_empty_and_unparsed_entity_paths_charge_budget_and_report_context() {
        // External entity without resolver charges exactly 1 expansion unit.
        let mut p0 = Parser::new(ReaderOptions::default().with_entity_expansion_limit(0));
        p0.external_entities
            .push((Box::from("ext"), None, Box::from("sys")));
        assert!(matches!(
            p0.expand_general_entity("ext", &mut Vec::new()),
            Err(ParseFailure::Error(e)) if e.is_entity_limit_exceeded()
        ));
        let mut p1 = Parser::new(ReaderOptions::default().with_entity_expansion_limit(1));
        p1.external_entities
            .push((Box::from("ext"), None, Box::from("sys")));
        assert!(p1.expand_general_entity("ext", &mut Vec::new()).is_ok());
        assert_eq!(p1.entity_budget.get(), 0);

        // Skipped undeclared entity with unread external subset charges exactly 1 unit.
        let mut p0 = Parser::new(ReaderOptions::default().with_entity_expansion_limit(0));
        p0.has_external_subset = true;
        assert!(matches!(
            p0.expand_general_entity("missing", &mut Vec::new()),
            Err(ParseFailure::Error(e)) if e.is_entity_limit_exceeded()
        ));
        let mut p1 = Parser::new(ReaderOptions::default().with_entity_expansion_limit(1));
        p1.has_external_subset = true;
        assert!(p1.expand_general_entity("missing", &mut Vec::new()).is_ok());
        assert_eq!(p1.entity_budget.get(), 0);

        // Empty replacement text still charges at least 1 unit via `.max(1)`.
        let mut p0 = Parser::new(ReaderOptions::default().with_entity_expansion_limit(0));
        assert!(matches!(
            p0.collect_entity_events("", "e", &mut Vec::new()),
            Err(ParseFailure::Error(e)) if e.is_entity_limit_exceeded()
        ));
        let mut p1 = Parser::new(ReaderOptions::default().with_entity_expansion_limit(1));
        assert!(p1.collect_entity_events("", "e", &mut Vec::new()).is_ok());
        assert_eq!(p1.entity_budget.get(), 0);

        // Unparsed entity reference in an attribute reports the dedicated error context even
        // when external declarations are unread.
        let mut pu = Parser::new(ReaderOptions::default());
        pu.has_external_subset = true;
        pu.unparsed_entities
            .push((Box::from("u"), Box::from("notation")));
        assert_eq!(
            error_context(pu.expand_entity("u", &mut String::new(), 0, &mut Vec::new())).as_deref(),
            Some("reference to unparsed entity")
        );
    }

    #[test]
    fn pe_and_char_ref_scanners_enforce_exact_name_and_length_bounds() {
        let p3 = Parser::new(ReaderOptions::default().with_max_name_len(3));
        assert_eq!(p3.scan_pe_ref_name(";"), None);
        assert_eq!(p3.scan_pe_ref_name("abc;"), Some(3));
        assert_eq!(p3.scan_pe_ref_name("abcd;"), None);
        assert_eq!(p3.scan_pe_ref_name("1a;"), None);
        assert_eq!(p3.scan_pe_ref_name("a1;"), Some(2));
        assert_eq!(p3.scan_pe_ref_name("a ;"), None);

        let p4 = Parser::new(ReaderOptions::default().with_max_name_len(4));
        let exact16 = alloc::format!("#{};", "0".repeat(16));
        let over17 = alloc::format!("#{};", "0".repeat(17));
        assert_eq!(p4.scan_char_ref_semi(&exact16), Some(17));
        assert_eq!(p4.scan_char_ref_semi(&over17), None);
        assert_eq!(p4.scan_char_ref_semi("#65&;"), None);
        assert_eq!(p4.scan_char_ref_semi("#65"), None);
    }
}
