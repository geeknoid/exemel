//! Shared serialization machinery for synchronous and asynchronous writers.

use alloc::vec::Vec;
use compact_str::CompactString;

use crate::XML_NS_URI;
use crate::escape::{self, EscapeConfig};
use crate::model::Declaration;
use crate::simd::{find_byte, first_attr_escape, first_text_or_cr_escape};
use crate::sink::{SinkAttr, SinkNs};

use super::binding_stack::BindingStack;
use super::configured_mode::ConfiguredMode;
use super::elem_state::{ElemState, OpenElem};
use super::emission_mode::EmissionMode;
use super::namespace_binding::NamespaceBinding;
use super::output_options::OutputOptions;
use super::staged_escape;
use super::{ChunkBuffer, Output};
use crate::writer::checked_text::{CheckedText, needs_escape_xml11, needs_reference};
use crate::writer::options::{OutputEncoding, WriterOptions};
use bytesbuf::BytesView;
use core::num::NonZeroUsize;

// Prevalidated streams commonly emit many small tags. A moderate first buffer and lower
// amplification keep the zero-capacity path from jumping to a much larger allocation.
#[cfg(any(
    feature = "readwrite-dom",
    feature = "readonly-dom",
    feature = "internal-bench",
    test
))]
const PREVALIDATED_INITIAL_OUTPUT_CAPACITY: usize = 4 * 1024;
/// With the denominator, grows the buffer by 1.6x rather than `Vec`'s 2x, so a buffer that
/// outgrows its first 4 KiB wastes less capacity; a smaller ratio reallocates more often.
const PREVALIDATED_OUTPUT_GROWTH_NUMERATOR: usize = 8;
/// Denominator of the 8/5 growth ratio above.
const PREVALIDATED_OUTPUT_GROWTH_DENOMINATOR: usize = 5;
// Avoid calculating a complete start-tag length until the next ordinary tag can exhaust the buffer.
#[cfg(any(
    feature = "readwrite-dom",
    feature = "readonly-dom",
    feature = "internal-bench",
    test
))]
const PREVALIDATED_START_RESERVATION_SLACK: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PrevalidatedOutputState {
    FreshZero,
    Explicit,
    Prepared,
}

/// Stateful XML event serializer that appends encoded bytes to an internal buffer.
#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent document and output state flags, not a state enum"
)]
pub(crate) struct Emitter<B = Vec<u8>, M: EmissionMode = ConfiguredMode> {
    options: M::Options,
    state: M::State,
    namespace_bindings: BindingStack,
    namespace_marks: Vec<usize>,
    buf: B,
    pending_offset: usize,
    root_closed: bool,
    document_mode: bool,
    xml11_declared: bool,
    indentation_valid: bool,
    prevalidated_output: PrevalidatedOutputState,
    /// A start tag is written without its closing `>`, because the element can still become an
    /// empty-element tag.
    start_tag_open: bool,
}

impl Emitter {
    /// Create an emitter with custom options.
    pub(crate) fn new(options: WriterOptions) -> Self {
        Self::with_capacity(options, 0)
    }

    /// Create an emitter with custom options and output capacity.
    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Only initial/output reservation policy changes. Actual markup, escaping, indentation and state transitions append independently through the growable output buffer. Campaign: 28b25b08f98c.")]
    pub(crate) fn with_capacity(options: WriterOptions, capacity: usize) -> Self {
        let mut emitter = Self::with_output(options, Vec::with_capacity(capacity));
        emitter.prevalidated_output = if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:c5d1dfc02cf7 These guards and depth hints change only eager output reservation. All emission uses growable Output appends independently. Real depth is bounded by the allocated open-name stack, so incrementing that hint cannot overflow usize.")]
        capacity == 0 {
            PrevalidatedOutputState::FreshZero
        } else {
            PrevalidatedOutputState::Explicit
        };
        emitter
    }

    /// Return pending encoded bytes.
    #[cfg(any(feature = "schematron", feature = "xsd", test))]
    pub(crate) fn pending(&self) -> &[u8] {
        &self.buf[self.pending_offset..]
    }

    /// Consume the emitter and return all encoded bytes.
    pub(crate) fn into_pending(mut self) -> Vec<u8> {
        self.buf.drain(..self.pending_offset);
        self.buf
    }

    #[cfg(all(test, feature = "std"))]
    pub(crate) fn consume_pending(
        &mut self,
        bytes: usize,
    ) -> Result<(), crate::sink::PendingBytesError> {
        if bytes > self.pending().len() {
            return Err(crate::sink::PendingBytesError);
        }
        self.pending_offset += bytes;
        if self.pending_offset == self.buf.len() {
            self.clear_pending();
        }
        Ok(())
    }

    /// Clear pending encoded bytes after a successful sink write.
    #[cfg(any(feature = "schematron", feature = "xsd", test))]
    pub(crate) fn clear_pending(&mut self) {
        self.buf.clear();
        self.pending_offset = 0;
    }
}

impl<M: EmissionMode> Emitter<ChunkBuffer<'_>, M> {
    #[expect(
        clippy::inline_always,
        reason = "avoid moving pooled chunk descriptors between wrappers"
    )]
    #[inline(always)]
    pub(crate) fn take_chunk(&mut self) -> Option<BytesView> {
        self.buf.take(self.options.output_chunk_size())
    }

    pub(crate) fn pending_len(&self) -> usize {
        self.buf.len()
    }
}

impl<B: Output, M: EmissionMode> Emitter<B, M> {
    pub(crate) fn with_output(options: M::Options, buf: B) -> Self {
        let indentation_valid = options.indent().is_none_or(|indent| {
            indent
                .bytes()
                .all(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
        });
        Self {
            options,
            state: M::State::default(),
            namespace_bindings: BindingStack::default(),
            namespace_marks: Vec::new(),
            buf,
            pending_offset: 0,
            root_closed: false,
            document_mode: false,
            xml11_declared: false,
            indentation_valid,
            prevalidated_output: PrevalidatedOutputState::Explicit,
            start_tag_open: false,
        }
    }

    pub(crate) fn output_chunk_size(&self) -> NonZeroUsize {
        self.options.output_chunk_size()
    }

    pub(in crate::writer) fn encoding(&self) -> OutputEncoding {
        self.options.encoding()
    }

    pub(in crate::writer) fn xml11_declared(&self) -> bool {
        self.xml11_declared
    }

    pub(in crate::writer) fn omit_duplicate_namespaces(&self) -> bool {
        self.options.omit_duplicate_namespaces()
    }

    pub(in crate::writer) fn validate_configuration(&self) -> crate::Result<()> {
        if !self.indentation_is_valid() {
            return Err(crate::Error::well_formedness(crate::Position::START)
                .with_context("indentation must contain only XML whitespace"));
        }
        Ok(())
    }

    pub(super) fn indentation_is_valid(&self) -> bool {
        // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "When !M::Options::CAN_INDENT, options.indent() is always None so self.indentation_valid is already true.")]
        !M::Options::CAN_INDENT || self.indentation_valid
    }

    /// Emit a document declaration.
    pub(crate) fn start_document(&mut self, declaration: Option<&Declaration>) {
        self.ensure_started();
        self.document_mode = true;
        self.xml11_declared = self.options.write_declaration()
            && declaration.and_then(|d| d.version.as_deref()) == Some("1.1");
        if !self.options.write_declaration() {
            return;
        }
        let version = declaration
            .and_then(|d| d.version.as_deref())
            .unwrap_or("1.0");
        self.raw("<?xml version=\"");
        self.raw(version);
        self.raw("\"");
        if declaration.and_then(|d| d.encoding.as_deref()).is_some() {
            let enc = match self.options.encoding() {
                OutputEncoding::Utf8 => "UTF-8",
                OutputEncoding::Utf16Le => "UTF-16LE",
                OutputEncoding::Utf16Be => "UTF-16BE",
            };
            self.raw(" encoding=\"");
            self.raw(enc);
            self.raw("\"");
        }
        if let Some(sa) = declaration.and_then(|d| d.standalone) {
            self.raw(" standalone=\"");
            self.raw(if sa { "yes" } else { "no" });
            self.raw("\"");
        }
        self.raw("?>");
        self.mark_parent_has(false);
    }

    /// Emit a doctype declaration.
    ///
    /// A `SystemLiteral` may be delimited by `'` or `"`, so the delimiter is chosen to be the one
    /// the identifier itself does not contain — otherwise a system identifier holding a `"` (legal
    /// input, since the reader accepts a single-quoted literal) would close the literal early and
    /// turn the rest of the string into live markup, manufacturing an internal DTD subset. The
    /// caller has already rejected an identifier containing *both* quotes (`validate_doctype`).
    /// A `PubidLiteral` cannot contain `"` at all, so it is always double-quoted.
    pub(crate) fn doctype(&mut self, name: &str, public_id: Option<&str>, system_id: Option<&str>) {
        self.ensure_started();
        self.close_start_tag();
        // Without indentation, a line break always separates the declaration from the doctype.
        if M::begin_markup(&mut self.state) || self.options.indent().is_none() {
            self.raw("\n");
        }
        self.raw("<!DOCTYPE ");
        self.raw(name);
        match (public_id, system_id) {
            (Some(p), Some(s)) => {
                self.raw(" PUBLIC \"");
                self.raw(p);
                self.raw("\" ");
                self.system_literal(s);
            }
            (None, Some(s)) => {
                self.raw(" SYSTEM ");
                self.system_literal(s);
            }
            _ => {}
        }
        self.raw(">");
    }

    fn system_literal(&mut self, system_id: &str) {
        let quote = if system_id.contains('"') { "'" } else { "\"" };
        self.raw(quote);
        self.raw(system_id);
        self.raw(quote);
    }

    #[cfg(feature = "std")]
    pub(in crate::writer) fn start_scoped_checked(
        &mut self,
        prefix: Option<&str>,
        local: &str,
        attributes: &[SinkAttr<'_>],
        namespaces: &[SinkNs<'_>],
        values: &[CheckedText<'_>],
    ) -> usize {
        self.start_element_inner::<true>(prefix, local, attributes, namespaces, values)
    }

    pub(in crate::writer) fn start_element_checked(
        &mut self,
        prefix: Option<&str>,
        local: &str,
        attributes: &[SinkAttr<'_>],
        namespaces: &[SinkNs<'_>],
        values: &[CheckedText<'_>],
    ) {
        self.start_element_inner::<false>(prefix, local, attributes, namespaces, values);
    }

    fn start_element_inner<const SCOPED: bool>(
        &mut self,
        prefix: Option<&str>,
        local: &str,
        attributes: &[SinkAttr<'_>],
        namespaces: &[SinkNs<'_>],
        values: &[CheckedText<'_>],
    ) -> usize {
        self.ensure_started();
        self.begin_markup();
        self.framed_name("<", prefix, local, "");

        // The watermark is recorded before the declarations rather than after, so each binding can
        // go straight onto the stack instead of being staged in a per-start-tag `Vec` and appended.
        // The duplicate test then sees this element's own declarations as well as its ancestors',
        // which is what the staging vector was there to provide.
        let mark = self.namespace_bindings.len();
        if !SCOPED {
            self.namespace_marks.push(mark);
        }
        for ns in namespaces {
            let duplicate = self.options.omit_duplicate_namespaces()
                && self.namespace_in_scope(ns.prefix, ns.uri);
            if !duplicate {
                self.namespace_declaration(*ns);
                self.namespace_bindings.push(NamespaceBinding {
                    prefix: ns.prefix.map(CompactString::from),
                    uri: CompactString::from(ns.uri),
                });
            }
        }

        for (index, a) in attributes.iter().enumerate() {
            self.framed_name(" ", a.prefix, a.local, "=\"");
            self.escaped_checked::<true>(values[index]);
            self.raw("\"");
        }
        self.end_start_tag();
        M::push(&mut self.state, prefix, local, true);
        mark
    }

    #[cfg(feature = "std")]
    pub(crate) fn start_plain_scoped(&mut self, local: &str) -> usize {
        // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Dec10:ae42245d12c7 The flat end ignores its mark parameter. A plain scoped start adds no namespace binding, so truncating to mark or mark+1 leaves the same stack of actual length mark.")]
        self.start_plain_inner::<true>(local)
    }

    pub(in crate::writer) fn start_plain(&mut self, local: &str) {
        self.start_plain_inner::<false>(local);
    }

    fn start_plain_inner<const SCOPED: bool>(&mut self, local: &str) -> usize {
        self.ensure_started();
        self.begin_markup();
        if self.holds_start_tags() {
            self.framed_name("<", None, local, "");
            self.start_tag_open = true;
        } else {
            self.framed_name("<", None, local, ">");
        }
        M::push(&mut self.state, None, local, true);
        let mark = self.namespace_bindings.len();
        if !SCOPED {
            self.namespace_marks.push(mark);
        }
        // #[gamma::skip(expr.increment, tag = "equivalent", reason = "A plain start pushes no namespace binding, so both mark and mark+1 truncate an unchanged stack of length mark without removing any binding; the returned value is unused for flat starts. Campaign: 072fa1a6907d.")]
        mark
    }

    /// Emit a start tag whose names, namespaces, and attribute uniqueness were already validated.
    #[cfg(any(
        feature = "readwrite-dom",
        feature = "readonly-dom",
        feature = "internal-bench",
        test
    ))]
    pub(crate) fn start_element_prevalidated(
        &mut self,
        prefix: Option<&str>,
        local: &str,
        attributes: &[SinkAttr<'_>],
        namespaces: &[SinkNs<'_>],
    ) {
        self.prepare_prevalidated_output();
        self.ensure_started();
        self.close_start_tag();
        let depth = self.depth();
        let newline = M::begin_markup(&mut self.state);
        self.reserve_prevalidated_start_element(
            prefix, local, attributes, namespaces, depth, newline,
        );
        if newline {
            self.newline_indent(depth);
        }
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "With no attributes, namespaces or held start tag the general path writes the same opening name and closing angle bracket.")]
        namespaces.is_empty() && attributes.is_empty() && !self.holds_start_tags() {
            if self.options.omit_duplicate_namespaces() {
                self.namespace_marks.push(self.namespace_bindings.len());
            }
            self.framed_name("<", prefix, local, ">");
        } else {
            self.framed_name("<", prefix, local, "");
            if self.options.omit_duplicate_namespaces() {
                self.namespace_marks.push(self.namespace_bindings.len());
                for ns in namespaces {
                    if !self.namespace_in_scope(ns.prefix, ns.uri) {
                        self.namespace_declaration(*ns);
                        self.namespace_bindings.push(NamespaceBinding {
                            prefix: ns.prefix.map(CompactString::from),
                            uri: CompactString::from(ns.uri),
                        });
                    }
                }
            } else {
                for ns in namespaces {
                    self.namespace_declaration(*ns);
                }
            }
            for a in attributes {
                self.framed_name(" ", a.prefix, a.local, "=\"");
                self.escaped_attr(a.value);
                self.raw("\"");
            }
            self.end_start_tag();
        }
        M::push(&mut self.state, prefix, local, false);
    }

    /// Emit the matching end tag.
    pub(crate) fn end_element(&mut self, prefix: Option<&str>, local: &str) {
        self.end_element_inner::<false>(
            prefix, local,
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:03e6d62ef626 The flat end ignores its mark parameter. A plain scoped start adds no namespace binding, so truncating to mark or mark+1 leaves the same stack of actual length mark.")]
            0,
        );
    }

    #[cfg(feature = "std")]
    pub(crate) fn end_scoped(&mut self, prefix: Option<&str>, local: &str, mark: usize) {
        self.end_element_inner::<true>(prefix, local, mark);
    }

    fn end_element_inner<const SCOPED: bool>(
        &mut self,
        prefix: Option<&str>,
        local: &str,
        mark: usize,
    ) {
        self.ensure_started();
        let state = M::pop(&mut self.state);
        if SCOPED {
            self.namespace_bindings.truncate(mark);
        } else if let Some(mark) = self.namespace_marks.pop() {
            self.namespace_bindings.truncate(mark);
        }
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "CompactOptions cannot hold start tags; other options always permit this self-close guard")]
        if <M::Options as OutputOptions>::CAN_SELF_CLOSE && self.start_tag_open {
            self.start_tag_open = false;
            self.raw("/>");
            self.root_closed |= self.depth() == 0;
            return;
        }
        if state == ElemState::HasChildren {
            let depth = self.depth();
            self.newline_indent(depth);
        }
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "the raw/name fallback encodes the same closing tag and sets the same root state; UTF-8 specialization and append grouping only reduce overhead")]
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:35cf67c86564 Both production Output implementations coalesce markup. Their framed_name path encodes UTF-8 and UTF-16 correctly, as does the raw/name fallback; only branch selection changes.")]
        // #[gamma::skip(cond.negate, tag = "equivalent", reason = "Dec10:60b71bfc36b8 Both production Output implementations coalesce markup. Their framed_name path encodes UTF-8 and UTF-16 correctly, as does the raw/name fallback; only branch selection changes.")]
        // #[gamma::skip(relational.eq_to_ne, tag = "equivalent", reason = "Dec10:10b4f74e29e2 Both production Output implementations coalesce markup. Their framed_name path encodes UTF-8 and UTF-16 correctly, as does the raw/name fallback; only branch selection changes.")]
        self.options.encoding() == OutputEncoding::Utf8 {
            // #[gamma::skip(stmt.delete_call, arith.add_to_mul, tag = "equivalent", reason = "closing-tag reservation only changes private buffer capacity; each append independently grows the output buffer")]
            self.reserve_prevalidated_output(
                prefix.map_or(
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "one extra reserved byte does not alter closing-tag output")]
                    0,
                    |prefix| {
                        // #[gamma::skip(arith.add_to_sub, literal.int_increment, literal.int_decrement, tag = "equivalent", reason = "a valid nonempty prefix keeps this arithmetic defined; only private closing-tag capacity changes")]
                        prefix.len() + 1
                    },
                ) + local.len()
                    +
                    // #[gamma::skip(literal.int_increment, literal.int_decrement, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "framing reservation size is a private allocation hint; output appends grow independently and always write the same delimiters")]
                    3,
            );
            // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, tag = "equivalent", reason = "coalesced and individual appends emit the identical UTF-8 closing-tag fragments")]
            if B::COALESCE_MARKUP {
                self.framed_name("</", prefix, local, ">");
            } else {
                self.buf.extend_from_slice(b"</");
                if let Some(prefix) = prefix {
                    self.buf.extend_from_slice(prefix.as_bytes());
                    self.buf.push(b':');
                }
                self.buf.extend_from_slice(local.as_bytes());
                self.buf.push(b'>');
            }
            self.root_closed |= self.depth() == 0;
            return;
        }
        self.raw("</");
        self.name(prefix, local);
        self.raw(">");
        self.root_closed |= self.depth() == 0;
    }

    /// Emit escaped text.
    #[cfg(any(
        feature = "readwrite-dom",
        feature = "readonly-dom",
        feature = "internal-bench",
        test
    ))]
    pub(crate) fn text(&mut self, text: &str) {
        self.begin_text();
        self.escaped_text(text);
    }

    pub(in crate::writer) fn text_checked(&mut self, text: CheckedText<'_>) {
        self.begin_text();
        self.escaped_checked::<false>(text);
    }

    #[cfg(feature = "std")]
    pub(in crate::writer) fn text_element_plain(&mut self, local: &str, text: CheckedText<'_>) {
        self.ensure_started();
        self.begin_markup();
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The general framed-name and checked-text path writes the same plain element and escaped content as the coalesced shortcut. Campaign: 62ac2f89ea2f.")]
        self.options.encoding() == OutputEncoding::Utf8 && text.first_escape.is_none() {
            self.buf.extend_from_slices(&[
                b"<",
                local.as_bytes(),
                b">",
                text.text.as_bytes(),
                b"</",
                local.as_bytes(),
                b">",
            ]);
        } else {
            self.framed_name("<", None, local, ">");
            self.escaped_checked::<false>(text);
            self.framed_name("</", None, local, ">");
        }
    }

    /// Emit an `i64` as element text.
    #[cfg(test)]
    pub(crate) fn text_i64(&mut self, value: i64) {
        self.begin_text();
        self.i64(value);
    }

    /// Emit a `u64` as element text.
    #[cfg(test)]
    pub(crate) fn text_u64(&mut self, value: u64) {
        self.begin_text();
        self.u64(value);
    }

    /// Emit an `f64` as element text.
    #[cfg(test)]
    pub(crate) fn text_f64(&mut self, value: f64) {
        self.begin_text();
        self.f64(value);
    }

    /// Emit a raw formatted `i64`.
    #[cfg(test)]
    pub(crate) fn i64(&mut self, value: i64) {
        self.ensure_started();
        let mut buf = itoa::Buffer::new();
        self.raw(buf.format(value));
    }

    /// Emit a raw formatted `u64`.
    #[cfg(test)]
    pub(crate) fn u64(&mut self, value: u64) {
        self.ensure_started();
        let mut buf = itoa::Buffer::new();
        self.raw(buf.format(value));
    }

    /// Emit a raw formatted `f64`.
    #[cfg(test)]
    pub(crate) fn f64(&mut self, value: f64) {
        self.ensure_started();
        let mut buf = ryu::Buffer::new();
        self.raw(buf.format(value));
    }

    /// Emit CDATA content, splitting embedded terminators.
    ///
    /// Each character that [`needs_reference`] flags is written as a character reference between
    /// sections, since a section can hold it only literally.
    pub(crate) fn cdata(&mut self, text: &str) {
        self.begin_text();
        let xml11 = self.xml11_declared;
        let first = if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:2ecdb11f15ee The XML 1.1 character search can find an earlier candidate under XML 1.0, but the unchanged cdata_with_references loop rechecks each candidate with the real xml11 flag. Earlier nonreferences merely extend the same following CDATA section.")]
        xml11 {
            text.find(|character| needs_reference(character, true))
        } else {
            find_byte(text.as_bytes(), b'\r')
        };
        match first {
            None => self.cdata_section(text),
            Some(first) => self.cdata_with_references(text, &text[first..], xml11),
        }
    }

    #[cold]
    fn cdata_with_references(&mut self, text: &str, suffix: &str, xml11: bool) {
        let first = text.len() - suffix.len();
        let mut start = 0;
        for (offset, character) in suffix.char_indices() {
            if !needs_reference(character, xml11) {
                continue;
            }
            let index = first + offset;
            if start < index {
                self.cdata_section(&text[start..index]);
            }
            self.char_reference(character);
            start = index + character.len_utf8();
        }
        if start < text.len() {
            self.cdata_section(&text[start..]);
        }
    }

    fn cdata_section(&mut self, text: &str) {
        self.raw("<![CDATA[");
        let mut rest = text;
        while let Some(idx) = rest.find("]]>") {
            self.raw(&rest[..idx + 2]);
            self.raw("]]><![CDATA[");
            // #[gamma::skip(literal.int_to_zero, stmt.delete_assign, tag = "outofmem", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
            rest = &rest[idx + 2..];
        }
        self.raw(rest);
        self.raw("]]>");
    }

    /// Emit a comment.
    pub(crate) fn comment(&mut self, text: &str) {
        self.ensure_started();
        self.begin_markup();
        self.raw("<!--");
        self.raw(text);
        self.raw("-->");
    }

    /// Emit a processing instruction.
    pub(crate) fn processing_instruction(&mut self, target: &str, data: &str) {
        self.ensure_started();
        self.begin_markup();
        self.raw("<?");
        self.raw(target);
        if !data.is_empty() {
            self.raw(" ");
            self.raw(data);
        }
        self.raw("?>");
    }

    /// Finish the document, reporting any elements left open.
    ///
    /// Returns the qualified names of the still-open elements, outermost first; an empty slice
    /// means the document is balanced. Emitting the closing bytes for them is deliberately not
    /// done: guessing at the caller's intent would turn a bug into plausible-looking output.
    pub(crate) fn end_document(&mut self) -> &[OpenElem] {
        self.ensure_started();
        self.close_start_tag();
        M::open_elements(&self.state)
    }

    /// The elements that are currently open, outermost first.
    pub(crate) fn open_elements(&self) -> &[OpenElem] {
        M::open_elements(&self.state)
    }

    pub(crate) fn depth(&self) -> usize {
        M::depth(&self.state)
    }

    #[inline]
    fn ensure_started(&mut self) {
        M::ensure_started(&mut self.state, &self.options, &mut self.buf);
    }

    fn raw(&mut self, text: &str) {
        let encoding = self.options.encoding();
        Self::raw_into(&mut self.buf, encoding, text);
    }

    fn raw_into(buf: &mut B, encoding: OutputEncoding, text: &str) {
        match encoding {
            OutputEncoding::Utf8 => buf.extend_from_slice(text.as_bytes()),
            OutputEncoding::Utf16Le => {
                for unit in text.encode_utf16() {
                    buf.extend_from_slice(&unit.to_le_bytes());
                }
            }
            OutputEncoding::Utf16Be => {
                for unit in text.encode_utf16() {
                    buf.extend_from_slice(&unit.to_be_bytes());
                }
            }
        }
    }

    fn newline_indent(&mut self, depth: usize) {
        let encoding = self.options.encoding();
        if let Some(unit) = self.options.indent() {
            if encoding == OutputEncoding::Utf8
                && let Some(len) = unit
                    .len()
                    .checked_mul(depth)
                    .and_then(|len| len.checked_add(1))
                    .filter(|&len| {
                        // #[gamma::skip(relational.le_to_lt, tag = "equivalent", reason = "Any len rejected by the 64-byte stack-buffer fast path falls through to the identical loop writing '\\n' and depth copies of unit.")]
                        len <=
                        // #[gamma::skip(literal.int_decrement, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "Lowering the 64-byte fast-path threshold only routes longer lines to the identical fallback loop.")]
                        64
                    })
            {
                let mut line = [
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Every byte in line[..len] is overwritten with b'\\n' and unit bytes before being copied to self.buf.")]
                    0; 64
                ];
                line[0] = b'\n';
                if !unit.is_empty() {
                    for part in line[1..len].chunks_exact_mut(unit.len()) {
                        part.copy_from_slice(unit.as_bytes());
                    }
                }
                self.buf.extend_from_slice(&line[..len]);
                return;
            }
            Self::raw_into(&mut self.buf, encoding, "\n");
            for _ in 0..depth {
                Self::raw_into(&mut self.buf, encoding, unit);
            }
        }
    }

    fn mark_parent_has(&mut self, has_text: bool) {
        M::mark_parent(&mut self.state, has_text);
    }

    /// Close a held-back start tag, mark the parent as having children, and start a new line
    /// when indentation asks for one.
    fn begin_markup(&mut self) {
        self.close_start_tag();
        if M::begin_markup(&mut self.state) {
            let depth = self.depth();
            self.newline_indent(depth);
        }
    }

    fn begin_text(&mut self) {
        self.ensure_started();
        self.close_start_tag();
        self.mark_parent_has(true);
    }

    /// Whether start tags wait for the next event before they write their closing `>`.
    #[inline]
    fn holds_start_tags(&self) -> bool {
        self.options.self_closing_empty_elements()
    }

    /// Finish a start tag, or hold back its `>` until the next event shows whether the element
    /// has content.
    #[inline]
    fn end_start_tag(&mut self) {
        if self.holds_start_tags() {
            self.start_tag_open = true;
        } else {
            self.raw(">");
        }
    }

    /// Write the `>` of a held-back start tag.
    #[inline]
    pub(in crate::writer) fn close_start_tag(&mut self) {
        if
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "When CAN_SELF_CLOSE is false the mode never holds an open start tag, so start_tag_open is already false; for modes that can self-close the removed constant is true. Campaign: d85e89d6c47f.")]
        <M::Options as OutputOptions>::CAN_SELF_CLOSE && self.start_tag_open {
            self.start_tag_open = false;
            self.raw(">");
        }
    }

    fn escaped_text(&mut self, text: &str) {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The generic encoding/escaping path emits exactly the same bytes as the coalesced UTF-8 shortcut. An extra raw empty suffix appends zero bytes. Campaign: 6eb285a05dfa.")]
        self.options.encoding() == OutputEncoding::Utf8 {
            self.escaped_utf8::<false>(text);
            return;
        }
        self.escaped(text, EscapeConfig::XML_TEXT, first_text_or_cr_escape);
    }

    fn escaped_checked<const ATTRIBUTE: bool>(&mut self, text: CheckedText<'_>) {
        let Some(first) = text.first_escape else {
            self.raw(text.text);
            return;
        };
        if self.xml11_declared {
            self.escaped_xml11::<ATTRIBUTE>(text.text, &first);
            return;
        }
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The general encoder escapes the same checked suffix as the UTF-8 staging fast path; both preserve the supplied first escape. Campaign: 3ded2d45a73a.")]
        self.options.encoding() == OutputEncoding::Utf8 {
            staged_escape::escape_utf8::<ATTRIBUTE>(&mut self.buf, text.text, first);
            return;
        }
        self.raw(&text.text[..first]);
        let remaining = &text.text[first..];
        if ATTRIBUTE {
            self.escaped_attr(remaining);
        } else {
            self.escaped_text(remaining);
        }
    }

    /// Escape text for an XML 1.1 document, writing each character that
    /// [`needs_escape_xml11`] flags but no entity covers as a hexadecimal character reference.
    #[cold]
    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "Isolate the equivalent zero-offset shadow from genuine text-parameter shadows"
    )]
    fn escaped_xml11<const ATTRIBUTE: bool>(&mut self, text: &str, first: &usize) {
        let first = *first;
        let cfg = if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:4dfc76dbdbb3 The XML 1.1 loop first filters through needs_escape_xml11 for the real ATTRIBUTE constant. For text, quote/tab/LF never reach escape_byte, and the two configurations agree for every character that does reach it, including decimal CR.")]
        ATTRIBUTE {
            EscapeConfig::XML_ATTR
        } else {
            EscapeConfig::XML_TEXT
        };
        self.raw(&text[..first]);
        let mut last = first;
        for (offset, character) in text[first..].char_indices() {
            if !needs_escape_xml11::<ATTRIBUTE>(character) {
                continue;
            }
            let index = first + offset;
            self.raw(&text[last..index]);
            last = index + character.len_utf8();
            if let Some(entity) = u8::try_from(character)
                .ok()
                .and_then(|byte| escape::escape_byte(byte, cfg))
            {
                self.raw(entity);
                continue;
            }
            self.char_reference(character);
        }
        self.raw(&text[last..]);
    }

    /// Write `character` as a hexadecimal character reference.
    fn char_reference(&mut self, character: char) {
        const HEX: &str = "0123456789ABCDEF";
        let code = u32::from(character);
        let digits = (u32::BITS - code.leading_zeros()).div_ceil(4);
        self.raw("&#x");
        for digit in (0..digits).rev() {
            let nibble = (code >> (digit * 4) & 0xF) as usize;
            self.raw(&HEX[nibble..=nibble]);
        }
        self.raw(";");
    }

    fn escaped_attr(&mut self, text: &str) {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The generic encoding/escaping path emits exactly the same bytes as the coalesced UTF-8 shortcut. An extra raw empty suffix appends zero bytes. Campaign: 978800b78cab.")]
        self.options.encoding() == OutputEncoding::Utf8 {
            self.escaped_utf8::<true>(text);
            return;
        }
        self.escaped(text, EscapeConfig::XML_ATTR, first_attr_escape);
    }

    fn escaped_utf8<const ATTRIBUTE: bool>(&mut self, text: &str) {
        match staged_escape::next_escape::<ATTRIBUTE>(text.as_bytes()) {
            Some(first) => staged_escape::escape_utf8::<ATTRIBUTE>(&mut self.buf, text, first),
            None => self.buf.extend_from_slice(text.as_bytes()),
        }
    }

    fn escaped(&mut self, text: &str, cfg: EscapeConfig, first_escape: fn(&[u8]) -> Option<usize>) {
        let bytes = text.as_bytes();
        let mut last = 0;
        while let Some(offset) = first_escape(&bytes[last..]) {
            let i = last + offset;
            self.raw(&text[last..i]);
            let replacement = escape::escape_byte(bytes[i], cfg)
                .expect("XML_TEXT and XML_ATTR replace every byte their scanners find");
            self.raw(replacement);
            // #[gamma::skip(arith.add_to_mul, literal.int_decrement, stmt.delete_assign, tag = "outofmem", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
            last = i + 1;
        }
        self.raw(&text[last..]);
    }

    #[expect(
        clippy::inline_always,
        reason = "combine the short markup fragments at each pooled append site"
    )]
    #[inline(always)]
    fn framed_name(&mut self, before: &str, prefix: Option<&str>, local: &str, after: &str) {
        if
        // #[gamma::skip(cond.always_false, logical.and_remove_left, tag = "equivalent", reason = "The generic encoding/escaping path emits exactly the same bytes as the coalesced UTF-8 shortcut. An extra raw empty suffix appends zero bytes. Campaign: 10fdc6ed33bb 9290e66fec79.")]
        B::COALESCE_MARKUP && self.options.encoding() == OutputEncoding::Utf8 {
            self.buf.extend_from_slices(&[
                before.as_bytes(),
                prefix.map_or(&[][..], str::as_bytes),
                if prefix.is_some() { b":" } else { b"" },
                local.as_bytes(),
                after.as_bytes(),
            ]);
        } else {
            self.raw(before);
            self.name(prefix, local);
            if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "The generic encoding/escaping path emits exactly the same bytes as the coalesced UTF-8 shortcut. An extra raw empty suffix appends zero bytes. Campaign: d8863958a5a6.")]
            !after.is_empty() {
                self.raw(after);
            }
        }
    }

    fn name(&mut self, prefix: Option<&str>, local: &str) {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The generic encoding/escaping path emits exactly the same bytes as the coalesced UTF-8 shortcut. An extra raw empty suffix appends zero bytes. Campaign: 51e89ec44fa2.")]
        self.options.encoding() == OutputEncoding::Utf8 {
            if let Some(prefix) = prefix {
                self.buf.extend_from_slice(prefix.as_bytes());
                self.buf.push(b':');
            }
            self.buf.extend_from_slice(local.as_bytes());
            return;
        }
        if let Some(p) = prefix {
            self.raw(p);
            self.raw(":");
        }
        self.raw(local);
    }

    fn namespace_declaration(&mut self, ns: SinkNs<'_>) {
        match ns.prefix {
            Some(p) => {
                self.framed_name(" xmlns:", None, p, "=\"");
            }
            None => {
                self.raw(" xmlns=\"");
            }
        }
        let first_xml11_escape = if self.xml11_declared {
            ns.uri.find(needs_escape_xml11::<true>)
        } else {
            None
        };
        match first_xml11_escape {
            Some(first) => self.escaped_xml11::<true>(ns.uri, &first),
            None => self.escaped_attr(ns.uri),
        }
        self.raw("\"");
    }

    #[cfg(any(
        feature = "readwrite-dom",
        feature = "readonly-dom",
        feature = "internal-bench",
        test
    ))]
    fn prepare_prevalidated_output(&mut self) {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Only initial/output reservation policy changes. Actual markup, escaping, indentation and state transitions append independently through the growable output buffer. Campaign: 521505bad0c3.")]
        self.prevalidated_output != PrevalidatedOutputState::FreshZero {
            return;
        }
        self.prevalidated_output = PrevalidatedOutputState::Prepared;
        self.reserve_prevalidated_output(
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Only initial/output reservation policy changes. Actual markup, escaping, indentation and state transitions append independently through the growable output buffer. Campaign: 68895183cf67.")]
            PREVALIDATED_INITIAL_OUTPUT_CAPACITY.saturating_sub(self.buf.len()),
        );
    }

    fn reserve_prevalidated_output(&mut self, additional: usize) {
        if self.prevalidated_output != PrevalidatedOutputState::Prepared {
            return;
        }
        let required = self
            .buf
            .len()
            .checked_add(
                // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Only initial/output reservation policy changes. Actual markup, escaping, indentation and state transitions append independently through the growable output buffer. Campaign: 6ef0f0484962.")]
                additional,
            )
            .expect("XML output exceeds addressable memory");
        if
        // #[gamma::skip(relational.le_to_lt, tag = "equivalent", reason = "Only initial/output reservation policy changes. Actual markup, escaping, indentation and state transitions append independently through the growable output buffer. Campaign: 2fb00deb9428.")]
        required <= self.buf.capacity() {
            return;
        }
        let grown = self.buf.capacity().saturating_mul(
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Only initial/output reservation policy changes. Actual markup, escaping, indentation and state transitions append independently through the growable output buffer. Campaign: 12ebc2c85f6d.")]
            PREVALIDATED_OUTPUT_GROWTH_NUMERATOR,
        ) / PREVALIDATED_OUTPUT_GROWTH_DENOMINATOR;
        let target = grown.max(required);
        self.buf.reserve_exact(target - self.buf.len());
    }

    #[cfg(any(
        feature = "readwrite-dom",
        feature = "readonly-dom",
        feature = "internal-bench",
        test
    ))]
    #[expect(
        clippy::inline_always,
        reason = "keep the per-start-tag capacity guard free of call overhead"
    )]
    #[inline(always)]
    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Only initial/output reservation policy changes. Actual markup, escaping, indentation and state transitions append independently through the growable output buffer. Campaign: 28433334859b 231ecebf9d8f 6c65dbf3ce64.")]
    fn reserve_prevalidated_start_element(
        &mut self,
        prefix: Option<&str>,
        local: &str,
        attributes: &[SinkAttr<'_>],
        namespaces: &[SinkNs<'_>],
        depth: usize,
        write_indent: bool,
    ) {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Dec10:d8966706583a These guards and depth hints change only eager output reservation. All emission uses growable Output appends independently. Real depth is bounded by the allocated open-name stack, so incrementing that hint cannot overflow usize.")]
        // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Dec10:2e6db11941fe These guards and depth hints change only eager output reservation. All emission uses growable Output appends independently. Real depth is bounded by the allocated open-name stack, so incrementing that hint cannot overflow usize.")]
        // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "Dec10:97c250159b46 These guards and depth hints change only eager output reservation. All emission uses growable Output appends independently. Real depth is bounded by the allocated open-name stack, so incrementing that hint cannot overflow usize.")]
        // #[gamma::skip(logical.or_to_and, tag = "equivalent", reason = "Dec10:b8fa9abb1995 These guards and depth hints change only eager output reservation. All emission uses growable Output appends independently. Real depth is bounded by the allocated open-name stack, so incrementing that hint cannot overflow usize.")]
        self.prevalidated_output != PrevalidatedOutputState::Prepared
            ||
            // #[gamma::skip(relational.ge_to_gt, tag = "equivalent", reason = "Dec10:b4a54070bfb2 These guards and depth hints change only eager output reservation. All emission uses growable Output appends independently. Real depth is bounded by the allocated open-name stack, so incrementing that hint cannot overflow usize.")]
            self.buf.capacity() - self.buf.len() >= PREVALIDATED_START_RESERVATION_SLACK
        {
            return;
        }
        self.grow_for_prevalidated_start_element(
            prefix,
            local,
            attributes,
            namespaces,
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Dec10:423a52222ff7 These guards and depth hints change only eager output reservation. All emission uses growable Output appends independently. Real depth is bounded by the allocated open-name stack, so incrementing that hint cannot overflow usize.")]
            depth,
            write_indent,
        );
    }

    #[cfg(any(
        feature = "readwrite-dom",
        feature = "readonly-dom",
        feature = "internal-bench",
        test
    ))]
    #[cold]
    #[inline(never)]
    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Only initial/output reservation policy changes. Actual markup, escaping, indentation and state transitions append independently through the growable output buffer. Campaign: d79a27db3bde e6a8630260b8 d4b3d6ffa1bd.")]
    fn grow_for_prevalidated_start_element(
        &mut self,
        prefix: Option<&str>,
        local: &str,
        attributes: &[SinkAttr<'_>],
        namespaces: &[SinkNs<'_>],
        depth: usize,
        write_indent: bool,
    ) {
        self.reserve_prevalidated_output(self.prevalidated_start_element_len(
            prefix,
            local,
            attributes,
            namespaces,
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Dec10:35daa74983af These guards and depth hints change only eager output reservation. All emission uses growable Output appends independently. Real depth is bounded by the allocated open-name stack, so incrementing that hint cannot overflow usize.")]
            depth,
            write_indent,
        ));
    }

    #[cfg(any(
        feature = "readwrite-dom",
        feature = "readonly-dom",
        feature = "internal-bench",
        test
    ))]
    fn prevalidated_start_element_len(
        &self,
        prefix: Option<&str>,
        local: &str,
        attributes: &[SinkAttr<'_>],
        namespaces: &[SinkNs<'_>],
        depth: usize,
        write_indent: bool,
    ) -> usize {
        let utf16 = self.options.encoding() != OutputEncoding::Utf8;
        let ascii_len = |len| {
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "encoded-size estimation is only a private reservation hint; actual emission always uses the selected encoding and appends grow independently")]
            if utf16 { len * 2 } else { len }
        };
        let text_len = |text: &str| {
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "UTF-16 counting only estimates reserved capacity; no output bytes or character validation depend on this count")]
            if utf16 {
                text.encode_utf16().count() * 2
            } else {
                text.len()
            }
        };
        let name_len = |prefix: Option<&str>, local: &str| {
            prefix.map_or(
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "absent-prefix size only affects a private output-capacity estimate")]
                0,
                |prefix| {
                    // #[gamma::skip(arith.add_to_mul, tag = "equivalent", reason = "prefix length contributes only to private reservation; actual qualified-name output is independent")]
                    text_len(prefix) + ascii_len(1)
                },
            ) + text_len(local)
        };
        let mut len = ascii_len(2) + name_len(prefix, local);
        if write_indent && let Some(indent) = self.options.indent() {
            len += ascii_len(1) + depth * text_len(indent);
        }
        for ns in namespaces {
            len += match ns.prefix {
                Some(prefix) => ascii_len(10) + text_len(prefix),
                None => ascii_len(9),
            } + text_len(ns.uri);
        }
        for attribute in attributes {
            len += ascii_len(4)
                + name_len(attribute.prefix, attribute.local)
                + text_len(attribute.value);
        }
        len
    }

    fn namespace_in_scope(&self, prefix: Option<&str>, uri: &str) -> bool {
        self.namespace_bindings
            .nearest(prefix)
            .is_some_and(|binding| binding.uri == uri)
    }

    pub(crate) fn prefix_in_scope_after(&self, prefix: &str, namespaces: &[SinkNs<'_>]) -> bool {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Validated namespace declarations cannot bind xmlns or change the reserved xml binding. The fallback stack lookup therefore agrees with these reserved-prefix shortcuts. Campaign: 36c38d26e224.")]
        prefix == "xml" {
            return true;
        }
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Validated namespace declarations cannot bind xmlns or change the reserved xml binding. The fallback stack lookup therefore agrees with these reserved-prefix shortcuts. Campaign: ce3814e4693f.")]
        prefix ==
        // #[gamma::skip(literal.str_to_empty, tag = "equivalent", reason = "Dec10:5de04f712399 Valid prefixed XML names never have an empty prefix. Disabling the xmlns rejection shortcut still returns false because validated namespace bindings cannot bind xmlns.")]
        "xmlns"
        {
            return false;
        }
        if let Some(ns) =
            // #[gamma::skip(iter.remove_rev, tag = "equivalent", reason = "Dec10:5e6967427526 Namespace declaration validation rejects conflicting duplicate prefixes before this lookup. Allowed duplicate bindings are identical, so forward/reverse search resolves the same URI.")]
            namespaces.iter().rev().find(|ns| ns.prefix == Some(prefix))
        {
            return !ns.uri.is_empty();
        }
        self.prefix_in_scope(prefix)
    }

    pub(crate) fn namespace_uri(&self, prefix: Option<&str>) -> Option<&str> {
        if prefix == Some("xml") {
            Some(XML_NS_URI)
        } else {
            self.namespace_bindings
                .nearest(prefix)
                .map(|binding| binding.uri.as_str())
        }
    }

    /// Whether a document element has been opened and closed and the caller declared a document
    /// rather than a fragment, after which no further top-level content is well-formed.
    pub(crate) fn root_closed(&self) -> bool {
        self.document_mode && self.root_closed
    }

    /// The namespace URI `prefix` resolves to once `namespaces` is applied, or `None` if it is
    /// unbound. Used to compare attributes by expanded name.
    pub(crate) fn uri_for_prefix_after<'a>(
        &'a self,
        prefix: &str,
        namespaces: &'a [SinkNs<'a>],
    ) -> Option<&'a str> {
        if prefix == "xml" {
            return Some(XML_NS_URI);
        }
        for ns in
            // #[gamma::skip(iter.remove_rev, tag = "equivalent", reason = "Namespace uniqueness validation allows repeated prefixes only when their bindings are identical and omission is enabled, so first and last matching declarations give the same URI. Campaign: 31b3b9fb1681.")]
            namespaces.iter().rev()
        {
            if ns.prefix.is_some_and(|candidate| candidate == prefix) {
                return match ns.uri {
                    "" => None,
                    uri => Some(uri),
                };
            }
        }
        self.namespace_bindings
            .nearest(Some(prefix))
            .map(|binding| binding.uri.as_str())
            .filter(|uri| !uri.is_empty())
    }

    pub(crate) fn prefix_in_scope(&self, prefix: &str) -> bool {
        if prefix == "xml" {
            return true;
        }
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Validated namespace declarations cannot bind xmlns or change the reserved xml binding. The fallback stack lookup therefore agrees with these reserved-prefix shortcuts. Campaign: ef46f7a55229.")]
        prefix ==
        // #[gamma::skip(literal.str_to_empty, tag = "equivalent", reason = "Dec10:15b35972eef9 Valid prefixed XML names never have an empty prefix. Disabling the xmlns rejection shortcut still returns false because validated namespace bindings cannot bind xmlns.")]
        "xmlns"
        {
            return false;
        }
        self.namespace_bindings
            .nearest(Some(prefix))
            .is_some_and(|binding| !binding.uri.is_empty())
    }
}

/// Join a prefix and local name into the qualified form, for diagnostics.
pub(super) fn qualified_name(prefix: Option<&str>, local: &str) -> CompactString {
    prefix.map_or_else(
        || CompactString::from(local),
        |p| {
            let mut name = CompactString::from(p);
            name.push(':');
            name.push_str(local);
            name
        },
    )
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::*;
    use alloc::format;
    use core::str;

    #[cfg(feature = "std")]
    #[test]
    fn dec10_plain_scopes_do_not_leak_their_flat_parents_namespace_bindings() {
        use crate::sink::Sink;

        let mut emitter = Emitter::new(WriterOptions::default().with_write_declaration(false));
        Sink::start_element(
            &mut emitter,
            None,
            "root",
            &[],
            &[SinkNs {
                prefix: Some("p"),
                uri: "urn:p",
            }],
        )
        .unwrap();
        let mark = emitter.start_plain_scoped("child");
        emitter.end_scoped(None, "child", mark);
        Sink::end_element(&mut emitter, None, "root").unwrap();
        assert_eq!(
            Sink::start_element(&mut emitter, Some("p"), "unbound", &[], &[])
                .expect_err("the closed parent no longer binds p")
                .context(),
            Some("element prefix is not bound to a namespace")
        );
        assert_eq!(
            emitter.buf,
            b"<root xmlns:p=\"urn:p\"><child></child></root>"
        );
    }

    #[test]
    fn dec10_ordinary_xyzzy_prefixes_can_be_declared_inherited_and_closed() {
        use crate::sink::Sink;

        let mut emitter = Emitter::new(WriterOptions::default().with_write_declaration(false));
        Sink::start_element(
            &mut emitter,
            Some("xyzzy"),
            "root",
            &[],
            &[SinkNs {
                prefix: Some("xyzzy"),
                uri: "urn:ordinary",
            }],
        )
        .unwrap();
        Sink::start_element(&mut emitter, Some("xyzzy"), "child", &[], &[]).unwrap();
        Sink::end_element(&mut emitter, Some("xyzzy"), "child").unwrap();
        Sink::end_element(&mut emitter, Some("xyzzy"), "root").unwrap();
        assert_eq!(
            emitter.buf,
            b"<xyzzy:root xmlns:xyzzy=\"urn:ordinary\"><xyzzy:child></xyzzy:child></xyzzy:root>"
        );
    }

    #[test]
    fn dec10_prevalidated_root_growth_accepts_zero_depth() {
        let mut emitter = Emitter::new(WriterOptions::default().with_write_declaration(false));
        emitter.start_element_prevalidated(None, "first", &[], &[]);
        emitter.end_element(None, "first");
        let remaining = emitter.buf.capacity() - emitter.buf.len();
        let comment = "x".repeat(remaining - 8);
        emitter.comment(&comment);
        emitter.start_element_prevalidated(None, "next", &[], &[]);
        emitter.end_element(None, "next");
        assert_eq!(
            emitter.buf,
            format!("<first></first><!--{comment}--><next></next>").as_bytes()
        );
    }

    #[test]
    fn dec10_failed_document_completion_flushes_a_held_start_before_recovery() {
        use crate::sink::Sink;

        let mut emitter = Emitter::new(
            WriterOptions::default()
                .with_write_declaration(false)
                .with_self_closing_empty_elements(true),
        );
        Sink::start_element(&mut emitter, None, "root", &[], &[]).unwrap();
        assert!(Sink::end_document(&mut emitter).is_err());
        assert_eq!(emitter.buf, b"<root>");
        Sink::end_element(&mut emitter, None, "root").unwrap();
        Sink::end_document(&mut emitter).unwrap();
        assert_eq!(emitter.buf, b"<root></root>");
    }

    #[test]
    fn interrupted_campaign_mixed_whitespace_and_non_whitespace_after_root_is_rejected() {
        use crate::sink::Sink;

        let mut emitter = Emitter::new(WriterOptions::default());
        Sink::start_document(&mut emitter, None).unwrap();
        Sink::start_element(&mut emitter, None, "root", &[], &[]).unwrap();
        Sink::end_element(&mut emitter, None, "root").unwrap();
        let error = Sink::text(&mut emitter, " x").unwrap_err();
        assert_eq!(
            error.context(),
            Some("content after the document element: an XML document has exactly one root")
        );
    }

    #[test]
    fn interrupted_campaign_plain_first_elements_emit_the_bom_and_keep_end_name_validation() {
        let mut emitter = Emitter::new(
            WriterOptions::default()
                .with_write_bom(true)
                .with_write_declaration(false),
        );
        emitter.start_plain("root");
        crate::writer::validate::validate_end_match(&emitter, None, "root").unwrap();
        emitter.end_element(None, "root");
        assert_eq!(emitter.buf, b"\xef\xbb\xbf<root></root>");
    }

    #[cfg(feature = "std")]
    #[test]
    fn interrupted_campaign_plain_text_first_elements_emit_the_bom() {
        let mut emitter = Emitter::new(
            WriterOptions::default()
                .with_write_bom(true)
                .with_write_declaration(false),
        );
        emitter.text_element_plain("root", CheckedText::new::<false>("text").unwrap());
        assert_eq!(emitter.buf, b"\xef\xbb\xbf<root>text</root>");
    }

    #[test]
    fn interrupted_campaign_cdata_references_do_not_add_empty_sections_or_escape_xml10_nel() {
        for (text, expected) in [
            ("\r", "&#xD;"),
            ("\r\r", "&#xD;&#xD;"),
            ("x\ry", "<![CDATA[x]]>&#xD;<![CDATA[y]]>"),
            ("x\r", "<![CDATA[x]]>&#xD;"),
            ("\u{85}\r", "<![CDATA[\u{85}]]>&#xD;"),
        ] {
            let mut emitter = Emitter::new(WriterOptions::default().with_write_declaration(false));
            emitter.cdata(text);
            assert_eq!(emitter.buf, expected.as_bytes());
        }
    }

    #[test]
    fn interrupted_campaign_version_specific_escaping_keeps_text_and_namespace_rules_distinct() {
        let mut emitter = Emitter::new(WriterOptions::default().with_write_declaration(false));
        emitter.escaped_xml11::<false>("\t\n&", &0);
        assert_eq!(emitter.buf, b"\t\n&amp;");
        let mut emitter = Emitter::new(WriterOptions::default().with_write_declaration(false));
        emitter.namespace_declaration(SinkNs {
            prefix: Some("p"),
            uri: "urn:\u{85}",
        });
        assert_eq!(emitter.buf, " xmlns:p=\"urn:\u{85}\"".as_bytes());
        let mut emitter = Emitter::new(WriterOptions::default().with_write_declaration(false));
        emitter.escaped_checked::<false>(CheckedText::new::<false>("&\u{85}").unwrap());
        assert_eq!(emitter.buf, "&amp;\u{85}".as_bytes());
    }

    #[test]
    fn utf16_end_tags_and_xml11_attribute_escapes_keep_their_encoding() {
        for encoding in [OutputEncoding::Utf16Le, OutputEncoding::Utf16Be] {
            let mut emitter = Emitter::new(
                WriterOptions::default()
                    .with_encoding(encoding)
                    .with_self_closing_empty_elements(false),
            );
            emitter.start_element_prevalidated(None, "é", &[], &[]);
            emitter.end_element(None, "é");
            let expected: Vec<u8> = "<é></é>"
                .encode_utf16()
                .flat_map(|unit| {
                    if encoding == OutputEncoding::Utf16Le {
                        unit.to_le_bytes()
                    } else {
                        unit.to_be_bytes()
                    }
                })
                .collect();
            assert!(emitter.buf.ends_with(&expected));
        }
        for text in ["plain\"\t\n\u{85}", "é\"\t\n\u{2028}"] {
            let mut emitter = Emitter::new(WriterOptions::default());
            let first = text.find('"').unwrap();
            emitter.escaped_xml11::<true>(text, &first);
            let expected = text
                .replace('"', "&quot;")
                .replace('\t', "&#9;")
                .replace('\n', "&#10;")
                .replace('\u{85}', "&#x85;")
                .replace('\u{2028}', "&#x2028;");
            assert_eq!(emitter.buf, expected.as_bytes());
        }
    }

    #[cfg(feature = "std")]
    #[test]
    fn scoped_starts_do_not_push_flat_marks_and_prevalidated_names_are_not_retained() {
        let mut emitter = Emitter::new(WriterOptions::default());
        let mark = emitter.start_scoped_checked(None, "v", &[], &[], &[]);
        assert_eq!(emitter.namespace_marks, [] as [usize; 0]);
        emitter.end_scoped(None, "v", mark);
        emitter.start_element_prevalidated(None, "p", &[], &[]);
        assert_eq!(emitter.namespace_marks, [] as [usize; 0]);
        assert_eq!(
            emitter.open_elements().last().expect("open").name.as_str(),
            ""
        );

        let mut no_self_close =
            Emitter::new(WriterOptions::default().with_self_closing_empty_elements(false));
        no_self_close.start_element_prevalidated(None, "p", &[], &[]);
        assert_eq!(no_self_close.namespace_marks, [] as [usize; 0]);
    }

    #[test]
    fn doctype_closes_a_pending_start_tag_before_its_markup() {
        let mut emitter =
            Emitter::new(WriterOptions::default().with_self_closing_empty_elements(true));
        emitter.start_element_prevalidated(None, "v", &[], &[]);
        emitter.doctype("other", None, None);
        assert!(
            emitter
                .buf
                .windows(b"<v>\n<!DOCTYPE other>".len())
                .any(|window| window == b"<v>\n<!DOCTYPE other>")
        );
    }

    #[test]
    fn uncoalesced_output_preserves_namespaces_escaping_and_markup_order() {
        #[derive(Debug, Default)]
        struct PlainOutput(Vec<u8>);

        impl Output for PlainOutput {
            fn len(&self) -> usize {
                self.0.len()
            }

            fn capacity(&self) -> usize {
                self.0.capacity()
            }

            fn reserve_exact(&mut self, additional: usize) {
                self.0.reserve_exact(additional);
            }

            fn extend_from_slice(&mut self, bytes: &[u8]) {
                self.0.extend_from_slice(bytes);
            }
        }

        let mut emitter: Emitter<PlainOutput> =
            Emitter::with_output(WriterOptions::default(), PlainOutput::default());
        emitter.start_document(None);
        emitter.start_element_prevalidated(
            Some("p"),
            "item",
            &[SinkAttr {
                prefix: Some("p"),
                local: "id",
                value: "a&b",
            }],
            &[SinkNs {
                prefix: Some("p"),
                uri: "urn:p",
            }],
        );
        emitter.text("<value>\r");
        emitter.start_element_prevalidated(None, "c", &[], &[]);
        emitter.text("x");
        emitter.end_element(None, "c");
        emitter.end_element(Some("p"), "item");
        assert!(emitter.root_closed());
        emitter.buf.extend_from_slices(&[b"<!--", b"done", b"-->"]);
        emitter.buf.push(b'\n');
        assert_eq!(
            emitter.buf.0,
            b"<?xml version=\"1.0\"?><p:item xmlns:p=\"urn:p\" p:id=\"a&amp;b\">&lt;value&gt;&#13;<c>x</c></p:item><!--done-->\n"
        );
    }

    #[test]
    fn prevalidated_start_tags_grow_output_by_the_growth_factor() {
        let mut emitter = Emitter::new(WriterOptions::default());
        emitter.start_element_prevalidated(None, "root", &[], &[]);
        let capacity = emitter.buf.capacity();
        assert!(capacity >= PREVALIDATED_INITIAL_OUTPUT_CAPACITY);
        emitter.text(&"t".repeat(capacity - emitter.buf.len() - 40));
        assert_eq!(emitter.buf.capacity(), capacity);
        assert!(emitter.buf.capacity() - emitter.buf.len() < PREVALIDATED_START_RESERVATION_SLACK);

        let long = "n".repeat(128);
        emitter.start_element_prevalidated(None, &long, &[], &[]);
        let grown = emitter.buf.capacity();
        assert!(
            grown
                >= capacity * PREVALIDATED_OUTPUT_GROWTH_NUMERATOR
                    / PREVALIDATED_OUTPUT_GROWTH_DENOMINATOR,
            "{grown} after {capacity}"
        );
        assert!(grown < 2 * capacity, "{grown} after {capacity}");
        emitter.end_element(None, &long);
        emitter.end_element(None, "root");
        assert!(
            emitter
                .buf
                .ends_with(format!("<{long}></{long}></root>").as_bytes())
        );
    }

    #[test]
    fn name_encoding_includes_the_prefix_separator() {
        for encoding in [
            OutputEncoding::Utf8,
            OutputEncoding::Utf16Le,
            OutputEncoding::Utf16Be,
        ] {
            let mut emitter = Emitter::new(WriterOptions::default().with_encoding(encoding));
            emitter.name(Some("p"), "item");
            let expected: Vec<u8> = match encoding {
                OutputEncoding::Utf8 => b"p:item".to_vec(),
                OutputEncoding::Utf16Le => {
                    "p:item".encode_utf16().flat_map(u16::to_le_bytes).collect()
                }
                OutputEncoding::Utf16Be => {
                    "p:item".encode_utf16().flat_map(u16::to_be_bytes).collect()
                }
            };
            assert_eq!(emitter.pending(), expected, "{encoding:?}");
        }
    }

    #[test]
    fn pending_namespace_bindings_override_the_stack_only_when_nonempty() {
        let emitter = Emitter::new(WriterOptions::default());
        let bound = [SinkNs {
            prefix: Some("p"),
            uri: "urn:pending",
        }];
        let unbound = [SinkNs {
            prefix: Some("p"),
            uri: "",
        }];

        assert_eq!(
            emitter.uri_for_prefix_after("p", &bound),
            Some("urn:pending")
        );
        assert_eq!(emitter.uri_for_prefix_after("p", &unbound), None);

        let mut stack_bound = Emitter::new(WriterOptions::default());
        stack_bound.namespace_bindings.push(NamespaceBinding {
            prefix: Some(CompactString::from("p")),
            uri: CompactString::from("urn:pending"),
        });
        assert_eq!(
            stack_bound.uri_for_prefix_after("p", &[]),
            Some("urn:pending")
        );
    }

    #[test]
    fn reserved_prefix_scope_rules_are_exact() {
        let emitter = Emitter::new(WriterOptions::default());
        assert_eq!(emitter.namespace_uri(Some("xml")), Some(XML_NS_URI));
        assert!(emitter.prefix_in_scope_after("xml", &[]));
        assert!(!emitter.prefix_in_scope_after("", &[]));
        assert!(!emitter.prefix_in_scope_after("xyzzy", &[]));
        assert!(!emitter.prefix_in_scope_after("xmlns", &[]));

        assert!(emitter.prefix_in_scope("xml"));
        assert!(!emitter.prefix_in_scope(""));
        assert!(!emitter.prefix_in_scope("xyzzy"));
        assert!(!emitter.prefix_in_scope("xmlns"));
    }

    #[test]
    fn typed_text_and_escaping_keep_their_context_specific_rules() {
        let mut numbers = Emitter::new(WriterOptions::default().with_write_bom(true));
        numbers.text_i64(-42);
        numbers.text_u64(42);
        numbers.text_f64(1.5);
        assert!(numbers.pending().starts_with(&[0xEF, 0xBB, 0xBF]));
        assert!(
            str::from_utf8(numbers.pending())
                .unwrap()
                .ends_with("-42421.5")
        );

        let mut escaped = Emitter::new(WriterOptions::default());
        escaped.escaped_text("\"\r");
        assert_eq!(escaped.pending(), b"\"&#13;");
        escaped.clear_pending();
        escaped.escaped_attr("\"\r");
        assert_eq!(escaped.pending(), b"&quot;&#13;");
    }

    #[test]
    fn end_tags_mark_only_the_document_root_closed_in_each_encoding() {
        for encoding in [
            OutputEncoding::Utf8,
            OutputEncoding::Utf16Le,
            OutputEncoding::Utf16Be,
        ] {
            let mut empty = Emitter::new(
                WriterOptions::default()
                    .with_encoding(encoding)
                    .with_write_declaration(false)
                    .with_self_closing_empty_elements(true),
            );
            empty.start_document(None);
            empty.start_element_prevalidated(None, "root", &[], &[]);
            empty.end_element(None, "root");
            assert!(empty.root_closed());
            for has_content in [false, true] {
                let mut emitter = Emitter::new(
                    WriterOptions::default()
                        .with_encoding(encoding)
                        .with_write_declaration(false)
                        .with_self_closing_empty_elements(true),
                );
                emitter.start_document(None);
                emitter.start_element_prevalidated(None, "root", &[], &[]);
                emitter.start_element_prevalidated(None, "child", &[], &[]);
                if has_content {
                    emitter.text("payload");
                }
                emitter.end_element(None, "child");
                assert!(!emitter.root_closed());
                emitter.end_element(None, "root");
                assert!(emitter.root_closed());
                let expected = if has_content {
                    "<root><child>payload</child></root>"
                } else {
                    "<root><child/></root>"
                };
                let bytes = match encoding {
                    OutputEncoding::Utf8 => expected.as_bytes().to_vec(),
                    OutputEncoding::Utf16Le => {
                        expected.encode_utf16().flat_map(u16::to_le_bytes).collect()
                    }
                    OutputEncoding::Utf16Be => {
                        expected.encode_utf16().flat_map(u16::to_be_bytes).collect()
                    }
                };
                assert_eq!(emitter.pending(), bytes);
            }
        }
    }

    #[test]
    fn checked_escaping_preserves_the_selected_encoding_and_attribute_rules() {
        for encoding in [
            OutputEncoding::Utf8,
            OutputEncoding::Utf16Le,
            OutputEncoding::Utf16Be,
        ] {
            for attribute in [false, true] {
                let options = WriterOptions::default()
                    .with_encoding(encoding)
                    .with_write_declaration(false);
                let mut emitter = Emitter::new(options);
                let input = "é&<>\r\"\t\n";
                if attribute {
                    emitter.escaped_checked::<true>(CheckedText::new::<true>(input).unwrap());
                } else {
                    emitter.escaped_checked::<false>(CheckedText::new::<false>(input).unwrap());
                }
                let expected = if attribute {
                    "é&amp;&lt;&gt;&#13;&quot;&#9;&#10;"
                } else {
                    "é&amp;&lt;&gt;&#13;\"\t\n"
                };
                let bytes: Vec<u8> = match encoding {
                    OutputEncoding::Utf8 => expected.as_bytes().to_vec(),
                    OutputEncoding::Utf16Le => {
                        expected.encode_utf16().flat_map(u16::to_le_bytes).collect()
                    }
                    OutputEncoding::Utf16Be => {
                        expected.encode_utf16().flat_map(u16::to_be_bytes).collect()
                    }
                };
                assert_eq!(
                    emitter.pending(),
                    bytes,
                    "{encoding:?}, attribute={attribute}"
                );
            }
        }
    }

    #[test]
    fn prevalidated_utf16_start_tag_reservation_matches_encoded_bytes() {
        let emitter = Emitter::new(
            WriterOptions::default()
                .with_encoding(OutputEncoding::Utf16Le)
                .with_indent(Some("  ".into())),
        );
        let attributes = [SinkAttr {
            prefix: Some("p"),
            local: "én",
            value: "é",
        }];
        let namespaces = [
            SinkNs {
                prefix: Some("p"),
                uri: "urn:é",
            },
            SinkNs {
                prefix: None,
                uri: "urn:d",
            },
        ];
        let expected = "\n    <p:é xmlns:p=\"urn:é\" xmlns=\"urn:d\" p:én=\"é\">";
        assert_eq!(
            emitter.prevalidated_start_element_len(
                Some("p"),
                "é",
                &attributes,
                &namespaces,
                2,
                true
            ),
            expected.encode_utf16().count() * 2
        );
    }
}
