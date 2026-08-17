//! Document-content parsing.

use super::Parser;
use super::retry::ScanKind;
use super::text_run::{
    MAX_RETAINED_TEXT_TRIGGERS, TEXT_BYTES_PER_TRIGGER, TEXT_TRIGGER_SLACK, TextTrigger,
};
use crate::Error;
use crate::XmlText;
use crate::reader::chars;
use crate::reader::helpers::{
    ParseResult, append_xml_text, is_byte, is_xml11_line_ending, is_zero, parse_xml_decl,
};
use crate::reader::parse_failure::ParseFailure;
use crate::reader::phase::Phase;
use crate::reader::scan;
use crate::{Attribute, Declaration, NamespaceBinding, XmlEvent, decode_predefined_entity};
use alloc::string::String;
use alloc::vec::Vec;
use core::mem;

impl Parser {
    #[expect(
        clippy::inline_always,
        reason = "avoid copying decoded events through the pull-reader dispatch adapter"
    )]
    #[inline(always)]
    pub(super) fn next_inner<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
    ) -> ParseResult<Option<XmlEvent<'b>>> {
        self.event_base_uri = None;
        if !self.pending.is_empty()
            && let Some(ev) = self.pop_coalesced_pending(input, complete)?
        {
            return Ok(Some(ev));
        }

        if let Some((name, expanded)) = self.pending_end.take() {
            self.close_element_scope()?;
            return Ok(Some(XmlEvent::EndElement { name, expanded }));
        }
        match self.phase {
            Phase::Done => Ok(None),
            Phase::Start => {
                self.phase = Phase::Content;
                let declaration = self.parse_declaration(input, complete)?;
                Ok(Some(XmlEvent::StartDocument { declaration }))
            }
            Phase::Content => self.parse_content(input, complete),
        }
    }

    #[expect(
        clippy::inline_always,
        reason = "keep reusable decoded events in the consuming loop"
    )]
    #[inline(always)]
    pub(super) fn next_inner_reusing<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
        attributes: &mut Option<Vec<Attribute<'b>>>,
        namespaces: &mut Option<Vec<NamespaceBinding>>,
    ) -> ParseResult<Option<XmlEvent<'b>>> {
        self.event_base_uri = None;
        if !self.pending.is_empty()
            && let Some(ev) = self.pop_coalesced_pending(input, complete)?
        {
            return Ok(Some(ev));
        }
        if let Some((name, expanded)) = self.pending_end.take() {
            self.close_element_scope()?;
            return Ok(Some(XmlEvent::EndElement { name, expanded }));
        }
        match self.phase {
            Phase::Done => Ok(None),
            Phase::Start => {
                self.phase = Phase::Content;
                let declaration = self.parse_declaration(input, complete)?;
                Ok(Some(XmlEvent::StartDocument { declaration }))
            }
            Phase::Content => self.parse_content_reusing(input, complete, attributes, namespaces),
        }
    }

    fn parse_declaration(
        &mut self,
        input: &str,
        complete: bool,
    ) -> ParseResult<Option<Declaration>> {
        if !self.starts_with(input, "<?xml") {
            if !complete && "<?xml".starts_with(self.rest(input)) {
                return Err(ParseFailure::NeedMore);
            }
            return Ok(None);
        }
        let after = input.as_bytes().get(self.pos + 5).copied();
        if after.is_none() {
            return if complete {
                Err(self.err(Error::invalid_xml_declaration).into())
            } else {
                Err(ParseFailure::NeedMore)
            };
        }
        if !matches!(after, Some(b' ' | b'\t' | b'\r' | b'\n' | b'?')) {
            return Ok(None);
        }
        self.bump(5);
        let end = self.find_required(input, "?>", Error::invalid_xml_declaration, complete);
        let length = end
            .as_ref()
            .copied()
            .unwrap_or_else(|_| self.rest(input).len());
        if length > self.options.declaration_limit() {
            return Err(self
                .err_ctx(
                    Error::resource_limit,
                    "XML declaration length limit exceeded",
                )
                .into());
        }
        let end = end?;
        let body = &self.rest(input)[..end];
        self.bump(end + 2);
        let decl = parse_xml_decl(body).map_err(|()| self.err(Error::invalid_xml_declaration))?;
        self.standalone = decl.standalone == Some(true);
        Ok(Some(decl))
    }

    #[expect(
        clippy::inline_always,
        reason = "forward decoded events directly through the pull-reader dispatcher"
    )]
    #[inline(always)]
    pub(super) fn parse_content<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
    ) -> ParseResult<Option<XmlEvent<'b>>> {
        self.parse_content_with(input, complete, Self::parse_start_tag)
    }

    #[expect(
        clippy::inline_always,
        reason = "keep the reusable start-tag callback concrete"
    )]
    #[inline(always)]
    fn parse_content_reusing<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
        attributes: &mut Option<Vec<Attribute<'b>>>,
        namespaces: &mut Option<Vec<NamespaceBinding>>,
    ) -> ParseResult<Option<XmlEvent<'b>>> {
        self.parse_content_with(
            input,
            complete,
            #[inline(always)]
            |parser, input, complete| {
                parser.parse_start_tag_reusing(
                    input,
                    complete,
                    attributes.take().unwrap_or_default(),
                    namespaces.take().unwrap_or_default(),
                )
            },
        )
    }

    #[expect(
        clippy::too_many_lines,
        reason = "streaming content parser keeps state transitions local"
    )]
    #[expect(
        clippy::inline_always,
        reason = "keep the start-tag callback and decoded event return place concrete"
    )]
    #[inline(always)]
    fn parse_content_with<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
        mut parse_start_tag: impl FnMut(&mut Self, &'b str, bool) -> ParseResult<XmlEvent<'b>>,
    ) -> ParseResult<Option<XmlEvent<'b>>> {
        loop {
            let Some(b) = self.cur(input) else {
                if !complete {
                    return Err(ParseFailure::NeedMore);
                }
                if self.depth != 0 {
                    if self.options.recover() {
                        // Auto-close every element still open at end of input.
                        let event = self.synth_close(self.open.len())?;
                        return Ok(Some(event));
                    }
                    return Err(self.err(Error::unexpected_eof).into());
                }
                if !self.saw_root {
                    if self.options.recover() {
                        // A document with no root element yields an empty result.
                        self.phase = Phase::Done;
                        return Ok(Some(XmlEvent::EndDocument));
                    }
                    return Err(self
                        .err_ctx(Error::not_single_root, "no root element")
                        .into());
                }
                self.validate_document_end()?;
                self.phase = Phase::Done;
                return Ok(Some(XmlEvent::EndDocument));
            };

            if
            // #[gamma::skip(cond.always_false, cond.negate, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
            is_byte(
                b,
                // #[gamma::skip(literal.byte_to_distinct, literal.byte_to_nul, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
                b'<',
            ) {
                let next = input.as_bytes().get(self.pos + 1).copied();
                match next {
                    Some(b'?') => {
                        let event = self.parse_pi(input, complete)?;
                        return Ok(Some(event));
                    }
                    Some(b'!') => {
                        if self.starts_with(input, "<!--") {
                            let event = self.parse_comment(input, complete)?;
                            return Ok(Some(event));
                        } else if self.starts_with(input, "<![CDATA[") {
                            // CDATA is content; guard here since the coalescing path skips
                            // `parse_cdata`'s own outside-root check.
                            if self.depth == 0 {
                                return Err(self
                                    .err_ctx(Error::well_formedness, "CDATA outside root")
                                    .into());
                            }
                            if self.options.coalesce_character_data() {
                                let event = self.parse_coalesced_text(input, complete)?;
                                return Ok(event);
                            }
                            let event = self.parse_cdata(input, complete)?;
                            return Ok(Some(event));
                        } else if self.starts_with(input, "<!DOCTYPE") {
                            let event = self.parse_doctype(input, complete)?;
                            return Ok(Some(event));
                        }
                        if !complete {
                            let rest = self.rest(input);
                            if "<!--".starts_with(rest)
                                || "<![CDATA[".starts_with(rest)
                                || "<!DOCTYPE".starts_with(rest)
                            {
                                return Err(ParseFailure::NeedMore);
                            }
                        }
                        if self.options.recover() {
                            // Drop an unrecognized `<!...>` construct up to and including its `>`.
                            let rel =
                                self.find_required(input, ">", Error::malformed_tag, complete)?;
                            // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
                            self.bump(rel + 1);
                            continue;
                        }
                        return Err(self.err(Error::malformed_tag).into());
                    }
                    Some(b'/') => {
                        if let Some(event) = self.parse_end_tag(input, complete)? {
                            return Ok(Some(event));
                        }
                        // Recover mode dropped a stray end tag; keep parsing.
                    }
                    Some(_) => {
                        return Ok(Some(parse_start_tag(self, input, complete)?));
                    }
                    None if complete => return Err(self.err(Error::unexpected_eof).into()),
                    None => return Err(ParseFailure::NeedMore),
                }
            } else if self.depth == 0 {
                let start = self.pos;
                let rest = self.rest(input);
                let rel =
                    crate::reader::scan::next_lt(input.as_bytes(), self.pos).unwrap_or(rest.len());
                self.check_lexical_len(rel)?;
                if rel == self.rest(input).len() && !complete {
                    self.wait_for_scan(
                        input,
                        start,
                        ScanKind::Delimited {
                            needle: "<",
                            text_limit: false,
                        },
                    );
                    return Err(ParseFailure::NeedMore);
                }
                let raw = &input[start..start + rel];
                // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
                self.bump(rel);
                if raw.chars().any(|c| {
                    !(chars::is_whitespace(c) || (self.doc_is_11 && is_xml11_line_ending(c)))
                }) {
                    // Recover: drop non-whitespace character data outside the root element.
                    if !self.options.recover() {
                        self.pos = start;
                        return Err(self
                            .err_ctx(
                                Error::well_formedness,
                                "character data outside the root element",
                            )
                            .into());
                    }
                }
            } else if self.options.entity_references_as_events() && b == b'&' {
                let event = self.parse_entity_reference_event(input, complete)?;
                return Ok(Some(event));
            } else if self.options.coalesce_character_data() {
                let event = self.parse_coalesced_text(input, complete)?;
                return Ok(event);
            } else if b == b'&' && self.is_general_ref_start(input, complete)? {
                self.reject_content_in_empty_element()?;
                self.expand_general_entity_in_content(input)?;
                if let Some(ev) = self.pop_pending_event() {
                    return Ok(Some(ev));
                }
                // The entity expanded to nothing; keep parsing content.
            } else {
                let event = self.parse_text(input, complete)?;
                return Ok(Some(event));
            }
        }
    }

    #[expect(
        clippy::inline_always,
        reason = "construct borrowed text events directly in the pull-reader return place"
    )]
    #[inline(always)]
    pub(super) fn parse_text<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
    ) -> ParseResult<XmlEvent<'b>> {
        let start = self.pos;
        let rest = self.rest(input);
        let preserve = self.options.entity_references_as_events();
        if
        // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, relational.gt_to_ge, tag = "equivalent", reason = "Both branches empty the trigger vector before scanning; the choice changes retained allocation capacity only.")]
        // #[gamma::skip(relational.gt_to_lt, tag = "equivalent", reason = "Trigger recording is optional: the decoder rescans the unrecorded suffix with the same trigger classifier. Replacing the trigger allocation affects retention only. Campaign: feb028ba4e67.")]
        self.text_triggers.capacity() > MAX_RETAINED_TEXT_TRIGGERS {
            self.text_triggers = Vec::new();
        } else {
            self.text_triggers.clear();
        }
        let triggers = &mut self.text_triggers;
        // The first trigger refused stops the recording, and the decoder then finds the rest.
        let mut recording =
        // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Trigger recording is optional: the decoder rescans the unrecorded suffix with the same trigger classifier. Replacing the trigger allocation affects retention only. Campaign: 84b7b6dcce1e.")]
        true;
        let scanned = Self::scan_text_run(rest, preserve, |at, end, ch| {
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Trigger recording is optional: the decoder rescans the unrecorded suffix with the same trigger classifier. Replacing the trigger allocation affects retention only. Campaign: d8ff8ae39919.")]
            // #[gamma::skip(cond.negate, tag = "equivalent", reason = "Dec10:d362f338e3e1 Trigger recording is an optional prefix cache: the unchanged decoder rescans the suffix after the last stored trigger. Earlier/later/no recording preserves text and expansion charges. false's default remains false. Validating an empty frame stack returns Ok, and decoding a trigger-free run copies/borrows the same text without charging references.")]
            recording {
                match TextTrigger::new(at, end, ch) {
                    Some(trigger)
                        if
                        // #[gamma::skip(match_guard.always_false, tag = "equivalent", reason = "Dec10:05e04eacda8b Trigger recording is an optional prefix cache: the unchanged decoder rescans the suffix after the last stored trigger. Earlier/later/no recording preserves text and expansion charges. false's default remains false. Validating an empty frame stack returns Ok, and decoding a trigger-free run copies/borrows the same text without charging references.")]
                        // #[gamma::skip(match_guard.always_true, tag = "equivalent", reason = "Dec10:d60c426a7a56 Trigger recording is an optional prefix cache: the unchanged decoder rescans the suffix after the last stored trigger. Earlier/later/no recording preserves text and expansion charges. false's default remains false. Validating an empty frame stack returns Ok, and decoding a trigger-free run copies/borrows the same text without charging references.")]
                        // #[gamma::skip(match_guard.negate, tag = "equivalent", reason = "Dec10:eacf08e42a0f Trigger recording is an optional prefix cache: the unchanged decoder rescans the suffix after the last stored trigger. Earlier/later/no recording preserves text and expansion charges. false's default remains false. Validating an empty frame stack returns Ok, and decoding a trigger-free run copies/borrows the same text without charging references.")]
                        // #[gamma::skip(relational.lt_to_gt, tag = "equivalent", reason = "Dec10:7ca7602a8aa7 Trigger recording is an optional prefix cache: the unchanged decoder rescans the suffix after the last stored trigger. Earlier/later/no recording preserves text and expansion charges. false's default remains false. Validating an empty frame stack returns Ok, and decoding a trigger-free run copies/borrows the same text without charging references.")]
                        // #[gamma::skip(relational.lt_to_le, tag = "equivalent", reason = "Dec10:d6c3861a91b5 Trigger recording is an optional prefix cache: the unchanged decoder rescans the suffix after the last stored trigger. Earlier/later/no recording preserves text and expansion charges. false's default remains false. Validating an empty frame stack returns Ok, and decoding a trigger-free run copies/borrows the same text without charging references.")]
                        triggers.len() <
                        at.saturating_div(TEXT_BYTES_PER_TRIGGER).saturating_add(TEXT_TRIGGER_SLACK) =>
                    {
                        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Dec10:20585c297be8 Trigger recording is an optional prefix cache: the unchanged decoder rescans the suffix after the last stored trigger. Earlier/later/no recording preserves text and expansion charges. false's default remains false. Validating an empty frame stack returns Ok, and decoding a trigger-free run copies/borrows the same text without charging references.")]
                        triggers.push(trigger);
                    }
                    _ => recording =
                    // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "Dec10:b06a32da6b91 Trigger recording is an optional prefix cache: the unchanged decoder rescans the suffix after the last stored trigger. Earlier/later/no recording preserves text and expansion charges. false's default remains false. Validating an empty frame stack returns Ok, and decoding a trigger-free run copies/borrows the same text without charging references.")]
                    false,
                }
            }
        });
        let run = scanned.len;
        let needs_decode = scanned.first_decode.is_some();
        if
        // #[gamma::skip(cond.always_false, tag = "timeout", reason = "The recorded mutation emits an empty malformed-reference text run without consuming input.")]
        run == 0 {
            // The run begins with an `&` that is neither a general entity reference (handled
            // by the caller) nor a foldable character/predefined reference: it is malformed.
            return Err(self.err(Error::invalid_entity_reference).into());
        }
        if run == rest.len() {
            if !complete {
                self.check_text_len(rest)?;
                self.wait_for_scan(input, start, ScanKind::Text { reference: None });
                return Err(ParseFailure::NeedMore);
            }
            let raw = &input[start..];
            self.check_char_data(raw)?;
            if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:be704ef78199 Trigger recording is an optional prefix cache: the unchanged decoder rescans the suffix after the last stored trigger. Earlier/later/no recording preserves text and expansion charges. false's default remains false. Validating an empty frame stack returns Ok, and decoding a trigger-free run copies/borrows the same text without charging references.")]
            !self.validation_stack.is_empty() {
                self.validate_text(raw, false)?;
            }
            // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "Publishing the final text event must consume its input.")]
            self.bump(raw.len());
            let text = if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:b4b43974b957 Trigger recording is an optional prefix cache: the unchanged decoder rescans the suffix after the last stored trigger. Earlier/later/no recording preserves text and expansion charges. false's default remains false. Validating an empty frame stack returns Ok, and decoding a trigger-free run copies/borrows the same text without charging references.")]
            needs_decode || self.doc_is_11 {
                let triggers = mem::take(&mut self.text_triggers);
                let result = self.decode_text_run(raw, &scanned, &triggers);
                // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "self.text_triggers is cleared or replaced at the start of every parse_text call; returning the scratch vector preserves heap capacity only.")]
                self.text_triggers = triggers;
                result?
            } else {
                XmlText::Borrowed(raw)
            };
            return Ok(XmlEvent::Text(text));
        }
        let raw = &input[start..start + run];
        self.check_char_data(raw)?;
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:0475f4528f72 Trigger recording is an optional prefix cache: the unchanged decoder rescans the suffix after the last stored trigger. Earlier/later/no recording preserves text and expansion charges. false's default remains false. Validating an empty frame stack returns Ok, and decoding a trigger-free run copies/borrows the same text without charging references.")]
        !self.validation_stack.is_empty() {
            self.validate_text(raw, false)?;
        }
        self.bump(run);
        let text = if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:51d3ee4ec585 Trigger recording is an optional prefix cache: the unchanged decoder rescans the suffix after the last stored trigger. Earlier/later/no recording preserves text and expansion charges. false's default remains false. Validating an empty frame stack returns Ok, and decoding a trigger-free run copies/borrows the same text without charging references.")]
        needs_decode || self.doc_is_11 {
            let triggers = mem::take(&mut self.text_triggers);
            let result = self.decode_text_run(raw, &scanned, &triggers);
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "self.text_triggers is cleared or replaced at the start of every parse_text call; returning the scratch vector preserves heap capacity only.")]
            self.text_triggers = triggers;
            result?
        } else {
            XmlText::Borrowed(raw)
        };
        Ok(XmlEvent::Text(text))
    }

    fn parse_entity_reference_event<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
    ) -> ParseResult<XmlEvent<'b>> {
        self.reject_content_in_empty_element()?;
        let start = self.pos;
        let semi = self.find_required(input, ";", Error::invalid_entity_reference, complete);
        if semi.is_err() {
            self.check_text_len(self.rest(input))?;
            if matches!(semi, Err(ParseFailure::NeedMore)) {
                self.wait_for_scan(input, start, ScanKind::Reference);
            }
        }
        let semi = semi?;
        self.check_text_len(&self.rest(input)[..=semi])?;
        // Surface the entity name (between `&` and `;`) as a dedicated event, after checking
        // it is a well-formed entity or character reference.
        let name = &input[start + 1..start + semi];
        let valid = if let Some(rest) = name.strip_prefix('#') {
            // A character reference must denote a legal XML `Char`, not merely be
            // syntactically well-formed.
            chars::decode_numeric_char_ref(rest, self.doc_is_11).is_some()
        } else {
            chars::is_valid_name(name)
        };
        if !valid {
            return Err(self.err(Error::invalid_entity_reference).into());
        }
        if !name.starts_with('#') && decode_predefined_entity(name).is_none() {
            self.validate_general_entity_reference(name, false)?;
        }
        // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "Publishing an entity-reference event must consume the reference.")]
        self.bump(semi + 1);
        Ok(XmlEvent::EntityReference(XmlText::Borrowed(name)))
    }

    /// Pop the next pending event, coalescing adjacent character data from expanded entities
    /// with each other and with any following character data in `input` when coalescing is
    /// enabled.
    #[cold]
    #[inline(never)]
    fn pop_coalesced_pending<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
    ) -> ParseResult<Option<XmlEvent<'b>>> {
        debug_assert!(!self.pending.is_empty());
        // #[gamma::skip(cond.always_false, cond.negate, logical.or_remove_right, logical.or_to_and, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        if !self.options.coalesce_character_data()
            // #[gamma::skip(unary.remove_not, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
            || !matches!(
                self.pending.front().map(|ev| &ev.event),
                Some(XmlEvent::Text(_) | XmlEvent::CData(_))
            )
        {
            return Ok(self.pop_pending_event());
        }
        let mut out = String::new();
        for (consumed, ev) in self.pending.iter().enumerate() {
            let (XmlEvent::Text(t) | XmlEvent::CData(t)) = &ev.event else {
                // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                self.pending.drain(..consumed);
                return Ok(Some(XmlEvent::Text(XmlText::Owned(out.into_boxed_str()))));
            };
            out.push_str(t.as_str());
            self.check_coalesced_len(&out)?;
        }
        // All remaining pending events are Text/CData; combine them with any character data that
        // follows in `input`. Save `pending` across the call so `NeedMore` / `NeedResource`
        // leaves it intact for snapshot rollback and retry.
        let saved = mem::take(&mut self.pending);
        match self.parse_coalesced_text_into(input, complete, out) {
            Ok(event) => Ok(event),
            Err(err) => {
                debug_assert!(
                    self.pending.is_empty(),
                    "parse_coalesced_text_into only queues pending events immediately before Ok"
                );
                self.pending = saved;
                Err(err)
            }
        }
    }

    pub(super) fn parse_coalesced_text<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
    ) -> ParseResult<Option<XmlEvent<'b>>> {
        self.parse_coalesced_text_into(input, complete, String::new())
    }

    #[expect(
        clippy::too_many_lines,
        reason = "coalescing keeps lexical continuation, limits, and reference boundaries together"
    )]
    fn parse_coalesced_text_into<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
        mut out: String,
    ) -> ParseResult<Option<XmlEvent<'b>>> {
        // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "equivalent", reason = "The only break is at non-CDATA less-than markup; another iteration immediately returns the identical accumulated Text event without moving the cursor.")]
        loop {
            if self.options.entity_references_as_events() && self.cur(input) == Some(b'&') {
                if out.is_empty() {
                    return self.parse_entity_reference_event(input, complete).map(Some);
                }
                return Ok(Some(XmlEvent::Text(XmlText::Owned(out.into_boxed_str()))));
            }
            if
            // #[gamma::skip(cond.always_false, tag = "outofmem", reason = "Treating a CDATA opener as ordinary markup leaves the coalescing cursor unchanged while retry buffers grow.")]
            self.starts_with(
                input,
                // #[gamma::skip(literal.str_to_xyzzy, tag = "outofmem", reason = "An unrecognized CDATA opener leaves the coalescing cursor at the same markup boundary.")]
                "<![CDATA[",
            ) {
                self.bump(9);
                let end = match self.find_text_end(input, "]]>", complete) {
                    Err(ParseFailure::NeedMore) => {
                        let body = self.incomplete_delimited_text(input, "]]>");
                        append_xml_text(&mut out, &self.normalize_borrowed(body));
                        self.check_coalesced_len(&out)?;
                        self.limit_coalesced_retry(input, out.len());
                        return Err(ParseFailure::NeedMore);
                    }
                    result => result?,
                };
                let body = &self.rest(input)[..end];
                self.check_text_len(body)?;
                if self.is_validating()
                    && let Some(frame) = self.validation_stack.last()
                    && (
                        // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "validate_element_start constructs every EMPTY frame with allows_text false, so is_empty implies the left disjunct.")]
                        !frame.allows_text || frame.is_empty
                    )
                {
                    return Err(self
                        .err_ctx(
                            Error::well_formedness,
                            "CDATA section not allowed in element content",
                        )
                        .into());
                }
                let normalized = self.normalize_borrowed(body);
                append_xml_text(&mut out, &normalized);
                self.check_coalesced_len(&out)?;
                self.bump(end + 3);
            } else if self.cur(input).is_none() {
                // The available input ended exactly on a construct boundary (e.g. immediately
                // after a `]]>` or a `&name;`). More input may still continue this run, so on the
                // streaming path defer instead of misreporting it as a malformed reference. On the
                // complete path the document is simply truncated inside content, which is an
                // unexpected end of input rather than a malformed entity reference.
                if !complete {
                    self.wait_for_scan(input, self.pos, ScanKind::Text { reference: None });
                    self.limit_coalesced_retry(input, out.len());
                    return Err(ParseFailure::NeedMore);
                }
                if self.options.recover() {
                    return Ok(Some(XmlEvent::Text(XmlText::Owned(out.into_boxed_str()))));
                }
                return Err(self.err(Error::unexpected_eof).into());
            } else if self.cur(input)
                != Some(
                    // #[gamma::skip(literal.byte_to_distinct, tag = "outofmem", reason = "The less-than sentinel must stop ordinary-text coalescing at a markup boundary.")]
                    b'<',
                )
            {
                let start = self.pos;
                let run = Self::text_run_with_reference_boundaries(
                    self.rest(input),
                    self.options.entity_references_as_events(),
                )
                .0;
                if
                // #[gamma::skip(cond.always_false, tag = "timeout", reason = "A zero run at a general reference must enter entity expansion instead of decoding an empty run repeatedly.")]
                is_zero(run) {
                    if
                    // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "This branch is reached only for a zero ordinary-text run while not at less-than markup; the text scanner returns zero here only at ampersand.")]
                    self.cur(input) == Some(b'&')
                        && self.is_general_ref_start(input, complete)?
                    {
                        self.reject_content_in_empty_element()?;
                        let events = self.expand_general_entity_events_at_current(input)?;
                        let mut iter = events.into_iter();
                        while let Some(ev) = iter.next() {
                            match ev.event {
                                XmlEvent::Text(t) => {
                                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Every Text visited before the first markup event was already validated in the restored outer frame by entity parse_text. Nonempty EMPTY/standalone text is rejected there, and NEL/LSEP references stay encoded until that validation, so this repeat cannot fail.")]
                                    self.validate_text(
                                        t.as_str(),
                                        // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Entity Text preceding markup already passed validation in this outer frame. Literal NEL/LSEP are normalized, while referenced NEL/LSEP stay encoded for the earlier raw-text check; changing their classification here cannot change acceptance.")]
                                        true,
                                    )?;
                                    out.push_str(t.as_str());
                                    self.check_coalesced_len(&out)?;
                                }
                                XmlEvent::CData(t) => {
                                    out.push_str(t.as_str());
                                    self.check_coalesced_len(&out)?;
                                }
                                other => {
                                    self.pending.push_back(
                                        crate::reader::entity_event::EntityEvent {
                                            event: other,
                                            base_uri: ev.base_uri,
                                        },
                                    );
                                    self.pending.extend(iter);
                                    if out.is_empty() {
                                        return Ok(self.pop_pending_event());
                                    }
                                    return Ok(Some(XmlEvent::Text(XmlText::Owned(
                                        out.into_boxed_str(),
                                    ))));
                                }
                            }
                        }
                        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Every append to out inside the entity-event loop and before entering parse_coalesced_text_into already enforces check_coalesced_len, so this post-loop check cannot fail.")]
                        self.check_coalesced_len(&out)?;
                        continue;
                    }
                    return Err(self.err(Error::invalid_entity_reference).into());
                }
                if run == self.rest(input).len() && !complete {
                    let raw = &input[start..start + run];
                    self.check_text_len(raw)?;
                    let text = self.decode(
                        raw,
                        // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "This decoded prefix is discarded on NeedMore and used only for its byte length; attribute whitespace replacement preserves the length of the same normalized or reference-decoded text.")]
                        false,
                    )?;
                    append_xml_text(&mut out, &text);
                    self.check_coalesced_len(&out)?;
                    self.wait_for_scan(input, start, ScanKind::Text { reference: None });
                    self.limit_coalesced_retry(input, out.len());
                    return Err(ParseFailure::NeedMore);
                }
                let raw = &input[start..start + run];
                self.check_char_data(raw)?;
                self.validate_text(raw, false)?;
                let text = self.decode(raw, false)?;
                append_xml_text(&mut out, &text);
                self.check_coalesced_len(&out)?;
                self.bump(run);
            } else {
                if !complete && "<![CDATA[".starts_with(self.rest(input)) {
                    self.wait_for_scan(input, self.pos, ScanKind::CdataOpener);
                    self.limit_coalesced_retry(input, out.len());
                    return Err(ParseFailure::NeedMore);
                }
                return Ok(Some(XmlEvent::Text(XmlText::Owned(out.into_boxed_str()))));
            }
            if !complete && "<![CDATA[".starts_with(self.rest(input)) {
                self.wait_for_scan(input, self.pos, ScanKind::CdataOpener);
                self.limit_coalesced_retry(input, out.len());
                return Err(ParseFailure::NeedMore);
            }
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Skipping this break performs one extra iteration at non-CDATA markup, which returns the same Text event and cursor immediately.")]
            !self.starts_with(
                input,
                // #[gamma::skip(literal.str_to_empty, tag = "equivalent", reason = "An empty starts-with suppresses this break; the next iteration returns the same accumulated text at the same non-CDATA markup cursor.")]
                "<![CDATA[",
            ) && self.cur(input)
                == Some(
                    // #[gamma::skip(literal.byte_to_nul, tag = "equivalent", reason = "XML character preflight forbids NUL; missing the less-than break merely adds the next identical Text return without moving its markup cursor.")]
                    b'<',
                )
            {
                break;
            }
        }
        Ok(Some(XmlEvent::Text(XmlText::Owned(out.into_boxed_str()))))
    }

    /// Enforce [`ReaderOptions::max_text_len`] against the *coalesced* run, not merely each
    /// contributing segment: without this a caller could assemble an arbitrarily large `Text`
    /// event out of individually-legal pieces.
    fn check_coalesced_len(&self, out: &str) -> ParseResult<()> {
        if out.len() > self.options.max_text_len() {
            return Err(self
                .err_ctx(Error::resource_limit, "text length limit exceeded")
                .into());
        }
        Ok(())
    }

    /// XML 1.0 2nd-edition errata E15: an element declared EMPTY must be literally empty — it may
    /// not contain a comment, PI, or entity reference (nor text/children). Rejects such content when
    /// validating and the innermost open element is EMPTY (W3C rmt-e2e-15a/15b/15c).
    fn reject_content_in_empty_element(&self) -> ParseResult<()> {
        if self.is_validating()
            && let Some(frame) = self.validation_stack.last()
            && frame.is_empty
        {
            return Err(self
                .err_ctx(
                    Error::well_formedness,
                    "an EMPTY element must not contain any content",
                )
                .into());
        }
        Ok(())
    }

    pub(super) fn parse_pi<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
    ) -> ParseResult<XmlEvent<'b>> {
        self.bump(2);
        self.reject_content_in_empty_element()?;
        let target = self.read_name(input, complete)?;
        if target.eq_ignore_ascii_case("xml") {
            return Err(self
                .err_ctx(Error::malformed_tag, "reserved PI target 'xml'")
                .into());
        }
        // Under Namespaces in XML, a PI target is an NCName (no colon).
        if self.options.namespaces() && target.contains(':') {
            return Err(self
                .err_ctx(Error::well_formedness, "colon in PI target")
                .into());
        }
        // PI ::= '<?' PITarget (S (Char* - (Char* '?>' Char*)))? '?>' - if any data
        // follows the target it must be separated by whitespace.
        let next = self.cur(input);
        let ends_now =
            // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "A suffix beginning with the two-byte PI terminator necessarily has question-mark as its next byte.")]
            next == Some(b'?') && self.starts_with_or_need_more(input, "?>", complete)?;
        if !ends_now && !matches!(next, Some(b' ' | b'\t' | b'\r' | b'\n')) {
            return Err(self
                .err_ctx(Error::malformed_tag, "missing space after PI target")
                .into());
        }
        let end = self.find_text_end(input, "?>", complete)?;
        let mut data = &self.rest(input)[..end];
        self.check_text_len(data)?;
        self.bump(end + 2);
        data = data.trim_start_matches(
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Whitespace membership is independent of the pattern array order.")]
            [' ', '\t', '\r', '\n'],
        );
        Ok(XmlEvent::ProcessingInstruction {
            target: XmlText::Borrowed(target),
            data: self.normalize_borrowed(data),
        })
    }

    pub(super) fn parse_comment<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
    ) -> ParseResult<XmlEvent<'b>> {
        self.bump(4);
        self.reject_content_in_empty_element()?;
        // Comment ::= '<!--' ((Char - '-') | ('-' (Char - '-')))* '-->' - the content
        // may not contain `--` nor end with `-` (which would form `--` with the closer).
        // A well-formed comment's first `--` is therefore its closer, so one scan both finds
        // the end and validates the body; anything else takes the full check.
        let bytes = input.as_bytes();
        let closer = scan::find(bytes, self.pos, b"--").filter(|&end| {
            bytes.get(
                self.pos + end +
                // #[gamma::skip(literal.int_decrement, literal.int_to_zero, tag = "equivalent", reason = "Missing this closer shortcut falls back to the same terminator search and full comment-body validation.")]
                2,
            ) == Some(&b'>')
        });
        let end = match closer {
            Some(end) => end,
            None => self.find_text_end(input, "-->", complete)?,
        };
        let body = &self.rest(input)[..end];
        self.check_text_len(body)?;
        if
        // #[gamma::skip(logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "A recognized first double-dash closer proves the preceding body has no double dash or trailing dash; a missed first closer proves the generic body is invalid.")]
        closer.is_none()
            && (scan::contains_pair(body.as_bytes(), b'-', b'-') || body.ends_with('-'))
        {
            return Err(self.err_ctx(Error::malformed_tag, "'--' in comment").into());
        }
        self.bump(end + 3);
        Ok(XmlEvent::Comment(self.normalize_borrowed(body)))
    }

    pub(super) fn parse_cdata<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
    ) -> ParseResult<XmlEvent<'b>> {
        if self.depth == 0 && self.entity_stack.is_empty() {
            return Err(self
                .err_ctx(Error::well_formedness, "CDATA outside root")
                .into());
        }
        self.bump(9);
        let end = self.find_text_end(input, "]]>", complete)?;
        let body = &self.rest(input)[..end];
        self.check_text_len(body)?;
        // A CDATA section is character data; in element content or an EMPTY element it is
        // invalid regardless of whether it is whitespace.
        if self.is_validating()
            && let Some(frame) = self.validation_stack.last()
            &&
                // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "An EMPTY validation frame always has allows_text false, so is_empty adds no rejecting case.")]
                (!frame.allows_text || frame.is_empty)
        {
            return Err(self
                .err_ctx(
                    Error::well_formedness,
                    "CDATA section not allowed in element content",
                )
                .into());
        }
        self.bump(end + 3);
        Ok(XmlEvent::CData(self.normalize_borrowed(body)))
    }
}

#[cfg(test)]
mod content_tests {
    #![expect(
        clippy::assertions_on_result_states,
        clippy::panic,
        reason = "test code"
    )]

    use super::*;
    use crate::stream::ReaderOptions;
    use alloc::string::ToString;

    #[test]
    fn campaign_complete_reference_eof_is_an_error_not_a_retry() {
        let mut parser = Parser::new(ReaderOptions::default());
        assert!(matches!(
            parser.parse_entity_reference_event("&", true),
            Err(ParseFailure::Error(_))
        ));
    }

    #[test]
    fn replay_complete_unknown_markup_prefix_is_an_error_not_a_refill() {
        let mut parser = Parser::new(ReaderOptions::default());
        parser.phase = Phase::Content;
        parser.depth = 1;
        let error = concrete_error(parser.parse_content("<!-", true));
        assert!(error.is_malformed_tag());
    }

    #[test]
    fn replay_coalescing_preserved_references_never_inserts_an_empty_text_event() {
        for (input, first, second) in [("&amp;<", "amp", None), ("x&amp;<", "x", Some("amp"))] {
            let mut parser = Parser::new(coalescing().with_entity_references_as_events(true));
            let event = parser
                .parse_coalesced_text(input, true)
                .unwrap_or_else(|_| panic!("a preserved reference parses"))
                .expect("a reference or preceding text event");
            if let Some(reference) = second {
                assert!(matches!(event, XmlEvent::Text(text) if text.as_str() == first));
                let event = parser
                    .parse_coalesced_text(input, true)
                    .unwrap_or_else(|_| panic!("the reference follows the preceding text"))
                    .expect("a reference event");
                assert!(
                    matches!(event, XmlEvent::EntityReference(name) if name.as_str() == reference)
                );
            } else {
                assert!(matches!(event, XmlEvent::EntityReference(name) if name.as_str() == first));
            }
            assert_eq!(parser.pos, input.len() - 1);
        }
    }

    #[test]
    fn replay_coalescing_complete_cdata_preserves_the_delimiter_and_body() {
        for input in ["<![CDATA[abc]]><", "x<![CDATA[abc]]><"] {
            let mut parser = Parser::new(coalescing());
            let event = parser
                .parse_coalesced_text(input, true)
                .unwrap_or_else(|_| panic!("a terminated CDATA section parses"))
                .expect("a text event");
            let expected = if input.starts_with('x') {
                "xabc"
            } else {
                "abc"
            };
            assert!(matches!(event, XmlEvent::Text(text) if text.as_str() == expected));
            assert_eq!(parser.pos, input.len() - 1);
        }
    }

    // coverage:off -- test assertion helper also handles outcomes that these error fixtures must not produce.
    fn concrete_error<T>(result: ParseResult<T>) -> Error {
        result
            .err()
            .and_then(|failure| match failure {
                ParseFailure::Error(error) => Some(*error),
                ParseFailure::NeedMore | ParseFailure::NeedResource { .. } => None,
            })
            .expect("expected a concrete error")
    }
    // coverage:on

    #[test]
    fn complete_empty_input_is_a_document_error_not_a_streaming_wait() {
        let mut parser = Parser::new(ReaderOptions::default());
        assert!(matches!(
            parser.parse_content("", true),
            Err(ParseFailure::Error(_))
        ));
    }

    #[test]
    fn truncated_xml_declaration_waits_only_on_the_streaming_path() {
        let mut streaming = Parser::new(ReaderOptions::default());
        assert!(matches!(
            streaming.parse_declaration("<?xml", false),
            Err(ParseFailure::NeedMore)
        ));
        assert!(matches!(
            streaming.parse_declaration("<?x", false),
            Err(ParseFailure::NeedMore)
        ));

        let mut complete = Parser::new(ReaderOptions::default());
        assert!(matches!(
            complete.parse_declaration("<?xml", true),
            Err(ParseFailure::Error(_))
        ));
    }

    #[test]
    fn coalesced_text_limit_keeps_its_diagnostic() {
        let parser = Parser::new(ReaderOptions::default().with_max_text_len(2));
        let error = concrete_error(parser.check_coalesced_len("abc"));
        assert!(error.to_string().contains("text length limit exceeded"));
    }

    /// `<?xml` followed by a name character is an ordinary processing instruction target, not the
    /// XML declaration: the parser must report that there is *no* declaration rather than
    /// manufacture an empty one.
    // coverage:off -- this test asserts the start-document event; its other-event arm must fail the test.
    #[test]
    fn an_xml_prefixed_pi_target_is_not_a_declaration() {
        let mut parser = Parser::new(ReaderOptions::default());
        assert!(matches!(
            parser.parse_declaration("<?xmlfoo?><r/>", true),
            Ok(None)
        ));

        let mut reader = crate::stream::adapters::StringEventReader::from_str("<?xmlfoo?><r/>");
        let declaration = reader
            .next_raw_event()
            .expect("the first event is the document start")
            .expect("document start must parse");
        let declaration = match declaration {
            XmlEvent::StartDocument { declaration } => Some(declaration),
            _ => None,
        }
        .expect("the first event is the document start");
        assert!(declaration.is_none());
    }
    // coverage:on

    /// Input that runs out exactly on a construct boundary inside content is a *truncated*
    /// document on the complete path, and merely an incomplete buffer on the streaming one.
    /// Both are errors, so only the failure kind tells them apart.
    #[test]
    fn coalesced_text_separates_truncation_from_waiting_for_more_input() {
        let mut complete = Parser::new(coalescing());
        let error = concrete_error(complete.parse_coalesced_text("<![CDATA[x]]>", true));
        assert!(error.is_unexpected_eof(), "{error:?}");

        let mut streaming = Parser::new(coalescing());
        assert!(matches!(
            streaming.parse_coalesced_text("<![CDATA[x]]>", false),
            Err(ParseFailure::NeedMore)
        ));
    }

    /// An `&` that does not begin a general entity reference is a malformed reference in its own
    /// right; attempting to expand it instead would report the wrong failure.
    #[test]
    fn coalesced_text_diagnoses_an_ampersand_that_starts_no_reference() {
        for text in ["&bad<", "&bad", "&"] {
            let mut parser = Parser::new(coalescing());
            let error = concrete_error(parser.parse_coalesced_text(text, true));
            assert!(error.is_invalid_entity_reference(), "{text}: {error:?}");
        }
    }

    /// Coalesced character data is text, not an attribute value: tabs and newlines within it are
    /// delivered as written rather than normalized to spaces.
    // coverage:off -- this fixture must return a text event; a different event fails the assertion.
    #[test]
    fn coalesced_text_is_not_attribute_value_normalized() {
        let mut parser = Parser::new(coalescing());
        let text = parser
            .parse_coalesced_text("a\tb\nc&amp;d<![CDATA[e]]><", true)
            .ok()
            .flatten()
            .and_then(|event| match event {
                XmlEvent::Text(text) => Some(text),
                _ => None,
            })
            .expect("the whole run coalesces into one text event");
        assert_eq!(text.as_str(), "a\tb\nc&de");
    }
    // coverage:on

    /// The text a general entity expands to belongs to the surrounding coalesced run, not to a
    /// separate event of its own.
    #[test]
    fn coalesced_text_absorbs_the_text_an_entity_expands_to() {
        let mut reader = crate::stream::adapters::StringEventReader::from_str_with_options(
            r#"<!DOCTYPE r [<!ENTITY e "mid">]><r>x&e;y</r>"#,
            &coalescing(),
        );
        let mut texts = Vec::new();
        while let Some(event) = reader.next_raw_event() {
            if let XmlEvent::Text(text) = event.expect("the document is well formed") {
                texts.push(text.as_str().to_string());
            }
        }
        assert_eq!(texts, ["xmidy".to_string()]);
    }

    /// An entity-reference *event* reports a reference in content, where a reference to an
    /// external entity is legal — unlike the same reference inside an attribute value.
    #[test]
    fn an_external_entity_reference_event_is_legal_in_content() {
        let mut reader = crate::stream::adapters::StringEventReader::from_str_with_options(
            r#"<!DOCTYPE r [<!ENTITY e SYSTEM "e.ent">]><r>&e;</r>"#,
            &ReaderOptions::default().with_entity_references_as_events(true),
        );
        let mut names = Vec::new();
        while let Some(event) = reader.next_raw_event() {
            if let XmlEvent::EntityReference(name) =
                event.expect("an external entity may be referenced in content")
            {
                names.push(name.as_str().to_string());
            }
        }
        assert_eq!(names, ["e".to_string()]);
    }

    /// §4.4.2: a reference bypasses end-of-line normalization, so NEL arriving through one is
    /// character data rather than ignorable whitespace — which element content forbids.
    /// §4.4.2: a reference bypasses end-of-line normalization, so an XML 1.1 NEL written as a
    /// character reference is character data rather than an ignorable line ending — which element
    /// content forbids, however the reference reaches the content.
    // coverage:off -- this negative test must find an error before the reader reaches EOF.
    #[test]
    fn a_referenced_xml11_line_ending_is_character_data_in_element_content() {
        let xml = concat!(
            r#"<?xml version="1.1"?>"#,
            r#"<!DOCTYPE r [<!ELEMENT r (c)><!ELEMENT c EMPTY><!ENTITY e "&#133;">]>"#,
            "<r>&e;<c/></r>"
        );
        let mut reader = crate::stream::adapters::StringEventReader::from_str_with_options(
            xml,
            &coalescing().with_dtd(crate::stream::DtdPolicy::Validate),
        );
        let error = loop {
            match reader.next_raw_event() {
                Some(Ok(_)) => {}
                Some(Err(error)) => break Some(error),
                None => break None,
            }
        }
        .expect("a referenced NEL is character data, which element content forbids");
        assert!(
            error
                .to_string()
                .contains("character data not allowed in element content"),
            "{error}"
        );

        // A literal NEL *is* a line ending, so the same document is accepted when the entity
        // carries one rather than a reference to one.
        let literal = concat!(
            r#"<?xml version="1.1"?>"#,
            "<!DOCTYPE r [<!ELEMENT r (c)><!ELEMENT c EMPTY><!ENTITY e \"\u{85}\">]>",
            "<r>&e;<c/></r>"
        );
        let mut reader = crate::stream::adapters::StringEventReader::from_str_with_options(
            literal,
            &coalescing().with_dtd(crate::stream::DtdPolicy::Validate),
        );
        while let Some(event) = reader.next_raw_event() {
            event.expect("a literal NEL is an ignorable line ending in element content");
        }
    }
    // coverage:on

    fn coalescing() -> ReaderOptions {
        ReaderOptions::default().with_coalesce_character_data(true)
    }

    // coverage:off -- this test asserts text events for its fixed set of valid text inputs.
    #[test]
    fn gamma_content_text_path_table_preserves_cursor_and_borrowing() {
        for (input, complete, expected, pos) in [
            ("plain", true, "plain", 5),
            ("a\tb", true, "a\tb", 3),
            ("a\rb", true, "a\nb", 3),
            ("plain<", true, "plain", 5),
            ("a\tb<", true, "a\tb", 3),
            ("a&amp;b<", true, "a&b", 7),
        ] {
            let mut parser = Parser::new(ReaderOptions::default());
            let event = parser
                .parse_text(input, complete)
                .unwrap_or_else(|_| panic!("{input} must parse"));
            let text = match event {
                XmlEvent::Text(text) => Some(text),
                _ => None,
            }
            .expect("text event expected");
            assert_eq!(text.as_str(), expected, "{input}");
            assert_eq!(parser.pos, pos, "{input}");
            if input == "plain" {
                assert!(matches!(text, XmlText::Borrowed(_)));
            }
        }

        let mut streaming = Parser::new(ReaderOptions::default());
        assert!(matches!(
            streaming.parse_text("plain", false),
            Err(ParseFailure::NeedMore)
        ));
        assert_eq!(streaming.pos, 0);

        let mut outside_root = Parser::new(ReaderOptions::default());
        outside_root.phase = Phase::Content;
        let error = outside_root
            .parse_content(" \tx<r/>", true)
            .expect_err("mixed outside-root text is not whitespace");
        assert!(matches!(error, ParseFailure::Error(_)));
    }
    // coverage:on

    // coverage:off -- this test asserts a text event before the markup boundary.
    #[test]
    fn gamma_content_coalescing_boundary_and_limit_are_exact() {
        let mut p = Parser::new(coalescing());
        let text = p
            .parse_coalesced_text("ab<r>", true)
            .unwrap_or_else(|_| panic!("text before markup must parse"))
            .and_then(|event| match event {
                XmlEvent::Text(text) => Some(text),
                _ => None,
            })
            .expect("text event expected");
        assert_eq!(text.as_str(), "ab");
        assert_eq!(p.pos, 2);

        let p = Parser::new(ReaderOptions::default().with_max_text_len(3));
        assert!(p.check_coalesced_len("abc").is_ok());
        assert!(p.check_coalesced_len("abcd").is_err());

        let mut waiting = Parser::new(coalescing());
        assert!(matches!(
            waiting.parse_coalesced_text("ab", false),
            Err(ParseFailure::NeedMore)
        ));
        assert_eq!(waiting.pos, 0);
    }
    // coverage:on

    // coverage:off -- the innermost validation frame must yield a text event for this fixture.
    #[test]
    fn gamma_content_validation_uses_only_the_innermost_frame() {
        let outer = crate::reader::validation_frame::ValidationFrame {
            name: crate::Atom::XML,
            children: Vec::new(),
            declared: true,
            allows_text: false,
            is_empty: true,
            external_element_content: false,
            records_children: true,
        };
        let inner = crate::reader::validation_frame::ValidationFrame {
            name: crate::Atom::XMLNS,
            children: Vec::new(),
            declared: true,
            allows_text: true,
            is_empty: false,
            external_element_content: false,
            records_children: true,
        };
        let mut p = Parser::new(coalescing().with_dtd(crate::stream::DtdPolicy::Validate));
        p.validation_stack.push(outer);
        p.validation_stack.push(inner);
        let text = p
            .parse_coalesced_text("<![CDATA[x]]><", true)
            .unwrap_or_else(|_| panic!("the innermost frame permits CDATA"))
            .and_then(|event| match event {
                XmlEvent::Text(text) => Some(text),
                _ => None,
            })
            .expect("text event expected");
        assert_eq!(text.as_str(), "x");

        let mut p =
            Parser::new(ReaderOptions::default().with_dtd(crate::stream::DtdPolicy::Validate));
        p.validation_stack
            .push(crate::reader::validation_frame::ValidationFrame {
                name: crate::Atom::XML,
                children: Vec::new(),
                declared: true,
                allows_text: false,
                is_empty: true,
                external_element_content: false,
                records_children: true,
            });
        p.validation_stack
            .push(crate::reader::validation_frame::ValidationFrame {
                name: crate::Atom::XMLNS,
                children: Vec::new(),
                declared: true,
                allows_text: true,
                is_empty: false,
                external_element_content: false,
                records_children: true,
            });
        p.depth = 1;
        assert!(p.parse_cdata("<![CDATA[x]]>", true).is_ok());
        p.pos = 0;
        assert!(p.parse_comment("<!--ok-->", true).is_ok());
    }
    // coverage:on

    #[test]
    fn gamma_content_reusing_path_delivers_a_pending_empty_end() {
        let mut queued = Parser::new(ReaderOptions::default());
        queued.pending.push_back(XmlEvent::EndDocument.into());
        let mut queued_attributes = None;
        let mut queued_namespaces = None;
        assert!(matches!(
            queued.next_inner_reusing("", true, &mut queued_attributes, &mut queued_namespaces),
            Ok(Some(XmlEvent::EndDocument))
        ));

        let mut p = Parser::new(ReaderOptions::default());
        let mut attributes = None;
        let mut namespaces = None;
        assert!(matches!(
            p.next_inner_reusing("<r/>", true, &mut attributes, &mut namespaces),
            Ok(Some(XmlEvent::StartDocument { .. }))
        ));
        assert!(matches!(
            p.next_inner_reusing("<r/>", true, &mut attributes, &mut namespaces),
            Ok(Some(XmlEvent::StartElement { .. }))
        ));
        assert!(p.pending_end.is_some());
        assert!(matches!(
            p.next_inner_reusing("<r/>", true, &mut attributes, &mut namespaces),
            Ok(Some(XmlEvent::EndElement { .. }))
        ));
        assert!(p.pending_end.is_none());
    }

    // coverage:off -- this test asserts that the legal leading hyphen yields a comment event.
    #[test]
    fn gamma_content_comment_closing_hyphen_is_not_a_leading_hyphen() {
        let mut trailing = Parser::new(ReaderOptions::default());
        let error = trailing
            .parse_comment("<!--x--->", true)
            .expect_err("a trailing content hyphen is malformed");
        assert!(matches!(error, ParseFailure::Error(_)));

        let mut leading = Parser::new(ReaderOptions::default());
        let event = leading
            .parse_comment("<!---x-->", true)
            .unwrap_or_else(|_| panic!("a single leading hyphen is legal"));
        let text = match event {
            XmlEvent::Comment(text) => Some(text),
            _ => None,
        }
        .expect("comment expected");
        assert_eq!(text.as_str(), "-x");
    }
    // coverage:on

    // coverage:off -- this test asserts that the XML 1.1 line ending yields a text event.
    #[test]
    fn gamma_content_xml11_text_keeps_literal_and_reference_origins_distinct() {
        let frame = crate::reader::validation_frame::ValidationFrame {
            name: crate::Atom::XML,
            children: Vec::new(),
            declared: true,
            allows_text: false,
            is_empty: false,
            external_element_content: false,
            records_children: true,
        };

        let mut literal = Parser::new(coalescing().with_dtd(crate::stream::DtdPolicy::Validate));
        literal.doc_is_11 = true;
        literal.validation_stack.push(frame.clone());
        assert!(literal.parse_coalesced_text("\u{85}<", true).is_ok());

        let mut referenced = Parser::new(coalescing().with_dtd(crate::stream::DtdPolicy::Validate));
        referenced.doc_is_11 = true;
        referenced.validation_stack.push(frame);
        assert!(referenced.parse_coalesced_text("&#133;<", true).is_err());

        let mut direct =
            Parser::new(ReaderOptions::default().with_dtd(crate::stream::DtdPolicy::Validate));
        direct.doc_is_11 = true;
        direct
            .validation_stack
            .push(crate::reader::validation_frame::ValidationFrame {
                name: crate::Atom::XML,
                children: Vec::new(),
                declared: true,
                allows_text: false,
                is_empty: false,
                external_element_content: false,
                records_children: true,
            });
        let event = direct
            .parse_text("\u{85}<", true)
            .unwrap_or_else(|_| panic!("a literal XML 1.1 line ending is ignorable"));
        let text = match event {
            XmlEvent::Text(text) => Some(text),
            _ => None,
        }
        .expect("text event expected");
        assert_eq!(text.as_str(), "\n");
    }
    // coverage:on

    #[test]
    fn pending_coalesced_text_enforces_limit_and_complete_flag() {
        let mut limited = Parser::new(coalescing().with_max_text_len(4));
        limited
            .pending
            .push_back(XmlEvent::Text(XmlText::from("123")).into());
        limited
            .pending
            .push_back(XmlEvent::CData(XmlText::from("456")).into());
        let mut attributes = None;
        let mut namespaces = None;
        let error = concrete_error(limited.next_inner_reusing(
            "<r/>",
            true,
            &mut attributes,
            &mut namespaces,
        ));
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert_eq!(error.context(), Some("text length limit exceeded"));

        let mut recovering = Parser::new(coalescing().with_recover(true));
        recovering
            .pending
            .push_back(XmlEvent::Text(XmlText::from("hi")).into());
        let event = recovering
            .next_inner_reusing("!", true, &mut attributes, &mut namespaces)
            .unwrap_or_else(|_| panic!("complete recovering pending text must succeed"))
            .expect("coalesced text event expected");
        assert!(matches!(event, XmlEvent::Text(text) if text.as_str() == "hi!"));
    }

    #[test]
    fn xml11_rejects_character_data_outside_root() {
        let mut parser = Parser::new(ReaderOptions::default());
        parser.phase = Phase::Content;
        parser.doc_is_11 = true;
        let error = concrete_error(parser.parse_content("oops<r/>", true));
        assert_eq!(error.category(), crate::ErrorCategory::InvalidInput);
        assert_eq!(
            error.context(),
            Some("character data outside the root element")
        );
    }

    #[test]
    fn coalesced_text_else_branch_handles_partial_cdata_opener_and_remaining_budget() {
        let mut at_limit = Parser::new(coalescing().with_max_text_len(8));
        assert!(matches!(
            at_limit.parse_coalesced_text_into("<![CD", false, "1234".into()),
            Err(ParseFailure::NeedMore)
        ));
        assert!(
            at_limit
                .suspend_scan("<![CDATA[5678")
                .expect("exact remaining budget stays suspended")
        );

        let mut over_limit = Parser::new(coalescing().with_max_text_len(8));
        assert!(matches!(
            over_limit.parse_coalesced_text_into("<![CD", false, "1234".into()),
            Err(ParseFailure::NeedMore)
        ));
        assert!(
            !over_limit
                .suspend_scan("<![CDATA[56789")
                .expect("exceeding remaining budget triggers semantic replay")
        );

        let mut complete = Parser::new(coalescing());
        let event = complete
            .parse_coalesced_text_into("<![CD", true, "1234".into())
            .unwrap_or_else(|_| panic!("complete input must flush accumulated text"))
            .expect("accumulated text expected");
        assert!(matches!(event, XmlEvent::Text(text) if text.as_str() == "1234"));

        let mut non_cdata = Parser::new(coalescing());
        let event = non_cdata
            .parse_coalesced_text_into("<b/>", false, "1234".into())
            .unwrap_or_else(|_| panic!("non-CDATA markup must flush accumulated text"))
            .expect("accumulated text expected");
        assert!(matches!(event, XmlEvent::Text(text) if text.as_str() == "1234"));
    }
}
