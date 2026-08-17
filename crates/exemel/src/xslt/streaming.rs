//! A checked, bounded-memory record-stream subset of XSLT 1.0.

#[cfg(feature = "std")]
use crate::stream::{DtdPolicy, ReaderOptions};
use core::convert::Infallible;
use core::fmt;

use crate::xslt::helpers::XSL_NS;
use crate::xslt::result::{OutputSettings, ResultWriter, StreamDrain};
use crate::xslt::transform::MAX_INSTANTIATION_DEPTH;
use crate::xslt::{OutputFormat, Stylesheet, TransformationItem};
use crate::{Error, NodeKind, Position, Result};
use alloc::borrow::ToOwned;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use bytesbuf::mem::Memory;

#[cfg(feature = "std")]
mod byte_transformer;
mod event_transformer;
mod name_slots;
mod record;
mod stream_machine;
mod stylesheet_for_streaming;
mod transformation_items;

#[cfg(feature = "std")]
pub use byte_transformer::ByteTransformer;
pub use event_transformer::EventTransformer;
pub use stylesheet_for_streaming::StylesheetForStreaming;
pub use transformation_items::TransformationItems;

use name_slots::NameSlots;
use record::Record;
use stream_machine::StreamMachine;
use transformation_items::OutputExchange;

/// Retained bytes per streaming record (DESIGN.md documents it). It caps the memory one
/// record holds; raising it lets larger records stream but raises the per-session peak.
const MAX_RECORD_BYTES: usize = 64 * 1024;
/// Bytes per serialized streaming event (DESIGN.md documents it). Twice the record limit, so
/// one event can carry a full record plus its markup.
const MAX_EVENT_BYTES: usize = 128 * 1024;
/// Cumulative UTF-8 content of `xsl:message` output per session (SECURITY.md documents it).
/// It stops a stylesheet from growing an unbounded message buffer.
const MAX_MESSAGE_BYTES: usize = 1024 * 1024;
/// Rendering steps for `xsl:message` per session (SECURITY.md documents it). It bounds CPU
/// for messages whose output stays small, which the byte limit cannot catch.
const MAX_MESSAGE_WORK: usize = 1_000_000;

fn unsupported(reason: &str) -> Error {
    Error::unsupported_feature(Position::START)
        .with_context(format!("non-streamable XSLT: {reason}"))
}

/// A parsed template instruction. `A` is what `xsl:apply-templates` parses to: its optional
/// `select` in the root template body, and [`Infallible`] where the subset forbids it.
#[derive(Debug)]
enum Step<A> {
    Element(String, Vec<(String, String)>, Vec<Self>),
    Text(String),
    Field(usize, bool),
    Apply(A),
    Message(Vec<Step<Infallible>>, bool),
}

/// What `xsl:apply-templates` parses to in one template context.
trait ApplyTarget: Sized {
    /// The parsed instruction, or an error where the subset forbids it.
    fn admit(select: Option<&str>) -> Result<Self>;
}

impl ApplyTarget for Infallible {
    fn admit(_: Option<&str>) -> Result<Self> {
        Err(unsupported("unsupported XSLT instruction"))
    }
}

impl ApplyTarget for Option<String> {
    fn admit(select: Option<&str>) -> Result<Self> {
        Ok(select.map(ToOwned::to_owned))
    }
}

/// One operation of a flat rendering program.
#[derive(Debug)]
enum Op {
    Open(String, Vec<(String, String)>),
    Close(String),
    Text(String),
    Field(usize, bool),
    BeginMessage,
    EndMessage(bool),
}

fn append_step(step: Step<Infallible>, program: &mut Vec<Op>) {
    match step {
        Step::Element(name, attributes, children) => {
            program.push(Op::Open(name.clone(), attributes));
            for child in children {
                append_step(child, program);
            }
            program.push(Op::Close(name));
        }
        Step::Text(text) => program.push(Op::Text(text)),
        Step::Field(slot, attribute) => program.push(Op::Field(slot, attribute)),
        Step::Message(children, terminate) => append_message(children, terminate, program),
    }
}

fn append_message(children: Vec<Step<Infallible>>, terminate: bool, program: &mut Vec<Op>) {
    program.push(Op::BeginMessage);
    for child in children {
        append_step(child, program);
    }
    program.push(Op::EndMessage(terminate));
}

/// Flattens steps into a program in which every `EndMessage` closes the latest open `BeginMessage`.
fn compile_program(steps: Vec<Step<Infallible>>) -> Vec<Op> {
    let mut program = Vec::new();
    for step in steps {
        append_step(step, &mut program);
    }
    program
}

#[cfg(feature = "std")]
pub(super) fn reader_options() -> ReaderOptions {
    ReaderOptions::default()
        .with_dtd(DtdPolicy::Prohibit)
        .with_max_depth(3)
        .with_max_text_len(MAX_RECORD_BYTES)
        .with_max_attributes_per_element(64)
}

#[cfg(feature = "std")]
fn check_reader_options(options: &ReaderOptions) -> Result<()> {
    options.check_normalized()?;
    if options.dtd() != DtdPolicy::Prohibit
        || options.max_depth() > 3
        || options.max_text_len() > MAX_RECORD_BYTES
        || options.max_attributes_per_element() > 64
    {
        return Err(unsupported("incompatible streaming XML reader options"));
    }
    Ok(())
}

#[derive(Debug, Default)]
struct StreamState {
    depth: usize,
    record: Option<Record>,
    spare_record: Option<Record>,
    names: NameSlots,
    field: Option<usize>,
}

fn charge(used: &mut usize, count: usize) -> Result<()> {
    *used = used.saturating_add(count);
    if *used > MAX_RECORD_BYTES {
        return Err(Error::capacity_exceeded(Position::START)
            .with_context("streaming XSLT record exceeds 64 KiB"));
    }
    Ok(())
}

fn simple_name(name: &str) -> bool {
    (
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "The removed nonempty condition is still implied by the unchanged is_valid_qname(name), which rejects an empty name. Only empty input runs an additional empty-name validity check; it returns false without allocation/errors, so the result and all nonempty paths are unchanged.")]
        !name.is_empty() && !name.contains(':')
    ) && crate::xslt::helpers::is_valid_qname(name)
}

fn selection_only(node: crate::xslt::stylesheet_document::SheetRef<'_>) -> bool {
    node.as_element()
        .into_iter()
        .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
        .all(|a| a.namespace_uri().is_none() && a.local_name() == Some("select"))
        && node.children().all(|n| {
            matches!(n.kind(), NodeKind::Comment | NodeKind::Text)
                && n.stylesheet_text().is_none_or(
                    // #[gamma::skip(collection.reverse_array, tag="equivalent", reason="trim_matches removes members of this four-character set independently of their order.")]
                    |t| t.trim_matches([' ', '\t', '\r', '\n']).is_empty(),
                )
        })
}

/// The nesting depth of a child of a template node at `depth`.
///
/// A stylesheet DOM built without the reader's depth limit must not exhaust the native stack.
fn nested(depth: u32) -> Result<u32> {
    if depth + 1 >= MAX_INSTANTIATION_DEPTH {
        return Err(Error::depth_limit_exceeded(Position::START)
            .with_context("streaming template nesting exceeds the instantiation depth limit"));
    }
    Ok(depth + 1)
}

/// Parses template content. `A` admits `xsl:apply-templates` only in the root template outside
/// messages, so `root && !message` holds wherever `A` admits it.
#[expect(
    clippy::too_many_lines,
    clippy::too_many_arguments,
    reason = "Scoped mutation annotations keep recursive admission, namespace scope, and instruction dispatch branches together"
)]
fn parse_children<A: ApplyTarget>(
    sheet: Option<&Stylesheet>,
    parent: crate::xslt::stylesheet_document::SheetRef<'_>,
    root: bool,
    message: bool,
    out_ns: &mut crate::xslt::transform::OutputNamespaces,
    fields: &mut Vec<String>,
    attrs: &mut Vec<String>,
    depth: u32,
) -> Result<Vec<Step<A>>> {
    let mut steps = Vec::new();
    for node in parent.children() {
        match node.kind() {
            NodeKind::Text | NodeKind::CData => {
                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "StylesheetDocument retains a leaf string for every Text and CData node; this fallback cannot be selected in these match arms.")]
                let text = node.stylesheet_text().unwrap_or("");
                // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "trim_matches treats this character array as a membership set, so its order is unobservable.")]
                if !text.trim_matches([' ', '\t', '\r', '\n']).is_empty() {
                    if root && !message {
                        return Err(unsupported("root template text"));
                    }
                    steps.push(Step::Text(text.to_owned()));
                }
            }
            NodeKind::Element if node.namespace_uri() == Some(XSL_NS) => match node.local_name() {
                Some("apply-templates") if selection_only(node) => {
                    steps.push(Step::Apply(A::admit(node.stylesheet_attribute("select"))?));
                }
                Some("value-of") if !root && selection_only(node) => {
                    let select = node
                        .stylesheet_attribute("select")
                        .expect("stylesheet compilation requires select on xsl:value-of");
                    let (key, attribute) = if let Some(a) = select.strip_prefix('@') {
                        (a, true)
                    } else {
                        (select, false)
                    };
                    if !simple_name(key) {
                        return Err(unsupported("value-of requires @ATTRIBUTE or FIELD"));
                    }
                    let selected = if attribute { &mut *attrs } else { &mut *fields };
                    let slot = selected
                        .iter()
                        .position(|name| name == key)
                        .unwrap_or_else(|| {
                            selected.push(key.to_owned());
                            selected.len() - 1
                        });
                    steps.push(Step::Field(slot, attribute));
                }
                Some("text")
                    if (!root || message)
                        && node
                            .as_element()
                            .into_iter()
                            .flat_map(|element| {
                                element.attributes().map(crate::dom::AttributeRef::as_node)
                            })
                            .next()
                            .is_none()
                        && node
                            .children()
                            .all(|n| matches!(n.kind(), NodeKind::Text | NodeKind::CData)) =>
                {
                    let text = node
                        .children()
                        .filter_map(crate::dom::NodeRef::stylesheet_text)
                        .collect();
                    steps.push(Step::Text(text));
                }
                Some("message") => {
                    steps.push(parse_message(sheet, node, root, fields, attrs, depth)?);
                }
                _ => return Err(unsupported("unsupported XSLT instruction")),
            },
            NodeKind::Element
                // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "A well-formed qualified element name has a nonempty namespace; namespace_uri == None already implies an unqualified display name.")]
                if node.namespace_uri().is_none()
                    && !node.display_name().unwrap_or_default().contains(
                        // #[gamma::skip(literal.char_to_nul, tag = "equivalent", reason = "The namespace-free arm admits only unqualified XML names, which contain neither colon nor NUL.")]
                        ':'
                    ) =>
            {
                let name = node
                    .local_name()
                    .unwrap_or(
                        // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "This arm contains only element nodes, whose expanded name always contains a local name.")]
                        "",
                    )
                    .to_owned();
                if node
                    .as_element()
                    .into_iter()
                    .flat_map(|element| element.namespaces().map(crate::dom::NamespaceRef::as_node))
                    .next()
                    .is_some()
                {
                    return Err(unsupported("literal result namespace declaration"));
                }
                let mut fixed = Vec::new();
                out_ns.push(Vec::new());
                if let Some(sheet) = sheet {
                    for (prefix, uri) in sheet.inherited_ns_bindings(node) {
                        if let Some(p) = prefix.as_deref()
                            && !out_ns.matches(Some(p), &uri)
                        {
                            fixed.push((format!("xmlns:{p}"), uri.to_string()));
                            out_ns.record(prefix, uri);
                        }
                    }
                }
                for a in node
                    .as_element()
                    .into_iter()
                    .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
                {
                    let key = a.local_name().unwrap_or(
                        // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "The iterator contains attribute nodes, whose expanded name always contains a local name.")]
                        "",
                    );
                    let value = a.stylesheet_text().unwrap_or(
                        // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "StylesheetDocument retains the value of every attribute node, including empty values.")]
                        "",
                    );
                    if (
                        // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "An attribute's expanded local name is a valid NCName, so simple_name is always true; the namespace test still rejects prefixed attributes.")]
                        a.namespace_uri().is_some() || !simple_name(key)
                    ) || value.contains('{')
                        || value.contains('}')
                    {
                        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Every production caller of parse_children propagates this Err immediately via ? and drops out_ns without reading it again.")]
                        out_ns.pop();
                        return Err(unsupported("namespaced or computed literal attribute"));
                    }
                    fixed.push((key.to_owned(), value.to_owned()));
                }
                let children =
                    parse_children(sheet, node, root, message, out_ns, fields, attrs, nested(depth)?);
                out_ns.pop();
                let children = children?;
                steps.push(Step::Element(name, fixed, children));
            }
            NodeKind::Comment | NodeKind::ProcessingInstruction => {}
            _ => return Err(unsupported("unsupported literal result or source node")),
        }
    }
    Ok(steps)
}

fn parse_message<A>(
    sheet: Option<&Stylesheet>,
    node: crate::xslt::stylesheet_document::SheetRef<'_>,
    root: bool,
    fields: &mut Vec<String>,
    attrs: &mut Vec<String>,
    depth: u32,
) -> Result<Step<A>> {
    if node
        .as_element()
        .into_iter()
        .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
        .any(|a| a.namespace_uri().is_some() || a.local_name() != Some("terminate"))
    {
        return Err(unsupported("message accepts only terminate"));
    }
    // Stylesheet compilation admits only `yes` and `no` outside forward-compatible elements, and
    // the subset rejects the `xsl:version` attribute that makes a literal result element one.
    let terminate = node.stylesheet_attribute("terminate") == Some("yes");
    let mut message_ns = crate::xslt::transform::OutputNamespaces::default();
    let body = parse_children(
        sheet,
        node,
        root,
        true,
        &mut message_ns,
        fields,
        attrs,
        nested(depth)?,
    )?;
    Ok(Step::Message(body, terminate))
}

struct StreamRenderer<'a> {
    writer: ResultWriter<'a>,
    message_bytes_remaining: usize,
    message_work_remaining: usize,
}

impl fmt::Debug for StreamRenderer<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamRenderer").finish_non_exhaustive()
    }
}

impl<'a> StreamRenderer<'a> {
    #[cfg(test)]
    fn new(
        settings: OutputSettings,
        output_format: Option<OutputFormat>,
        (name, attributes): (&str, &[(String, String)]),
        memory: Option<&'a (dyn Memory + Sync)>,
    ) -> Result<Self> {
        let mut renderer = Self::configured(settings, output_format, memory)?;
        open(&mut renderer.writer, name, attributes);
        renderer.writer.commit_start_element();
        Ok(renderer)
    }

    fn configured(
        settings: OutputSettings,
        output_format: Option<OutputFormat>,
        memory: Option<&'a (dyn Memory + Sync)>,
    ) -> Result<Self> {
        if output_format.is_none() && !settings.method_specified {
            return Err(unsupported(
                "streaming requires an explicit xsl:output method or output format override",
            ));
        }
        let mut writer = ResultWriter::with_work_limit(settings, None, None);
        if let Some(memory) = memory {
            writer.enable_chunked_output(output_format.map(Into::into), memory);
        } else {
            writer.enable_streaming_with_method(output_format.map(Into::into));
        }
        writer.preserve_literal_attribute_escaping();
        Ok(Self {
            writer,
            message_bytes_remaining: MAX_MESSAGE_BYTES,
            message_work_remaining: MAX_MESSAGE_WORK,
        })
    }

    #[cfg(test)]
    fn take_output(&mut self) -> Result<Vec<u8>> {
        let mut output = Vec::new();
        while let Some(chunk) = self.writer.take_stream_chunk()? {
            output.extend_from_slice(&chunk);
        }
        Ok(output)
    }

    #[cfg(test)]
    fn close(&mut self, name: &str) -> Result<()> {
        self.writer.end_element(name);
        self.writer.close_stream()
    }

    async fn start_stream(
        &mut self,
        name: &str,
        attributes: &[(String, String)],
        output: &OutputExchange,
    ) -> Result<()> {
        open(&mut self.writer, name, attributes);
        self.writer.commit_stream_element(output).await
    }

    /// Renders a program from [`compile_program`], charging message work for every operation
    /// from a `BeginMessage` through its `EndMessage`.
    async fn render_stream(
        &mut self,
        program: &[Op],
        record: &Record,
        output: &OutputExchange,
    ) -> Result<()> {
        let mut message_bodies = Vec::<String>::new();
        for op in program {
            if !message_bodies.is_empty() || matches!(op, Op::BeginMessage) {
                self.message_work_remaining =
                    self.message_work_remaining.checked_sub(1).ok_or_else(|| {
                        Error::depth_limit_exceeded(Position::START)
                            .with_context("streaming XSLT cumulative message work limit exceeded")
                    })?;
            }
            match op {
                Op::BeginMessage => {
                    output.drain(&mut self.writer).await?;
                    message_bodies.push(String::new());
                }
                Op::Open(name, attrs) => {
                    if message_bodies.is_empty() {
                        open(&mut self.writer, name, attrs);
                        self.writer.commit_stream_element(output).await?;
                    }
                }
                Op::Text(text) => {
                    if let Some(message) = message_bodies.last_mut() {
                        self.append_message(message, text)?;
                    } else {
                        self.stream_text(text, output).await?;
                    }
                }
                Op::Field(name, attr) => {
                    let value = record.value(*name, *attr);
                    if let Some(message) = message_bodies.last_mut() {
                        self.append_message(message, value)?;
                    } else {
                        self.stream_text(value, output).await?;
                    }
                }
                Op::Close(name) => {
                    if message_bodies.is_empty() {
                        self.writer.end_stream_element(name, output).await?;
                    }
                }
                Op::EndMessage(terminate) => {
                    let message = message_bodies
                        .pop()
                        .expect("compile_program closes only the messages that it opens");
                    let error = terminate.then(|| {
                        Error::well_formedness(Position::START)
                            .with_context(format!("xsl:message terminated: {message}"))
                    });
                    output.deliver(TransformationItem::Message(message)).await;
                    if let Some(error) = error {
                        return Err(error);
                    }
                }
            }
        }
        Ok(())
    }

    fn append_message(&mut self, message: &mut String, text: &str) -> Result<()> {
        self.message_bytes_remaining = self
            .message_bytes_remaining
            .checked_sub(text.len())
            .ok_or_else(|| {
                Error::capacity_exceeded(Position::START)
                    .with_context("streaming XSLT cumulative message byte limit exceeded")
            })?;
        message.push_str(text);
        Ok(())
    }

    async fn stream_text(&mut self, text: &str, output: &OutputExchange) -> Result<()> {
        let cdata = self.writer.begin_stream_text(text, true)?;
        let mut rest = text;
        while !rest.is_empty() {
            let mut end = rest.len().min(
                (
                    // #[gamma::skip(arith.div_to_mul, arith.div_to_rem, tag = "equivalent", reason = "Only input partitioning changes: the 4..512 clamp preserves UTF-8 progress, escaping is performed unchanged, the full text is charged once before partitioning, and delivery independently caps output chunks.")]
                    self.writer.output_chunk_size().get() /
                    // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, tag = "equivalent", reason = "This divisor only repartitions input within the fixed 4..512 bound; escaping, full-input admission charges and the independent delivered-chunk cap do not change.")]
                    6
                )
                .clamp(
                    // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "Three bytes cannot contain a four-byte scalar and can produce a zero-width output partition.")]
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "A minimum of five remains progress-safe for four-byte UTF-8 scalars. Only partitions within the fixed512-byte envelope change; full-input admission, escaping and delivered chunk limits are unchanged.")]
                    // #[gamma::skip(literal.int_to_zero, literal.int_to_one, tag="timeout", reason="Recorded gamma timeout: a chunk shorter than one UTF-8 scalar can become empty.")]
                    4,
                    // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "The maximum remains positive and above a complete four-byte scalar. This only changes UTF-8-safe internal partitioning; begin_stream_text charges the full input once and output views independently cap delivery.")]
                    512,
                ),
            );
            while !rest.is_char_boundary(end) {
                // #[gamma::skip(stmt.delete_assign, tag="timeout", reason="Recorded gamma timeout: the cursor stays inside the same UTF-8 scalar.")]
                // #[gamma::skip(assign.sub_to_add, tag = "equivalent", reason = "When end is not a UTF-8 boundary it is inside one complete scalar, so advancing reaches that scalar's end within rest.len() in at most three steps. Only the internal partition grows by at most three bytes; escaping, single full-input charge and delivered-view caps are unchanged.")]
                end -=
                    // #[gamma::skip(literal.int_decrement, tag="timeout", reason="Recorded gamma timeout: a zero decrement never reaches a UTF-8 boundary.")]
                    // #[gamma::skip(literal.int_increment, tag="timeout", reason="Recorded Dec10 23:25 timeout: subtracting two can reach the zero boundary from inside a scalar, repeatedly emitting an empty partition without consuming text.")]
                    1;
            }
            if
            // #[gamma::skip(relational.gt_to_ge, cond.always_true, arith.add_to_mul, literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "This bounded estimate controls only earlier/later draining. end is at most 515 bytes and actual escaping/output-view caps are independent. Changing the multiplier, sum, or equality case can retain at most another bounded text partition; no per-part work/materialization charge exists.")]
            self.writer.stream_output_len() + end * 6 > self.writer.output_chunk_size().get() {
                output.drain(&mut self.writer).await?;
            }
            self.writer.stream_text_part(&rest[..end], true, cdata);
            // #[gamma::skip(stmt.delete_assign, tag="timeout", reason="Recorded gamma timeout: emitted text is never removed from the remaining input.")]
            rest = &rest[end..];
        }
        self.writer.end_stream_text(cdata);
        Ok(())
    }

    async fn close_stream(&mut self, name: &str, output: &OutputExchange) -> Result<()> {
        self.writer.end_stream_element(name, output).await?;
        self.writer.close_stream()?;
        output.drain(&mut self.writer).await
    }

    #[cfg(test)]
    fn finish(&mut self, name: &str) -> Result<Vec<u8>> {
        self.close(name)?;
        self.take_output()
    }
}

fn open(out: &mut ResultWriter<'_>, name: &str, attributes: &[(String, String)]) {
    out.start_element(name);
    for (key, value) in attributes {
        out.attribute(key, value);
    }
}

#[cfg(test)]
fn render(out: &mut ResultWriter<'_>, program: &[Op], record: &Record) -> Result<()> {
    for op in program {
        match op {
            Op::Open(name, attrs) => open(out, name, attrs),
            Op::Close(name) => out.end_element(name),
            Op::Text(text) => out.text(text),
            Op::Field(name, attr) => out.text(record.value(*name, *attr)),
            Op::BeginMessage | Op::EndMessage(_) => {
                return Err(unsupported("messages require the resumable renderer"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[expect(clippy::unwrap_used, clippy::panic, reason = "test code")]
mod tests {
    use super::*;
    use crate::SyncCell;
    use crate::dom::NavigatorExt as _;
    use crate::stream::adapters::StringEventReader;
    use alloc::collections::BTreeSet;
    use alloc::sync::Arc;
    use alloc::vec;
    use bytesbuf::BytesBuf;
    use bytesbuf::mem::testing::FixedBlockMemory;
    use core::str;
    use std::num::NonZero;

    #[test]
    fn dec10_cdata_streams_split_four_byte_scalars_and_close_the_recorded_section() {
        let text = format!("a{}]]>🦀", "🦀".repeat(128));
        let settings = OutputSettings {
            method_specified: true,
            omit_xml_declaration: true,
            cdata_section_elements: BTreeSet::from(["out".into()]),
            ..OutputSettings::default()
        };
        let mut eager = StreamRenderer::new(
            settings.clone(),
            Some(OutputFormat::Xml),
            ("out", &[]),
            None,
        )
        .unwrap();
        eager.writer.text(&text);
        let mut expected = eager.take_output().unwrap();
        expected.extend(eager.finish("out").unwrap());
        let mut renderer =
            StreamRenderer::configured(settings, Some(OutputFormat::Xml), None).unwrap();
        renderer
            .writer
            .set_output_chunk_size(NonZero::new(4).unwrap());
        let exchange = OutputExchange::default();
        let output = exchange.clone();
        let mut operation = TransformationItems::new(
            async {
                renderer.start_stream("out", &[], &output).await?;
                renderer.stream_text(&text, &output).await?;
                renderer.close_stream("out", &output).await
            },
            exchange,
        );
        let mut actual = Vec::new();
        for item in &mut operation {
            let TransformationItem::Output(chunk) = item.unwrap() else {
                panic!("unexpected non-output item");
            };
            actual.extend(chunk.to_vec());
        }
        assert_eq!(actual, expected);
    }

    #[test]
    fn stream_closure_propagates_the_deferred_header_drain_error() {
        let meter = |units| {
            if units == 0 {
                Err(Error::cancelled(Position::START).with_context("closing header drain"))
            } else {
                Ok(())
            }
        };
        let settings = OutputSettings {
            method_specified: true,
            omit_xml_declaration: true,
            ..OutputSettings::default()
        };
        let mut renderer =
            StreamRenderer::configured(settings.clone(), Some(OutputFormat::Xml), None).unwrap();
        renderer.writer = ResultWriter::with_meter(settings, Some(&meter));
        renderer
            .writer
            .set_output_chunk_size(NonZero::new(1).unwrap());
        renderer.writer.start_element("out");
        renderer.writer.text("body");
        let exchange = OutputExchange::default();
        let output = exchange.clone();
        let mut items = TransformationItems::new(renderer.close_stream("out", &output), exchange);
        assert_eq!(
            items.next().unwrap().unwrap_err().context(),
            Some("closing header drain")
        );
    }

    #[test]
    fn dec10_stream_closure_returns_the_original_serialization_charge_failure() {
        let deny = SyncCell::new(false);
        let meter = |_units| {
            if deny.get() {
                Err(Error::cancelled(Position::START).with_context("close refused"))
            } else {
                Ok(())
            }
        };
        let mut renderer = StreamRenderer::configured(
            OutputSettings {
                method_specified: true,
                omit_xml_declaration: true,
                ..OutputSettings::default()
            },
            Some(OutputFormat::Xml),
            None,
        )
        .unwrap();
        renderer.writer = ResultWriter::with_meter(
            OutputSettings {
                method_specified: true,
                omit_xml_declaration: true,
                ..OutputSettings::default()
            },
            Some(&meter),
        );
        renderer
            .writer
            .set_output_chunk_size(NonZero::new(1).unwrap());
        let exchange = OutputExchange::default();
        let output = exchange.clone();
        let mut operation = TransformationItems::new(
            async {
                renderer.start_stream("out", &[], &output).await?;
                renderer.writer.text("body");
                deny.set(true);
                renderer.close_stream("out", &output).await
            },
            exchange,
        );
        let mut failure = None;
        for item in &mut operation {
            if let Err(error) = item {
                failure = Some(error);
            }
        }
        assert_eq!(failure.unwrap().context(), Some("close refused"));
    }

    #[test]
    fn dec10_record_bodies_reject_apply_templates_with_the_precise_instruction_diagnostic() {
        let source = crate::xslt::stylesheet_document::StylesheetDocument::parse(
            crate::stream::adapters::StringEventReader::from_str(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template match="/"><out><xsl:apply-templates select="items/item"/></out></xsl:template><xsl:template match="item"><xsl:apply-templates/></xsl:template></xsl:stylesheet>"#
            )
        ).unwrap();
        let template = source
            .root()
            .descendants()
            .find(|node| {
                node.local_name() == Some("template")
                    && node.stylesheet_attribute("match") == Some("item")
            })
            .unwrap();
        let error = parse_children::<Infallible>(
            None,
            template,
            false,
            false,
            &mut crate::xslt::transform::OutputNamespaces::default(),
            &mut Vec::new(),
            &mut Vec::new(),
            0,
        )
        .unwrap_err();
        assert_eq!(
            error.context(),
            Some("non-streamable XSLT: unsupported XSLT instruction")
        );
    }

    fn campaign_sheet() -> StylesheetForStreaming {
        let document = crate::dom::Document::parse(
            crate::stream::adapters::StringEventReader::from_str(
                "<xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'><xsl:output method='xml' omit-xml-declaration='yes'/><xsl:template match='/'><out><xsl:apply-templates select='root/item'/></out></xsl:template><xsl:template match='item'><row/></xsl:template></xsl:stylesheet>",
            ),
        ).unwrap();
        StylesheetForStreaming::compile(document)
            .unwrap()
            .into_result()
            .unwrap()
    }

    fn campaign_output(items: TransformationItems<'_>) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        for item in items {
            if let TransformationItem::Output(mut chunk) = item? {
                chunk.consume_all_slices(|part| bytes.extend_from_slice(part));
            }
        }
        Ok(bytes)
    }

    #[test]
    fn dec10_selection_only_accepts_each_xml_space_but_not_character_data() {
        for (text, expected) in [
            (" ", true),
            ("\t", true),
            ("\n", true),
            ("&#13;", true),
            ("x", false),
            (" \tx\n", false),
        ] {
            let sheet = crate::xslt::stylesheet_document::StylesheetDocument::parse(
                crate::stream::adapters::StringEventReader::from_str(&format!(
                    "<xsl:apply-templates xmlns:xsl='{XSL_NS}' select='item'>{text}\
                     </xsl:apply-templates>"
                )),
            )
            .unwrap();
            assert_eq!(
                selection_only(sheet.document_element().unwrap().as_node()),
                expected,
                "{text:?}"
            );
        }
    }

    #[test]
    fn interrupted_campaign_stream_events_admit_exact_event_limits_but_reject_one_more_byte() {
        use crate::model::{Attribute, EventKind, XmlEvent as Event, XmlName};
        let sheet = campaign_sheet();
        for attribute in [false, true] {
            for extra in [0, 1] {
                let memory = MeteredMemory::new();
                let mut tx = sheet.transform_events(&memory).unwrap();
                let value = "x".repeat(MAX_EVENT_BYTES + extra);
                let attrs = [Attribute {
                    name: XmlName::new("a"),
                    value: value.as_str(),
                }];
                let root = Event::start_element(XmlName::new("root"));
                let events = [
                    Event::new(EventKind::StartDocument { declaration: None }),
                    if attribute {
                        root.with_attributes(&attrs).unwrap()
                    } else {
                        root
                    },
                    Event::new(EventKind::Comment(if attribute { "" } else { &value })),
                    Event::end_element(XmlName::new("root")),
                    Event::new(EventKind::EndDocument),
                ];
                let result = campaign_output(tx.push_many(&events).unwrap());
                if extra == 0 {
                    if attribute {
                        assert_eq!(
                            result.unwrap_err().context(),
                            Some("non-streamable XSLT: unexpected source element or attribute")
                        );
                    } else {
                        assert_eq!(result.unwrap(), b"<out></out>");
                        tx.finish().unwrap();
                    }
                } else {
                    assert_eq!(
                        result.unwrap_err().context(),
                        Some("source event exceeds 128 KiB")
                    );
                }
            }
        }
    }

    #[test]
    fn interrupted_campaign_event_push_opens_immediately_and_keeps_names_across_batches() {
        use crate::model::{EventKind, XmlEvent as Event, XmlName};
        let sheet = campaign_sheet();
        let memory = MeteredMemory::new();
        let mut tx = sheet.transform_events(&memory).unwrap();
        let first = Event::new(EventKind::StartDocument { declaration: None });
        let mut bytes = campaign_output(tx.push(&first).unwrap()).unwrap();
        assert_eq!(bytes, b"<out>");
        let root = [Event::start_element(XmlName::new("root"))];
        bytes.extend(campaign_output(tx.push_many(&root).unwrap()).unwrap());
        let rest = [
            Event::start_element(XmlName::new("item")),
            Event::end_element(XmlName::new("item")),
            Event::end_element(XmlName::new("root")),
            Event::new(EventKind::EndDocument),
        ];
        bytes.extend(campaign_output(tx.push_many(&rest).unwrap()).unwrap());
        assert_eq!(bytes, b"<out><row></row></out>");
        tx.finish().unwrap();

        let mut tx = sheet.transform_events(&memory).unwrap();
        let invalid = [Event::start_element(XmlName::new("bad name"))];
        campaign_output(tx.push_many(&invalid).unwrap()).unwrap_err();
    }

    #[test]
    fn interrupted_campaign_streamed_closing_names_preserve_four_byte_utf8_and_drain_errors() {
        struct Reject;
        impl StreamDrain for Reject {
            #[expect(
                clippy::unused_async_trait_impl,
                reason = "this asynchronous drain fixture returns an immediate error"
            )]
            async fn drain(&self, _: &mut ResultWriter<'_>) -> Result<()> {
                Err(Error::well_formedness(Position::START).with_context("closing drain"))
            }
        }
        let settings = OutputSettings {
            method_specified: true,
            omit_xml_declaration: true,
            ..OutputSettings::default()
        };
        for reject in [false, true] {
            let mut writer = ResultWriter::with_settings(settings.clone());
            writer.enable_streaming_with_method(Some(OutputFormat::Xml.into()));
            writer.set_output_chunk_size(NonZero::new(5).unwrap());
            let name = "😀😀";
            writer.start_element(name);
            writer.text("x");
            let exchange = OutputExchange::default();
            let output = exchange.clone();
            let items = TransformationItems::new(
                async {
                    if reject {
                        writer.end_stream_element(name, &Reject).await
                    } else {
                        writer.end_stream_element(name, &output).await?;
                        output.drain(&mut writer).await
                    }
                },
                exchange,
            );
            let result = campaign_output(items);
            if reject {
                assert_eq!(result.unwrap_err().context(), Some("closing drain"));
            } else {
                assert_eq!(result.unwrap(), format!("<{name}>x</{name}>").as_bytes());
            }
        }
    }

    #[cfg(feature = "std")]
    #[test]
    fn interrupted_campaign_byte_push_preserves_completed_tag_errors_at_raw_event_boundaries() {
        use core::fmt::Write as _;
        let sheet = campaign_sheet();
        for start_len in [131_100, 139_255] {
            let mut xml = String::from("<root");
            let mut payload = 0;
            for index in 0..64 {
                write!(xml, " a{index:02}{}=\"", "n".repeat(125)).unwrap();
                let value_len = if index == 63 {
                    start_len - xml.len() - 2
                } else {
                    1800
                };
                payload += value_len;
                xml.push_str(&"x".repeat(value_len));
                xml.push('"');
            }
            xml.push('>');
            assert_eq!(xml.len(), start_len);
            assert!(payload <= MAX_EVENT_BYTES);
            xml.push_str("</root>");
            let memory = MeteredMemory::new();
            let mut tx = sheet.transform_bytes(&memory).unwrap();
            let error = campaign_output(tx.push(xml.as_bytes()).unwrap()).unwrap_err();
            assert_eq!(
                error.context(),
                Some("non-streamable XSLT: unexpected source element or attribute")
            );
        }
    }

    #[test]
    fn interrupted_campaign_stream_machine_propagates_each_open_epilogue_and_drain_error() {
        for mode in 0..5 {
            let mut sheet = campaign_sheet();
            let text = "failing text!";
            if mode == 0 {
                Arc::get_mut(&mut sheet.wrapper).unwrap().0 = "r".repeat(1024);
            } else if mode == 1 {
                sheet.records_before = vec![Op::Text(text.into())].into();
            } else if mode == 2 {
                sheet.records_after = vec![Op::Text(text.into())].into();
            }
            let deny = SyncCell::new(false);
            let meter = |units| {
                if deny.get()
                    && match mode {
                        0 => units == 0,
                        1 | 2 => units == u64::try_from(text.len() * 6 + 32).unwrap(),
                        _ => true,
                    }
                {
                    Err(Error::resource_limit(Position::START).with_context("machine writer"))
                } else {
                    Ok(())
                }
            };
            let mut writer = ResultWriter::with_meter(
                OutputSettings {
                    method_specified: true,
                    omit_xml_declaration: true,
                    ..OutputSettings::default()
                },
                Some(&meter),
            );
            writer.enable_streaming_with_method(Some(OutputFormat::Xml.into()));
            if mode == 0 {
                writer.set_output_chunk_size(NonZero::new(1).unwrap());
            }
            if mode >= 3 {
                writer.start_element(&sheet.wrapper.0);
                writer.commit_start_element();
            }
            deny.set(true);
            if mode >= 3 {
                writer.text("latch before close or drain");
            }
            let renderer = StreamRenderer {
                writer,
                message_bytes_remaining: MAX_MESSAGE_BYTES,
                message_work_remaining: MAX_MESSAGE_WORK,
            };
            let mut machine = StreamMachine::new(&sheet, renderer);
            machine.ended = matches!(mode, 2 | 3);
            let exchange = OutputExchange::default();
            let output = exchange.clone();
            let items = TransformationItems::new(
                async {
                    if mode <= 1 {
                        machine
                            .process(
                                &crate::XmlEvent::EndDocument,
                                &crate::Interner::new(),
                                &output,
                            )
                            .await
                    } else {
                        machine.render_accepted(None, &output).await
                    }
                },
                exchange,
            );
            assert_eq!(
                campaign_output(items).unwrap_err().context(),
                Some("machine writer"),
                "mode {mode}"
            );
        }
    }

    #[cfg(feature = "std")]
    #[test]
    fn interrupted_campaign_stream_records_reuse_buffers_and_release_them_before_epilogue() {
        use crate::xslt::helpers::campaign_probe::measure;
        let document = crate::dom::Document::parse(
            crate::stream::adapters::StringEventReader::from_str(
                "<xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'><xsl:output method='xml' omit-xml-declaration='yes'/><xsl:template match='/'><out><xsl:apply-templates select='root/item'/></out></xsl:template><xsl:template match='item'><row><xsl:value-of select='name'/></row></xsl:template></xsl:stylesheet>",
            ),
        ).unwrap();
        let sheet = StylesheetForStreaming::compile(document)
            .unwrap()
            .into_result()
            .unwrap();
        let source = b"<root><item><name>one</name></item><item><name>two</name></item></root>";
        for (label, expected) in [
            ("stream-record-allocation", vec![0, 1, 0]),
            ("stream-final-retention", vec![0]),
        ] {
            let memory = MeteredMemory::new();
            let (bytes, observations) = measure(label, || {
                let mut transformer = sheet.transform_bytes(&memory).unwrap();
                let mut bytes = Vec::new();
                for item in transformer.push(source).unwrap() {
                    if let TransformationItem::Output(mut chunk) = item.unwrap() {
                        chunk.consume_all_slices(|part| bytes.extend_from_slice(part));
                    }
                }
                for item in transformer.finish().unwrap() {
                    if let TransformationItem::Output(mut chunk) = item.unwrap() {
                        chunk.consume_all_slices(|part| bytes.extend_from_slice(part));
                    }
                }
                bytes
            });
            assert_eq!(bytes, b"<out><row>one</row><row>two</row></out>");
            assert_eq!(observations, expected);
        }
    }

    #[test]
    fn interrupted_campaign_streaming_selection_rejects_qualified_names_and_extra_attributes() {
        assert!(simple_name("item"));
        for invalid in ["", "p:item", ":item", "a::b", "two names"] {
            assert!(!simple_name(invalid), "{invalid}");
        }
        for (attributes, accepted) in [
            ("select='item'", true),
            ("select='item' disable-output-escaping='yes'", false),
            ("select='item' p:select='other'", false),
            ("select='item' unknown='other'", false),
        ] {
            let xml = format!(
                "<xsl:stylesheet xmlns:xsl='{XSL_NS}' xmlns:p='urn:p' version='2.0'><xsl:template match='/'><xsl:value-of {attributes}/></xsl:template></xsl:stylesheet>"
            );
            let doc = crate::xslt::stylesheet_document::StylesheetDocument::parse(
                crate::stream::adapters::StringEventReader::from_str(&xml),
            )
            .unwrap();
            let instruction = doc
                .root()
                .descendants()
                .find(|node| node.local_name() == Some("value-of"))
                .unwrap();
            assert_eq!(selection_only(instruction), accepted, "{attributes}");
        }
    }

    #[test]
    fn interrupted_campaign_streaming_messages_validate_attributes_and_preserve_parent_depth() {
        for (attributes, accepted) in [
            ("terminate='yes'", true),
            ("p:terminate='yes'", false),
            ("terminate='no' unknown='x'", false),
        ] {
            let xml = format!(
                "<xsl:stylesheet xmlns:xsl='{XSL_NS}' xmlns:p='urn:p' version='2.0'><xsl:template match='/'><xsl:message {attributes}>hello</xsl:message></xsl:template></xsl:stylesheet>"
            );
            let doc = crate::xslt::stylesheet_document::StylesheetDocument::parse(
                crate::stream::adapters::StringEventReader::from_str(&xml),
            )
            .unwrap();
            let instruction = doc
                .root()
                .descendants()
                .find(|node| node.local_name() == Some("message"))
                .unwrap();
            let result = parse_message::<Infallible>(
                None,
                instruction,
                false,
                &mut Vec::new(),
                &mut Vec::new(),
                0,
            );
            assert_eq!(result.is_ok(), accepted, "{attributes}");
            if accepted {
                assert!(matches!(result.unwrap(), Step::Message(_, true)));
                assert_eq!(
                    parse_message::<Infallible>(
                        None,
                        instruction,
                        false,
                        &mut Vec::new(),
                        &mut Vec::new(),
                        MAX_INSTANTIATION_DEPTH - 1,
                    )
                    .unwrap_err()
                    .context(),
                    Some("streaming template nesting exceeds the instantiation depth limit"),
                );
            }
        }
    }

    #[cfg(feature = "std")]
    #[test]
    fn interrupted_campaign_default_stream_reader_accepts_full_text_and_attribute_limits() {
        use crate::reader::{PushReader, PushReaderStep};
        use core::fmt::Write as _;
        let mut attributes = String::new();
        for i in 0..64 {
            write!(attributes, " a{i}=''").unwrap();
        }
        let xml = format!("<r{attributes}>{}</r>", "x".repeat(MAX_RECORD_BYTES));
        let mut reader = PushReader::with_options(&reader_options());
        let mut text_bytes = 0;
        let mut attribute_count = 0;
        loop {
            match reader.next_event(&xml, true) {
                PushReaderStep::Event(crate::XmlEvent::StartElement { attributes, .. }) => {
                    attribute_count += attributes.len();
                }
                PushReaderStep::Event(crate::XmlEvent::Text(text)) => {
                    text_bytes += text.as_str().len();
                }
                PushReaderStep::Event(_) => {}
                PushReaderStep::Eof => break,
                step => panic!("a supported boundary-size document must parse: {step:?}"),
            }
        }
        assert_eq!(text_bytes, MAX_RECORD_BYTES);
        assert_eq!(attribute_count, 64);
        assert_eq!(
            check_reader_options(&reader_options().with_max_depth(4))
                .unwrap_err()
                .context(),
            Some("non-streamable XSLT: incompatible streaming XML reader options"),
        );
    }

    #[test]
    fn interrupted_campaign_stream_text_charges_the_full_escape_expansion() {
        let used = SyncCell::new(0);
        let meter = |count| {
            used.set(used.get() + count);
            Ok(())
        };
        let settings = OutputSettings {
            method_specified: true,
            omit_xml_declaration: true,
            ..OutputSettings::default()
        };
        let mut writer = ResultWriter::with_meter(settings, Some(&meter));
        writer.enable_streaming_with_method(Some(OutputFormat::Xml.into()));
        let mut renderer = StreamRenderer {
            writer,
            message_bytes_remaining: MAX_MESSAGE_BYTES,
            message_work_remaining: MAX_MESSAGE_WORK,
        };
        let exchange = OutputExchange::default();
        let output = exchange.clone();
        let text = "&é";
        let mut operation = TransformationItems::new(
            async { renderer.stream_text(text, &output).await },
            exchange,
        );
        assert!(operation.next().is_none());
        assert_eq!(used.get(), u64::try_from(text.len() * 6 + 32).unwrap());
    }

    #[test]
    fn interrupted_campaign_stream_message_work_counts_begin_but_not_ordinary_output() {
        let settings = OutputSettings {
            method_specified: true,
            omit_xml_declaration: true,
            ..OutputSettings::default()
        };
        let mut renderer =
            StreamRenderer::configured(settings.clone(), Some(OutputFormat::Xml), None).unwrap();
        renderer.message_work_remaining = 3;
        let program = [
            Op::Text("outside".into()),
            Op::BeginMessage,
            Op::Text("inside".into()),
            Op::EndMessage(false),
        ];
        let exchange = OutputExchange::default();
        let output = exchange.clone();
        let record = Record::new(0, 0);
        let mut messages = Vec::new();
        {
            let operation = TransformationItems::new(
                async { renderer.render_stream(&program, &record, &output).await },
                exchange,
            );
            for item in operation {
                if let TransformationItem::Message(message) = item.unwrap() {
                    messages.push(message);
                }
            }
        }
        assert_eq!(messages, ["inside"]);
        assert_eq!(renderer.message_work_remaining, 0);
        for bytes_exhausted in [false, true] {
            let mut renderer =
                StreamRenderer::configured(settings.clone(), Some(OutputFormat::Xml), None)
                    .unwrap();
            if bytes_exhausted {
                renderer.message_bytes_remaining = 0;
            } else {
                renderer.message_work_remaining = 0;
            }
            let program = [
                Op::BeginMessage,
                Op::Text("x".into()),
                Op::EndMessage(false),
            ];
            let exchange = OutputExchange::default();
            let output = exchange.clone();
            let mut operation = TransformationItems::new(
                async { renderer.render_stream(&program, &record, &output).await },
                exchange,
            );
            assert_eq!(
                operation.next().unwrap().unwrap_err().context(),
                Some(if bytes_exhausted {
                    "streaming XSLT cumulative message byte limit exceeded"
                } else {
                    "streaming XSLT cumulative message work limit exceeded"
                }),
            );
        }
    }

    #[test]
    fn interrupted_campaign_stream_render_operations_propagate_writer_errors_without_panicking() {
        for mode in 0..6 {
            let deny = SyncCell::new(false);
            let meter = |units| {
                if deny.get() && (mode == 0 || units == 0) {
                    Err(Error::resource_limit(Position::START).with_context("writer denied"))
                } else {
                    Ok(())
                }
            };
            let settings = OutputSettings {
                method_specified: true,
                omit_xml_declaration: true,
                ..OutputSettings::default()
            };
            let mut writer = ResultWriter::with_meter(settings, Some(&meter));
            writer.enable_streaming_with_method(Some(OutputFormat::Xml.into()));
            writer.set_output_chunk_size(NonZero::new(1).unwrap());
            let name = "r".repeat(1024);
            if mode == 4 {
                open(&mut writer, &name, &[]);
                writer.commit_start_element();
            }
            deny.set(true);
            if mode == 0 {
                writer.text("latch an error before draining");
            }
            let mut renderer = StreamRenderer {
                writer,
                message_bytes_remaining: MAX_MESSAGE_BYTES,
                message_work_remaining: MAX_MESSAGE_WORK,
            };
            let program = match mode {
                0 => vec![Op::BeginMessage, Op::EndMessage(false)],
                1 => vec![Op::Open(name.clone(), Vec::new())],
                2 => vec![Op::Text("long enough text".into())],
                3 => vec![Op::Field(0, false)],
                4 => vec![Op::Close(name.clone())],
                _ => Vec::new(),
            };
            let mut record = Record::new(1, 0);
            record.start_field(0, 0).unwrap();
            record.append_field(0, "selected text").unwrap();
            let exchange = OutputExchange::default();
            let output = exchange.clone();
            let mut operation = TransformationItems::new(
                async {
                    if mode == 5 {
                        renderer.start_stream(&name, &[], &output).await
                    } else {
                        renderer.render_stream(&program, &record, &output).await
                    }
                },
                exchange,
            );
            assert_eq!(
                operation
                    .next()
                    .unwrap_or_else(|| panic!("no error for mode {mode}"))
                    .unwrap_err()
                    .context(),
                Some("writer denied"),
                "mode {mode}",
            );
        }
    }

    #[test]
    fn stopped_campaign_stream_messages_keep_depth_and_literals_keep_spelling() {
        let doc = crate::xslt::stylesheet_document::StylesheetDocument::parse(
            crate::stream::adapters::StringEventReader::from_str(
                "<xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'><xsl:template match='/'><xsl:message>text</xsl:message><box/></xsl:template></xsl:stylesheet>"
            )
        ).unwrap();
        let template = doc
            .root()
            .descendants()
            .find(|n| n.local_name() == Some("template"))
            .unwrap();
        let mut fields = Vec::new();
        let mut attrs = Vec::new();
        let mut out_ns = crate::xslt::transform::OutputNamespaces::default();
        parse_children::<Infallible>(
            None,
            template,
            false,
            false,
            &mut out_ns,
            &mut fields,
            &mut attrs,
            MAX_INSTANTIATION_DEPTH - 2,
        )
        .unwrap();
        parse_children::<Infallible>(
            None,
            template,
            false,
            false,
            &mut out_ns,
            &mut fields,
            &mut attrs,
            MAX_INSTANTIATION_DEPTH - 1,
        )
        .unwrap_err();
    }

    #[test]
    fn stopped_campaign_stream_text_escapes_and_returns_writer_admission_errors() {
        let settings = OutputSettings {
            method_specified: true,
            omit_xml_declaration: true,
            ..OutputSettings::default()
        };
        let mut renderer =
            StreamRenderer::configured(settings.clone(), Some(OutputFormat::Xml), None).unwrap();
        let exchange = OutputExchange::default();
        let output = exchange.clone();
        let mut operation = TransformationItems::new(
            async {
                renderer.stream_text("<&\r", &output).await?;
                renderer.writer.close_stream()?;
                output.drain(&mut renderer.writer).await
            },
            exchange,
        );
        let mut bytes = Vec::new();
        for item in &mut operation {
            let TransformationItem::Output(mut chunk) = item.unwrap() else {
                panic!("unexpected item")
            };
            chunk.consume_all_slices(|part| bytes.extend_from_slice(part));
        }
        assert_eq!(bytes, b"&lt;&amp;&#13;");
        let deny =
            |_| Err(Error::resource_limit(Position::START).with_context("stream admission denied"));
        let mut writer = ResultWriter::with_meter(settings, Some(&deny));
        writer.enable_streaming_with_method(Some(OutputFormat::Xml.into()));
        let mut renderer = StreamRenderer {
            writer,
            message_bytes_remaining: MAX_MESSAGE_BYTES,
            message_work_remaining: MAX_MESSAGE_WORK,
        };
        let exchange = OutputExchange::default();
        let output = exchange.clone();
        let mut operation = TransformationItems::new(
            async { renderer.stream_text("abc", &output).await },
            exchange,
        );
        assert_eq!(
            operation.next().unwrap().unwrap_err().context(),
            Some("stream admission denied")
        );
    }

    #[derive(Debug)]
    struct MeteredMemory {
        inner: FixedBlockMemory,
        reserved: SyncCell<usize>,
    }

    impl MeteredMemory {
        fn new() -> Self {
            Self {
                inner: FixedBlockMemory::new(NonZero::new(4096).unwrap()),
                reserved: SyncCell::new(0),
            }
        }
    }

    impl Memory for MeteredMemory {
        fn reserve(&self, min_bytes: usize) -> BytesBuf {
            assert!(min_bytes <= 4096, "serialized more than one chunk ahead");
            let mut buffer = self.inner.reserve(min_bytes);
            let capacity: usize = buffer
                .begin_vectored_write(None)
                .slices_mut()
                .map(|(slice, _)| slice.len())
                .sum();
            self.reserved.set(self.reserved.get() + capacity);
            buffer
        }
    }

    fn record() -> Record {
        Record::new(1, 0)
    }

    fn row_program(row: Step<Infallible>) -> Vec<Op> {
        compile_program(vec![row])
    }

    #[test]
    fn audit_message_byte_limit_is_checked_before_growth() {
        let mut renderer =
            StreamRenderer::configured(OutputSettings::default(), Some(OutputFormat::Xml), None)
                .unwrap();
        renderer.message_bytes_remaining = 8;
        let mut message = String::new();
        renderer.append_message(&mut message, "éé").unwrap();
        renderer.append_message(&mut message, "éé").unwrap();
        let capacity = message.capacity();
        let error = renderer.append_message(&mut message, "x").unwrap_err();
        assert!(error.is_capacity_exceeded());
        assert_eq!(message, "éééé");
        assert_eq!(message.capacity(), capacity);
    }

    #[test]
    fn audit_repeated_field_message_stops_before_delivery() {
        let mut renderer =
            StreamRenderer::configured(OutputSettings::default(), Some(OutputFormat::Xml), None)
                .unwrap();
        renderer.message_bytes_remaining = 8;
        let mut input = record();
        input.start_field(0, 0).unwrap();
        input.append_field(0, "abcd").unwrap();
        let program = compile_program(vec![Step::Message(
            (0..3).map(|_| Step::Field(0, false)).collect(),
            true,
        )]);
        let exchange = OutputExchange::default();
        let future = renderer.render_stream(&program, &input, &exchange);
        let mut items = TransformationItems::new(future, exchange.clone());
        let error = items.next().unwrap().unwrap_err();
        assert!(error.is_capacity_exceeded());
        assert!(items.next().is_none());
        assert!(items.next().is_none());
    }

    #[test]
    fn audit_checked_message_limits_are_ordered_sticky_and_fused() {
        let sheet = StylesheetForStreaming::compile(crate::dom::Document::parse(StringEventReader::from_str(r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="xml"/><xsl:template match="/"><xsl:message>first</xsl:message><xsl:message>second</xsl:message><out><xsl:apply-templates select="root/item"/></out></xsl:template><xsl:template match="item"><row/></xsl:template></xsl:stylesheet>"#)).unwrap()).unwrap().into_result().unwrap();
        let memory = bytesbuf::mem::GlobalPool::new();
        for bytes in [true, false] {
            let mut session = sheet.transform_events(&memory).unwrap();
            let renderer = &mut session.machine.as_mut().unwrap().renderer;
            if bytes {
                renderer.message_bytes_remaining = 5;
            } else {
                renderer.message_work_remaining = 3;
            }
            let event = crate::model::XmlEvent::new(crate::model::EventKind::StartDocument {
                declaration: None,
            });
            let mut items = session.push(&event).unwrap();
            assert!(
                matches!(items.next().unwrap().unwrap(), TransformationItem::Message(text) if text == "first")
            );
            let error = items.next().unwrap().unwrap_err();
            assert!(if bytes {
                error.is_capacity_exceeded()
            } else {
                error.is_depth_limit_exceeded()
            });
            assert!(items.next().is_none());
            assert!(items.next().is_none());
            drop(items);
            assert_eq!(session.push(&event).unwrap_err(), error);
            assert_eq!(session.finish().unwrap_err(), error);
        }
    }

    #[test]
    fn renderer_preserves_xml_literal_spelling() {
        let attributes: [(String, String); 1] = [("fixed".into(), "\"&<>\n\r\t".into())];
        let mut renderer = StreamRenderer::new(
            OutputSettings::default(),
            Some(OutputFormat::Xml),
            ("out", &attributes),
            None,
        )
        .unwrap();
        assert_eq!(
            renderer.take_output().unwrap(),
            b"<?xml version=\"1.0\"?><out fixed=\"&quot;&amp;&lt;&gt;&#10;&#13;&#9;\">"
        );
        render(
            &mut renderer.writer,
            &row_program(Step::Element("empty".into(), Vec::new(), Vec::new())),
            &record(),
        )
        .unwrap();
        assert_eq!(renderer.take_output().unwrap(), b"<empty></empty>");
        assert_eq!(renderer.finish("out").unwrap(), b"</out>");
    }

    #[test]
    fn renderer_keeps_html_wrapper_context_across_records() {
        let mut renderer = StreamRenderer::new(
            OutputSettings::default(),
            Some(OutputFormat::Html),
            ("script", &[]),
            None,
        )
        .unwrap();
        assert_eq!(renderer.take_output().unwrap(), b"<script>");
        for _ in 0..2 {
            let row = row_program(Step::Element(
                "span".into(),
                Vec::new(),
                Vec::from([Step::Text("<&>".into())]),
            ));
            render(&mut renderer.writer, &row, &record()).unwrap();
            assert_eq!(
                renderer.take_output().unwrap(),
                b"<span>&lt;&amp;&gt;</span>"
            );
            renderer.writer.text("<&>");
            assert_eq!(renderer.take_output().unwrap(), b"<&>");
        }
        assert_eq!(renderer.finish("script").unwrap(), b"</script>");
    }

    #[test]
    fn renderer_void_records_do_not_pop_html_wrapper_context() {
        let mut renderer = StreamRenderer::new(
            OutputSettings::default(),
            Some(OutputFormat::Html),
            ("style", &[]),
            None,
        )
        .unwrap();
        assert_eq!(renderer.take_output().unwrap(), b"<style>");
        for _ in 0..2 {
            let row = row_program(Step::Element(
                "br".into(),
                Vec::new(),
                Vec::from([Step::Text("<&>".into())]),
            ));
            render(&mut renderer.writer, &row, &record()).unwrap();
            assert_eq!(renderer.take_output().unwrap(), b"<br>&lt;&amp;&gt;");
            renderer.writer.text("<&>");
            assert_eq!(renderer.take_output().unwrap(), b"<&>");
        }
        assert_eq!(renderer.finish("style").unwrap(), b"</style>");
    }

    #[test]
    fn renderer_text_has_no_empty_markup_chunks() {
        StreamRenderer::new(OutputSettings::default(), None, ("out", &[]), None).unwrap_err();
        let mut renderer = StreamRenderer::new(
            OutputSettings::default(),
            Some(OutputFormat::Text),
            ("out", &[]),
            None,
        )
        .unwrap();
        assert_eq!(renderer.take_output().unwrap().len(), 0);
        let row = row_program(Step::Element(
            "row".into(),
            Vec::from([("ignored".into(), "attribute".into())]),
            Vec::from([Step::Text("<&>\r".into())]),
        ));
        render(&mut renderer.writer, &row, &record()).unwrap();
        assert_eq!(renderer.take_output().unwrap(), b"<&>\r");
        assert_eq!(renderer.finish("out").unwrap().len(), 0);
    }

    #[test]
    fn resumable_renderer_bounds_production_inside_large_tags_and_records() {
        let wrapper = "wrapper".repeat(2000);
        let attributes: [(String, String); 1] = [("fixed".into(), "\"<&>\r\té".repeat(20_000))];
        let row = row_program(Step::Element(
            "result".repeat(2000),
            vec![(
                "title".into(),
                "&".repeat(511) + "&{" + &"é\"<>".repeat(20_000),
            )],
            vec![Step::Text("<&>\r🙂".repeat(40_000)), Step::Field(0, false)],
        ));
        let mut record = record();
        record.start_field(0, 0).unwrap();
        record.append_field(0, &"<&>é".repeat(8000)).unwrap();
        for format in [OutputFormat::Xml, OutputFormat::Html, OutputFormat::Text] {
            let mut eager = StreamRenderer::new(
                OutputSettings::default(),
                Some(format),
                (&wrapper, &attributes),
                None,
            )
            .unwrap();
            let mut expected = eager.take_output().unwrap();
            render(&mut eager.writer, &row, &record).unwrap();
            expected.extend(eager.take_output().unwrap());
            expected.extend(eager.finish(&wrapper).unwrap());

            let memory = MeteredMemory::new();
            let mut renderer =
                StreamRenderer::configured(OutputSettings::default(), Some(format), Some(&memory))
                    .unwrap();
            assert_eq!(memory.reserved.get(), 0, "factory produced output");
            let exchange = OutputExchange::default();
            let output = exchange.clone();
            let mut operation = TransformationItems::new(
                async {
                    renderer
                        .start_stream(&wrapper, &attributes, &output)
                        .await?;
                    renderer.render_stream(&row, &record, &output).await?;
                    renderer.close_stream(&wrapper, &output).await
                },
                exchange,
            );
            let mut actual = Vec::new();
            loop {
                let before = memory.reserved.get();
                let step = operation.next();
                assert!(
                    memory.reserved.get() - before <= 65_536 + 8192,
                    "one iteration produced an unbounded amount of serialized output"
                );
                match step {
                    Some(chunk) => {
                        let TransformationItem::Output(mut chunk) = chunk.unwrap() else {
                            panic!("unexpected message or document");
                        };
                        assert!(!chunk.is_empty());
                        assert!(chunk.len() <= 65_536);
                        let start = actual.len();
                        chunk.consume_all_slices(|slice| actual.extend_from_slice(slice));
                        str::from_utf8(&actual[start..]).unwrap();
                    }
                    None => break,
                }
            }
            assert_eq!(actual, expected, "{format:?}");
            assert_eq!(operation.next(), None);
        }
    }

    #[test]
    fn resumable_html_attribute_escape_keeps_pairs_across_source_boundaries() {
        let row = row_program(Step::Element(
            "input".into(),
            vec![
                ("disabled".into(), "DISABLED".into()),
                ("title".into(), "é".repeat(255) + "x&{" + &"é".repeat(300)),
            ],
            Vec::new(),
        ));
        let record = record();
        let memory = MeteredMemory::new();
        let mut renderer = StreamRenderer::configured(
            OutputSettings::default(),
            Some(OutputFormat::Html),
            Some(&memory),
        )
        .unwrap();
        let exchange = OutputExchange::default();
        let output = exchange.clone();
        let operation = TransformationItems::new(
            async {
                renderer.start_stream("head", &[], &output).await?;
                renderer.render_stream(&row, &record, &output).await?;
                renderer.close_stream("head", &output).await
            },
            exchange,
        );
        let mut actual = Vec::new();
        for chunk in operation {
            let TransformationItem::Output(mut chunk) = chunk.unwrap() else {
                panic!("unexpected message or document");
            };
            chunk.consume_all_slices(|slice| actual.extend_from_slice(slice));
        }
        assert_eq!(
            String::from_utf8(actual).unwrap(),
            format!(
                "<head><META http-equiv=\"Content-Type\" content=\"text/html; charset=utf-8\"><input disabled title=\"{}x&{{{}\"></head>",
                "é".repeat(255),
                "é".repeat(300),
            )
        );
    }

    #[test]
    fn parse_children_and_message_scope_inherited_namespaces() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
              <xsl:output method="xml" omit-xml-declaration="yes"/>
              <xsl:template match="/"><out><xsl:apply-templates select="root/item"/></out></xsl:template>
              <xsl:template match="item" xmlns:p="urn:p"><outer><a/><b/></outer><sibling/><xsl:message><m/></xsl:message></xsl:template>
            </xsl:stylesheet>"#,
        )
        .unwrap();
        let record_body = sheet
            .doc
            .root()
            .descendants()
            .find(|node| {
                node.local_name() == Some("template")
                    && node.stylesheet_attribute("match") == Some("item")
            })
            .unwrap();
        let mut out_ns = crate::xslt::transform::OutputNamespaces::default();
        let steps = parse_children::<Infallible>(
            Some(&sheet),
            record_body,
            false,
            false,
            &mut out_ns,
            &mut Vec::new(),
            &mut Vec::new(),
            0,
        )
        .unwrap();
        let [
            Step::Element(outer_name, outer_attrs, outer_children),
            Step::Element(sibling_name, sibling_attrs, _),
            Step::Message(msg_children, false),
        ] = steps.as_slice()
        else {
            panic!("unexpected parsed steps");
        };
        assert_eq!(outer_name, "outer");
        assert_eq!(
            outer_attrs,
            &[(String::from("xmlns:p"), String::from("urn:p"))]
        );
        let [
            Step::Element(a_name, a_attrs, _),
            Step::Element(b_name, b_attrs, _),
        ] = outer_children.as_slice()
        else {
            panic!("unexpected outer children");
        };
        assert_eq!(a_name, "a");
        assert_eq!(a_attrs.as_slice(), []);
        assert_eq!(b_name, "b");
        assert_eq!(b_attrs.as_slice(), []);
        assert_eq!(sibling_name, "sibling");
        assert_eq!(
            sibling_attrs,
            &[(String::from("xmlns:p"), String::from("urn:p"))]
        );
        let [Step::Element(m_name, m_attrs, _)] = msg_children.as_slice() else {
            panic!("unexpected message children");
        };
        assert_eq!(m_name, "m");
        assert_eq!(m_attrs, &[(String::from("xmlns:p"), String::from("urn:p"))]);
    }
}
