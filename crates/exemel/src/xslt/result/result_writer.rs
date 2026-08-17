//! Serializes XSLT results into eager strings or caller-provided output memory.

use crate::U64Cell;
use crate::escape::{EscapeConfig, WsEscape, escape_byte};
use alloc::sync::Arc;
use core::iter;

use crate::simd::first_attr_escape;
use crate::writer::output_chunk::DEFAULT_OUTPUT_CHUNK_SIZE;
use crate::{Error, Position, Result};
use alloc::string::String;
use alloc::vec::Vec;
use bytesbuf::BytesView;
use bytesbuf::mem::Memory;
use core::mem;
use core::num::NonZeroUsize;

use super::output_buffer::OutputBuffer;
use super::prolog_op::PrologOp;
use super::rtf_op::RtfOp;
use crate::xslt::stylesheet::{
    is_valid_encoding_name, is_valid_media_type, is_valid_pubid, is_valid_system_id,
};
use crate::xslt::transformation_options::charge_default_work;

use super::OutputMethod;
use super::elem_state::ElemState;
use super::output_settings::OutputSettings;
use super::pending::Pending;
use super::pending_slot::PendingSlot;
use super::stack_elem::StackElem;
use super::stream_drain::StreamDrain;
use alloc::format;
use compact_str::CompactString;

/// Buffered bytes that make a streamed output chunk worth delivering between steps.
const STREAM_BATCH_BYTES: usize = 8 * 1024;

/// Element depth paired with the namespace prefix bindings active at that element.
type CdataNsScope = (usize, Vec<(Option<CompactString>, CompactString)>);

/// Accumulates serialized result markup.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent serialization and streaming flags are not mutually exclusive states"
)]
pub(crate) struct ResultWriter<'a> {
    buf: OutputBuffer<'a>,
    pending: PendingSlot,
    stack: Vec<StackElem>,
    /// Namespace bindings scoped by element depth, populated only when `cdata-section-elements`
    /// is configured so common transforms avoid a per-element `Vec` on `StackElem`.
    cdata_ns_bindings: Vec<CdataNsScope>,
    settings: OutputSettings,
    root_name: Option<CompactString>,
    root_elements: u8,
    root_text: bool,
    /// Whether the effective output method is settled (see `OutputSettings::method_specified`).
    method_decided: bool,
    /// Only the undecided prolog is retained, not a result document.
    prolog: Vec<PrologOp>,
    /// When `Some`, the writer records the result-tree fragment as nodes to build instead of rendering it into `buf`.
    /// See [`Self::capture_nodes`].
    ops: Option<Vec<RtfOp>>,
    /// When `Some` (result-tree-fragment capture), accumulates the unescaped character data as it
    /// is written, which is exactly the fragment's `XPath` string value. Capturing it here avoids
    /// re-deriving it by walking the finished fragment.
    plain: Option<String>,
    meter: Option<&'a (dyn Fn(u64) -> Result<()> + Sync)>,
    default_remaining: Option<Arc<U64Cell>>,
    meter_error: Option<Error>,
    stream_header: Option<OutputBuffer<'a>>,
    stream_closed: bool,
    stream_failed: bool,
    stream_mode: bool,
    stream_cdata_brackets: u8,
    escape_attribute_gt: bool,
    output_chunk_size: NonZeroUsize,
}

impl<'a> ResultWriter<'a> {
    #[cfg(test)]
    pub(crate) fn with_settings(settings: OutputSettings) -> Self {
        Self::with_meter(settings, None)
    }

    #[cfg(test)]
    pub(crate) fn with_meter(
        settings: OutputSettings,
        meter: Option<&'a (dyn Fn(u64) -> Result<()> + Sync)>,
    ) -> Self {
        Self::with_work_limit(settings, meter, None)
    }

    pub(crate) fn with_work_limit(
        settings: OutputSettings,
        meter: Option<&'a (dyn Fn(u64) -> Result<()> + Sync)>,
        default_remaining: Option<Arc<U64Cell>>,
    ) -> Self {
        let method_decided = settings.method_specified;
        Self {
            buf: OutputBuffer::eager(),
            pending: PendingSlot::new(),
            stack: Vec::new(),
            cdata_ns_bindings: Vec::new(),
            settings,
            root_name: None,
            root_elements: 0,
            root_text: false,
            method_decided,
            prolog: Vec::new(),
            ops: None,
            plain: None,
            meter,
            default_remaining,
            meter_error: None,
            stream_header: None,
            stream_closed: false,
            stream_failed: false,
            stream_mode: false,
            stream_cdata_brackets:
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The only readers of stream_cdata_brackets are stream_text_part/end_stream_text for a cdata=true run. Every production caller obtains that flag from begin_stream_text, which resets the counter to zero before returning true. A false run does not read the field. Thus the initial 0-to-1 replacement is overwritten before every possible read.")]
                0,
            escape_attribute_gt: false,
            output_chunk_size: DEFAULT_OUTPUT_CHUNK_SIZE,
        }
    }

    pub(crate) fn with_output_chunk_size(mut self, size: NonZeroUsize) -> Self {
        self.output_chunk_size = size;
        self
    }

    pub(crate) fn set_output_chunk_size(&mut self, size: NonZeroUsize) {
        self.output_chunk_size = size;
    }

    // #[gamma::skip(fn_value.one, fn_value.two, tag = "equivalent", reason = "The sole production consumers are StreamRenderer's positive-divisor partition clamp and pre-drain estimate. A reported size of one/two selects the safe four-byte minimum and earlier draining only. Actual delivery uses the unchanged output_chunk_size field directly in take_stream_view; escaping and full-input admission charges do not depend on these partitions.")]
    pub(crate) fn output_chunk_size(&self) -> NonZeroUsize {
        self.output_chunk_size
    }

    pub(crate) fn enable_streaming_with_method(&mut self, method: Option<OutputMethod>) {
        if let Some(method) = method {
            self.settings.method = method;
            self.settings.method_specified = true;
            self.method_decided = true;
        }
        self.stream_mode = true;
    }

    pub(crate) fn enable_chunked_output(
        &mut self,
        method: Option<OutputMethod>,
        memory: &'a (dyn Memory + Sync),
    ) {
        self.enable_streaming_with_method(method);
        assert!(
            self.buf.is_empty(),
            "streaming output must be enabled before serializing any result bytes"
        );
        self.buf = OutputBuffer::chunked(memory);
    }

    /// Preserve the restricted record serializer's XML attribute spelling.
    pub(crate) fn preserve_literal_attribute_escaping(&mut self) {
        self.escape_attribute_gt = true;
    }

    pub(crate) fn is_streaming(&self) -> bool {
        self.stream_mode
    }

    pub(crate) fn defers_prolog(&self) -> bool {
        !self.method_decided && self.pending.is_none()
    }

    fn charge(&mut self, units: usize) -> bool {
        if self.meter_error.is_some() {
            return false;
        }
        if let Some(meter) = self.meter
            && let Err(error) = meter(u64::try_from(units).unwrap_or(
                // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "The selected value is only the unwrap_or fallback of u64::try_from a usize length/count/charge. All supported Rust pointer widths are at most 64 bits, so conversion cannot fail and this fallback is unreachable.")]
                u64::MAX,
            ))
        {
            self.meter_error = Some(error);
            return false;
        }
        if let Some(remaining) = &self.default_remaining
            && let Err(error) = charge_default_work(
                remaining,
                u64::try_from(units).unwrap_or(
                    // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "The selected value is only the unwrap_or fallback of u64::try_from a usize length/count/charge. All supported Rust pointer widths are at most 64 bits, so conversion cannot fail and this fallback is unreachable.")]
                    u64::MAX,
                ),
            )
        {
            self.meter_error = Some(error);
            return false;
        }
        true
    }

    pub(crate) fn take_meter_error(&mut self) -> Option<Error> {
        self.meter_error.take()
    }

    #[cfg(test)]
    pub(crate) fn buffered_len(&self) -> usize {
        self.buf.len()
            + self
                .prolog
                .iter()
                .map(|op| match op {
                    PrologOp::Text(text) | PrologOp::RawText(text) => text.len(),
                    PrologOp::Comment(text) => text.len().saturating_add(7),
                    PrologOp::Pi(target, data) => {
                        target.len().saturating_add(data.len()).saturating_add(5)
                    }
                })
                .sum::<usize>()
            + self.stream_header.as_ref().map_or(0, OutputBuffer::len)
            + self.pending.as_ref().map_or(0, |tag| {
                tag.name.len()
                    + tag
                        .attrs
                        .iter()
                        .map(|(name, value, _)| name.len() + value.len())
                        .sum::<usize>()
            })
    }

    pub(crate) fn finish_checked(mut self) -> Result<String> {
        if self.stream_header.is_some() || self.stream_closed || self.stream_failed {
            return Err(Error::well_formedness(Position::START)
                .with_context("XSLT result writer already entered chunked output mode"));
        }
        self.flush();
        self.decide_method(None);
        if let Some(error) = self.meter_error.take() {
            return Err(error);
        }
        self.validate_header_settings()?;
        self.check_standalone_document()?;
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "When both budgets are absent, the extra final-size estimate and charge are side-effect-free; all budgeted writers already take this path.")]
        self.meter.is_none() && self.default_remaining.is_none() {
            return Ok(self.finish());
        }
        // The final serialization copies the buffered result into a fresh string and may add
        // declaration/doctype headers. Charge before that allocation rather than after `finish`.
        let header = self
            .settings
            .encoding
            .as_ref()
            .map_or(0usize, CompactString::len)
            .saturating_add(
                self.settings
                    .doctype_public
                    .as_ref()
                    .map_or(0, CompactString::len),
            )
            .saturating_add(
                self.settings
                    .doctype_system
                    .as_ref()
                    .map_or(0, CompactString::len),
            )
            .saturating_add(self.root_name.as_ref().map_or(0, CompactString::len))
            .saturating_add(128);
        self.charge(self.buf.len().saturating_add(header));
        if let Some(error) = self.meter_error.take() {
            return Err(error);
        }
        Ok(self.finish())
    }

    /// Accumulate the fragment's string value alongside the markup and return the value so far.
    /// This is active while building a result-tree fragment.
    pub(crate) fn capture_string_value(&mut self) {
        self.plain = Some(String::new());
    }

    /// The character data written since [`Self::capture_string_value`], which is the `XPath` string
    /// value of the fragment. `None` when capture was never enabled.
    pub(crate) fn take_string_value(&mut self) -> Option<String> {
        self.plain.take()
    }

    /// Record the result as nodes to build rather than as markup. Enabled while building a
    /// result-tree fragment, whose consumer wants a tree and not a document to re-read.
    pub(crate) fn capture_nodes(&mut self) {
        self.ops = Some(Vec::new());
    }

    /// The build steps recorded since [`Self::capture_nodes`], in document order.
    pub(crate) fn take_nodes(&mut self) -> Vec<RtfOp> {
        self.ops.take().unwrap_or_default()
    }

    /// Apply the XSLT 1.0 §16 default output method.
    /// Use HTML if the first result element is a null-namespace `html` (case-insensitive) with no preceding non-whitespace text.
    /// Otherwise, use XML.
    fn decide_method(&mut self, first_element: Option<&str>) {
        if self.method_decided {
            return;
        }
        self.method_decided = true;
        let is_html = first_element.is_some_and(|n|
                // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "n.eq_ignore_ascii_case('html') implies that n is exactly a case variant of html and therefore contains no colon. The removed no-colon conjunct is implied by the remaining name comparison for every UTF-8 input.")]
                !n.contains(
                // #[gamma::skip(literal.char_to_distinct, tag = "equivalent", reason = "n.eq_ignore_ascii_case('html') implies that n consists only of case variants of h,t,m,l, never x. Changing only the excluded character from colon to x leaves this conjunct true on every possibly accepted name, while other names still fail the unchanged HTML comparison.")]

                // #[gamma::skip(literal.char_to_nul, tag = "equivalent", reason = "The surviving conjunct n.eq_ignore_ascii_case('html') accepts exactly ASCII case variants of the four letters html, none of which contains NUL. Changing this colon check to NUL therefore keeps it true for every candidate the other conjunct can accept; all other names still fail that other conjunct.")]
                ':') && n.eq_ignore_ascii_case("html"));
        self.settings.method = if is_html {
            OutputMethod::Html
        } else {
            OutputMethod::Xml
        };
        // Prolog tokens have already been charged when retained.
        let meter = self.meter.take();
        let remaining = self.default_remaining.take();
        for op in mem::take(&mut self.prolog) {
            match op {
                PrologOp::Text(text) => self.text_with_escape(&text, true),
                PrologOp::RawText(text) => self.text_with_escape(&text, false),
                PrologOp::Comment(text) => self.comment(&text),
                PrologOp::Pi(target, data) => self.pi(&target, &data),
            }
        }
        self.meter = meter;
        self.default_remaining = remaining;
    }

    fn flush(&mut self) {
        let Some(p) = self.prepare_start_element() else {
            return;
        };
        for part in start_tag_parts(&p, self.pending_html(&p)) {
            self.write_tag_part(part);
        }
        if self.finish_start_element(p) {
            let settings = self.settings.clone();
            for part in meta_parts(&settings) {
                self.write_tag_part(part);
            }
        }
    }

    fn prepare_start_element(&mut self) -> Option<Pending> {
        let p = self.pending.take()?;
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "With neither meter nor default limit, charge is a no-op and saturating size arithmetic has no side effects.")]
        self.meter.is_some() || self.default_remaining.is_some() {
            let bytes = p
                .name
                .len()
                .saturating_add(p.attrs.iter().fold(64usize, |sum, (name, value, _)| {
                    sum.saturating_add(name.len())
                        .saturating_add(value.len().saturating_mul(6))
                        .saturating_add(8)
                }))
                .saturating_add(self.stack.len().saturating_mul(2))
                .saturating_add(
                    self.settings
                        .media_type
                        .as_ref()
                        .map_or(0, CompactString::len),
                )
                .saturating_add(
                    self.settings
                        .encoding
                        .as_ref()
                        .map_or(0, CompactString::len),
                );
            if !self.charge(bytes) {
                return None;
            }
        }
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "decide_method returns immediately once method_decided is true; the extra namespace scan is read-only and unmetered.")]
        !self.method_decided {
            // §16 default: HTML only if the first result element is a null-namespace `html`
            // (no prefix and no non-empty default-namespace declaration on it).
            let has_namespace =
                // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "decide_method independently rejects prefixed names; the only name that can select HTML is html, which has no colon.")]
                p.name.contains(
                    // #[gamma::skip(literal.char_to_distinct, literal.char_to_nul, tag = "equivalent", reason = "The recorded replacement x and NUL cannot match html; every other name is independently rejected by decide_method's HTML name test.")]
                    ':',
                )
                || p.attrs
                    .iter()
                    .any(|(n, v, _)| n == "xmlns" && !v.is_empty());
            self.decide_method((!has_namespace).then_some(p.name.as_str()));
        }
        if self.settings.method == OutputMethod::Text {
            return None;
        }
        self.mark_parent(false);
        let default_namespace = self.pending_default_namespace(&p);
        let html = self.pending_html(&p);
        if let Some(ops) = self.ops.as_mut() {
            ops.push(RtfOp::Start {
                name: p.name.clone(),
                attrs: p
                    .attrs
                    .into_iter()
                    .map(|(name, value, _)| (name, value))
                    .collect(),
            });
            self.stack.push(StackElem {
                name: p.name,
                state: ElemState::Fresh,
                default_namespace,
                html,
                // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "StackElem pushed while self.ops is Some is only used for RTF node capture; text() returns before in_cdata_element() and begin_stream_text() is never called on capturing writers, so in_cdata is never read.")]
                in_cdata: false,
            });
            return None;
        }
        if self.settings.indent
            && self.settings.method != OutputMethod::Html
            && !self.stack.is_empty()
            && !self.parent_has_text()
        {
            self.newline_indent(self.stack.len());
        }
        Some(p)
    }

    fn write_tag_part(&mut self, part: TagPart<'_>) {
        match part {
            TagPart::Literal(value) => self.buf.push_str(value),
            TagPart::Attribute(value, true, true) => escape_html_uri_attr(&mut self.buf, value),
            TagPart::Attribute(value, true, false) => escape_html_attr(&mut self.buf, value),
            TagPart::Attribute(value, false, _) => escape_into_with_gt(
                &mut self.buf,
                value,
                true,
                WsEscape::Decimal,
                self.escape_attribute_gt,
            ),
        }
    }

    fn finish_start_element(&mut self, mut p: Pending) -> bool {
        let default_namespace = self.pending_default_namespace(&p);
        let html = self.pending_html(&p);
        let in_cdata = if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Fast path when cdata_section_elements is empty; running the else branch computes in_cdata = false identically with balanced cdata_ns_bindings push/pop and no budget or output change.")]
        self.settings.cdata_section_elements.is_empty() {
            false
        } else {
            let mut bindings = Vec::new();
            for (attr_name, attr_val, _) in &p.attrs {
                if attr_name == "xmlns" {
                    bindings.push((None, attr_val.clone()));
                } else if let Some(prefix) = attr_name.strip_prefix("xmlns:") {
                    bindings.push((Some(CompactString::from(prefix)), attr_val.clone()));
                }
            }
            let (prefix, local) = match p.name.split_once(':') {
                Some((pfx, loc)) => (Some(pfx), loc),
                None => (None, p.name.as_str()),
            };
            let local_match =
                // #[gamma::skip(iter.remove_rev, tag = "equivalent", reason = "Pending attributes are deduplicated by rendered name, so each xmlns / xmlns:prefix binding in a single element has a distinct prefix; forward and reverse find return the same binding.")]
                bindings
                    .iter()
                    .rev()
                    .find(|(pfx, _)| pfx.as_deref() == prefix);
            let uri = local_match
                .or_else(|| {
                    self.cdata_ns_bindings.iter().rev().find_map(|(_, frame)| {
                        // #[gamma::skip(iter.remove_rev, tag = "equivalent", reason = "Each stored cdata_ns_bindings frame comes from a single element's deduplicated Pending attributes, so prefixes within a frame are distinct; forward and reverse find return the same binding.")]
                        frame.iter().rev().find(|(pfx, _)| pfx.as_deref() == prefix)
                    })
                })
                .map(|(_, u)| u.as_str())
                .filter(|u| !u.is_empty());
            let in_cdata = match uri {
                Some(u) => {
                    let expanded = format!("{{{u}}}{local}");
                    self.settings.cdata_section_elements.contains(&expanded)
                }
                None => self.settings.cdata_section_elements.contains(local),
            };
            if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Pushing an empty Vec frame at self.stack.len() allocates no heap memory, is skipped by find_map, and is popped at the matching depth in prepare_end_element without changing output, errors, or budget.")]
            !bindings.is_empty() {
                self.cdata_ns_bindings.push((self.stack.len(), bindings));
            }
            in_cdata
        };
        // XSLT 1.0 §16.2: the HTML output method adds a META element declaring the content type as
        // the first child of every HEAD element.
        let inject_meta = html && p.name.eq_ignore_ascii_case("head");
        self.stack.push(StackElem {
            name: p.name,
            state: ElemState::Fresh,
            default_namespace,
            html,
            in_cdata,
        });
        if inject_meta && let Some(top) = self.stack.last_mut() {
            top.state = ElemState::HasChildren;
        }
        p.attrs.clear();
        self.pending.recycle(p.attrs);
        inject_meta
    }

    /// Commit a literal wrapper whose attributes are complete before streaming its children.
    #[cfg(test)]
    pub(crate) fn commit_start_element(&mut self) {
        self.flush();
    }

    pub(crate) async fn commit_stream_element(&mut self, drain: &impl StreamDrain) -> Result<()> {
        if let Some(p) = self.prepare_start_element() {
            let html = self.pending_html(&p);
            let maximum = start_tag_parts(
                &p,
                // #[gamma::skip(bool_expr.negate, tag = "equivalent", reason = "This scan only estimates tag size; the emission scans use the real HTML flag and delivered chunks are capped independently.")]
                html,
            )
            .try_fold(
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "An extra estimate byte only selects the incremental tag path; emission and work charging are unchanged.")]
                0_usize,
                |total, part| {
                    // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "The sole Some constructor in this match only estimates whether a <=512-byte literal can join a whole start tag. None selects incremental emission with the identical bytes, already charged work, and independently enforced delivery cap; extra partition work stays bounded by this literal threshold.")]
                    let bytes = match part {
                    TagPart::Literal(value) if
                        // #[gamma::skip(match_guard.always_false, match_guard.always_true, match_guard.negate, relational.le_to_ge, relational.le_to_lt, tag = "equivalent", reason = "This guard only chooses whole-tag versus incremental emission; literal bytes and independently capped delivered chunks are unchanged.")]
                        value.len() <=
                        // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "This bound only chooses whole-tag versus incremental emission; literal bytes and independently capped delivered chunks are unchanged.")]
                        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Raising this attribute-size estimate threshold to 513 admits only the 513-byte case to whole-tag estimation. Actual emission uses the unchanged escaping and independently capped output views; overflow/remaining-space checks remain intact. No per-part work charge exists. The changed maximum estimate is bounded to six extra bytes, 3078 rather than 3072 for this attribute.")]
                        // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Lowering this attribute-size estimate threshold to one sends only 2..512-byte attributes to the incremental path. Both paths use the same HTML/XML attribute escaping, including the protected HTML &{ boundary; output chunk extraction enforces its own cap. Work was charged when the attribute was added, never per partition. Added scratch/partition work is bounded by the same 512-byte input and at most sixfold expansion.")]
                        // #[gamma::skip(literal.int_to_zero, tag="equivalent", reason="This is only the whole-tag estimate threshold. Incremental emission preserves the same bytes and independently capped delivered views.")]
                        512 => Some(value.len()),
                    TagPart::Attribute(value, _, _) if
                        // #[gamma::skip(match_guard.always_false, match_guard.always_true, match_guard.negate, relational.le_to_ge, relational.le_to_lt, tag="equivalent", reason="This guard only selects whole-tag versus incremental emission. Both routes use the same attribute escaping and independent delivered-view cap.")]
                        value.len() <=
                        // #[gamma::skip(literal.int_increment, literal.int_decrement, literal.int_to_zero, literal.int_to_one, tag="equivalent", reason="Changing this bounded estimate threshold changes partitioning, not bytes, charges or the independent output-view cap.")]
                        512 => {
                        value.len().checked_mul(
                            // #[gamma::skip(literal.int_increment, literal.int_decrement, literal.int_to_zero, literal.int_to_one, tag="equivalent", reason="For at-most-512-byte attributes this multiplication is only a bounded whole-tag size estimate. Both emission routes escape identically; delivered views enforce their own cap.")]
                            6,
                        )
                    }
                    _ => None,
                }?;
                    total.checked_add(bytes)
                },
            );
            if
            // #[gamma::skip(cond.always_false, tag="equivalent", reason="Always using incremental start-tag emission preserves all bytes, work charges and independently capped delivered views.")]
            maximum.is_some_and(|bytes| {
                // #[gamma::skip(relational.le_to_lt, relational.le_to_ge, tag="equivalent", reason="The remaining-space comparison selects only whole-tag versus incremental output. Actual escaping and output-view caps are independent.")]
                bytes <= self.output_chunk_size.get().saturating_sub(self.buf.len())
            }) {
                for part in start_tag_parts(&p, html) {
                    self.write_tag_part(part);
                }
            } else {
                for part in start_tag_parts(&p, html) {
                    self.stream_tag_part(part, drain).await?;
                }
            }
            if self.finish_start_element(p) {
                let settings = self.settings.clone();
                for part in meta_parts(&settings) {
                    self.stream_tag_part(part, drain).await?;
                }
            }
        }
        Ok(())
    }

    async fn stream_tag_part(&mut self, part: TagPart<'_>, drain: &impl StreamDrain) -> Result<()> {
        let (mut value, html) = match part {
            TagPart::Literal(value) => (
                value,
                // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "For literal parts this flag only preserves an ampersand-brace pair within one internal partition; literal bytes are never escaped and delivered chunks are capped separately.")]
                false,
            ),
            TagPart::Attribute(value, html, _) => (value, html),
        };
        while !value.is_empty() {
            let expansion = if
            // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, tag = "equivalent", reason = "This estimate only repartitions input; actual attribute escaping and the independent maximum/output chunk cap remain unchanged, and tag parts do not charge work per partition.")]
            matches!(part, TagPart::Attribute(..)) {
                // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "The divisor only partitions input; each emission independently estimates sixfold escaping and delivered chunks have their own cap.")]
                // #[gamma::skip(literal.int_to_one, tag="equivalent", reason="A positive divisor of one keeps the same UTF-8-safe clamp and changes only partitioning; output-view caps and escaping are independent.")]
                6
            } else {
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The divisor only partitions literal input; emitted bytes and delivered chunk caps are unchanged.")]
                1
            };
            let mut end = value.len().min(
                (
                    // #[gamma::skip(arith.div_to_rem, tag = "equivalent", reason = "The following clamp retains at least four input bytes, so even a small remainder makes UTF-8 progress; emitted escaping and delivered chunk caps are independent.")]
                    self.output_chunk_size.get() / expansion
                )
                    .clamp(
                        // #[gamma::skip(literal.int_to_one, literal.int_to_zero, tag = "timeout", reason = "A chunk smaller than one UTF-8 scalar can retreat to zero and never advance the input cursor.")]
                        // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "Three bytes cannot contain a four-byte scalar and can produce a zero-width output partition.")]
                        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Five input bytes still fit every UTF-8 scalar; this only changes a safe input partition.")]
                        4,
                        // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "The partition bound remains positive and UTF-8 safe; escaping and delivered chunk caps are independent.")]
                        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The input partition maximum changes from 512 to 513 while its unchanged minimum remains four, enough for every UTF-8 scalar. Boundary retreat therefore stays positive and terminates; complete bytes and HTML &{ adjacency are preserved. Escaping and delivered chunk caps are independent, with no per-part charge; temporary expansion differs by at most six bytes per affected partition.")]
                        512,
                    ),
            );
            while !value.is_char_boundary(end) {
                // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "The boundary scan must retreat until it reaches a UTF-8 scalar boundary.")]
                // #[gamma::skip(assign.sub_to_add, tag = "equivalent", reason = "This boundary loop starts at min(value.len(), a positive partition). If not already a UTF-8 boundary, end is strictly inside one valid scalar; advancing reaches its end in at most three steps without exceeding value.len. Retreating reaches its start instead. Both consume complete scalars in order; actual escaping/output caps are independent and no per-part charge exists. The changed input piece grows by at most three bytes (at most eighteen escaped bytes).")]
                end -= 1;
            }
            // HTML preserves "&{" even when the pair straddles an output boundary.
            if
            // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Removing the html conjunct only keeps an extra &{ pair together for XML attribute or literal-tag parts. XML always escapes & independently of its following character, while literal parts are never escaped, so joining that pair leaves identical bytes. HTML paths are unchanged. Additional lookahead/partition memory is at most one fixed byte, without extra work charges.")]
            html && html_pair_at_boundary(value, end) {
                // #[gamma::skip(assign.add_to_sub, tag = "equivalent", reason = "The condition finds an ASCII &{ pair split at a UTF-8 boundary. Advancing includes { now; retreating leaves & for the next partition instead, where the complete pair is escaped together. Since { is ASCII and the minimum partition is four bytes, a matching split cannot occur below four; retreat therefore remains positive and progress-safe.")]
                end += 1;
            }
            let maximum =
                // #[gamma::skip(arith.mul_to_add, arith.mul_to_div, tag="equivalent", reason="end is capped at515 bytes and this value only decides when to drain. Escaping and delivered-view size limits are independent, with no per-part work charge.")]
                end
                * if
                // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, tag="equivalent", reason="This branch only estimates partition expansion for drain timing. write_tag_part uses the unchanged real variant and delivered views enforce their own cap.")]
                matches!(part, TagPart::Attribute(..)) {
                    // #[gamma::skip(literal.int_increment, literal.int_decrement, literal.int_to_one, literal.int_to_zero, tag="equivalent", reason="This bounded maximum is only a drain-timing estimate; write_tag_part performs real escaping and delivered views enforce their own cap.")]
                    6
                } else {
                    // #[gamma::skip(literal.int_increment, literal.int_decrement, tag="equivalent", reason="This bounded literal estimate changes only drain timing; delivered views independently enforce the same cap.")]
                    1
                };
            if
            // #[gamma::skip(cond.always_true, relational.gt_to_ge, tag="equivalent", reason="Earlier draining changes only internal partition boundaries. Delivered bytes, independent view caps and instruction-level work charges remain identical.")]
            // #[gamma::skip(arith.add_to_mul, tag = "equivalent", reason = "maximum is bounded by the fixed UTF-8 partition and sixfold escaping. Replacing this pre-drain sum by a product only changes bounded internal drain timing; a zero initial buffer can retain one additional partition, and take_stream_view independently enforces the delivered cap.")]
            self.buf.len() + maximum > self.output_chunk_size.get() {
                drain.drain(self).await?;
            }
            self.write_tag_part(match part {
                TagPart::Literal(_) => TagPart::Literal(&value[..end]),
                TagPart::Attribute(_, html, uri) => TagPart::Attribute(&value[..end], html, uri),
            });
            // #[gamma::skip(stmt.delete_assign, tag="timeout", reason="Recorded gamma timeout: the remaining tag text never shrinks.")]
            value = &value[end..];
        }
        Ok(())
    }

    pub(crate) fn start_element(&mut self, name: &str) {
        if self.settings.method == OutputMethod::Text {
            return;
        }
        self.flush();
        if self.stack.is_empty() {
            self.root_elements = self.root_elements.saturating_add(1);
        }
        if !self.charge(name.len().saturating_add(2)) {
            return;
        }
        if self.root_name.is_none() {
            self.root_name = Some(name.into());
        }
        self.pending.start(name);
    }

    pub(crate) fn attribute(&mut self, name: &str, value: &str) {
        if !self.charge(name.len().saturating_add(value.len()).saturating_add(1)) {
            return;
        }
        self.pending.set_attribute(name, value, None);
    }

    /// Whether the pending start tag's own name or any added attribute uses `prefix`.
    /// Redeclaring that prefix on this element then changes their meaning.
    pub(crate) fn element_uses_prefix(&self, prefix: &str) -> bool {
        self.pending.element_uses_prefix(prefix)
    }

    #[cfg(test)]
    pub(super) fn pending_namespace_uri(&self, prefix: Option<&str>) -> Option<&str> {
        self.pending.pending_namespace_uri(prefix)
    }

    pub(crate) fn has_pending_start(&self) -> bool {
        self.pending.as_ref().is_some()
    }

    /// Add an attribute created by `xsl:attribute`, using expanded name `key` (`{uri}local`) rather than rendered name to remove duplicates.
    /// A later attribute with the same expanded name replaces an earlier one even if the prefix differs.
    /// If the old attribute's generated prefix becomes unused, drop its `xmlns` declaration (§7.1.3) and return that prefix.
    pub(crate) fn attribute_ns(
        &mut self,
        name: &str,
        value: &str,
        key: &str,
    ) -> Option<CompactString> {
        if !self.charge(
            name.len()
                .saturating_add(value.len())
                .saturating_add(key.len()),
        ) {
            return None;
        }
        let (dropped, work) = self.pending.set_attribute_ns(name, value, key);
        if work > 0 {
            let _ = self.charge(work);
        }
        dropped
    }

    pub(crate) fn end_element(&mut self, name: &str) {
        if self.prepare_end_element(name) {
            self.buf.push_str("</");
            self.buf.push_str(name);
            self.buf.push('>');
        }
    }

    fn prepare_end_element(&mut self, name: &str) -> bool {
        if self.settings.method == OutputMethod::Text {
            return false;
        }
        if self.ops.is_some() {
            self.flush();
            if !self.charge(1) {
                return false;
            }
            self.stack.pop();
            self.ops
                .as_mut()
                .expect("flush and charge keep the retained operations")
                .push(RtfOp::End);
            return false;
        }
        self.flush();
        if !self.charge(
            name.len()
                .saturating_add(4)
                .saturating_add(self.stack.len().saturating_mul(2)),
        ) {
            return false;
        }
        let frame = self.stack.pop();
        if self
            .cdata_ns_bindings
            .last()
            .is_some_and(|(depth, _)| *depth == self.stack.len())
        {
            self.cdata_ns_bindings.pop();
        }
        if frame
            .as_ref()
            .is_some_and(|frame| frame.html && is_html_empty(name))
        {
            return false;
        }
        let state = frame.map_or(ElemState::Fresh, |e| e.state);
        if self.settings.indent
            && self.settings.method != OutputMethod::Html
            && state == ElemState::HasChildren
        {
            self.newline_indent(self.stack.len());
        }
        true
    }

    pub(crate) async fn end_stream_element(
        &mut self,
        name: &str,
        drain: &impl StreamDrain,
    ) -> Result<()> {
        if self.prepare_end_element(name) {
            if
            // #[gamma::skip(cond.always_false, logical.and_remove_right, tag = "equivalent", reason = "This check only chooses direct versus incremental closing-tag emission; the same bytes are emitted without per-part work charges and delivered chunks remain capped.")]
            (
                // #[gamma::skip(relational.le_to_lt, tag = "equivalent", reason = "At exactly 512 bytes the incremental path emits the same closing tag with the same work charge and independently capped delivered chunks.")]
                name.len() <=
                // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "This threshold only chooses direct versus incremental closing-tag emission; bytes, work charges and delivered chunk caps are unchanged.")]
                512
            ) && name
                .len()
                .checked_add(
                    // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "The closing-tag size estimate only selects direct versus incremental emission; name length is capped at 512 here and delivered chunks have their own cap.")]
                    3,
                )
                .is_some_and(|bytes| {
                    // #[gamma::skip(relational.le_to_ge, tag = "equivalent", reason = "Reversing this remaining-space estimate only selects direct versus incremental emission of a name already bounded to 512 bytes. Both append identical unescaped closing-tag literals; take_stream_view independently caps every delivered view and no partition work is charged. Any temporarily overfilled buffer is bounded to one at-most-515-byte closing tag beyond the configured cap; the undersized case merely drains earlier.")]
                    // #[gamma::skip(relational.le_to_lt, tag = "equivalent", reason = "Only exact remaining-space equality changes from direct to incremental closing-tag emission. The name is already bounded to 512 bytes, both routes append the same literal closing tag, and chunk extraction applies the same independent cap. No per-part charge exists; affected scratch/partition work is bounded by the at-most-515-byte tag.")]
                    bytes <= self.output_chunk_size.get().saturating_sub(self.buf.len())
                })
            {
                for value in ["</", name, ">"] {
                    self.buf.push_str(value);
                }
            } else {
                for value in ["</", name, ">"] {
                    self.stream_tag_part(TagPart::Literal(value), drain).await?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn stream_output_len(&self) -> usize {
        // #[gamma::skip(expr.increment, tag = "equivalent", reason = "The sole consumer adds this private estimate to a bounded partition estimate before an optional drain. One extra estimated byte only drains earlier. String allocation length is at most isize::MAX, so adding one cannot overflow usize.")]
        self.buf.len()
    }

    pub(crate) fn text(&mut self, s: &str) {
        self.text_with_escape(s, true);
    }

    pub(crate) fn text_raw(&mut self, s: &str) {
        self.text_with_escape(s, false);
    }

    pub(crate) fn captures_nodes(&self) -> bool {
        self.ops.is_some()
    }

    /// Charge and establish serialization state once, before a resumable text instruction.
    pub(crate) fn begin_stream_text(&mut self, s: &str, escape: bool) -> Result<bool> {
        if !self.charge(
            s.len()
                .saturating_mul(if escape { 6 } else { 1 })
                .saturating_add(32),
        ) {
            return Err(self
                .take_meter_error()
                .expect("failed charge records its error"));
        }
        self.flush();
        self.root_text |= self.stack.is_empty() && !s.trim_ascii().is_empty();
        if !s.trim_ascii().is_empty() {
            self.decide_method(None);
        }
        if let Some(error) = self.take_meter_error() {
            return Err(error);
        }
        self.mark_parent(true);
        let cdata = (
            // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "The unchanged final in_cdata_element conjunct requires output method Xml. in_raw_html_element requires method Html, so it is necessarily false whenever the final conjunct can succeed. Removing its negated guard cannot change the CDATA flag, bracket state, bytes, errors or charges; only one constant-size method/frame classification is skipped.")]
            (
                // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "The final unchanged in_cdata_element() conjunct itself requires settings.method == Xml. That implies method != Text, so removing that check from the earlier escape && method!=Text prefix cannot change the final cdata flag for any writer state.")]
                escape && self.settings.method != OutputMethod::Text
            ) && !self.in_raw_html_element()
        ) && self.in_cdata_element();
        if cdata {
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "In the unmodified constructor the bracket counter starts at zero; each completed CDATA run resets it to zero in end_stream_text, and non-CDATA runs never change it. With only this begin-reset deleted, the counter is therefore already zero at each valid begin call. Production callers pair each begin/part/end run and do not interleave runs.")]
            self.stream_cdata_brackets = 0;
            self.buf.push_str("<![CDATA[");
        }
        Ok(cdata)
    }

    pub(crate) fn stream_text_part(&mut self, s: &str, escape: bool, cdata: bool) {
        if self.settings.method == OutputMethod::Text || !escape || self.in_raw_html_element() {
            self.buf.push_str(s);
        } else if cdata {
            for ch in s.chars() {
                if ch == ']' {
                    if self.stream_cdata_brackets == 2 {
                        self.buf.push(']');
                    } else {
                        self.stream_cdata_brackets += 1;
                    }
                    continue;
                }
                for _ in 0..self.stream_cdata_brackets {
                    self.buf.push(']');
                }
                if ch == '>' && self.stream_cdata_brackets == 2 {
                    self.buf.push_str("]]><![CDATA[");
                }
                self.stream_cdata_brackets = 0;
                self.buf.push(ch);
            }
        } else {
            let whitespace = self.text_whitespace_mode();
            escape_into(&mut self.buf, s, false, whitespace);
        }
    }

    pub(crate) fn end_stream_text(&mut self, cdata: bool) {
        if cdata {
            for _ in 0..self.stream_cdata_brackets {
                self.buf.push(']');
            }
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Removing the post-emission reset leaves only a stale private counter. Non-CDATA runs ignore it; every later CDATA begin resets it before use. All buffered brackets and the closing delimiter have already been emitted before this assignment, so output and work charges are unchanged.")]
            self.stream_cdata_brackets =
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The altered 0-to-1 assignment occurs after all buffered brackets are emitted. No later non-CDATA operation reads the counter, and the next cdata=true begin unconditionally overwrites it with zero before any read. The serialized suffix and every subsequent valid run are unchanged.")]
                0;
            self.buf.push_str("]]>");
        }
    }

    pub(crate) fn begin_stream_comment(&mut self, value: &str) -> Result<bool> {
        if !self.charge(value.len().saturating_mul(2).saturating_add(8)) {
            return Err(self
                .take_meter_error()
                .expect("failed charge records its error"));
        }
        self.flush();
        if let Some(error) = self.take_meter_error() {
            return Err(error);
        }
        if self.settings.method == OutputMethod::Text {
            return Ok(false);
        }
        self.mark_parent(false);
        self.buf.push_str("<!--");
        if self.settings.method == OutputMethod::Html && html_comment_needs_lead(value) {
            self.buf.push(' ');
        }
        Ok(true)
    }

    pub(crate) fn stream_comment_part(&mut self, s: &str, next: Option<char>) {
        let mut chars = s.chars().peekable();
        while let Some(c) = chars.next() {
            self.buf.push(c);
            if c == '-' && chars.peek().copied().or(next).is_none_or(|c| c == '-') {
                self.buf.push(' ');
            }
        }
    }

    pub(crate) fn end_stream_comment(&mut self) {
        self.buf.push_str("-->");
    }

    pub(crate) fn begin_stream_pi(&mut self, target_len: usize, data_len: usize) -> Result<bool> {
        if !self.charge(
            target_len
                .saturating_add(data_len.saturating_mul(2))
                .saturating_add(8),
        ) {
            return Err(self
                .take_meter_error()
                .expect("failed charge records its error"));
        }
        self.flush();
        if let Some(error) = self.take_meter_error() {
            return Err(error);
        }
        if self.settings.method == OutputMethod::Text {
            return Ok(false);
        }
        self.mark_parent(false);
        self.buf.push_str("<?");
        Ok(true)
    }

    pub(crate) fn stream_pi_part(&mut self, s: &str, next: Option<char>) {
        if self.settings.method == OutputMethod::Html {
            push_html_pi_data(&mut self.buf, s);
            return;
        }
        let mut chars = s.chars().peekable();
        while let Some(c) = chars.next() {
            self.buf.push(c);
            if c == '?' && chars.peek().copied().or(next) == Some('>') {
                self.buf.push(' ');
            }
        }
    }

    pub(crate) fn stream_pi_target_part(&mut self, s: &str) {
        self.buf.push_str(s);
    }

    pub(crate) fn end_stream_pi(&mut self) {
        self.buf
            .push_str(if self.settings.method == OutputMethod::Html {
                ">"
            } else {
                "?>"
            });
    }

    fn text_with_escape(&mut self, s: &str, escape: bool) {
        if !self.charge(
            s.len()
                .saturating_mul(if escape { 6 } else { 1 })
                .saturating_add(32),
        ) {
            return;
        }
        self.flush();
        self.root_text |= self.stack.is_empty() && !s.trim_ascii().is_empty();
        if !s.trim_ascii().is_empty() {
            self.decide_method(None); // non-whitespace text before any element => XML method
        }
        if self.meter_error.is_some() {
            return;
        }
        if !self.method_decided {
            self.prolog.push(if escape {
                PrologOp::Text(s.into())
            } else {
                PrologOp::RawText(s.into())
            });
            return;
        }
        self.mark_parent(true);
        if let Some(plain) = self.plain.as_mut() {
            // Character data contributes to the string value exactly as written; markup,
            // attributes, comments and PIs do not.
            plain.push_str(s);
        }
        if let Some(ops) = self.ops.as_mut() {
            ops.push(if escape {
                RtfOp::Text(s.into())
            } else {
                RtfOp::RawText(s.into())
            });
            return;
        }
        if self.settings.method == OutputMethod::Text || !escape || self.in_raw_html_element() {
            self.buf.push_str(s);
        } else if self.in_cdata_element() {
            self.cdata(s);
        } else {
            let whitespace = self.text_whitespace_mode();
            escape_into(&mut self.buf, s, false, whitespace);
        }
    }

    pub(crate) fn comment(&mut self, s: &str) {
        if !self.charge(s.len().saturating_mul(2).saturating_add(8)) {
            return;
        }
        self.flush();
        if self.meter_error.is_some() {
            return;
        }
        if !self.method_decided {
            self.prolog.push(PrologOp::Comment(s.into()));
            return;
        }
        if self.settings.method == OutputMethod::Text {
            return;
        }
        self.mark_parent(false);
        if let Some(ops) = self.ops.as_mut() {
            ops.push(RtfOp::Comment(fixed_comment(s)));
            return;
        }
        self.buf.push_str("<!--");
        if self.settings.method == OutputMethod::Html && html_comment_needs_lead(s) {
            self.buf.push(' ');
        }
        let mut chars = s.chars().peekable();
        while let Some(ch) = chars.next() {
            self.buf.push(ch);
            if ch == '-' && chars.peek().is_none_or(|next| *next == '-') {
                self.buf.push(' ');
            }
        }
        self.buf.push_str("-->");
    }

    pub(crate) fn pi(&mut self, target: &str, data: &str) {
        if !self.charge(
            target
                .len()
                .saturating_add(data.len().saturating_mul(2))
                .saturating_add(8),
        ) {
            return;
        }
        self.flush();
        if self.meter_error.is_some() {
            return;
        }
        if !self.method_decided {
            self.prolog.push(PrologOp::Pi(target.into(), data.into()));
            return;
        }
        if self.settings.method == OutputMethod::Text {
            return;
        }
        self.mark_parent(false);
        if let Some(ops) = self.ops.as_mut() {
            ops.push(RtfOp::Pi(target.into(), fixed_pi_data(data)));
            return;
        }
        self.buf.push_str("<?");
        self.buf.push_str(target);
        let html = self.settings.method == OutputMethod::Html;
        if !data.is_empty() {
            self.buf.push(' ');
            if html {
                push_html_pi_data(&mut self.buf, data);
            } else {
                let mut rest = data;
                while let Some(index) = rest.find("?>") {
                    self.buf.push_str(&rest[..=index]);
                    self.buf.push(' ');
                    // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "The PI cursor must advance past the emitted question mark or output grows without consuming input.")]
                    rest = &rest[(
                        // #[gamma::skip(arith.add_to_sub, arith.add_to_mul, tag = "outofmem", reason = "The PI cursor must advance past the emitted question mark or output grows without consuming input.")]
                        index +
                        // #[gamma::skip(literal.int_decrement, tag = "outofmem", reason = "A zero cursor increment repeats the same PI delimiter and grows output without consuming input.")]
                        1
                    )..];
                }
                self.buf.push_str(rest);
            }
        }
        // §16.2: the HTML output method terminates a processing instruction with `>` (not `?>`).
        self.buf.push_str(if html { ">" } else { "?>" });
    }

    pub(crate) fn finish(mut self) -> String {
        assert!(
            self.stream_header.is_none() && !self.stream_closed && !self.stream_failed,
            "finish_checked must not be mixed with chunked result output"
        );
        self.flush();
        self.decide_method(None);
        let mut out = self.output_header();
        out.push_str(self.buf.as_str());
        out.into_string()
    }

    fn validate_header_settings(&self) -> Result<()> {
        if let Some(enc) = &self.settings.encoding
            && !is_valid_encoding_name(enc)
        {
            return Err(Error::well_formedness(Position::START)
                .with_context("xsl:output encoding must be a valid XML EncName"));
        }
        if let Some(public_id) = &self.settings.doctype_public
            && !is_valid_pubid(public_id)
        {
            return Err(Error::well_formedness(Position::START).with_context(
                "xsl:output doctype-public must contain only XML PubidChar characters",
            ));
        }
        if let Some(system_id) = &self.settings.doctype_system
            && !is_valid_system_id(system_id)
        {
            return Err(Error::well_formedness(Position::START).with_context(
                "xsl:output doctype-system must not contain control characters, '>', or both quote types",
            ));
        }
        if let Some(media_type) = &self.settings.media_type
            && !is_valid_media_type(media_type)
        {
            return Err(Error::well_formedness(Position::START)
                .with_context("xsl:output media-type must be a valid MIME type/subtype"));
        }
        Ok(())
    }

    fn output_header(&self) -> OutputBuffer<'a> {
        enum DoctypeIds<'b> {
            Public(&'b str, Option<&'b str>),
            System(&'b str),
        }

        let mut out = self.buf.empty_like();
        if self.settings.method == OutputMethod::Xml && !self.settings.omit_xml_declaration {
            out.push_str("<?xml version=\"1.0\"");
            if let Some(enc) = &self.settings.encoding
                && is_valid_encoding_name(enc)
            {
                out.push_str(" encoding=\"");
                out.push_str(enc);
                out.push('"');
            }
            if let Some(standalone) = self.settings.standalone {
                out.push_str(if standalone {
                    " standalone=\"yes\""
                } else {
                    " standalone=\"no\""
                });
            }
            out.push_str("?>");
        }
        // Document type declaration. XML (§16.1) emits one only when doctype-system is set and the
        // result has a document element; HTML (§16.2) emits one when either doctype-public or
        // doctype-system is set.
        let valid_public = self
            .settings
            .doctype_public
            .as_deref()
            .filter(|id| is_valid_pubid(id));
        let valid_system = self
            .settings
            .doctype_system
            .as_deref()
            .filter(|id| is_valid_system_id(id));
        let ids = match (valid_public, valid_system) {
            (Some(public), system) => Some(DoctypeIds::Public(public, system)),
            (None, Some(system)) => Some(DoctypeIds::System(system)),
            (None, None) => None,
        };
        let doctype = match (self.settings.method, ids) {
            (OutputMethod::Xml, Some(ids))
                if valid_system.is_some() && self.root_name.is_some() =>
            {
                Some((self.root_name.as_deref().unwrap_or_default(), ids))
            }
            (OutputMethod::Html, Some(ids)) => Some(("html", ids)),
            _ => None,
        };
        if let Some((root, ids)) = doctype {
            out.push_str("<!DOCTYPE ");
            out.push_str(root);
            match ids {
                DoctypeIds::Public(public_id, system_id) => {
                    out.push_str(" PUBLIC \"");
                    out.push_str(public_id);
                    out.push('"');
                    if let Some(system_id) = system_id {
                        let quote = if system_id.contains('"') { '\'' } else { '"' };
                        out.push(' ');
                        out.push(quote);
                        out.push_str(system_id);
                        out.push(quote);
                    }
                }
                DoctypeIds::System(system_id) => {
                    let quote = if system_id.contains('"') { '\'' } else { '"' };
                    out.push_str(" SYSTEM ");
                    out.push(quote);
                    out.push_str(system_id);
                    out.push(quote);
                }
            }
            out.push('>');
        }
        out
    }

    /// Serialize only completed markup, retaining pending start tags for later attributes.
    ///
    /// A default output method is unknown until the first element or non-whitespace text.
    /// Doctype output additionally needs the first result-element name. Until these are known,
    /// the writer cannot release a prefix without changing output order.
    /// Pending start tags with computed attributes and fragment
    /// captures can still exceed one chunk before their enclosing construct settles.
    fn prepare_stream_header(&mut self) -> Result<bool> {
        if self.stream_failed {
            return Err(Error::well_formedness(Position::START)
                .with_context("XSLT result writer already failed"));
        }
        if let Some(error) = self.meter_error.take() {
            self.stream_failed = true;
            return Err(error);
        }
        if self.ops.is_some() {
            self.stream_failed = true;
            return Err(Error::well_formedness(Position::START)
                .with_context("cannot drain result-tree-fragment capture as serialized output"));
        }
        let needs_root_name = match self.settings.method {
            OutputMethod::Text => false,
            OutputMethod::Xml => self.settings.doctype_system.is_some(),
            OutputMethod::Html => {
                self.settings.doctype_system.is_some() || self.settings.doctype_public.is_some()
            }
        };
        if !self.method_decided
            || (self.root_name.is_none() && needs_root_name && !self.stream_closed)
        {
            return Ok(false);
        }
        if self.stream_mode && self.buf.is_empty() && !self.stream_closed {
            return Ok(false);
        }
        if self.stream_header.is_none() {
            if let Err(error) = self.validate_header_settings() {
                self.stream_failed = true;
                return Err(error);
            }
            let header = self.output_header();
            self.charge(header.len());
            if let Some(error) = self.meter_error.take() {
                self.stream_failed = true;
                return Err(error);
            }
            self.stream_header = Some(header);
        }
        Ok(true)
    }

    /// Whether the document driver must drain before its next step.
    /// Small step outputs share one chunk, but writer failures surface at once.
    pub(crate) fn stream_drain_due(&self) -> bool {
        self.stream_failed
            || self.meter_error.is_some()
            || self.ops.is_some()
            ||
            // #[gamma::skip(relational.ge_to_gt, tag = "equivalent", reason = "Only exact batching-threshold equality drains one step later; failure/capture terms and the independent delivered-view size cap are unchanged.")]
            self.buf.len() >= self.output_chunk_size.get().min(
                // #[gamma::skip(expr.decrement, expr.increment, tag = "equivalent", reason = "Changing the fixed batching threshold by one byte only moves internal drain timing; all failure/capture terms and the independent delivered-view size cap are unchanged.")]
                STREAM_BATCH_BYTES,
            )
    }

    pub(crate) fn take_stream_view(&mut self) -> Result<Option<BytesView>> {
        if !self.prepare_stream_header()? {
            return Ok(None);
        }
        if let Some(header) = self.stream_header.as_mut()
            && let Some(view) = header.consume(self.output_chunk_size)
        {
            return Ok(Some(view));
        }
        Ok(self.buf.consume(self.output_chunk_size))
    }

    #[cfg(test)]
    pub(crate) fn take_stream_chunk(&mut self) -> Result<Option<Vec<u8>>> {
        if !self.prepare_stream_header()? {
            return Ok(None);
        }
        if let Some(header) = self.stream_header.as_mut()
            && let Some(bytes) = header.take_eager_chunk()
        {
            return Ok(Some(bytes));
        }
        Ok(self.buf.take_eager_chunk())
    }

    /// Settle the default output method and flush the final pending start tag.
    pub(crate) fn close_stream(&mut self) -> Result<()> {
        if self.stream_failed {
            return Err(Error::well_formedness(Position::START)
                .with_context("XSLT result writer already failed"));
        }
        self.flush();
        self.decide_method(None);
        if let Err(error) = self.check_standalone_document() {
            self.stream_failed = true;
            return Err(error);
        }
        self.stream_closed = true;
        if let Some(error) = self.meter_error.take() {
            self.stream_failed = true;
            Err(error)
        } else {
            Ok(())
        }
    }

    fn check_standalone_document(&self) -> Result<()> {
        if self.settings.method == OutputMethod::Xml
            && self.settings.standalone.is_some()
            && !self.settings.omit_xml_declaration
            && (self.root_elements != 1 || self.root_text)
        {
            return Err(Error::well_formedness(Position::START).with_context(
                "standalone declaration requires an XML document, not a result fragment",
            ));
        }
        Ok(())
    }

    fn cdata(&mut self, s: &str) {
        self.buf.push_str("<![CDATA[");
        let mut rest = s;
        while let Some(idx) = rest.find("]]>") {
            self.buf.push_str(&rest[..idx + 2]);
            self.buf.push_str("]]><![CDATA[");
            // #[gamma::skip(stmt.delete_assign, arith.add_to_mul, literal.int_to_zero, tag = "outofmem", reason = "CDATA splitting must consume the delimiter rather than append output indefinitely.")]
            rest = &rest[idx + 2..];
        }
        self.buf.push_str(rest);
        self.buf.push_str("]]>");
    }

    fn mark_parent(&mut self, text: bool) {
        if let Some(top) = self.stack.last_mut() {
            top.state = match (top.state, text) {
                (_, true) => ElemState::HasText,
                (ElemState::Fresh, false) => ElemState::HasChildren,
                (other, false) => other,
            };
        }
    }

    fn parent_has_text(&self) -> bool {
        self.stack
            .last()
            .is_some_and(|e| e.state == ElemState::HasText)
    }

    fn newline_indent(&mut self, depth: usize) {
        self.buf.push('\n');
        for _ in 0..depth {
            self.buf.push_str("  ");
        }
    }

    fn in_cdata_element(&self) -> bool {
        self.settings.method == OutputMethod::Xml
            && self.stack.last().is_some_and(|frame| frame.in_cdata)
    }

    fn in_raw_html_element(&self) -> bool {
        self.stack.last().is_some_and(|frame| {
            frame.html
                && (frame.name.eq_ignore_ascii_case("script")
                    || frame.name.eq_ignore_ascii_case("style"))
        })
    }

    fn pending_default_namespace(&self, pending: &Pending) -> bool {
        pending
            .attrs
            .iter()
            .find(|(name, _, _)| name == "xmlns")
            .map_or_else(
                || {
                    self.stack
                        .last()
                        .is_some_and(|frame| frame.default_namespace)
                },
                |(_, uri, _)| !uri.is_empty(),
            )
    }

    fn pending_html(&self, pending: &Pending) -> bool {
        self.settings.method == OutputMethod::Html
            && !pending.name.contains(':')
            && !self.pending_default_namespace(pending)
    }

    fn text_whitespace_mode(&self) -> WsEscape {
        if
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Html already satisfies the removed first conjunct and is unchanged. For Xml, ws_mode(Xml) is Decimal, exactly the value returned by the newly admitted branch for !frame.html; hence escaping and all charges remain identical. Text serialization never pushes element frames (start_element returns before pending/stack creation), so its stack is empty and the retained is_some_and condition is false. The only possible change is a fixed-size branch choice returning the same enum; no allocation or variable-size work changes.")]
        self.settings.method == OutputMethod::Html
            && self.stack.last().is_some_and(|frame| !frame.html)
        {
            WsEscape::Decimal
        } else {
            ws_mode(self.settings.method)
        }
    }
}

#[derive(Clone, Copy)]
enum TagPart<'a> {
    Literal(&'a str),
    Attribute(&'a str, bool, bool),
}

fn html_pair_at_boundary(value: &str, end: usize) -> bool {
    // Streaming partitions always contain at least one complete scalar.
    value.as_bytes().get(end - 1..=end) == Some(b"&{")
}

fn start_tag_parts(p: &Pending, html: bool) -> impl Iterator<Item = TagPart<'_>> {
    use TagPart::{Attribute, Literal};

    [Literal("<"), Literal(&p.name)]
        .into_iter()
        .chain(p.attrs.iter().flat_map(move |(name, value, _)| {
            let boolean =
                html && value.eq_ignore_ascii_case(name) && is_boolean_attr(&p.name, name);
            [
                Literal(" "),
                Literal(name),
                Literal(if boolean { "" } else { "=\"" }),
                Attribute(
                    if boolean { "" } else { value },
                    html,
                    // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Every TagPart consumer ignores the URI flag when the separate HTML flag is false; XML always uses XML attribute escaping.")]
                    html && is_uri_attr(&p.name, name),
                ),
                Literal(if boolean { "" } else { "\"" }),
            ]
        }))
        .chain(iter::once(Literal(">")))
}

fn meta_parts(settings: &OutputSettings) -> [TagPart<'_>; 5] {
    use TagPart::{Attribute, Literal};
    [
        Literal("<META http-equiv=\"Content-Type\" content=\""),
        Attribute(
            settings.media_type.as_deref().unwrap_or("text/html"),
            true,
            false,
        ),
        Literal("; charset="),
        Attribute(settings.encoding.as_deref().unwrap_or("utf-8"), true, false),
        Literal("\">"),
    ]
}

/// Recover under XSLT 1.0 §7.4: a comment must not contain `--` or end with `-`.
/// Insert a space after each `-` that precedes another `-` or ends the content.
fn fixed_comment(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        if c == '-' && chars.peek().is_none_or(|next| *next == '-') {
            out.push(' ');
        }
    }
    out
}

/// Whether HTML comment data must be separated from `<!--`.
/// HTML parsers read `<!-->` and `<!--->` as complete empty comments.
fn html_comment_needs_lead(data: &str) -> bool {
    data.starts_with('>') || data.starts_with("->")
}

/// Write HTML processing-instruction data with `>` escaped.
/// HTML parsers end a processing instruction at its first `>`.
fn push_html_pi_data(out: &mut OutputBuffer<'_>, data: &str) {
    let mut rest = data;
    while let Some(index) = rest.find('>') {
        out.push_str(&rest[..index]);
        out.push_str("&gt;");
        // #[gamma::skip(stmt.delete_assign, arith.add_to_mul, arith.add_to_sub, literal.int_decrement, tag = "outofmem", reason = "Escaping must advance past the character just emitted.")]
        rest = &rest[index + 1..];
    }
    out.push_str(rest);
}

/// Recover under XSLT 1.0 §7.5: processing instruction (PI) data must not contain `?>`.
/// Insert a space between `?` and `>`.
fn fixed_pi_data(data: &str) -> String {
    data.replace("?>", "? >")
}

fn ws_mode(method: OutputMethod) -> WsEscape {
    // Only the XML output method escapes whitespace as character references; HTML/text leave it
    // literal.
    if method == OutputMethod::Xml {
        WsEscape::Decimal
    } else {
        WsEscape::None
    }
}

// #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Both production call sites, ordinary text emission and streamed text-part emission, pass the literal false for attr. Attribute serialization calls escape_into_with_gt directly instead. Default-shadowing this private helper argument therefore changes false to bool::default(), also false, at every reachable call, preserving both escaping arguments and all bytes.")]
fn escape_into(out: &mut OutputBuffer<'_>, s: &str, attr: bool, ws: WsEscape) {
    escape_into_with_gt(out, s, attr, ws, !attr);
}

fn escape_into_with_gt(
    out: &mut OutputBuffer<'_>,
    s: &str,
    attr: bool,
    ws: WsEscape,
    escape_gt: bool,
) {
    // Standard XML serialization escapes the whitespace characters that attribute-value
    // normalization would otherwise corrupt — tab/newline (in attributes) and carriage return
    // (everywhere) — as character references. The HTML output method leaves them literal.
    let cfg = EscapeConfig {
        attr,
        escape_gt,
        ws,
    };
    // `first_attr_escape` flags a superset of every byte `escape_byte` can escape (all ASCII), so
    // it locates the next candidate while skipping clean runs a machine word at a time; a candidate
    // this configuration does not actually escape is folded back into the next verbatim run.
    let bytes = s.as_bytes();
    let mut start = 0;
    while let Some(rel) = first_attr_escape(&bytes[start..]) {
        let at = start + rel;
        if let Some(rep) = escape_byte(bytes[at], cfg) {
            out.push_str(&s[start..at]);
            out.push_str(rep);
        } else {
            out.push_str(&s[start..=at]);
        }
        // #[gamma::skip(stmt.delete_assign, arith.add_to_mul, literal.int_decrement, tag = "outofmem", reason = "Attribute escaping must advance past the character just emitted.")]
        start = at + 1;
    }
    out.push_str(&s[start..]);
}

/// HTML output-method attribute-value escaping (XSLT 1.0 §16.2).
/// `"` becomes `&quot;`, and `&` becomes `&amp;`.
/// For script/AVT compatibility, `&` immediately followed by `{` stays literal.
/// `<` and `>` remain unescaped in HTML attribute values.
fn escape_html_attr(out: &mut OutputBuffer<'_>, s: &str) {
    // Byte-scan with the SIMD escape probe, copying clean runs in bulk; the probe's set is a
    // superset of the two bytes HTML attribute escaping cares about, so `<`/`>`/whitespace it also
    // flags are simply copied verbatim.
    let bytes = s.as_bytes();
    let mut start = 0;
    while let Some(rel) = first_attr_escape(&bytes[start..]) {
        let at = start + rel;
        out.push_str(&s[start..at]);
        match bytes[at] {
            b'&' if bytes.get(at + 1) == Some(&b'{') => out.push('&'),
            b'&' => out.push_str("&amp;"),
            b'"' => out.push_str("&quot;"),
            other => out.push(other as char),
        }
        // #[gamma::skip(stmt.delete_assign, arith.add_to_mul, arith.add_to_sub, literal.int_decrement, tag = "outofmem", reason = "Text escaping must advance past the character just emitted.")]
        start = at + 1;
    }
    out.push_str(&s[start..]);
}

fn is_html_empty(name: &str) -> bool {
    const EMPTY: &[&str] = &[
        "area", "base", "basefont", "br", "col", "frame", "hr", "img", "input", "isindex", "link",
        "meta", "param",
    ];
    // HTML element names are ASCII, so a case-insensitive compare needs no lowercased allocation.
    EMPTY.iter().any(|n| name.eq_ignore_ascii_case(n))
}

fn is_boolean_attr(elem: &str, name: &str) -> bool {
    let pairs: &[(&str, &[&str])] = &[
        ("checked", &["input"]),
        ("compact", &["dir", "dl", "menu", "ol", "ul"]),
        ("declare", &["object"]),
        ("defer", &["script"]),
        (
            "disabled",
            &[
                "button", "input", "optgroup", "option", "select", "textarea",
            ],
        ),
        ("ismap", &["img", "input"]),
        ("multiple", &["select"]),
        ("nohref", &["area"]),
        ("noresize", &["frame"]),
        ("noshade", &["hr"]),
        ("nowrap", &["td", "th"]),
        ("readonly", &["input", "textarea"]),
        ("selected", &["option"]),
    ];
    pairs.iter().any(|(attribute, elements)| {
        name.eq_ignore_ascii_case(attribute)
            && elements
                .iter()
                .any(|element| elem.eq_ignore_ascii_case(element))
    })
}

fn is_uri_attr(elem: &str, name: &str) -> bool {
    let pairs: &[(&str, &[&str])] = &[
        ("href", &["a", "area", "base", "link"]),
        ("src", &["script", "input", "frame", "iframe", "img"]),
        ("action", &["form"]),
        ("longdesc", &["img", "frame", "iframe"]),
        ("usemap", &["img", "input", "object"]),
        ("cite", &["blockquote", "q", "del", "ins"]),
        ("background", &["body"]),
        ("classid", &["object"]),
        ("codebase", &["object", "applet"]),
        ("data", &["object"]),
        ("archive", &["object", "applet"]),
        ("profile", &["head"]),
    ];
    pairs.iter().any(|(attribute, elements)| {
        name.eq_ignore_ascii_case(attribute)
            && elements
                .iter()
                .any(|element| elem.eq_ignore_ascii_case(element))
    })
}

fn escape_html_uri_attr(out: &mut OutputBuffer<'_>, value: &str) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut start = 0;
    for (index, ch) in value.char_indices() {
        if !ch.is_ascii() || ch == '"' {
            escape_html_attr(out, &value[start..index]);
            for byte in value[index..index + ch.len_utf8()].bytes() {
                out.push('%');
                out.push(char::from(HEX[usize::from(byte >> 4)]));
                out.push(char::from(HEX[usize::from(byte & 15)]));
            }
            start = index + ch.len_utf8();
        }
    }
    escape_html_attr(out, &value[start..]);
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;
    use crate::SyncCell;
    use alloc::format;
    use alloc::string::ToString;
    use core::future;
    use core::pin::pin;
    use core::str;
    use core::task;

    #[test]
    fn dec10_streamed_pi_preserves_parent_formatting_and_text_output_is_unmarked() {
        for method in [OutputMethod::Xml, OutputMethod::Html, OutputMethod::Text] {
            let settings = OutputSettings {
                method,
                method_specified: true,
                omit_xml_declaration: true,
                indent: true,
                ..OutputSettings::default()
            };
            let mut eager = ResultWriter::with_settings(settings.clone());
            eager.start_element("r");
            eager.pi("p", "data");
            eager.end_element("r");
            let expected = eager.finish_checked().unwrap();
            let mut streamed = ResultWriter::with_settings(settings);
            streamed.start_element("r");
            if streamed.begin_stream_pi(1, 4).unwrap() {
                streamed.stream_pi_target_part("p");
                streamed.stream_pi_part(" data", None);
                streamed.end_stream_pi();
            }
            streamed.end_element("r");
            assert_eq!(streamed.finish_checked().unwrap(), expected);
        }
        let remaining = Arc::new(U64Cell::new(128));
        let mut text = ResultWriter::with_work_limit(
            OutputSettings {
                method: OutputMethod::Text,
                method_specified: true,
                ..OutputSettings::default()
            },
            None,
            Some(remaining),
        );
        text.start_element("ignored");
        assert_eq!(text.finish_checked().unwrap(), "");
    }

    #[test]
    fn dec10_header_admission_failure_stays_failed_after_its_meter_is_replenished() {
        let remaining = Arc::new(U64Cell::new(1000));
        let mut writer = ResultWriter::with_work_limit(
            OutputSettings {
                method_specified: true,
                ..OutputSettings::default()
            },
            None,
            Some(Arc::clone(&remaining)),
        );
        writer.start_element("r");
        writer.end_element("r");
        remaining.set(0);
        assert_eq!(
            writer.take_stream_chunk().unwrap_err().context(),
            Some("XSLT default work limit exceeded")
        );
        remaining.set(1000);
        assert_eq!(
            writer.take_stream_chunk().unwrap_err().context(),
            Some("XSLT result writer already failed")
        );
    }

    #[test]
    fn dec10_late_html_meta_injection_returns_the_drain_failure() {
        struct RefuseMeta;
        impl StreamDrain for RefuseMeta {
            fn drain(&self, _: &mut ResultWriter<'_>) -> impl Future<Output = Result<()>> + Send {
                future::ready(Err(
                    Error::cancelled(Position::START).with_context("meta refused")
                ))
            }
        }
        let mut writer = ResultWriter::with_settings(OutputSettings {
            method: OutputMethod::Html,
            method_specified: true,
            omit_xml_declaration: true,
            ..OutputSettings::default()
        })
        .with_output_chunk_size(NonZeroUsize::new(8).unwrap());
        writer.start_element("head");
        let mut future = pin!(writer.commit_stream_element(&RefuseMeta));
        let mut context = task::Context::from_waker(task::Waker::noop());
        assert_eq!(
            future
                .as_mut()
                .poll(&mut context)
                .map(|result| result.map_err(|error| error.context().map(ToString::to_string))),
            task::Poll::Ready(Err(Some("meta refused".to_string())))
        );
    }

    #[test]
    fn dec10_incremental_tag_commit_returns_the_original_drain_error() {
        struct Refuse;
        impl StreamDrain for Refuse {
            fn drain(&self, _: &mut ResultWriter<'_>) -> impl Future<Output = Result<()>> + Send {
                future::ready(Err(
                    Error::cancelled(Position::START).with_context("drain refused")
                ))
            }
        }
        let mut writer = ResultWriter::with_settings(OutputSettings {
            method_specified: true,
            omit_xml_declaration: true,
            ..OutputSettings::default()
        })
        .with_output_chunk_size(NonZeroUsize::new(1).unwrap());
        writer.start_element(&"long".repeat(150));
        let mut future = pin!(writer.commit_stream_element(&Refuse));
        let mut context = task::Context::from_waker(task::Waker::noop());
        assert_eq!(
            future
                .as_mut()
                .poll(&mut context)
                .map(|result| result.map_err(|error| error.context().map(ToString::to_string))),
            task::Poll::Ready(Err(Some("drain refused".to_string())))
        );
    }

    #[test]
    fn interrupted_campaign_start_tags_charge_the_exact_name_and_delimiters() {
        let remaining = Arc::new(U64Cell::new(3));
        let mut writer = ResultWriter::with_work_limit(
            OutputSettings {
                method_specified: true,
                omit_xml_declaration: true,
                ..OutputSettings::default()
            },
            None,
            Some(Arc::clone(&remaining)),
        );
        writer.start_element("r");
        assert!(writer.take_meter_error().is_none());
        assert_eq!(remaining.get(), 0);
        assert_eq!(writer.pending.as_ref().unwrap().name, "r");
    }

    #[test]
    fn interrupted_campaign_text_output_ignores_markup_and_finish_commits_pending_xml_tags() {
        let mut writer = ResultWriter::with_settings(OutputSettings {
            method: OutputMethod::Text,
            method_specified: true,
            ..OutputSettings::default()
        });
        writer.start_element("ignored");
        writer.attribute("ignored", "value");
        writer.text("content");
        writer.end_element("ignored");
        assert_eq!(writer.finish(), "content");

        let mut writer = ResultWriter::with_settings(OutputSettings {
            method_specified: true,
            omit_xml_declaration: true,
            ..OutputSettings::default()
        });
        writer.start_element("out");
        writer.attribute("a", "b");
        assert_eq!(writer.finish(), r#"<out a="b">"#);
    }

    #[test]
    fn interrupted_campaign_nested_elements_preserve_the_document_root_for_doctypes_and_standalone()
    {
        let mut writer = ResultWriter::with_settings(OutputSettings {
            method_specified: true,
            standalone: Some(true),
            doctype_system: Some("example.dtd".into()),
            ..OutputSettings::default()
        });
        writer.start_element("root");
        writer.start_element("child");
        writer.end_element("child");
        writer.end_element("root");
        let output = writer.finish_checked().unwrap();
        assert!(output.contains(r#"<!DOCTYPE root SYSTEM "example.dtd">"#));
        assert!(output.contains(r#"standalone="yes""#));
    }

    #[test]
    fn interrupted_campaign_meta_injection_marks_children_and_committed_attributes_reuse_storage() {
        let mut writer = ResultWriter::with_settings(OutputSettings {
            method: OutputMethod::Html,
            method_specified: true,
            indent: true,
            ..OutputSettings::default()
        });
        writer.start_element("head");
        writer.attribute("id", "first");
        let allocation = writer.pending.as_ref().unwrap().attrs.as_ptr();
        writer.commit_start_element();
        assert!(matches!(
            writer.stack.last().unwrap().state,
            ElemState::HasChildren
        ));
        writer.start_element("child");
        assert_eq!(writer.pending.as_ref().unwrap().attrs.as_ptr(), allocation);
        writer.end_element("child");
        writer.end_element("head");
        assert!(writer.finish().contains("<META"));
    }

    #[test]
    fn interrupted_campaign_pending_namespace_queries_are_absent_before_a_tag_and_exact_afterward()
    {
        let mut writer = ResultWriter::with_settings(OutputSettings {
            method: OutputMethod::Html,
            method_specified: true,
            ..OutputSettings::default()
        });
        assert_eq!(writer.pending_namespace_uri(None), None);
        assert_eq!(writer.pending_namespace_uri(Some("p")), None);
        writer.start_element("p:node");
        writer.attribute("id", "not-a-namespace");
        writer.attribute("xmlns", "urn:default");
        writer.attribute("xmlns:p", "urn:p");
        assert_eq!(writer.pending_namespace_uri(None), Some("urn:default"));
        assert_eq!(writer.pending_namespace_uri(Some("p")), Some("urn:p"));
        assert_eq!(writer.pending_namespace_uri(Some("missing")), None);
        assert!(!writer.pending_html(writer.pending.as_ref().unwrap()));
        writer.attribute("xmlns", "");
        assert!(!writer.pending_html(writer.pending.as_ref().unwrap()));
    }

    #[test]
    fn interrupted_campaign_streamed_pi_reserves_the_target_and_twice_the_data_before_writing() {
        for limit in [15, 16] {
            let remaining = Arc::new(U64Cell::new(limit));
            let mut writer = ResultWriter::with_work_limit(
                OutputSettings {
                    method_specified: true,
                    omit_xml_declaration: true,
                    ..OutputSettings::default()
                },
                None,
                Some(Arc::clone(&remaining)),
            );
            let result = writer.begin_stream_pi(2, 3);
            if limit == 16 {
                assert!(result.unwrap());
                assert_eq!(remaining.get(), 0);
                assert_eq!(writer.buf.as_str(), "<?");
            } else {
                assert_eq!(
                    result.unwrap_err().category(),
                    crate::ErrorCategory::ResourceLimit
                );
                assert!(writer.buf.is_empty());
            }
        }
    }

    #[test]
    fn interrupted_campaign_drain_admission_observes_each_failure_and_capture_state() {
        let mut writer = ResultWriter::with_settings(OutputSettings::default());
        assert!(!writer.stream_drain_due());
        assert!(writer.defers_prolog());
        assert!(writer.take_string_value().is_none());
        writer.start_element("r");
        assert!(!writer.defers_prolog());
        writer.meter_error = Some(Error::resource_limit(Position::START));
        assert!(writer.stream_drain_due());
        writer.meter_error = None;
        writer.stream_failed = true;
        assert!(writer.stream_drain_due());
        writer.stream_failed = false;
        writer.capture_nodes();
        assert!(writer.stream_drain_due());
    }

    #[test]
    fn interrupted_campaign_stream_headers_wait_for_data_and_keep_failures_sticky() {
        let mut writer = ResultWriter::with_settings(OutputSettings {
            omit_xml_declaration: true,
            ..OutputSettings::default()
        });
        writer.enable_streaming_with_method(Some(OutputMethod::Xml));
        assert!(writer.settings.method_specified);
        assert!(writer.is_streaming());
        assert!(!writer.prepare_stream_header().unwrap());
        writer.close_stream().unwrap();
        assert!(writer.prepare_stream_header().unwrap());
        writer.meter_error = Some(Error::resource_limit(Position::START).with_context("probe"));
        assert_eq!(
            writer.prepare_stream_header().unwrap_err().context(),
            Some("probe")
        );
        assert!(writer.stream_failed);
        assert_eq!(
            writer.close_stream().unwrap_err().context(),
            Some("XSLT result writer already failed")
        );
    }

    #[test]
    fn interrupted_campaign_renaming_a_wide_attribute_invalidates_an_already_populated_index() {
        let mut writer = ResultWriter::with_settings(OutputSettings {
            method_specified: true,
            omit_xml_declaration: true,
            ..OutputSettings::default()
        });
        writer.start_element("r");
        for index in 0..40 {
            writer.attribute(&format!("a{index}"), "v");
        }
        writer.attribute("xmlns:p", "urn:p");
        writer.attribute("xmlns:q", "urn:p");
        writer.attribute_ns("p:id", "old", "{urn:p}id");
        writer.attribute("p:keep", "stay");
        writer.attribute("a0", "warm");
        writer.attribute_ns("q:id", "renamed", "{urn:p}id");
        writer.attribute("q:id", "new");
        writer.end_element("r");
        let output = writer.finish_checked().unwrap();
        assert_eq!(output.matches("q:id=").count(), 1, "{output}");
        assert!(output.contains("q:id=\"new\""), "{output}");
        assert!(output.contains("p:keep=\"stay\""), "{output}");
    }

    #[test]
    fn interrupted_campaign_streamed_comments_keep_cross_partition_hyphens_and_parent_indentation()
    {
        let mut writer = ResultWriter::with_settings(OutputSettings {
            method_specified: true,
            omit_xml_declaration: true,
            indent: true,
            ..OutputSettings::default()
        });
        writer.start_element("r");
        assert!(writer.begin_stream_comment("-x").unwrap());
        writer.stream_comment_part("-", Some('x'));
        writer.stream_comment_part("x", None);
        writer.end_stream_comment();
        writer.end_element("r");
        assert_eq!(writer.finish(), "<r><!---x-->\n</r>");
        for (method, expected) in [
            (OutputMethod::Xml, "<!-->x-->"),
            (OutputMethod::Html, "<!-- >x-->"),
        ] {
            let mut writer = ResultWriter::with_settings(OutputSettings {
                method,
                method_specified: true,
                omit_xml_declaration: true,
                ..OutputSettings::default()
            });
            assert!(writer.begin_stream_comment(">x").unwrap());
            writer.stream_comment_part(">x", None);
            writer.end_stream_comment();
            assert_eq!(writer.finish(), expected);
        }
        let mut text = ResultWriter::with_settings(OutputSettings {
            method: OutputMethod::Text,
            method_specified: true,
            ..OutputSettings::default()
        });
        assert!(!text.begin_stream_comment("ignored").unwrap());
    }

    #[test]
    fn interrupted_campaign_xml_attribute_escaping_and_uri_classification_keep_their_context() {
        let mut writer = ResultWriter::with_settings(OutputSettings {
            method_specified: true,
            omit_xml_declaration: true,
            ..OutputSettings::default()
        });
        writer.start_element("r");
        writer.attribute("x", "\t\n\r\"<&>");
        writer.end_element("r");
        assert_eq!(
            writer.finish(),
            "<r x=\"&#9;&#10;&#13;&quot;&lt;&amp;>\"></r>"
        );
        assert!(is_uri_attr("a", "href"));
        assert!(!is_uri_attr("ordinary", "href"));
        assert!(!is_uri_attr("a", "ordinary"));
    }

    #[test]
    fn stopped_campaign_finish_checks_pending_flush_and_default_method_before_final_copy() {
        let settings = OutputSettings {
            omit_xml_declaration: true,
            encoding: None,
            media_type: None,
            ..OutputSettings::default()
        };
        let fail_flush = |units| {
            if units == 68 {
                Err(Error::resource_limit(Position::START).with_context("flush denied"))
            } else {
                Ok(())
            }
        };
        let mut writer = ResultWriter::with_meter(settings.clone(), Some(&fail_flush));
        writer.start_element("root");
        assert_eq!(
            writer.finish_checked().unwrap_err().context(),
            Some("flush denied")
        );
        let remaining = Arc::new(U64Cell::new(1000));
        let mut writer =
            ResultWriter::with_work_limit(settings.clone(), None, Some(Arc::clone(&remaining)));
        writer.comment("abc");
        remaining.set(137);
        assert_eq!(
            writer.finish_checked().unwrap_err().category(),
            crate::ErrorCategory::ResourceLimit
        );
        let mut writer = ResultWriter::with_settings(OutputSettings {
            method_specified: true,
            ..settings
        });
        writer.capture_nodes();
        writer.start_element("r");
        writer.commit_start_element();
        writer.start_element("child");
        writer.end_element("child");
        writer.end_element("r");
        assert_eq!(
            writer
                .take_nodes()
                .iter()
                .filter(|op| matches!(op, RtfOp::End))
                .count(),
            2
        );
    }

    #[test]
    fn stopped_campaign_writer_work_charges_reject_before_writes() {
        let settings = OutputSettings {
            method_specified: true,
            omit_xml_declaration: true,
            encoding: None,
            media_type: None,
            ..OutputSettings::default()
        };
        for (operation, cost) in [(0, 14), (1, 14), (2, 15), (3, 16), (4, 7), (5, 71), (6, 1)] {
            for budget in [cost - 1, cost, cost + 1] {
                let remaining = Arc::new(U64Cell::new(1000));
                let mut writer = ResultWriter::with_work_limit(
                    settings.clone(),
                    None,
                    Some(Arc::clone(&remaining)),
                );
                if operation >= 4 {
                    if operation == 6 {
                        writer.capture_nodes();
                    }
                    writer.start_element("r");
                    writer.commit_start_element();
                }
                if operation == 5 {
                    writer.start_element("child");
                }
                remaining.set(budget);
                let before = writer.buf.as_str().to_string();
                match operation {
                    0 => writer.comment("abc"),
                    1 => {
                        let result = writer.begin_stream_comment("abc");
                        if budget >= cost {
                            assert!(result.unwrap());
                            writer.stream_comment_part("abc", None);
                            writer.end_stream_comment();
                        } else {
                            assert_eq!(
                                result.unwrap_err().context(),
                                Some("XSLT default work limit exceeded")
                            );
                            assert_eq!(writer.buf.as_str(), before);
                            continue;
                        }
                    }
                    2 => writer.pi("p", "abc"),
                    3 => {
                        let _ = writer.attribute_ns("p:id", "abc", "{urn:p}id");
                    }
                    4 | 6 => writer.end_element("r"),
                    5 => writer.commit_start_element(),
                    _ => unreachable!(),
                }
                if budget < cost {
                    assert_eq!(
                        writer.take_meter_error().unwrap().context(),
                        Some("XSLT default work limit exceeded")
                    );
                    assert_eq!(writer.buf.as_str(), before);
                } else {
                    assert!(writer.take_meter_error().is_none());
                    assert_eq!(remaining.get(), budget - cost, "operation {operation}");
                    match operation {
                        0 | 1 => assert_eq!(writer.buf.as_str(), "<!--abc-->"),
                        2 => assert_eq!(writer.buf.as_str(), "<?p abc?>"),
                        4 => assert_eq!(writer.buf.as_str(), "<r></r>"),
                        5 => assert_eq!(writer.buf.as_str(), "<r><child>"),
                        6 => {
                            assert!(writer.stack.is_empty());
                            assert!(writer.buf.is_empty());
                            assert!(matches!(writer.take_nodes().last(), Some(RtfOp::End)));
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    #[test]
    fn stopped_campaign_finish_preserves_closed_failed_and_budget_states() {
        let settings = OutputSettings {
            method_specified: true,
            encoding: None,
            omit_xml_declaration: true,
            ..OutputSettings::default()
        };
        let mut closed = ResultWriter::with_settings(settings.clone());
        closed.close_stream().unwrap();
        assert_eq!(
            closed.finish_checked().unwrap_err().context(),
            Some("XSLT result writer already entered chunked output mode")
        );
        let mut failed = ResultWriter::with_settings(OutputSettings {
            standalone: Some(true),
            omit_xml_declaration: false,
            ..settings.clone()
        });
        assert_eq!(
            failed.close_stream().unwrap_err().context(),
            Some("standalone declaration requires an XML document, not a result fragment")
        );
        assert_eq!(
            failed.finish_checked().unwrap_err().context(),
            Some("XSLT result writer already entered chunked output mode")
        );
        for budget in [128, 129, 130] {
            let remaining = Arc::new(U64Cell::new(1000));
            let mut writer =
                ResultWriter::with_work_limit(settings.clone(), None, Some(Arc::clone(&remaining)));
            writer.text("x");
            remaining.set(budget);
            let result = writer.finish_checked();
            if budget < 129 {
                assert_eq!(
                    result.unwrap_err().context(),
                    Some("XSLT default work limit exceeded")
                );
            } else {
                assert_eq!(result.unwrap(), "x");
                assert_eq!(remaining.get(), budget - 129);
            }
        }
    }

    #[test]
    fn stopped_campaign_standalone_text_is_invalid_only_outside_the_root() {
        for streamed in [false, true] {
            for before_root in [false, true] {
                for value in ["", " \t\n", "body"] {
                    let mut writer = ResultWriter::with_settings(OutputSettings {
                        method_specified: true,
                        standalone: Some(true),
                        indent: true,
                        ..OutputSettings::default()
                    });
                    if !before_root {
                        writer.start_element("r");
                    }
                    if streamed {
                        let cdata = writer.begin_stream_text(value, true).unwrap();
                        writer.stream_text_part(value, true, cdata);
                        writer.end_stream_text(cdata);
                    } else {
                        writer.text(value);
                    }
                    if before_root {
                        writer.start_element("r");
                    }
                    writer.end_element("r");
                    let result = writer.finish_checked();
                    if before_root && value == "body" {
                        assert_eq!(
                            result.unwrap_err().context(),
                            Some(
                                "standalone declaration requires an XML document, not a result fragment"
                            )
                        );
                    } else {
                        let output = result.unwrap();
                        assert!(output.contains("standalone=\"yes\""));
                        if !before_root && !value.is_empty() {
                            assert!(output.ends_with(&format!("<r>{value}</r>")));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn stopped_campaign_streamed_text_uses_the_same_method_and_parent_context() {
        for method in [OutputMethod::Xml, OutputMethod::Html, OutputMethod::Text] {
            for name in ["r", "style"] {
                for escape in [false, true] {
                    let mut settings = OutputSettings {
                        method,
                        method_specified: true,
                        omit_xml_declaration: true,
                        indent: true,
                        ..OutputSettings::default()
                    };
                    settings.cdata_section_elements.insert(name.into());
                    for data in ["]]><&", "]]<&", "><&"] {
                        let mut eager = ResultWriter::with_settings(settings.clone());
                        eager.start_element(name);
                        eager.start_element("child");
                        eager.end_element("child");
                        eager.text_with_escape(data, escape);
                        eager.end_element(name);
                        let expected = eager.finish_checked().unwrap();
                        let mut streamed = ResultWriter::with_settings(settings.clone());
                        streamed.start_element(name);
                        streamed.start_element("child");
                        streamed.end_element("child");
                        let cdata = streamed.begin_stream_text(data, escape).unwrap();
                        assert_eq!(cdata, method == OutputMethod::Xml && escape);
                        for ch in data.chars() {
                            streamed.stream_text_part(&ch.to_string(), escape, cdata);
                        }
                        streamed.end_stream_text(cdata);
                        streamed.end_element(name);
                        assert_eq!(streamed.finish_checked().unwrap(), expected);
                    }
                }
            }
        }
    }

    #[test]
    fn stopped_campaign_stream_header_waits_for_method_and_doctype_root() {
        let empty = ResultWriter::with_settings(OutputSettings {
            method_specified: true,
            omit_xml_declaration: true,
            doctype_system: Some("system".into()),
            ..OutputSettings::default()
        });
        assert_eq!(empty.finish_checked().unwrap(), "");
        for (public, system) in [(Some("public"), None), (None, Some("system"))] {
            let mut writer = ResultWriter::with_settings(OutputSettings {
                method: OutputMethod::Html,
                method_specified: true,
                doctype_public: public.map(CompactString::from),
                doctype_system: system.map(CompactString::from),
                ..OutputSettings::default()
            });
            writer.comment("before");
            assert!(writer.take_stream_chunk().unwrap().is_none());
            writer.start_element("html");
            writer.end_element("html");
            writer.close_stream().unwrap();
            let mut output = Vec::new();
            while let Some(chunk) = writer.take_stream_chunk().unwrap() {
                output.extend(chunk);
            }
            let output = String::from_utf8(output).unwrap();
            let declaration = if public.is_some() {
                "<!DOCTYPE html PUBLIC \"public\">"
            } else {
                "<!DOCTYPE html SYSTEM \"system\">"
            };
            assert!(output.starts_with(declaration), "{output}");
            assert!(output.ends_with("<!--before--><html></html>"), "{output}");
        }
        let mut writer = ResultWriter::with_settings(OutputSettings::default());
        writer.comment("before");
        assert!(writer.take_stream_chunk().unwrap().is_none());
        writer.start_element("html");
        writer.end_element("html");
        writer.close_stream().unwrap();
        let mut output = Vec::new();
        while let Some(chunk) = writer.take_stream_chunk().unwrap() {
            output.extend(chunk);
        }
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "<!--before--><html></html>"
        );

        let failure = Error::cancelled(Position::START).with_context("writer stopped");
        let meter = |_units| Err(failure.clone());
        let mut writer = ResultWriter::with_meter(OutputSettings::default(), Some(&meter));
        writer.text("rejected");
        assert_eq!(writer.take_stream_chunk().unwrap_err(), failure);
        assert_eq!(
            writer.take_stream_chunk().unwrap_err().context(),
            Some("XSLT result writer already failed")
        );
    }

    #[test]
    fn stopped_campaign_html_detection_and_renamed_attribute_indexes_stay_exact() {
        let mut writer = ResultWriter::with_settings(OutputSettings::default());
        let cdata = writer.begin_stream_text(" ", true).unwrap();
        writer.stream_text_part(" ", true, cdata);
        writer.end_stream_text(cdata);
        writer.start_element("html");
        writer.attribute("id", "v");
        writer.start_element("br");
        writer.end_element("br");
        writer.end_element("html");
        assert_eq!(
            writer.finish_checked().unwrap(),
            " <html id=\"v\"><br></html>"
        );
        let mut raw = ResultWriter::with_settings(OutputSettings {
            omit_xml_declaration: true,
            ..OutputSettings::default()
        });
        raw.text_raw("\r");
        raw.start_element("r");
        raw.end_element("r");
        assert_eq!(raw.finish_checked().unwrap(), "\r<r></r>");
        for (method, expected) in [
            (OutputMethod::Xml, "<!-->-->"),
            (OutputMethod::Html, "<!-- >-->"),
        ] {
            let mut writer = ResultWriter::with_settings(OutputSettings {
                method,
                method_specified: true,
                omit_xml_declaration: true,
                ..OutputSettings::default()
            });
            writer.comment(">");
            assert_eq!(writer.finish_checked().unwrap(), expected);
        }
        let mut writer = ResultWriter::with_settings(OutputSettings {
            method_specified: true,
            omit_xml_declaration: true,
            ..OutputSettings::default()
        });
        writer.start_element("r");
        for index in 0..12 {
            writer.attribute(&format!("a{index}"), "v");
        }
        writer.attribute("xmlns:p", "urn:p");
        writer.attribute("xmlns:q", "urn:p");
        writer.attribute_ns("p:id", "old", "{urn:p}id");
        writer.attribute_ns("q:id", "renamed", "{urn:p}id");
        writer.attribute("q:id", "new");
        writer.end_element("r");
        let output = writer.finish_checked().unwrap();
        assert_eq!(output.matches("q:id=").count(), 1, "{output}");
        assert!(output.contains("q:id=\"new\""), "{output}");
        assert!(!output.contains("p:id="), "{output}");
        assert!(!output.contains("xmlns:p="), "{output}");
    }

    #[test]
    fn default_writer_budget_charges_exact_start_tag_and_text_costs() {
        let settings = OutputSettings {
            method_specified: true,
            omit_xml_declaration: true,
            encoding: None,
            media_type: None,
            ..OutputSettings::default()
        };
        for budget in [85, 86, 87] {
            let remaining = Arc::new(U64Cell::new(1000));
            let mut writer =
                ResultWriter::with_work_limit(settings.clone(), None, Some(Arc::clone(&remaining)));
            writer.start_element("r");
            writer.attribute("a", "<&");
            remaining.set(budget);
            assert_eq!(writer.prepare_start_element().is_some(), budget >= 86);
            if budget < 86 {
                let error = writer.take_meter_error().unwrap();
                assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
                assert_eq!(error.context(), Some("XSLT default work limit exceeded"));
            } else {
                assert_eq!(remaining.get(), budget - 86);
                assert!(writer.take_meter_error().is_none());
            }
        }
        for (escape, cost, output) in [(true, 44, "&amp;&amp;"), (false, 34, "&&")] {
            for budget in [cost - 1, cost, cost + 1] {
                let remaining = Arc::new(U64Cell::new(budget));
                let mut writer = ResultWriter::with_work_limit(
                    settings.clone(),
                    None,
                    Some(Arc::clone(&remaining)),
                );
                writer.text_with_escape("&&", escape);
                if budget < cost {
                    assert_eq!(
                        writer.take_meter_error().unwrap().context(),
                        Some("XSLT default work limit exceeded")
                    );
                    assert_eq!(writer.finish(), "");
                } else {
                    assert_eq!(remaining.get(), budget - cost);
                    assert!(writer.take_meter_error().is_none());
                    assert_eq!(writer.finish(), output);
                }
            }
        }
    }

    #[test]
    fn streamed_tag_parts_preserve_literals_escaping_and_bounded_delivery() {
        use bytesbuf::mem::GlobalPool;

        struct Drain(crate::LockCell<Vec<u8>>);
        impl StreamDrain for Drain {
            fn drain(
                &self,
                writer: &mut ResultWriter<'_>,
            ) -> impl Future<Output = Result<()>> + Send {
                let result = loop {
                    match writer.take_stream_view() {
                        Ok(Some(mut bytes)) => {
                            let mut delivered = 0;
                            bytes.consume_all_slices(|part| {
                                delivered += part.len();
                                self.0.borrow_mut().extend_from_slice(part);
                            });
                            assert!(delivered <= writer.output_chunk_size.get());
                        }
                        Ok(None) => break Ok(()),
                        Err(error) => break Err(error),
                    }
                };
                future::ready(result)
            }
        }
        fn run(future: impl Future<Output = Result<()>>) {
            let mut future = pin!(future);
            let mut context = task::Context::from_waker(task::Waker::noop());
            assert!(matches!(
                future.as_mut().poll(&mut context),
                task::Poll::Ready(Ok(()))
            ));
        }
        let settings = OutputSettings {
            method_specified: true,
            omit_xml_declaration: true,
            ..OutputSettings::default()
        };
        let literal = format!("{}&{{é{}", "x".repeat(510), "z".repeat(520));
        let attribute = format!("{}&{{é<&\"{}", "x".repeat(84), "z".repeat(530));
        for (value, attribute_part, html) in [
            (literal.as_str(), false, false),
            (attribute.as_str(), true, false),
            (attribute.as_str(), true, true),
            ("aaaa&éz", true, true),
            ("aaaa&{z", true, true),
            ("aaé{z", true, true),
            ("😀{z", true, true),
            ("😀<&", false, false),
            ("😀<&", true, false),
        ] {
            let part = if attribute_part {
                TagPart::Attribute(value, html, false)
            } else {
                TagPart::Literal(value)
            };
            let mut eager = ResultWriter::with_settings(settings.clone());
            eager.write_tag_part(part);
            let expected = eager.finish().into_bytes();
            for size in [1, 3, 24, 30, 512, 1024, usize::MAX] {
                let memory = GlobalPool::new();
                let drain = Drain(crate::LockCell::new(Vec::new()));
                let mut writer = ResultWriter::with_settings(settings.clone())
                    .with_output_chunk_size(NonZeroUsize::new(size).unwrap());
                writer.enable_chunked_output(Some(OutputMethod::Xml), &memory);
                run(writer.stream_tag_part(part, &drain));
                writer.close_stream().unwrap();
                run(drain.drain(&mut writer));
                let delivered = mem::take(&mut *drain.0.borrow_mut());
                assert_eq!(
                    delivered, expected,
                    "size={size}, attribute={attribute_part}, html={html}"
                );
            }
        }
    }

    #[test]
    fn chunked_writer_releases_completed_markup_with_the_same_header_and_escaping() {
        let settings = OutputSettings {
            method_specified: true,
            doctype_system: Some("urn:example".into()),
            encoding: Some("UTF-8".into()),
            ..OutputSettings::default()
        };
        let mut eager = ResultWriter::with_settings(settings.clone());
        let mut chunked = ResultWriter::with_settings(settings);
        eager.start_element("out");
        chunked.start_element("out");
        assert_eq!(
            chunked.take_stream_chunk().unwrap().unwrap(),
            b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><!DOCTYPE out SYSTEM \"urn:example\">"
        );
        eager.attribute("name", "a&b");
        chunked.attribute("name", "a&b");
        let mut delivered =
            b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><!DOCTYPE out SYSTEM \"urn:example\">"
                .to_vec();
        for _ in 0..32 {
            let text = "é & ".repeat(200);
            eager.text(&text);
            chunked.text(&text);
            while let Some(bytes) = chunked.take_stream_chunk().unwrap() {
                assert!(bytes.len() <= 65_536);
                delivered.extend(bytes);
            }
            assert!(chunked.buf.len() < 4096);
        }
        eager.end_element("out");
        chunked.end_element("out");
        chunked.close_stream().unwrap();
        while let Some(bytes) = chunked.take_stream_chunk().unwrap() {
            delivered.extend(bytes);
        }
        assert_eq!(delivered, eager.finish().into_bytes());
    }

    #[test]
    fn default_method_cannot_emit_whitespace_before_first_result_element() {
        let mut writer = ResultWriter::with_settings(OutputSettings {
            omit_xml_declaration: true,
            ..OutputSettings::default()
        });
        writer.text(" \t");
        assert!(writer.take_stream_chunk().unwrap().is_none());
        writer.start_element("html");
        assert!(writer.take_stream_chunk().unwrap().is_none());
        writer.end_element("html");
        writer.close_stream().unwrap();
        let mut output = Vec::new();
        while let Some(bytes) = writer.take_stream_chunk().unwrap() {
            output.extend(bytes);
        }
        assert_eq!(output, b" \t<html></html>");
    }

    #[test]
    fn strict_streaming_does_not_emit_a_header_before_result_markup() {
        let mut writer = ResultWriter::with_settings(OutputSettings::default());
        writer.enable_streaming_with_method(Some(OutputMethod::Xml));
        assert!(writer.take_stream_chunk().unwrap().is_none());
        writer.start_element("out");
        assert!(writer.take_stream_chunk().unwrap().is_none());
        writer.end_element("out");
        assert_eq!(
            writer.take_stream_chunk().unwrap().unwrap(),
            b"<?xml version=\"1.0\"?>"
        );
        writer.close_stream().unwrap();
        assert_eq!(writer.take_stream_chunk().unwrap().unwrap(), b"<out></out>");
    }

    #[test]
    fn chunked_writer_preserves_utf8_boundaries_and_reports_meter_failure() {
        let reject = SyncCell::new(false);
        let meter = |_: u64| {
            if reject.get() {
                Err(Error::depth_limit_exceeded(Position::START))
            } else {
                Ok(())
            }
        };
        let settings = OutputSettings {
            method_specified: true,
            omit_xml_declaration: true,
            ..OutputSettings::default()
        };
        let mut writer = ResultWriter::with_meter(settings.clone(), Some(&meter));
        let text = "é".repeat(32_820);
        writer.text(&text);
        let first = writer.take_stream_chunk().unwrap().unwrap();
        assert_eq!(first.len(), 65_536);
        str::from_utf8(&first).unwrap();
        let second = writer.take_stream_chunk().unwrap().unwrap();
        assert_eq!(second.len(), 104);
        str::from_utf8(&second).unwrap();
        assert_eq!([first, second].concat(), text.as_bytes());

        let mut rejected = ResultWriter::with_meter(settings, Some(&meter));
        rejected.text("unchanged");
        reject.set(true);
        rejected.start_element("cannot-start");
        rejected.take_stream_chunk().unwrap_err();
        assert_eq!(rejected.buf.as_str(), "unchanged");
        rejected.take_stream_chunk().unwrap_err();
        rejected.finish_checked().unwrap_err();
    }

    #[test]
    fn chunk_boundary_inside_multibyte_character_and_fragment_drain_failure() {
        let settings = OutputSettings {
            method_specified: true,
            omit_xml_declaration: true,
            ..OutputSettings::default()
        };
        let mut writer = ResultWriter::with_settings(settings.clone());
        let value = format!("{}é{}", "a".repeat(65_535), "b".repeat(10));
        writer.text(&value);
        let first = writer.take_stream_chunk().unwrap().unwrap();
        assert_eq!(first.len(), 65_535);
        assert_eq!(
            [first, writer.take_stream_chunk().unwrap().unwrap()].concat(),
            value.as_bytes()
        );

        let mut fragment = ResultWriter::with_settings(settings);
        fragment.capture_nodes();
        let error = fragment.take_stream_chunk().unwrap_err();
        assert!(error.to_string().contains("result-tree-fragment"));
        assert!(fragment.close_stream().is_err());
    }

    #[test]
    fn streamed_cdata_handles_three_consecutive_closing_brackets() {
        let mut settings = OutputSettings {
            method_specified: true,
            omit_xml_declaration: true,
            ..OutputSettings::default()
        };
        settings.cdata_section_elements.insert("out".into());
        let mut eager = ResultWriter::with_settings(settings.clone());
        let mut streamed = ResultWriter::with_settings(settings);
        eager.start_element("out");
        streamed.start_element("out");
        eager.text("a]]]>b");
        let cdata = streamed.begin_stream_text("a]]]>b", true).unwrap();
        streamed.stream_text_part("a]]", true, cdata);
        streamed.stream_text_part("]>b", true, cdata);
        streamed.end_stream_text(cdata);
        eager.end_element("out");
        streamed.end_element("out");
        streamed.close_stream().unwrap();
        let mut bytes = Vec::new();
        while let Some(chunk) = streamed.take_stream_chunk().unwrap() {
            bytes.extend(chunk);
        }
        assert_eq!(bytes, eager.finish().as_bytes());
    }

    #[test]
    fn text_method_omits_comments_and_pi_while_html_pi_uses_html_terminator() {
        let mut text = ResultWriter::with_settings(OutputSettings {
            method: OutputMethod::Text,
            method_specified: true,
            ..OutputSettings::default()
        });
        text.comment("hidden");
        text.pi("hidden", "data");
        text.text("visible");
        assert_eq!(text.finish(), "visible");

        let mut html = ResultWriter::with_settings(OutputSettings {
            method: OutputMethod::Html,
            method_specified: true,
            omit_xml_declaration: true,
            ..OutputSettings::default()
        });
        html.pi("target", "a?>b");
        html.pi("empty", "");
        assert_eq!(html.finish(), "<?target a?&gt;b><?empty>");
    }

    #[test]
    fn streamed_cdata_comment_and_pi_match_eager_serialization_across_parts() {
        let mut settings = OutputSettings {
            method_specified: true,
            omit_xml_declaration: true,
            ..OutputSettings::default()
        };
        settings.cdata_section_elements.insert("out".into());
        let mut eager = ResultWriter::with_settings(settings.clone());
        let mut streamed = ResultWriter::with_settings(settings);
        eager.start_element("out");
        streamed.start_element("out");
        eager.text("a]]>b&c");
        let cdata = streamed.begin_stream_text("a]]>b&c", true).unwrap();
        assert!(cdata);
        streamed.stream_text_part("a]]", true, cdata);
        streamed.stream_text_part(">b&c", true, cdata);
        streamed.end_stream_text(cdata);
        eager.text("x]]>z]");
        let cdata = streamed.begin_stream_text("x]]>z]", true).unwrap();
        streamed.stream_text_part("x]", true, cdata);
        streamed.stream_text_part("]>z]", true, cdata);
        streamed.end_stream_text(cdata);
        eager.comment("a--b");
        assert!(streamed.begin_stream_comment("a--b").unwrap());
        streamed.stream_comment_part("a-", Some('-'));
        streamed.stream_comment_part("-b", None);
        streamed.end_stream_comment();
        eager.pi("target", "a?>b");
        assert!(streamed.begin_stream_pi(6, 4).unwrap());
        streamed.stream_pi_target_part("target");
        streamed.stream_pi_target_part(" ");
        streamed.stream_pi_part("a?", Some('>'));
        streamed.stream_pi_part(">b", None);
        streamed.end_stream_pi();
        eager.end_element("out");
        streamed.end_element("out");
        streamed.close_stream().unwrap();
        let mut actual = Vec::new();
        while let Some(chunk) = streamed.take_stream_chunk().unwrap() {
            actual.extend(chunk);
        }
        assert_eq!(actual, eager.finish().into_bytes());
        assert_eq!(
            actual,
            b"<out><![CDATA[a]]]]><![CDATA[>b&c]]><![CDATA[x]]]]><![CDATA[>z]]]><!--a- -b--><?target a? >b?></out>"
        );
    }

    #[test]
    fn streaming_charge_failures_reject_before_any_bytes_escape() {
        let reject = |_: u64| -> Result<()> {
            Err(Error::depth_limit_exceeded(Position::START).with_context("stream rejected"))
        };
        let settings = OutputSettings {
            method_specified: true,
            omit_xml_declaration: true,
            ..OutputSettings::default()
        };
        let mut writer = ResultWriter::with_meter(settings.clone(), Some(&reject));
        writer.begin_stream_text("value", true).unwrap_err();
        assert!(writer.buf.is_empty());
        writer.take_stream_chunk().unwrap_err();

        let mut comment = ResultWriter::with_meter(settings.clone(), Some(&reject));
        comment.begin_stream_comment("0123456789").unwrap_err();
        assert!(comment.buf.is_empty());

        let mut pi = ResultWriter::with_meter(settings, Some(&reject));
        pi.begin_stream_pi(6, 10).unwrap_err();
        assert!(pi.buf.is_empty());
    }

    #[test]
    fn chunked_writer_defers_unbounded_prelude_and_start_tag() {
        let mut writer = ResultWriter::with_settings(OutputSettings {
            omit_xml_declaration: true,
            ..OutputSettings::default()
        });
        let whitespace = " ".repeat(9000);
        writer.text(&whitespace);
        assert!(writer.take_stream_chunk().unwrap().is_none());
        assert_eq!(writer.buffered_len(), whitespace.len());
        writer.start_element("html");
        writer.attribute("large", &"x".repeat(9000));
        assert!(writer.take_stream_chunk().unwrap().is_none());
        writer.end_element("html");
        let mut result = Vec::new();
        while let Some(bytes) = writer.take_stream_chunk().unwrap() {
            assert!(bytes.len() <= 65_536);
            result.extend(bytes);
        }
        assert!(result.starts_with(whitespace.as_bytes()));
        assert!(result.ends_with(b"</html>"));
        assert!(
            String::from_utf8(result)
                .unwrap()
                .contains(&"x".repeat(9000))
        );
    }

    #[test]
    fn chunked_writer_splits_long_output_header() {
        let settings = OutputSettings {
            method_specified: true,
            doctype_system: Some("s".repeat(9000).into()),
            ..OutputSettings::default()
        };
        let mut eager = ResultWriter::with_settings(settings.clone());
        let mut writer = ResultWriter::with_settings(settings);
        eager.start_element("r");
        writer.start_element("r");
        eager.end_element("r");
        writer.end_element("r");
        let mut result = Vec::new();
        while let Some(bytes) = writer.take_stream_chunk().unwrap() {
            assert!(bytes.len() <= 65_536);
            result.extend(bytes);
        }
        assert_eq!(result, eager.finish().into_bytes());
    }

    #[test]
    fn chunked_writer_cannot_finish_as_an_eager_result() {
        let mut writer = ResultWriter::with_settings(OutputSettings {
            method_specified: true,
            ..OutputSettings::default()
        });
        writer.text("first");
        assert!(writer.take_stream_chunk().unwrap().is_some());
        writer.text("second");
        writer.finish_checked().unwrap_err();
    }

    #[test]
    fn streaming_begin_rejects_pending_start_tag_flush_failures() {
        let calls = SyncCell::new(0);
        let meter = |_: u64| {
            calls.set(calls.get() + 1);
            if calls.get() == 3 {
                Err(Error::depth_limit_exceeded(Position::START))
            } else {
                Ok(())
            }
        };
        for operation in 0..3 {
            calls.set(0);
            let mut writer = ResultWriter::with_meter(OutputSettings::default(), Some(&meter));
            writer.start_element("root");
            let result = match operation {
                0 => writer.begin_stream_text("content", true),
                1 => writer.begin_stream_comment("comment"),
                _ => writer.begin_stream_pi(6, 7),
            };
            assert!(result.is_err(), "operation {operation}");
            assert!(writer.buf.is_empty());
        }

        let fail_close = |_: u64| {
            calls.set(calls.get() + 1);
            if calls.get() == 2 {
                Err(Error::depth_limit_exceeded(Position::START))
            } else {
                Ok(())
            }
        };
        calls.set(0);
        let mut closing = ResultWriter::with_meter(OutputSettings::default(), Some(&fail_close));
        closing.start_element("root");
        assert!(closing.close_stream().is_err());
        assert!(closing.close_stream().is_err());
    }

    #[test]
    fn shared_default_work_limit_charges_across_writers() {
        let remaining = Arc::new(U64Cell::new(250));
        let settings = OutputSettings::default();
        let mut outer =
            ResultWriter::with_work_limit(settings.clone(), None, Some(Arc::clone(&remaining)));
        let mut fragment =
            ResultWriter::with_work_limit(settings, None, Some(Arc::clone(&remaining)));
        outer.text("a");
        fragment.text("b");
        assert!(remaining.get() < 180);
        outer.text(&"x".repeat(100));
        assert!(outer.take_meter_error().is_some());
        assert_eq!(
            fragment.finish_checked().unwrap(),
            "<?xml version=\"1.0\"?>b"
        );
    }

    #[test]
    fn meter_failures_stop_each_write_before_mutating_output() {
        let fail_on = SyncCell::new(0);
        let calls = SyncCell::new(0);
        let meter = |_: u64| {
            calls.set(calls.get() + 1);
            if calls.get() == fail_on.get() {
                Err(Error::depth_limit_exceeded(Position::START)
                    .with_context("writer meter rejected output"))
            } else {
                Ok(())
            }
        };
        let writer = || {
            calls.set(0);
            ResultWriter::with_meter(OutputSettings::default(), Some(&meter))
        };

        fail_on.set(1);
        let mut start = writer();
        start.start_element("root");
        start.start_element("ignored");
        assert!(start.pending.is_none());
        assert!(start.take_meter_error().is_some());

        let mut attr = writer();
        attr.attribute("id", "1");
        assert!(attr.pending.is_none());
        assert!(attr.take_meter_error().is_some());

        let mut attr_ns = writer();
        attr_ns.attribute_ns("p:id", "1", "{urn:p}id");
        assert!(attr_ns.pending.is_none());
        assert!(attr_ns.take_meter_error().is_some());

        let mut comment = writer();
        comment.comment("not written");
        assert!(comment.buf.is_empty());
        assert!(comment.take_meter_error().is_some());

        let mut pi = writer();
        pi.pi("target", "not written");
        assert!(pi.buf.is_empty());
        assert!(pi.take_meter_error().is_some());

        fail_on.set(3);
        let mut text = writer();
        text.start_element("root");
        text.text("not written");
        assert!(!text.buf.as_str().contains("not written"));
        assert!(text.take_meter_error().is_some());

        fail_on.set(2);
        let mut flush = writer();
        flush.start_element("root");
        let err = flush
            .finish_checked()
            .expect_err("flush must propagate the meter error");
        assert!(format!("{err:?}").contains("writer meter rejected output"));

        let mut comment_flush = writer();
        comment_flush.start_element("root");
        fail_on.set(3);
        comment_flush.comment("not written");
        assert!(comment_flush.buf.is_empty() && comment_flush.prolog.is_empty());
        assert!(comment_flush.take_meter_error().is_some());

        let mut pi_flush = writer();
        pi_flush.start_element("root");
        pi_flush.pi("target", "not written");
        assert!(pi_flush.buf.is_empty() && pi_flush.prolog.is_empty());
        assert!(pi_flush.take_meter_error().is_some());

        let mut captured = writer();
        captured.capture_nodes();
        captured.start_element("root");
        captured.flush();
        captured.end_element("root");
        assert!(
            captured
                .take_nodes()
                .iter()
                .all(|op| !matches!(op, RtfOp::End))
        );
        assert!(captured.take_meter_error().is_some());

        let mut end = writer();
        end.start_element("root");
        end.end_element("root");
        assert!(!end.buf.as_str().contains("</root>"));
        assert!(end.take_meter_error().is_some());

        fail_on.set(0);
        let mut success = writer();
        success.start_element("root");
        success.attribute("id", "1");
        success.end_element("root");
        assert!(
            success
                .finish_checked()
                .expect("a permissive meter must serialize the result")
                .contains(r#"id="1""#)
        );

        fail_on.set(1);
        let final_copy = writer();
        assert!(
            format!(
                "{:?}",
                final_copy
                    .finish_checked()
                    .expect_err("final copy must propagate the meter error")
            )
            .contains("writer meter rejected output")
        );
    }

    #[test]
    fn text_method_drops_markup_keeps_text() {
        let settings = OutputSettings {
            method: OutputMethod::Text,
            method_specified: true,
            ..OutputSettings::default()
        };
        let mut w = ResultWriter::with_settings(settings);
        w.start_element("a");
        w.attribute("k", "v");
        w.text("hi");
        w.end_element("a");
        assert_eq!(w.finish(), "hi");
    }

    #[test]
    fn attribute_overwrite_html_empty_element_and_public_only_doctype() {
        // Re-setting an attribute overwrites the earlier value.
        let mut w = ResultWriter::with_settings(OutputSettings::default());
        w.start_element("e");
        w.attribute("a", "1");
        w.attribute("a", "2");
        w.end_element("e");
        assert!(w.finish().contains(r#"a="2""#));

        // An HTML void element emits no closing tag.
        let html = OutputSettings {
            method: OutputMethod::Html,
            method_specified: true,
            ..OutputSettings::default()
        };
        let mut h = ResultWriter::with_settings(html);
        h.start_element("br");
        h.end_element("br");
        assert_eq!(h.finish(), "<br>");

        // XML output with only doctype-public emits no DOCTYPE (§16.1 needs doctype-system). Use a
        // non-"html" root so the default method resolves to XML rather than HTML.
        let dt = OutputSettings {
            doctype_public: Some("pub-id".into()),
            ..OutputSettings::default()
        };
        let mut d = ResultWriter::with_settings(dt);
        d.start_element("root");
        d.end_element("root");
        assert!(!d.finish().contains("DOCTYPE"));

        // HTML output with only doctype-public emits a PUBLIC (no SYSTEM) declaration (§16.2).
        let dt_html = OutputSettings {
            method: OutputMethod::Html,
            method_specified: true,
            doctype_public: Some("pub-id".into()),
            ..OutputSettings::default()
        };
        let mut dh = ResultWriter::with_settings(dt_html);
        dh.start_element("html");
        dh.end_element("html");
        assert!(dh.finish().contains(r#"<!DOCTYPE html PUBLIC "pub-id">"#));

        let html_attr = OutputSettings {
            method: OutputMethod::Html,
            method_specified: true,
            ..OutputSettings::default()
        };
        let mut ha = ResultWriter::with_settings(html_attr);
        ha.start_element("a");
        ha.attribute("title", r#"a "quote" & value &{avt} <tag>"#);
        ha.end_element("a");
        assert_eq!(
            ha.finish(),
            r#"<a title="a &quot;quote&quot; &amp; value &{avt} <tag>"></a>"#
        );
    }

    #[test]
    fn namespace_attributes_replace_by_expanded_name_and_track_prefix_use() {
        let mut no_pending = ResultWriter::with_settings(OutputSettings::default());
        assert!(!no_pending.element_uses_prefix("p"));
        no_pending.attribute_ns("p:a", "ignored", "{urn:p}a");
        assert_eq!(no_pending.finish(), r#"<?xml version="1.0"?>"#);

        let mut prefix_uses = ResultWriter::with_settings(OutputSettings::default());
        prefix_uses.start_element("p:e");
        assert!(prefix_uses.element_uses_prefix("p"));

        let mut w = ResultWriter::with_settings(OutputSettings {
            omit_xml_declaration: true,
            ..OutputSettings::default()
        });
        w.start_element("e");
        w.attribute("xmlns:p", "urn:old");
        w.attribute_ns("p:a", "old", "{urn:new}a");
        assert!(w.element_uses_prefix("p"));
        w.attribute("q:other", "keeps-q");
        assert!(w.element_uses_prefix("q"));
        w.attribute_ns("q:a", "new", "{urn:new}a");
        w.end_element("e");
        let out = w.finish();
        assert!(out.contains(r#"<e q:a="new" q:other="keeps-q">"#));
        assert!(!out.contains("xmlns:p"));

        let mut reused_prefix = ResultWriter::with_settings(OutputSettings {
            omit_xml_declaration: true,
            ..OutputSettings::default()
        });
        reused_prefix.start_element("e");
        reused_prefix.attribute("xmlns:p", "urn:p");
        reused_prefix.attribute_ns("p:a", "old", "{urn:p}a");
        reused_prefix.attribute_ns("p:keep", "still uses p", "{urn:p}keep");
        reused_prefix.attribute_ns("q:a", "new", "{urn:p}a");
        reused_prefix.end_element("e");
        let out = reused_prefix.finish();
        assert!(out.contains(r#"xmlns:p="urn:p""#));
        assert!(out.contains(r#"p:keep="still uses p""#));
        assert!(out.contains(r#"q:a="new""#));

        let mut same_rendered = ResultWriter::with_settings(OutputSettings {
            omit_xml_declaration: true,
            ..OutputSettings::default()
        });
        same_rendered.start_element("e");
        same_rendered.attribute("a", "plain");
        same_rendered.attribute_ns("a", "namespaced", "{urn}a");
        // The replaced attribute now carries the expanded name, so a later prefix renames it.
        same_rendered.attribute_ns("p:a", "renamed", "{urn}a");
        same_rendered.end_element("e");
        assert_eq!(same_rendered.finish(), r#"<e p:a="renamed"></e>"#);
    }

    #[test]
    fn wide_tags_replace_attributes_by_name_after_renames() {
        use core::fmt::Write as _;

        let mut w = ResultWriter::with_settings(OutputSettings {
            omit_xml_declaration: true,
            ..OutputSettings::default()
        });
        w.start_element("e");
        w.attribute("xmlns:p", "urn:p");
        w.attribute_ns("p:x", "first", "{urn:p}x");
        for i in (0..40).rev() {
            w.attribute(&format!("a{i}"), "old");
        }
        assert!(matches!(w.pending, PendingSlot::Wide(_)));
        w.attribute("a7", "new");
        w.attribute("a39", "new");
        // Renaming drops the unused `xmlns:p`, and a later write finds attributes by new names.
        w.attribute_ns("q:x", "second", "{urn:p}x");
        w.attribute("q:x", "third");
        w.attribute("p:x", "fourth");
        // A keyed write to an unkeyed name adopts the key, so a later write with that key renames it.
        w.attribute_ns("p:x", "fifth", "{urn:r}x");
        w.attribute_ns("s:x", "sixth", "{urn:r}x");
        w.attribute("a0", "new");
        w.end_element("e");
        let out = w.finish();
        let mut expected = String::from(r#"<e q:x="third""#);
        for i in (0..40).rev() {
            let value = if matches!(i, 0 | 7 | 39) {
                "new"
            } else {
                "old"
            };
            write!(expected, r#" a{i}="{value}""#).unwrap();
        }
        expected.push_str(r#" s:x="sixth"></e>"#);
        assert_eq!(out, expected);

        // A tag after a wide one starts narrow and becomes wide again.
        let mut next = ResultWriter::with_settings(OutputSettings {
            omit_xml_declaration: true,
            ..OutputSettings::default()
        });
        next.start_element("r");
        for tag in ["e", "f"] {
            next.start_element(tag);
            for i in 0..20 {
                if i == 15 {
                    assert!(matches!(next.pending, PendingSlot::Tag(_)));
                }
                next.attribute(&format!("{tag}{i}"), "v");
            }
            assert!(matches!(next.pending, PendingSlot::Wide(_)));
            next.attribute(&format!("{tag}3"), "w");
            next.end_element(tag);
        }
        next.end_element("r");
        let out = next.finish();
        assert_eq!(out.matches("=\"w\"").count(), 2);
        assert_eq!(out.matches('=').count(), 40);
    }

    #[test]
    fn flush_text_pending_and_pending_html_empty_return_early() {
        use crate::xslt::result::pending::Pending;
        use crate::xslt::result::pending_slot::PendingSlot;

        let settings = OutputSettings {
            method: OutputMethod::Text,
            method_specified: true,
            ..OutputSettings::default()
        };
        let mut text = ResultWriter::with_settings(settings);
        text.pending = PendingSlot::Tag(Pending {
            name: "ignored".into(),
            attrs: Vec::new(),
        });
        text.flush();
        assert_eq!(text.finish(), "");

        let html = OutputSettings {
            method: OutputMethod::Html,
            method_specified: true,
            ..OutputSettings::default()
        };
        let mut h = ResultWriter::with_settings(html);
        h.start_element("br");
        h.end_element("br");
        assert_eq!(h.finish(), "<br>");

        let mut h = ResultWriter::with_settings(OutputSettings {
            method: OutputMethod::Html,
            method_specified: true,
            ..OutputSettings::default()
        });
        h.start_element("br");
        h.text("ignored");
        h.end_element("br");
        assert_eq!(h.finish(), "<br>ignored");
    }

    #[test]
    fn default_method_uses_html_only_for_null_namespace_html() {
        let mut no_namespace = ResultWriter::with_settings(OutputSettings {
            omit_xml_declaration: true,
            ..OutputSettings::default()
        });
        no_namespace.start_element("html");
        no_namespace.attribute("xmlns", "");
        no_namespace.start_element("head");
        no_namespace.end_element("head");
        no_namespace.end_element("html");
        assert_eq!(
            no_namespace.finish(),
            r#"<html xmlns=""><head><META http-equiv="Content-Type" content="text/html; charset=utf-8"></head></html>"#
        );

        let mut namespaced = ResultWriter::with_settings(OutputSettings {
            omit_xml_declaration: true,
            ..OutputSettings::default()
        });
        namespaced.start_element("html");
        namespaced.attribute("xmlns", "urn:example");
        namespaced.start_element("head");
        namespaced.end_element("head");
        namespaced.end_element("html");
        assert_eq!(
            namespaced.finish(),
            r#"<html xmlns="urn:example"><head></head></html>"#
        );
    }

    #[test]
    fn whitespace_before_html_does_not_prevent_default_html_method() {
        let mut w = ResultWriter::with_settings(OutputSettings::default());
        w.text(" ");
        w.start_element("html");
        w.end_element("html");
        assert_eq!(w.finish(), " <html></html>");
    }

    #[test]
    fn indent_distinguishes_child_only_and_mixed_content() {
        let settings = OutputSettings {
            indent: true,
            omit_xml_declaration: true,
            method_specified: true,
            ..OutputSettings::default()
        };

        let mut child_only = ResultWriter::with_settings(settings.clone());
        child_only.start_element("root");
        child_only.start_element("a");
        child_only.end_element("a");
        child_only.start_element("b");
        child_only.end_element("b");
        child_only.end_element("root");
        assert_eq!(child_only.finish(), "<root>\n  <a></a>\n  <b></b>\n</root>");

        let mut mixed = ResultWriter::with_settings(settings);
        mixed.start_element("root");
        mixed.text("before");
        mixed.start_element("a");
        mixed.end_element("a");
        mixed.text("after");
        mixed.end_element("root");
        assert_eq!(mixed.finish(), "<root>before<a></a>after</root>");
    }

    #[test]
    fn html_boolean_attributes_are_minimized_only_when_name_and_value_match() {
        let html = OutputSettings {
            method: OutputMethod::Html,
            method_specified: true,
            ..OutputSettings::default()
        };
        let mut w = ResultWriter::with_settings(html);
        w.start_element("option");
        w.attribute("selected", "selected");
        w.attribute("disabled", "no");
        w.attribute("class", "class");
        w.end_element("option");
        assert_eq!(
            w.finish(),
            r#"<option selected disabled="no" class="class"></option>"#
        );
    }

    #[test]
    fn xml_html_empty_named_elements_are_closed_normally() {
        let xml = OutputSettings {
            method: OutputMethod::Xml,
            method_specified: true,
            omit_xml_declaration: true,
            ..OutputSettings::default()
        };
        let mut w = ResultWriter::with_settings(xml);
        w.start_element("br");
        w.end_element("br");
        assert_eq!(w.finish(), "<br></br>");
    }

    #[test]
    fn html_empty_elements_do_not_become_parents_for_later_siblings() {
        let html = OutputSettings {
            method: OutputMethod::Html,
            method_specified: true,
            indent: true,
            ..OutputSettings::default()
        };
        let mut w = ResultWriter::with_settings(html);
        w.start_element("div");
        w.start_element("br");
        w.end_element("br");
        w.start_element("span");
        w.end_element("span");
        w.end_element("div");
        assert_eq!(w.finish(), "<div><br><span></span></div>");
    }

    #[test]
    fn pending_html_empty_mismatched_end_still_writes_requested_close_tag() {
        let html = OutputSettings {
            method: OutputMethod::Html,
            method_specified: true,
            ..OutputSettings::default()
        };
        let mut w = ResultWriter::with_settings(html);
        w.start_element("br");
        w.end_element("div");
        assert_eq!(w.finish(), "<br></div>");
    }

    #[test]
    fn method_and_parent_state_are_observable_for_text_comments_and_pis() {
        let mut text_first = ResultWriter::with_settings(OutputSettings::default());
        text_first.text("text");
        text_first.start_element("html");
        text_first.end_element("html");
        assert!(
            text_first
                .finish()
                .starts_with("<?xml version=\"1.0\"?>text")
        );

        let write_prefixes: [fn(&mut ResultWriter); 2] = [
            |w: &mut ResultWriter| w.comment("before"),
            |w: &mut ResultWriter| w.pi("before", "data"),
        ];
        for write_prefix in write_prefixes {
            let mut writer = ResultWriter::with_settings(OutputSettings::default());
            write_prefix(&mut writer);
            writer.start_element("html");
            writer.end_element("html");
            let output = writer.finish();
            assert!(!output.starts_with("<?xml"));
            assert!(output.ends_with("<html></html>"));
        }

        let settings = OutputSettings {
            indent: true,
            omit_xml_declaration: true,
            method_specified: true,
            ..OutputSettings::default()
        };
        let mut comment = ResultWriter::with_settings(settings.clone());
        comment.start_element("root");
        comment.comment("child");
        comment.end_element("root");
        assert_eq!(comment.finish(), "<root><!--child-->\n</root>");

        let mut pi = ResultWriter::with_settings(settings);
        pi.start_element("root");
        pi.pi("child", "data");
        pi.end_element("root");
        assert_eq!(pi.finish(), "<root><?child data?>\n</root>");
    }

    #[test]
    fn html_defaults_and_raw_style_content_are_exact() {
        let doctype = ResultWriter::with_settings(OutputSettings {
            method: OutputMethod::Html,
            method_specified: true,
            doctype_system: Some("about:legacy-compat".into()),
            ..OutputSettings::default()
        });
        assert_eq!(
            doctype.finish(),
            r#"<!DOCTYPE html SYSTEM "about:legacy-compat">"#
        );

        let mut style = ResultWriter::with_settings(OutputSettings {
            method: OutputMethod::Html,
            method_specified: true,
            ..OutputSettings::default()
        });
        style.start_element("style");
        style.text("a > b && c < d");
        style.end_element("style");
        assert_eq!(style.finish(), "<style>a > b && c < d</style>");
    }

    #[test]
    fn invalid_header_settings_fail_both_eager_and_streamed_serialization() {
        let cases = [
            (
                OutputSettings {
                    encoding: Some("1bad".into()),
                    method_specified: true,
                    ..OutputSettings::default()
                },
                "xsl:output encoding",
            ),
            (
                OutputSettings {
                    doctype_public: Some("bad\x07pub".into()),
                    method_specified: true,
                    ..OutputSettings::default()
                },
                "xsl:output doctype-public",
            ),
            (
                OutputSettings {
                    doctype_system: Some("bad>sys".into()),
                    method_specified: true,
                    ..OutputSettings::default()
                },
                "xsl:output doctype-system",
            ),
            (
                OutputSettings {
                    media_type: Some("not-a-mime".into()),
                    method_specified: true,
                    ..OutputSettings::default()
                },
                "xsl:output media-type",
            ),
        ];
        for (settings, expected) in cases {
            let mut eager = ResultWriter::with_settings(settings.clone());
            eager.start_element("r");
            eager.end_element("r");
            let err = eager.finish_checked().unwrap_err();
            assert!(err.to_string().contains(expected), "{err}");

            let mut streamed = ResultWriter::with_settings(settings);
            streamed.start_element("r");
            streamed.end_element("r");
            let err = streamed.take_stream_chunk().unwrap_err();
            assert!(err.to_string().contains(expected), "{err}");
            assert!(
                streamed
                    .take_stream_chunk()
                    .unwrap_err()
                    .to_string()
                    .contains("already failed")
            );
        }
    }

    #[test]
    fn cdata_namespace_scoping_doctype_quotes_and_html_meta_are_exact() {
        let mut cdata_set = alloc::collections::BTreeSet::new();
        cdata_set.insert(String::from("{urn:outer}item"));
        cdata_set.insert(String::from("{urn:inner}hit"));
        let mut cdata = ResultWriter::with_settings(OutputSettings {
            omit_xml_declaration: true,
            cdata_section_elements: cdata_set,
            ..OutputSettings::default()
        });
        assert!(!cdata.has_pending_start());
        cdata.start_element("root");
        assert!(cdata.has_pending_start());
        cdata.attribute("xmlns:q", "urn:other");
        cdata.attribute("xmlns:p", "urn:outer");
        cdata.start_element("inner");
        cdata.attribute("xmlns:p", "urn:inner");
        cdata.start_element("p:hit");
        cdata.text("a<b");
        cdata.end_element("p:hit");
        cdata.start_element("child");
        cdata.end_element("child");
        cdata.end_element("inner");
        cdata.start_element("p:item");
        cdata.text("c<d");
        cdata.end_element("p:item");
        cdata.start_element("r:hit");
        cdata.attribute("xmlns:r", "urn:inner");
        cdata.text("e<f");
        cdata.end_element("r:hit");
        cdata.start_element("hit");
        cdata.attribute("xmlns", "urn:inner");
        cdata.text("g<h");
        cdata.end_element("hit");
        cdata.end_element("root");
        assert!(!cdata.has_pending_start());
        let out = cdata.finish();
        assert!(out.contains("<p:hit><![CDATA[a<b]]></p:hit>"), "{out}");
        assert!(out.contains("<p:item><![CDATA[c<d]]></p:item>"), "{out}");
        assert!(
            out.contains(r#"<r:hit xmlns:r="urn:inner"><![CDATA[e<f]]></r:hit>"#),
            "{out}"
        );
        assert!(
            out.contains(r#"<hit xmlns="urn:inner"><![CDATA[g<h]]></hit>"#),
            "{out}"
        );

        let mut pub_sys = ResultWriter::with_settings(OutputSettings {
            omit_xml_declaration: true,
            doctype_public: Some("pub".into()),
            doctype_system: Some(r#"a"b.dtd"#.into()),
            ..OutputSettings::default()
        });
        pub_sys.start_element("r");
        pub_sys.end_element("r");
        assert_eq!(
            pub_sys.finish(),
            "<!DOCTYPE r PUBLIC \"pub\" 'a\"b.dtd'><r></r>"
        );

        let mut sys_only = ResultWriter::with_settings(OutputSettings {
            omit_xml_declaration: true,
            doctype_system: Some(r#"a"b.dtd"#.into()),
            ..OutputSettings::default()
        });
        sys_only.start_element("r");
        sys_only.end_element("r");
        assert_eq!(sys_only.finish(), "<!DOCTYPE r SYSTEM 'a\"b.dtd'><r></r>");

        let mut meta = ResultWriter::with_settings(OutputSettings {
            method: OutputMethod::Html,
            method_specified: true,
            media_type: Some("text/html; x=&{a} é".into()),
            encoding: Some("utf-8 &{b} é".into()),
            ..OutputSettings::default()
        });
        meta.start_element("head");
        meta.end_element("head");
        assert_eq!(
            meta.finish(),
            r#"<head><META http-equiv="Content-Type" content="text/html; x=&{a} é; charset=utf-8 &{b} é"></head>"#
        );
    }

    #[test]
    fn attribute_ns_work_charges_match_narrow_and_wide_probe_counts() {
        let charges = std::sync::Mutex::new(Vec::new());
        let meter = |units: u64| -> crate::Result<()> {
            charges.lock().unwrap().push(units);
            Ok(())
        };
        let mut w = ResultWriter::with_meter(
            OutputSettings {
                omit_xml_declaration: true,
                ..OutputSettings::default()
            },
            Some(&meter),
        );
        w.start_element("e");
        charges.lock().unwrap().clear();
        w.attribute_ns("p0:a", "1", "{urn:k}a");
        assert_eq!(&*charges.lock().unwrap(), &[13]);
        for i in 0..16 {
            w.attribute(&format!("xmlns:p{i}"), &format!("urn:p{i}"));
        }
        assert!(matches!(w.pending, PendingSlot::Wide(_)));
        for i in 0..16 {
            let next = i + 1;
            charges.lock().unwrap().clear();
            let dropped = w.attribute_ns(&format!("p{next}:a"), "1", "{urn:k}a");
            assert_eq!(dropped.as_deref(), Some(format!("p{i}").as_str()));
            let expected_work = u64::try_from(17 - i).unwrap();
            assert_eq!(charges.lock().unwrap().last().copied(), Some(expected_work));
        }
        charges.lock().unwrap().clear();
        assert_eq!(
            w.attribute_ns("p17:a", "1", "{urn:k}a").as_deref(),
            Some("p16")
        );
        {
            let recorded = charges.lock().unwrap();
            assert_eq!(recorded.len(), 2);
            assert_eq!(recorded[1], 1);
        }
    }
}
