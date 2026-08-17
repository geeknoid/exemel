//! Stylesheet support for record-stream processing.

#[cfg(feature = "std")]
use super::reader_options;
use super::{
    Op, Record, Step, StreamMachine, StreamRenderer, StreamState, append_message, compile_program,
    parse_children, simple_name, unsupported,
};
use crate::dom::Navigator;
#[cfg(feature = "std")]
use crate::reader::decode_buffer::DecodeBuffer;
#[cfg(feature = "std")]
use crate::xslt::ByteTransformer;
use crate::xslt::helpers::XSL_NS;
use crate::xslt::result::OutputSettings;
use crate::xslt::{
    CompilationError, EventTransformer, OutputFormat, StreamingTransformationOptions, Stylesheet,
    StylesheetOptions,
};
use crate::{CompilationStep, NodeKind, Result, XmlEvent};
#[cfg(feature = "std")]
use crate::{reader::PushReader, stream::ReaderOptions};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use bytesbuf::mem::Memory;
use core::cell::OnceCell;
use core::convert::Infallible;
use core::result;

/// A compiled stylesheet for the streaming subset of XSLT 1.0, which transforms one record at a time.
///
/// A record is one direct child of the root element of the input. The streaming engine does not
/// build a document tree. It writes the output of each record while the input arrives.
/// Compilation and event transformations work without the `std` feature. Byte transformations
/// need the `std` feature.
///
/// The engine accepts only a small subset of XSLT. If a stylesheet is outside the subset,
/// compilation fails. The engine does not switch to the full engine. To transform a complete
/// document, use [`Stylesheet`].
///
/// # The stylesheet subset
///
/// In these rules, `ROOT` is the name of the root element of the input. `RECORD` is the name of
/// a record element, and `FIELD` is the name of a child element of a record. A stylesheet in the
/// subset follows these rules:
///
/// - It has exactly two templates, `match="/"` and `match="RECORD"`.
/// - The `match="/"` template contains one literal result element without a namespace. That
///   element contains `xsl:apply-templates select="ROOT/RECORD"` and optional `xsl:message`
///   instructions.
/// - Both templates can also contain messages before and after their literal result element.
/// - The `match="RECORD"` template can contain literal elements without a namespace, fixed
///   attributes, text, `xsl:text`, and `xsl:value-of`.
/// - Each `xsl:value-of` selects an attribute of the record (`@ATTRIBUTE`) or a direct child of
///   the record (`FIELD`).
/// - Each name is a valid XML name without a prefix or a colon.
/// - The only declaration is `xsl:output`. For XML, HTML, and text output, it can set only
///   `method` and `omit-xml-declaration`.
///
/// The subset accepts no other instructions, `XPath` expressions, or declarations. It rejects
/// namespace aliases, whitespace rules, imports, variables, attribute value templates, and
/// sorting. The value of a field is the text of the first direct child with that name. A
/// transformation needs an output method from `xsl:output` or from the options. The engine does
/// not choose a method from the result.
///
/// A message can contain text, literal elements, and nested messages. The engine uses the string
/// value of the message body. A message in the root template cannot select fields, and a message
/// body cannot apply templates. The messages of one transformation can use at most 1 MiB of UTF-8
/// text and 1,000,000 steps. The engine checks these limits before it adds text. It does not keep
/// finished messages, but it does not give back their share of the limits.
///
/// # The input
///
/// The input is a `ROOT` element without a namespace that contains only `RECORD` elements. A
/// record contains attributes and field elements that contain only text. The engine returns an
/// error for unexpected elements or attributes, namespaces, DTDs, mixed record content, and nested
/// fields. The data that the engine keeps for one record can use at most 64 KiB. One text, CDATA,
/// or comment event can use at most 128 KiB. The attribute values of one start tag together can
/// use at most 128 KiB.
///
/// Each push gives output as you iterate, even in the middle of a record. Memory use depends on
/// the stylesheet, the parser limits, one record, a small output buffer, the open message bodies,
/// and the items that you keep. If you give your own event reader, set the parser limits on that
/// reader. An input error, an output error, or a record limit error can come after some output.
///
/// # Examples
///
/// This example gives the events of a reader to an [`EventTransformer`] one at a time:
///
/// ```
/// use exemel::dom::Document;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xslt::{StylesheetForStreaming, TransformationItem};
///
/// let stylesheet = StylesheetForStreaming::compile(Document::parse(StringEventReader::from_str(r#"
///     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
///       <xsl:output method="xml" omit-xml-declaration="yes"/>
///       <xsl:template match="/"><names><xsl:apply-templates select="people/person"/></names></xsl:template>
///       <xsl:template match="person"><name><xsl:value-of select="@name"/></name></xsl:template>
///     </xsl:stylesheet>"#))?)?
/// .into_result()?;
/// let memory = bytesbuf::mem::GlobalPool::new();
/// let mut transform = stylesheet.transform_events(&memory)?;
/// let mut reader =
///     StringEventReader::from_str(r#"<people><person name="Ada"/><person name="Alan"/></people>"#);
/// let mut output = Vec::new();
/// while let Some(event) = reader.next_event() {
///     let event = event?;
///     for item in transform.push(&event)? {
///         if let TransformationItem::Output(chunk) = item? {
///             output.extend(chunk.to_vec());
///         }
///     }
/// }
/// transform.finish()?;
/// assert_eq!(output, b"<names><name>Ada</name><name>Alan</name></names>");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
/// Clones share compiled programs; transformations have independent state.
#[derive(Debug, Clone)]
pub struct StylesheetForStreaming {
    root: Arc<str>,
    record: Arc<str>,
    /// The wrapper element's name and attributes.
    pub(super) wrapper: Arc<(String, Vec<(String, String)>)>,
    pub(super) row: Arc<[Op]>,
    pub(super) root_before: Arc<[Op]>,
    pub(super) root_after: Arc<[Op]>,
    pub(super) records_before: Arc<[Op]>,
    pub(super) records_after: Arc<[Op]>,
    fields: Arc<[String]>,
    attrs: Arc<[String]>,
    output_settings: Arc<OutputSettings>,
}

impl StylesheetForStreaming {
    /// Compiles a stylesheet document for the streaming engine.
    ///
    /// The method works like [`Stylesheet::compile`]. Answer each include request until the step is
    /// complete. The engine checks the streaming subset before it returns the complete stylesheet.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xslt::{CompilationError, StylesheetForStreaming};
    ///
    /// // A variable is outside the streaming subset.
    /// let stylesheet = Document::parse(StringEventReader::from_str(r#"
    ///     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
    ///       <xsl:variable name="title" select="'Report'"/>
    ///       <xsl:template match="/"><out/></xsl:template>
    ///     </xsl:stylesheet>"#))?;
    ///
    /// let Err(error) = StylesheetForStreaming::compile(stylesheet) else {
    ///     return Err("the stylesheet is outside the subset".into());
    /// };
    /// assert!(matches!(error, CompilationError::Streaming(_)));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a [`CompilationError`] for a compile error, a loading error, or a limit. Returns
    /// [`CompilationError::Streaming`] for a stylesheet outside the subset.
    pub fn compile(
        doc: impl Navigator + Send + 'static,
    ) -> result::Result<CompilationStep<Self, CompilationError>, CompilationError> {
        Self::compile_with_options(doc, StylesheetOptions::default())
    }

    /// Compiles a stylesheet document for the streaming engine with the compilation limits that you choose.
    ///
    /// See [`StylesheetOptions`] for the limits.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::compile`].
    pub fn compile_with_options(
        doc: impl Navigator + Send + 'static,
        options: StylesheetOptions,
    ) -> result::Result<CompilationStep<Self, CompilationError>, CompilationError> {
        Stylesheet::compile_with_options(doc, options)?
            .try_map(|sheet| Self::check(&sheet).map_err(CompilationError::Streaming))
    }
}

fn check_declarations(sheet: &Stylesheet) -> Result<()> {
    let doc = sheet.doc.as_ref();
    let root_node = doc
        .root()
        .child_elements()
        .next()
        .map(crate::dom::ElementRef::as_node)
        .expect("stylesheet compilation requires a document element");
    if root_node.stylesheet_attribute("version") != Some("1.0")
        || root_node
            .as_element()
            .into_iter()
            .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
            .any(|a| a.namespace_uri().is_some() || a.local_name() != Some("version"))
        || sheet
            .self_document
            .root()
            .child_elements()
            .next()
            .is_some_and(|original| {
                original.as_node().child_elements().any(|child| {
                    child.as_node().namespace_uri() == Some(XSL_NS)
                        && matches!(child.as_node().local_name(), Some("include" | "import"))
                })
            })
        || sheet.templates.len() != 2
        || !sheet.globals.is_empty()
        || !sheet.keys.is_empty()
        || !sheet.strip_space.is_empty()
        || !sheet.preserve_space.is_empty()
        || !sheet.attribute_sets.is_empty()
        || !sheet.namespace_aliases.is_empty()
        || !sheet.named.is_empty()
    {
        return Err(unsupported(
            "requires two XSLT 1.0 matched templates and no global state",
        ));
    }
    let output = &sheet.output;
    if output.indent
        || !output.cdata_section_elements.is_empty()
        || output.encoding.is_some()
        || output.standalone.is_some()
        || output.doctype_public.is_some()
        || output.doctype_system.is_some()
        || output.media_type.is_some()
    {
        return Err(unsupported(
            "only plain XML, HTML, or text output (optionally omit-xml-declaration)",
        ));
    }
    let mut outputs = 0;
    for child in root_node.child_elements() {
        outputs += usize::from(child.as_node().local_name() == Some("output"));
        if child.as_node().namespace_uri() != Some(XSL_NS)
            || !matches!(child.as_node().local_name(), Some("template" | "output"))
            || (child.as_node().local_name() == Some("output")
                && (child
                    .as_node()
                    .as_element()
                    .into_iter()
                    .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
                    .any(|a| {
                        a.namespace_uri().is_some()
                            || !matches!(a.local_name(), Some("method" | "omit-xml-declaration"))
                    })
                    || child
                        .as_node()
                        .stylesheet_attribute("method")
                        .is_some_and(|m| !matches!(m, "xml" | "html" | "text"))
                    || child
                        .as_node()
                        .stylesheet_attribute("omit-xml-declaration")
                        .is_some_and(|value| !matches!(value, "yes" | "no"))
                    || child.as_node().children().any(|node| {
                        !matches!(
                            node.kind(),
                            NodeKind::Comment | NodeKind::ProcessingInstruction
                        ) && (!matches!(node.kind(), NodeKind::Text | NodeKind::CData)
                            || node
                                .stylesheet_text()
                                .is_some_and(|text| !text.trim().is_empty()))
                    })))
        {
            return Err(unsupported("unsupported top-level declaration"));
        }
    }
    if outputs > 1 {
        return Err(unsupported("at most one xsl:output declaration"));
    }
    Ok(())
}

/// Extracts namespace bindings already declared on the streaming wrapper element so record
/// elements inherit them without emitting redundant `xmlns` declarations.
fn wrapper_namespace_bindings(
    attributes: &[(String, String)],
) -> Vec<(
    Option<compact_str::CompactString>,
    compact_str::CompactString,
)> {
    attributes
        .iter()
        .filter_map(|(k, v)| {
            k.strip_prefix("xmlns:").map(|p| {
                (
                    Some(compact_str::CompactString::from(p)),
                    compact_str::CompactString::from(v.as_str()),
                )
            })
        })
        .collect()
}

/// The message programs before and after the one other step of a template body.
type SplitBody = (Vec<Op>, Step<Option<String>>, Vec<Op>);

/// Splits steps into the message programs before and after their one other step.
fn split_messages(steps: Vec<Step<Option<String>>>, reason: &str) -> Result<SplitBody> {
    let mut before = Vec::new();
    let mut middle = None;
    let mut after = Vec::new();
    for step in steps {
        match (step, &middle) {
            (Step::Message(children, terminate), None) => {
                append_message(children, terminate, &mut before);
            }
            (Step::Message(children, terminate), Some(_)) => {
                append_message(children, terminate, &mut after);
            }
            (step, None) => middle = Some(step),
            (_, Some(_)) => return Err(unsupported(reason)),
        }
    }
    let middle = middle.ok_or_else(|| unsupported(reason))?;
    Ok((before, middle, after))
}

impl StylesheetForStreaming {
    /// Starts a session that transforms XML events.
    ///
    /// Give each event to [`EventTransformer::push`], and read every item of the
    /// [`TransformationItems`](super::TransformationItems) iterator that it returns. At the end, call
    /// [`EventTransformer::finish`] to make sure that the transformation is complete. You own the
    /// parsing and the reader rules. The subset rules of this type apply, and an error can come after
    /// some output. The engine writes the output into `memory`. The output chunks can outlive the
    /// session. See the [type documentation](Self) for an example.
    ///
    /// # Examples
    ///
    /// A stylesheet without an output method needs one from the options:
    ///
    /// ```
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xslt::{OutputFormat, StreamingTransformationOptions, StylesheetForStreaming};
    ///
    /// let stylesheet = StylesheetForStreaming::compile(Document::parse(StringEventReader::from_str(r#"
    ///     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
    ///       <xsl:template match="/"><out><xsl:apply-templates select="items/item"/></out></xsl:template>
    ///       <xsl:template match="item"><value><xsl:value-of select="@id"/></value></xsl:template>
    ///     </xsl:stylesheet>"#))?)?
    /// .into_result()?;
    /// let memory = bytesbuf::mem::GlobalPool::new();
    /// assert!(stylesheet.transform_events(&memory).is_err());
    ///
    /// let options = StreamingTransformationOptions::new().with_output_format(OutputFormat::Xml);
    /// let transform = stylesheet.transform_events_with_options(&options, &memory)?;
    /// assert!(transform.failure().is_none());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the stylesheet has no output method. Errors that happen during the
    /// transformation come as items of the iterators.
    pub fn transform_events<'a>(
        &'a self,
        memory: &'a (dyn Memory + Sync),
    ) -> Result<EventTransformer<'a>> {
        self.transform_events_with_options(&StreamingTransformationOptions::default(), memory)
    }

    /// Starts a session that transforms XML events, with an output method and a chunk size that you choose.
    ///
    /// Set the parser rules on the event reader. See [`Self::transform_events`] for an example.
    ///
    /// # Errors
    ///
    /// Returns an error if neither the stylesheet nor the options give an output method.
    pub fn transform_events_with_options<'a>(
        &'a self,
        options: &StreamingTransformationOptions,
        memory: &'a (dyn Memory + Sync),
    ) -> Result<EventTransformer<'a>> {
        Ok(EventTransformer {
            machine: Some(self.stream_machine(options.output_format(), memory)?),
            failure: OnceCell::new(),
            output_chunk_size: options.output_chunk_size(),
            names: None,
            pending: false,
            record: None,
            error: None,
        }
        .with_output_chunk_size(options.output_chunk_size()))
    }

    fn stream_machine<'a>(
        &'a self,
        output_format: Option<OutputFormat>,
        memory: &'a (dyn Memory + Sync),
    ) -> Result<Box<StreamMachine<'a>>> {
        let renderer = StreamRenderer::configured(
            self.output_settings.as_ref().clone(),
            output_format,
            Some(memory),
        )?;
        // Boxed so each push moves a pointer into its output future instead of the whole machine.
        Ok(Box::new(StreamMachine::new(self, renderer)))
    }

    /// Starts a session that transforms encoded XML bytes in chunks.
    ///
    /// Give each chunk to [`ByteTransformer::push`], and read every item of the
    /// [`TransformationItems`](super::TransformationItems) iterator that it returns. The session
    /// detects the encoding in the same way as
    /// [`IoEventReader`](crate::stream::adapters::IoEventReader). A chunk can end in the middle of a
    /// character, a byte order mark (BOM), a declaration, or an XML token. At the real end of the
    /// input, call [`ByteTransformer::finish`] and read every item of its iterator. The engine writes
    /// the output into `memory`. The output chunks can outlive the session. See [`ByteTransformer`]
    /// for an example.
    ///
    /// # Errors
    ///
    /// Returns an error if the stylesheet has no output method. Errors that happen during the
    /// transformation come as items of the iterators.
    #[cfg(feature = "std")]
    pub fn transform_bytes<'a>(
        &'a self,
        memory: &'a (dyn Memory + Sync),
    ) -> Result<ByteTransformer<'a>> {
        self.transform_bytes_with_options(&StreamingTransformationOptions::default(), memory)
    }

    /// Starts a byte session with the output options that you choose and the default parser rules of the subset.
    ///
    /// # Errors
    ///
    /// Returns an error if neither the stylesheet nor the options give an output method.
    #[cfg(feature = "std")]
    pub fn transform_bytes_with_options<'a>(
        &'a self,
        options: &StreamingTransformationOptions,
        memory: &'a (dyn Memory + Sync),
    ) -> Result<ByteTransformer<'a>> {
        self.transform_bytes_with_reader_options(options, &reader_options(), memory)
    }

    /// Starts a byte session with the parser limits that you choose.
    ///
    /// The parser options must prohibit DTDs. The depth, text, and attribute limits cannot be larger
    /// than the limits of the subset: 3 levels, 64 KiB of text, and 64 attributes. You can set the
    /// other reader limits freely. The session resolves namespaces and entities and does not recover
    /// from errors. It copies your options and does not replace them with default values.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::stream::{DtdPolicy, ReaderOptions};
    /// use exemel::xslt::{StreamingTransformationOptions, StylesheetForStreaming, TransformationItem};
    ///
    /// let stylesheet = StylesheetForStreaming::compile(Document::parse(StringEventReader::from_str(r#"
    ///     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
    ///       <xsl:output method="xml" omit-xml-declaration="yes"/>
    ///       <xsl:template match="/"><out><xsl:apply-templates select="items/item"/></out></xsl:template>
    ///       <xsl:template match="item"><value><xsl:value-of select="@id"/></value></xsl:template>
    ///     </xsl:stylesheet>"#))?)?
    /// .into_result()?;
    /// let reader_options = ReaderOptions::default()
    ///     .with_dtd(DtdPolicy::Prohibit)
    ///     .with_max_depth(3)
    ///     .with_max_text_len(64 * 1024)
    ///     .with_max_attributes_per_element(64)
    ///     .with_max_document_size(1024 * 1024);
    /// let output_options = StreamingTransformationOptions::default();
    /// let memory = bytesbuf::mem::GlobalPool::new();
    /// let mut transform =
    ///     stylesheet.transform_bytes_with_reader_options(&output_options, &reader_options, &memory)?;
    ///
    /// let mut output = Vec::new();
    /// for item in transform.push(b"<items><item id='7'/></items>")? {
    ///     if let TransformationItem::Output(chunk) = item? {
    ///         output.extend(chunk.to_vec());
    ///     }
    /// }
    /// for item in transform.finish()? {
    ///     if let TransformationItem::Output(chunk) = item? {
    ///         output.extend(chunk.to_vec());
    ///     }
    /// }
    /// assert_eq!(output, b"<out><value>7</value></out>");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error for reader options that break these rules, or if neither the stylesheet nor
    /// the options give an output method. The method returns these errors before any input.
    #[cfg(feature = "std")]
    pub fn transform_bytes_with_reader_options<'a>(
        &'a self,
        options: &StreamingTransformationOptions,
        reader_options: &ReaderOptions,
        memory: &'a (dyn Memory + Sync),
    ) -> Result<ByteTransformer<'a>> {
        super::check_reader_options(reader_options)?;
        Ok(ByteTransformer {
            exchange: None,
            output_chunk_size: options.output_chunk_size(),
            machine: Some(self.stream_machine(options.output_format(), memory)?),
            reader: PushReader::with_options(reader_options).with_source_size_checked_externally(),
            decoder: DecodeBuffer::new(reader_options.max_document_size())
                .with_max_declaration_len(reader_options.declaration_limit()),
            failure: OnceCell::new(),
        }
        .with_output_chunk_size(options.output_chunk_size()))
    }

    pub(in crate::xslt) fn check(sheet: &Stylesheet) -> Result<Self> {
        check_declarations(sheet)?;
        let doc = sheet.doc.as_ref();
        let root_template = sheet.templates.iter().find(|t| t.pattern.as_ref() == "/");
        let record_template = sheet.templates.iter().find(|t| t.pattern.as_ref() != "/");
        let (Some(root_template), Some(record_template)) = (root_template, record_template) else {
            return Err(unsupported("expected root and record templates"));
        };
        let root_body = crate::dom::NodeRef::new(doc, root_template.body);
        let record_body = crate::dom::NodeRef::new(doc, record_template.body);
        let record = record_template.pattern.as_ref();
        if !simple_name(record)
            ||
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Dec13 41f54cecb993: both template-attribute scans are pure predicates and return the same shared error; swapping their order changes no result or charge.")]
            [root_body, record_body].into_iter().any(|body| {
                body.as_element()
                    .into_iter()
                    .flat_map(crate::dom::ElementRef::attributes)
                    .any(|attribute| attribute.local_name() != "match")
            })
        {
            return Err(unsupported(
                "only match=\"/\" and match=\"RECORD\" without modes",
            ));
        }
        let mut fields = Vec::new();
        let mut attrs = Vec::new();
        let mut root_ns = crate::xslt::transform::OutputNamespaces::default();
        let root_steps = parse_children(
            Some(sheet),
            root_body,
            true,
            false,
            &mut root_ns,
            &mut fields,
            &mut attrs,
            0,
        )?;
        let (root_before, wrapper, root_after) = split_messages(
            root_steps,
            "root template must produce exactly one wrapper element",
        )?;
        let Step::Element(name, attributes, children) = wrapper else {
            return Err(unsupported("root template must produce a literal wrapper"));
        };
        let (records_before, apply, records_after) = split_messages(
            children,
            "wrapper must contain one xsl:apply-templates and optional messages",
        )?;
        let Step::Apply(select) = apply else {
            return Err(unsupported("wrapper requires xsl:apply-templates"));
        };
        let select = select.ok_or_else(|| unsupported("missing select"))?;
        let Some((root, selected)) = select.split_once('/') else {
            return Err(unsupported("select must be ROOT/RECORD"));
        };
        if !simple_name(root) || selected != record {
            return Err(unsupported(
                "select must be ROOT/RECORD matching the record template",
            ));
        }
        let mut record_ns = crate::xslt::transform::OutputNamespaces::default();
        record_ns.push(wrapper_namespace_bindings(&attributes));
        let row_steps = parse_children::<Infallible>(
            Some(sheet),
            record_body,
            false,
            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Dec13 ddeb0d8302d3: message is read only in root && !message guards. This record parse has root=false throughout; nested messages explicitly set their own message flag.")]
            false,
            &mut record_ns,
            &mut fields,
            &mut attrs,
            0,
        )?;
        let rows: Vec<_> = row_steps
            .iter()
            .filter(|step| !matches!(step, Step::Message(..)))
            .collect();
        let [row] = rows.as_slice() else {
            return Err(unsupported(
                "record template must produce exactly one literal element",
            ));
        };
        if !matches!(row, Step::Element(..)) {
            return Err(unsupported(
                "record template must produce a literal element",
            ));
        }
        Ok(Self {
            root: root.into(),
            record: record.into(),
            wrapper: Arc::new((name, attributes)),
            row: compile_program(row_steps).into(),
            root_before: root_before.into(),
            root_after: root_after.into(),
            records_before: records_before.into(),
            records_after: records_after.into(),
            fields: fields.into(),
            attrs: attrs.into(),
            output_settings: Arc::clone(&sheet.output),
        })
    }

    pub(super) fn handle_event(
        &self,
        event: &XmlEvent<'_>,
        names: &crate::Interner,
        state: &mut StreamState,
    ) -> Result<Option<Record>> {
        match event {
            XmlEvent::StartElement {
                name,
                expanded,
                attributes,
                namespaces,
                ..
            } => self
                .handle_start(*name, *expanded, attributes, namespaces, names, state)
                .map(|()| None),
            // The event structure balances end tags, and `handle_start` rejects depth 4 and opens a
            // record for every depth-2 element, so every depth-3 event falls inside a record.
            XmlEvent::EndElement { .. } => {
                let mut record = None;
                match state.depth {
                    3 => state.field = None,
                    2 => {
                        record = Some(
                            state
                                .record
                                .take()
                                .expect("handle_start opens a record for every depth-2 element"),
                        );
                    }
                    _ => {}
                }
                state.depth -= 1;
                Ok(record)
            }
            XmlEvent::Text(value) | XmlEvent::CData(value) => {
                if state.depth == 3 {
                    let record = state
                        .record
                        .as_mut()
                        .expect("depth 3 is reachable only inside an open record");
                    if let Some(name) = state.field.as_ref() {
                        record.append_field(*name, value.as_str())?;
                    }
                } else if state.depth == 2 && !value.as_str().trim().is_empty() {
                    return Err(unsupported("mixed record content"));
                }
                Ok(None)
            }
            XmlEvent::Doctype(_) | XmlEvent::EntityReference(_) => {
                Err(unsupported("DTDs and unresolved entities"))
            }
            _ => Ok(None),
        }
    }

    fn handle_start(
        &self,
        name: crate::QName,
        expanded: crate::ExpandedName,
        attributes: &[crate::Attribute<'_>],
        namespaces: &[crate::NamespaceBinding],
        names: &crate::Interner,
        state: &mut StreamState,
    ) -> Result<()> {
        let local = names.resolve(expanded.local);
        if expanded.namespace.is_some() || name.prefix.is_some() || !namespaces.is_empty() {
            return Err(unsupported("source namespaces"));
        }
        state.names.prepare(names);
        state.depth += 1;
        match state.depth {
            1 if local == self.root.as_ref() && attributes.is_empty() => {}
            2 if local == self.record.as_ref() => {
                let mut record = state
                    .spare_record
                    .take()
                    .unwrap_or_else(|| Record::new(self.fields.len(), self.attrs.len()));
                record.reset();
                for attribute in attributes {
                    let key = names.resolve(attribute.expanded.local);
                    if attribute.expanded.namespace.is_some() || attribute.name.prefix.is_some() {
                        return Err(unsupported("unexpected record attribute"));
                    }
                    let slot = state
                        .names
                        .attribute(attribute.expanded.local, key, &self.attrs)?;
                    record.attribute(slot, attribute.value.as_str())?;
                }
                state.record = Some(record);
            }
            3 if attributes.is_empty() => {
                let slot = state.names.field(expanded.local, local, &self.fields)?;
                let current = state
                    .record
                    .as_mut()
                    .expect("depth 3 is reachable only inside an open record");
                state.field = current.start_field(slot, local.len())?.then_some(slot);
            }
            _ => return Err(unsupported("unexpected source element or attribute")),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;
    use crate::{Attribute, DoctypeInfo, ExpandedName, Interner, NamespaceBinding, QName};
    use alloc::format;

    const SHEET: &str = concat!(
        "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'",
        " xmlns:p='urn:p' xmlns:q='urn:q'>",
        "<xsl:output method='xml' omit-xml-declaration='yes'/>",
        "<xsl:template match='/'><out><xsl:apply-templates select='root/item'/></out></xsl:template>",
        "<xsl:template match='item'><row><xsl:value-of select='field'/>",
        "<xsl:value-of select='@a'/><xsl:value-of select='@b'/></row></xsl:template>",
        "</xsl:stylesheet>"
    );

    fn compiled(source: impl AsRef<str>) -> Stylesheet {
        crate::xslt::test_support::compile(source).expect("valid full-engine stylesheet")
    }

    fn plan() -> StylesheetForStreaming {
        StylesheetForStreaming::check(&compiled(SHEET)).expect("streaming subset")
    }

    #[test]
    fn con75_stylesheet_clones_share_compilation_and_transform_independent_inputs() {
        use crate::xslt::test_support::collected::CollectTransform as _;

        let stylesheet = compiled(SHEET.replace(" xmlns:p='urn:p' xmlns:q='urn:q'", ""));
        let cloned = stylesheet.clone();
        assert!(Arc::ptr_eq(&stylesheet.doc, &cloned.doc));
        assert!(Arc::ptr_eq(&stylesheet.prepared, &cloned.prepared));
        assert!(Arc::ptr_eq(
            &stylesheet.body_programs,
            &cloned.body_programs
        ));
        let streaming = StylesheetForStreaming::check(&stylesheet).expect("streaming subset");
        let cloned_streaming = streaming.clone();
        assert!(Arc::ptr_eq(&streaming.row, &cloned_streaming.row));
        assert!(Arc::ptr_eq(&streaming.wrapper, &cloned_streaming.wrapper));
        for (engine, stream, value) in [
            (&stylesheet, &streaming, "one"),
            (&cloned, &cloned_streaming, "two"),
        ] {
            let xml = format!("<root><item><field>{value}</field></item></root>");
            let doc = Document::parse(StringEventReader::from_str(&xml)).expect("document");
            let expected = format!("<out><row>{value}</row></out>");
            assert_eq!(
                engine.collect_transform(&doc).expect("transform").output,
                expected
            );
            let memory = bytesbuf::mem::GlobalPool::new();
            let mut reader = StringEventReader::from_str(&xml);
            let mut transform = stream.transform_events(&memory).expect("transform");
            let mut output = Vec::new();
            while let Some(event) = reader.next_event() {
                for item in transform.push(&event.expect("event")).expect("push") {
                    if let crate::xslt::TransformationItem::Output(chunk) = item.expect("item") {
                        output.extend(chunk.to_vec());
                    }
                }
            }
            transform.finish().expect("finish");
            assert_eq!(output, expected.as_bytes());
        }
    }

    fn rejected(source: impl AsRef<str>, reason: &str) {
        let error = StylesheetForStreaming::check(&compiled(source)).expect_err("outside subset");
        assert_eq!(
            error.context(),
            Some(format!("non-streamable XSLT: {reason}").as_str())
        );
    }

    #[test]
    fn declaration_admission_distinguishes_versions_and_namespaced_attributes() {
        plan();
        for attributes in [
            "version='2.0'",
            "version='1.0' id='sheet'",
            "version='1.0' p:version='foreign'",
        ] {
            rejected(
                SHEET.replace("version='1.0'", attributes),
                "requires two XSLT 1.0 matched templates and no global state",
            );
        }
    }

    #[test]
    fn every_global_declaration_is_rejected_before_template_bodies() {
        for declaration in [
            "<xsl:template match='other'><row/></xsl:template>",
            "<xsl:variable name='v' select='1'/>",
            "<xsl:key name='k' match='item' use='@a'/>",
            "<xsl:strip-space elements='item'/>",
            "<xsl:preserve-space elements='item'/>",
            "<xsl:attribute-set name='a'><xsl:attribute name='id'>1</xsl:attribute></xsl:attribute-set>",
            "<xsl:namespace-alias stylesheet-prefix='p' result-prefix='q'/>",
            "<xsl:template name='named'><row/></xsl:template>",
        ] {
            rejected(
                SHEET.replace("<xsl:output ", &format!("{declaration}<xsl:output ")),
                "requires two XSLT 1.0 matched templates and no global state",
            );
        }
    }

    #[test]
    fn original_module_directives_and_foreign_top_level_names_have_distinct_errors() {
        for directive in ["include", "import"] {
            let source = SHEET.replace(
                "<xsl:output ",
                &format!("<xsl:{directive} href='empty'/><xsl:output "),
            );
            let sheet = crate::xslt::test_support::compile_with_loader(
                source,
                &StylesheetOptions::new(),
                &|_| {
                    Some(
                        Document::parse(StringEventReader::from_str(
                            "<xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'/>",
                        ))
                        .expect("empty module"),
                    )
                },
            )
            .expect("resolved full stylesheet");
            let error = StylesheetForStreaming::check(&sheet).expect_err("module rejected");
            assert_eq!(
                error.context(),
                Some(
                    "non-streamable XSLT: requires two XSLT 1.0 matched templates and no global state"
                )
            );
        }
        for name in ["include", "import", "template", "output"] {
            rejected(
                SHEET.replace("<xsl:output ", &format!("<p:{name}/><xsl:output ")),
                "unsupported top-level declaration",
            );
        }
    }

    #[test]
    fn each_nonplain_output_setting_keeps_its_specific_admission_error() {
        for attribute in [
            "indent='yes'",
            "cdata-section-elements='row'",
            "encoding='UTF-8'",
            "standalone='no'",
            "doctype-public='public'",
            "doctype-system='system'",
            "media-type='application/xml'",
        ] {
            rejected(
                SHEET.replace("<xsl:output ", &format!("<xsl:output {attribute} ")),
                "only plain XML, HTML, or text output (optionally omit-xml-declaration)",
            );
        }
    }

    #[test]
    fn output_attributes_distinguish_qualified_names_and_invalid_omit_values() {
        for attribute in ["p:method='xml'", "p:omit-xml-declaration='yes'"] {
            rejected(
                SHEET.replace("<xsl:output ", &format!("<xsl:output {attribute} ")),
                "unsupported top-level declaration",
            );
        }
        rejected(
            SHEET.replace("omit-xml-declaration='yes'", "omit-xml-declaration='maybe'"),
            "unsupported top-level declaration",
        );
    }

    #[test]
    fn template_attributes_and_record_patterns_are_checked_in_both_bodies() {
        for template in ["match='/'", "match='item'"] {
            for attribute in ["mode='p:m'", "priority='1'"] {
                rejected(
                    SHEET.replace(template, &format!("{template} {attribute}")),
                    "only match=\"/\" and match=\"RECORD\" without modes",
                );
            }
        }
        rejected(
            SHEET
                .replace("match='item'", "match='*'")
                .replace("select='root/item'", "select='root/*'"),
            "only match=\"/\" and match=\"RECORD\" without modes",
        );
        for select in ["*/item", "root/other"] {
            rejected(
                SHEET.replace("select='root/item'", &format!("select='{select}'")),
                "select must be ROOT/RECORD matching the record template",
            );
        }
    }

    #[test]
    fn root_messages_admit_the_exact_template_nesting_limit() {
        for (levels, accepted) in [(78, true), (79, false)] {
            let message = format!(
                "<xsl:message>{}value{}</xsl:message>",
                "<m>".repeat(levels),
                "</m>".repeat(levels)
            );
            let sheet = compiled(SHEET.replace("<out>", &format!("{message}<out>")));
            let result = StylesheetForStreaming::check(&sheet);
            if accepted {
                result.expect("last admitted root message nesting");
            } else {
                let error = result.expect_err("one nesting level too deep");
                assert!(error.is_depth_limit_exceeded());
                assert_eq!(
                    error.context(),
                    Some("streaming template nesting exceeds the instantiation depth limit")
                );
            }
        }
    }

    #[test]
    fn source_namespace_admission_checks_every_independent_name_component() {
        let sheet = plan();
        let mut names = Interner::new();
        let root = names.intern("root");
        let prefix = names.intern("p");
        let uri = names.intern("urn:source");
        for bits in 0..8 {
            let name = QName {
                prefix: (bits & 1 != 0).then_some(prefix),
                local: root,
            };
            let expanded = ExpandedName::new((bits & 2 != 0).then_some(uri), root);
            let namespaces = (bits & 4 != 0)
                .then_some(NamespaceBinding {
                    prefix: Some(prefix),
                    uri,
                })
                .into_iter()
                .collect::<Vec<_>>();
            let mut state = StreamState::default();
            let result = sheet.handle_start(name, expanded, &[], &namespaces, &names, &mut state);
            if bits == 0 {
                result.expect("unqualified source");
                assert_eq!(state.depth, 1);
            } else {
                assert_eq!(
                    result.expect_err("source namespaces").context(),
                    Some("non-streamable XSLT: source namespaces"),
                    "namespace components {bits}"
                );
                assert_eq!(state.depth, 0);
            }
        }
    }

    #[test]
    fn record_attributes_reject_qualified_and_expanded_names_independently() {
        let sheet = plan();
        let mut names = Interner::new();
        let item = names.intern("item");
        let local = names.intern("a");
        let prefix = names.intern("p");
        let uri = names.intern("urn:source");
        for bits in 0..4 {
            let attributes = [Attribute {
                name: QName {
                    prefix: (bits & 1 != 0).then_some(prefix),
                    local,
                },
                expanded: ExpandedName::new((bits & 2 != 0).then_some(uri), local),
                value: "value".into(),
            }];
            let mut state = StreamState {
                depth: 1,
                ..StreamState::default()
            };
            let result = sheet.handle_start(
                QName::local(item),
                ExpandedName::no_namespace(item),
                &attributes,
                &[],
                &names,
                &mut state,
            );
            if bits == 0 {
                result.expect("plain record attribute");
                assert_eq!(state.record.expect("record").value(0, true), "value");
            } else {
                assert_eq!(
                    result.expect_err("qualified attribute").context(),
                    Some("non-streamable XSLT: unexpected record attribute")
                );
            }
        }
    }

    #[test]
    fn source_name_caches_reset_when_record_events_change_interners() {
        let sheet = plan();
        let mut first = Interner::new();
        let first_item = first.intern("item");
        let first_key = first.intern("a");
        first.intern("b");
        let mut second = Interner::new();
        let second_item = second.intern("item");
        let second_key = second.intern("b");
        second.intern("a");
        assert_eq!(first_key, second_key);
        let mut state = StreamState {
            depth: 1,
            ..StreamState::default()
        };
        for (names, item, key, slot) in [
            (&first, first_item, first_key, 0),
            (&second, second_item, second_key, 1),
        ] {
            sheet
                .handle_start(
                    QName::local(item),
                    ExpandedName::no_namespace(item),
                    &[Attribute {
                        name: QName::local(key),
                        expanded: ExpandedName::no_namespace(key),
                        value: "value".into(),
                    }],
                    &[],
                    names,
                    &mut state,
                )
                .expect("record start");
            let record = sheet
                .handle_event(
                    &XmlEvent::EndElement {
                        name: QName::local(item),
                        expanded: ExpandedName::no_namespace(item),
                    },
                    names,
                    &mut state,
                )
                .expect("record end")
                .expect("completed record");
            assert_eq!(record.value(slot, true), "value");
            assert_eq!(record.value(1 - slot, true), "");
        }
    }

    #[test]
    fn closing_a_field_clears_its_active_slot_and_keeps_text_and_cdata() {
        let sheet = plan();
        let mut names = Interner::new();
        let mut state = StreamState::default();
        for local in ["root", "item", "field"] {
            let local = names.intern(local);
            sheet
                .handle_start(
                    QName::local(local),
                    ExpandedName::no_namespace(local),
                    &[],
                    &[],
                    &names,
                    &mut state,
                )
                .expect("source start");
        }
        assert_eq!(state.field, Some(0));
        for event in [XmlEvent::Text("one".into()), XmlEvent::CData("two".into())] {
            sheet
                .handle_event(&event, &names, &mut state)
                .expect("field fragment");
        }
        let field = names.intern("field");
        assert!(
            sheet
                .handle_event(
                    &XmlEvent::EndElement {
                        name: QName::local(field),
                        expanded: ExpandedName::no_namespace(field),
                    },
                    &names,
                    &mut state,
                )
                .expect("field end")
                .is_none()
        );
        assert_eq!(state.depth, 2);
        assert_eq!(state.field, None);
        assert_eq!(
            state.record.expect("active record").value(0, false),
            "onetwo"
        );
    }

    #[test]
    fn mixed_content_errors_apply_only_inside_records() {
        let sheet = plan();
        let names = Interner::new();
        for cdata in [false, true] {
            for text in [" \t\n", "mixed"] {
                for depth in [1, 2] {
                    let mut state = StreamState {
                        depth,
                        ..StreamState::default()
                    };
                    let event = if cdata {
                        XmlEvent::CData(text.into())
                    } else {
                        XmlEvent::Text(text.into())
                    };
                    let result = sheet.handle_event(&event, &names, &mut state);
                    if depth == 2 && text == "mixed" {
                        assert_eq!(
                            result.expect_err("mixed record content").context(),
                            Some("non-streamable XSLT: mixed record content")
                        );
                    } else {
                        assert!(result.expect("non-record text or whitespace").is_none());
                    }
                }
            }
        }
    }

    #[test]
    fn dtds_and_unresolved_entities_report_the_specific_rejection() {
        let sheet = plan();
        let names = Interner::new();
        for event in [
            XmlEvent::Doctype(DoctypeInfo {
                name: "root".into(),
                public_id: None,
                system_id: None,
            }),
            XmlEvent::EntityReference("unresolved".into()),
        ] {
            let mut state = StreamState::default();
            let error = sheet
                .handle_event(&event, &names, &mut state)
                .expect_err("DTDs and unresolved entities are outside the streaming subset");
            assert_eq!(error.category(), crate::ErrorCategory::UnsupportedFeature);
            assert_eq!(
                error.context(),
                Some("non-streamable XSLT: DTDs and unresolved entities")
            );
        }
    }

    #[test]
    fn field_name_admission_returns_the_record_limit_without_panicking() {
        let sheet = plan();
        let mut names = Interner::new();
        let item = names.intern("item");
        let attribute = names.intern("a");
        let field = names.intern("field");
        for extra in [0, 1] {
            let value = "x".repeat(super::super::MAX_RECORD_BYTES - "field".len() + extra);
            let mut state = StreamState {
                depth: 1,
                ..StreamState::default()
            };
            sheet
                .handle_start(
                    QName::local(item),
                    ExpandedName::no_namespace(item),
                    &[Attribute {
                        name: QName::local(attribute),
                        expanded: ExpandedName::no_namespace(attribute),
                        value: value.as_str().into(),
                    }],
                    &[],
                    &names,
                    &mut state,
                )
                .expect("record attributes fit");
            let result = sheet.handle_start(
                QName::local(field),
                ExpandedName::no_namespace(field),
                &[],
                &[],
                &names,
                &mut state,
            );
            if extra == 0 {
                result.expect("exact record limit");
                assert_eq!(state.field, Some(0));
            } else {
                let error = result.expect_err("field name exceeds remaining record bytes");
                assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
                assert_eq!(
                    error.context(),
                    Some("streaming XSLT record exceeds 64 KiB")
                );
            }
        }
    }
}
