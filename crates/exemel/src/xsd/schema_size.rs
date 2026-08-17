use crate::Error;
use crate::dom::NodeSource;
use crate::event::Declaration;
use crate::sink::forward_event;
use crate::sink::{Sink, SinkAttr, SinkNs};
use crate::{stream::WriterOptions, writer::PushWriter};
use {crate::dom::Events, crate::dom::Navigator};

#[cfg(test)]
pub(super) fn mutation_source(variant: u8) -> impl Navigator {
    crate::dom::SourceDocument::new(mutation_test_document::SchemaProvider::new(variant))
        .expect("external document fixture")
}

fn plain_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

fn plain_value(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| (b' '..=b'~').contains(&byte) && !matches!(byte, b'&' | b'<' | b'>' | b'"'))
}

fn simple_attributes_size(node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>) -> Option<usize> {
    simple_attributes_size_from(node, 0)
}

fn simple_attributes_size_from(
    node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    mut size: usize,
) -> Option<usize> {
    let doc = node.document();
    let names = doc.interner();
    let element = node.as_element()?;
    for (index, current) in element.attributes().enumerate() {
        // Bound duplicate-name checks; larger attribute lists use the general writer.
        if index >= 16 {
            return None;
        }
        let name = current.raw_qname();
        let expanded = current.raw_expanded_name();
        let local = names.resolve(name.local);
        let value = current.value();
        if name.prefix.is_some() {
            return None;
        }
        if (
            // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "element.attributes yields validated AttributeRefs whose lexical and expanded local-name atoms are identical")]
            expanded.namespace.is_some() || name.local != expanded.local
        ) || local == "xmlns"
            || !plain_name(local)
            || !plain_value(&value)
        {
            return None;
        }
        for other in element.attributes().take(index) {
            if other.raw_qname().local == name.local {
                return None;
            }
        }
        size = simple_attribute_size(size, local.len(), value.len())?;
    }
    Some(size)
}

fn simple_attribute_size(
    size: usize,
    attribute_name_bytes: usize,
    attribute_value_bytes: usize,
) -> Option<usize> {
    let attribute_payload_bytes =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Both arguments are str lengths, each at most isize::MAX. Their sum is at most usize::MAX - 1 and this checked addition cannot fail.")]
        attribute_name_bytes.checked_add(attribute_value_bytes)?;
    let attribute_with_overhead = attribute_payload_bytes.checked_add(4)?;
    let size = size.checked_add(attribute_with_overhead)?;
    Some(size)
}

#[inline]
fn element_start_size(mut size: usize, prefix_bytes: usize, local: &str) -> Option<usize> {
    size = size.checked_add(1 + prefix_bytes + local.len())?;
    Some(size)
}

#[inline]
fn element_attributes_size(
    mut size: usize,
    node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
) -> Option<usize> {
    size = size.checked_add(simple_attributes_size(node)?)?;
    Some(size)
}

#[inline]
fn element_content_start_size(mut size: usize) -> Option<usize> {
    size = size.checked_add(1)?;
    Some(size)
}

#[inline]
fn empty_element_size(mut size: usize, prefix_bytes: usize, local: &str) -> Option<usize> {
    size = size.checked_add(4 + prefix_bytes + local.len())?;
    Some(size)
}

#[inline]
fn text_size(mut size: usize, value: &str) -> Option<usize> {
    size = size.checked_add(value.len())?;
    Some(size)
}

#[inline]
fn element_end_size(
    mut size: usize,
    prefix_bytes: usize,
    node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
) -> Option<usize> {
    let names = node.document().interner();
    size = size.checked_add(3 + prefix_bytes + names.resolve(node.raw_qname()?.local).len())?;
    Some(size)
}

// Count ordinary single-namespace schemas without constructing events or writer buffers.
// Anything requiring escaping, namespace repair, or other XML events uses the writer below.
fn simple_schema_size(doc: &(impl Navigator + ?Sized)) -> Option<usize> {
    let document = crate::dom::NodeRef::from_position(doc, doc.storage_root());
    let root = document.child_elements().next()?.as_node();
    if doc.declaration().is_some()
        || document.first_child() != Some(root)
        || root.next_sibling().is_some()
        || root.namespace_uri() != Some(super::XSD_NS)
        || root.local_name() != Some("schema")
    {
        return None;
    }
    let names = doc.interner();
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "child_elements yielded an ElementRef only after validating both lexical and expanded names.")]
    let root_name = root.raw_qname()?;
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "child_elements yielded an ElementRef only after validating both lexical and expanded names.")]
    let root_expanded = root.raw_expanded_name()?;
    let prefix = root_name.prefix.map(|prefix| names.resolve(prefix));
    if prefix.is_some_and(|prefix| !plain_name(prefix) || prefix == "xml" || prefix == "xmlns") {
        return None;
    }
    let mut namespaces =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "root is the as_node view of a validated ElementRef from child_elements.")]
        root.as_element()?.namespaces();
    let namespace = namespaces.next()?;
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "namespaces yields NamespaceRef only after as_namespace verified its binding exists.")]
    let (declared_prefix, uri) = namespace.as_node().raw_namespace_binding()?;
    if declared_prefix != root_name.prefix
        || Some(uri) != root_expanded.namespace
        || namespaces.next().is_some()
    {
        return None;
    }
    let prefix_bytes = prefix.map_or(0, |prefix| prefix.len() + 1);
    let header = match prefix {
        Some(prefix) => 10 + prefix.len(),
        None => 9,
    };
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The namespace is the fixed XSD URI and header contains at most one str length, bounded by isize::MAX, plus ten; their sum cannot overflow usize.")]
    let size = names.resolve(uri).len().checked_add(header)?;
    #[cfg(test)]
    let size = tests::take_size_seed().unwrap_or(size);
    let mut size = size;
    let mut node = root;
    loop {
        match node.kind() {
            crate::NodeKind::Element => {
                let name = node.raw_qname()?;
                let expanded = node.raw_expanded_name()?;
                let local = names.resolve(name.local);
                if (
                    // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "The root is a validated ElementRef. For descendants a lexical/expanded local-name mismatch also makes the later as_element()? return None, so both paths reject the fast size calculation.")]
                    name.prefix != root_name.prefix || name.local != expanded.local
                ) || expanded.namespace != root_expanded.namespace
                    || !plain_name(local)
                    || (node != root &&
                        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "This branch follows the Element kind and matching lexical/expanded-name checks, which make as_element succeed.")]
                        node.as_element()?.namespaces().next().is_some())
                {
                    return None;
                }
                size = element_start_size(size, prefix_bytes, local)?;
                size = element_attributes_size(size, node)?;
                if let Some(child) = node.first_child() {
                    size = element_content_start_size(size)?;
                    // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Traversal must descend before continuing at a nonempty element.")]
                    node = child;
                    continue;
                }
                size = empty_element_size(size, prefix_bytes, local)?;
            }
            crate::NodeKind::Text => {
                let value = node.string_value();
                if value.is_empty()
                    || !value.bytes().all(|byte| {
                        matches!(byte, b'\n' | b'\t')
                            || ((b' '..=b'~').contains(&byte)
                                && !matches!(byte, b'&' | b'<' | b'>'))
                    })
                {
                    return None;
                }
                size = text_size(size, &value)?;
            }
            _ => return None,
        }
        loop {
            if node == root {
                return Some(size);
            }
            if let Some(sibling) = node.next_sibling() {
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Traversal must advance to the next sibling.")]
                node = sibling;
                break;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Traversal must ascend after the last sibling.")]
            node = node.parent()?;
            size = element_end_size(size, prefix_bytes, node)?;
        }
    }
}

struct CountingSink {
    writer: PushWriter,
    bytes: usize,
    limit: usize,
    exceeded: bool,
}

impl CountingSink {
    fn reserve_input(&mut self, raw_bytes: usize) -> Result<(), Error> {
        if raw_bytes > self.limit.saturating_sub(self.bytes) {
            self.exceeded = true;
            return Err(Error::resource_limit(crate::Position::START)
                .with_context("serialized schema size limit exceeded"));
        }
        Ok(())
    }

    fn emit(&mut self, f: impl FnOnce(&mut PushWriter) -> Result<(), Error>) -> Result<(), Error> {
        f(&mut self.writer)?;
        self.reserve_input(self.writer.pending().len())?;
        self.bytes += self.writer.pending().len();
        self.writer.clear_pending();
        Ok(())
    }
}

impl Sink for CountingSink {
    type Error = Error;

    fn start_document(&mut self, declaration: Option<&Declaration>) -> Result<(), Error> {
        self.emit(|writer| writer.start_document(declaration))
    }

    fn doctype(
        &mut self,
        name: &str,
        public_id: Option<&str>,
        system_id: Option<&str>,
    ) -> Result<(), Error> {
        self.reserve_input(
            name.len()
                .saturating_add(public_id.map_or(0, str::len))
                .saturating_add(system_id.map_or(0, str::len)),
        )?;
        self.emit(|writer| writer.doctype(name, public_id, system_id))
    }

    fn start_element(
        &mut self,
        prefix: Option<&str>,
        local: &str,
        attributes: &[SinkAttr<'_>],
        namespaces: &[SinkNs<'_>],
    ) -> Result<(), Error> {
        let raw_bytes = attributes.iter().fold(local.len(), |size, attr| {
            size.saturating_add(attr.value.len())
        });
        let raw_bytes = namespaces
            .iter()
            .fold(raw_bytes, |size, ns| size.saturating_add(ns.uri.len()));
        self.reserve_input(raw_bytes)?;
        self.emit(|writer| writer.start_element(prefix, local, attributes, namespaces))
    }

    fn end_element(&mut self, prefix: Option<&str>, local: &str) -> Result<(), Error> {
        self.emit(|writer| writer.end_element(prefix, local))
    }

    fn text(&mut self, text: &str) -> Result<(), Error> {
        self.reserve_input(text.len())?;
        let mut remaining = text;
        loop {
            let mut end = remaining.len().min(
                // #[gamma::skip(literal.int_to_zero, literal.int_to_one, tag="timeout", reason="A zero chunk or a one-byte chunk before a multibyte character prevents text progress.")]
                // #[gamma::skip(literal.int_increment, literal.int_decrement, tag="equivalent", reason="Either neighboring positive chunk cap still leaves room for every UTF-8 code point; boundary repair and repeated emission retain the complete identical text and serialized size.")]
                4096,
            );
            while !remaining.is_char_boundary(end) {
                // #[gamma::skip(stmt.delete_assign, tag="timeout", reason="The UTF-8 boundary search must advance to a character boundary.")]
                // #[gamma::skip(assign.sub_to_add, tag="equivalent", reason="A non-boundary end is strictly before the valid string's end; moving forward reaches the next UTF-8 boundary within three bytes, preserving progress and the complete text just as the preceding boundary does.")]
                end -=
                    // #[gamma::skip(literal.int_decrement, tag="timeout", reason="Subtracting zero never reaches the UTF-8 boundary.")]
                    // #[gamma::skip(literal.int_increment, tag="timeout", reason="The recorded Dec10 23:25 timeout subtracts two during UTF-8 boundary repair; an odd split in a run of two-byte code points never reaches an even boundary.")]
                    1;
            }
            let (chunk, rest) = remaining.split_at(end);
            self.emit(|writer| writer.text(chunk))?;
            remaining = rest;
            if
            // #[gamma::skip(cond.negate, cond.always_false, tag="timeout", reason="6208b17e61e0/dacc3546c1d6: exhausted text must terminate; otherwise empty chunks repeat indefinitely.")]
            remaining.is_empty() {
                // #[gamma::skip(loop.delete_break, loop.break_to_continue, tag="timeout", reason="49a4ae113021/99982800e58b: repeating exhausted text emits empty chunks indefinitely.")]
                break;
            }
        }
        Ok(())
    }

    fn cdata(&mut self, text: &str) -> Result<(), Error> {
        self.reserve_input(text.len())?;
        self.emit(|writer| writer.cdata(text))
    }

    fn comment(&mut self, text: &str) -> Result<(), Error> {
        self.reserve_input(text.len())?;
        self.emit(|writer| writer.comment(text))
    }

    fn processing_instruction(&mut self, target: &str, data: &str) -> Result<(), Error> {
        self.reserve_input(target.len().saturating_add(data.len()))?;
        self.emit(|writer| writer.processing_instruction(target, data))
    }

    fn end_document(&mut self) -> Result<(), Error> {
        self.emit(PushWriter::end_document)
    }
}

pub(super) fn serialized_size(
    doc: &(impl Navigator + ?Sized),
    limit: usize,
) -> Result<Option<usize>, Error> {
    if let Some(size) = simple_schema_size(doc) {
        return Ok((size <= limit).then_some(size));
    }
    #[cfg(test)]
    tests::record_serialization_fallback();
    let mut sink = CountingSink {
        writer: PushWriter::with_options(
            &WriterOptions::default().with_write_declaration(doc.declaration().is_some()),
        ),
        bytes: 0,
        limit,
        exceeded: false,
    };
    let mut reader = Events::new(crate::dom::NodeRef::from_position(doc, doc.storage_root()));
    let result = (|| {
        while let Some(event) = reader.next_raw_event() {
            let event = event?;
            forward_event(&event, reader.interner(), &mut sink)?;
        }
        Ok(())
    })();
    match result {
        Ok(()) => Ok(Some(sink.bytes)),
        Err(_) if sink.exceeded => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
use super::schema_size_mutation_provider as mutation_test_document;

#[cfg(test)]
mod tests {
    #![expect(clippy::format_collect, reason = "compact generated schema fixtures")]
    #![expect(clippy::unwrap_used, reason = "test code")]
    use super::{serialized_size, simple_schema_size};
    #[cfg(feature = "readwrite-dom")]
    use crate::dom::Document;
    #[cfg(not(feature = "readwrite-dom"))]
    use crate::dom::ReadOnlyDocument as Document;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;
    use alloc::string::{String, ToString};
    use core::cell::Cell;
    use core::str;

    #[test]
    fn zero_dec11_attribute_accumulation_propagates_overflow_without_large_strings() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r a='v'/>",
        ))
        .expect("document");
        let root = document.document_element().expect("root").as_node();
        assert_eq!(
            super::simple_attributes_size_from(root, usize::MAX - 6),
            Some(usize::MAX)
        );
        assert_eq!(
            super::simple_attributes_size_from(root, usize::MAX - 5),
            None
        );
        assert_eq!(super::simple_attributes_size(root), Some(6));
    }

    #[test]
    fn campaign_ascii_schema_shortcuts_cover_initial_names_and_printable_edges() {
        for name in ["_", "_name", "a9-_."] {
            assert!(super::plain_name(name), "{name:?}");
        }
        for name in ["", "0a", "-a", ".a", "a:b", "é"] {
            assert!(!super::plain_name(name), "{name:?}");
        }
        assert!(super::plain_value(" ~xyz{|}"));
        for value in ["\0", "\u{1f}", "\u{7f}", "é", "&", "<", ">", "\""] {
            assert!(!super::plain_value(value), "{value:?}");
        }
    }

    #[test]
    fn campaign_attribute_size_checks_overhead_and_accumulated_overflow() {
        assert_eq!(super::simple_attribute_size(7, 3, 5), Some(19));
        assert_eq!(super::simple_attribute_size(usize::MAX - 3, 1, 0), None);
        assert_eq!(
            super::simple_attribute_size(0, isize::MAX as usize, isize::MAX as usize),
            None,
        );
    }

    fn campaign_counting_sink(limit: usize) -> super::CountingSink {
        super::CountingSink {
            writer: super::PushWriter::with_options(
                &super::WriterOptions::default().with_write_declaration(false),
            ),
            bytes: 0,
            limit,
            exceeded: false,
        }
    }

    #[test]
    fn dec10_counting_sink_raw_admission_precedes_writer_materialization() {
        use crate::sink::Sink;
        for kind in 0..3 {
            for value in ["", "a", "ordinary text", "é日"] {
                let raw = value.len() + if kind == 2 { "target".len() } else { 0 };
                for limit in [raw.saturating_sub(1), raw] {
                    let mut sink = campaign_counting_sink(limit);
                    let result = match kind {
                        0 => sink.cdata(value),
                        1 => sink.comment(value),
                        _ => sink.processing_instruction("target", value),
                    };
                    assert!(result.is_err(), "markup overhead must exceed raw budget");
                    assert!(sink.exceeded);
                    assert_eq!(
                        sink.writer.pending().is_empty(),
                        limit < raw,
                        "kind={kind}, value={value:?}, limit={limit}",
                    );
                }
            }
        }
    }

    #[test]
    fn dec10_counting_sink_unicode_chunks_and_empty_text_keep_serialized_size() {
        use crate::sink::Sink;
        for prefix in [4093, 4094, 4095, 4096, 4097] {
            let text = format!("{}日本語]]>tail", "a".repeat(prefix));
            let expected = 7 + prefix + "日本語]]&gt;tail".len();
            let mut sink = campaign_counting_sink(expected);
            sink.start_element(None, "r", &[], &[]).expect("start");
            sink.text(&text).expect("UTF-8 chunk boundaries");
            sink.end_element(None, "r").expect("end");
            sink.end_document().expect("complete");
            assert_eq!(sink.bytes, expected);
        }
        let text = format!("a{}", "é".repeat(3000));
        let mut sink = campaign_counting_sink(7 + text.len());
        sink.start_element(None, "r", &[], &[]).expect("start");
        sink.text(&text).expect("boundary repair must make progress even when all nearby boundaries have the same parity");
        sink.end_element(None, "r").expect("end");
        sink.end_document().expect("complete");
        assert_eq!(sink.bytes, 7 + text.len());
        let mut sink = campaign_counting_sink(100);
        sink.start_element(None, "r", &[], &[]).expect("start");
        sink.text("").expect("empty text closes the start tag");
        assert_eq!(sink.bytes, 3);
        sink.end_element(None, "r").expect("end");
        sink.end_document().expect("complete");
        assert_eq!(sink.bytes, 7);
    }

    #[test]
    fn dec10_counting_sink_declarations_finalization_and_bad_events_propagate() {
        use crate::sink::Sink;
        let declaration = crate::event::Declaration {
            version: Some("1.0".into()),
            encoding: None,
            standalone: Some(true),
        };
        let mut writer = super::PushWriter::with_options(
            &super::WriterOptions::default().with_write_declaration(true),
        );
        writer
            .start_document(Some(&declaration))
            .expect("declaration");
        let expected = writer.pending().len();
        assert!(
            str::from_utf8(writer.pending())
                .expect("UTF-8")
                .contains("standalone")
        );
        let mut sink = campaign_counting_sink(1000);
        sink.writer = super::PushWriter::with_options(
            &super::WriterOptions::default().with_write_declaration(true),
        );
        sink.start_document(Some(&declaration))
            .expect("count declaration");
        assert_eq!(sink.bytes, expected);
        let mut sink = campaign_counting_sink(1000);
        sink.start_element(None, "r", &[], &[]).expect("open root");
        sink.end_document()
            .expect_err("an unclosed root must not silently finish");
        let exhausted = super::mutation_source(27);
        let error = serialized_size(&exhausted, usize::MAX)
            .expect_err("namespace repair must report exhausted generated prefixes");
        assert!(error.context().unwrap_or("").contains("ns0 to ns63"));
    }

    #[test]
    fn campaign_counting_sink_preserves_empty_text_and_exact_raw_byte_limits() {
        use crate::sink::Sink;

        let mut sink = campaign_counting_sink(1);
        sink.text(" ").expect("exact text byte limit");
        assert_eq!(sink.bytes, 1);
        let mut sink = campaign_counting_sink(0);
        let error = sink.text("x").expect_err("raw byte limit");
        assert!(
            error
                .to_string()
                .contains("serialized schema size limit exceeded")
        );
        assert!(sink.exceeded);
        assert_eq!(sink.writer.pending(), b"");

        let mut sink = campaign_counting_sink(100);
        sink.start_element(None, "r", &[], &[]).expect("start");
        sink.text("").expect("empty text");
        sink.end_element(None, "r").expect("end");
        sink.end_document().expect("document");
        assert_eq!(sink.bytes, "<r></r>".len());

        let text = "&".repeat(5000);
        let mut sink = campaign_counting_sink(10_000);
        sink.start_element(None, "r", &[], &[]).expect("start");
        sink.text(&text).expect_err("escaped text exceeds limit");
        assert!(sink.exceeded);
        assert!(sink.writer.pending().len() < "&amp;".len() * text.len());
    }

    #[test]
    fn campaign_counting_sink_preserves_doctype_ids_and_malformed_name_errors() {
        use crate::sink::Sink;

        let mut sink = campaign_counting_sink(1000);
        sink.doctype("r", Some("public-id"), Some("system-id"))
            .expect("doctype");
        assert_eq!(
            sink.bytes,
            "<!DOCTYPE r PUBLIC \"public-id\" \"system-id\">\n".len()
        );
        let mut sink = campaign_counting_sink(0);
        sink.doctype("", None, None)
            .expect_err("missing doctype name");
        assert!(!sink.exceeded);
        let mut sink = campaign_counting_sink(0);
        sink.start_element(None, "", &[], &[])
            .expect_err("missing element name");
        assert!(!sink.exceeded);
    }

    #[test]
    fn campaign_serialized_size_returns_namespace_repair_errors_without_panicking() {
        let document =
            crate::dom::SourceDocument::new(super::mutation_test_document::SchemaProvider::new(21))
                .expect("external document");
        serialized_size(&document, usize::MAX).expect_err("invalid namespace");
    }

    std::thread_local! {
        static SIZE_SEED: Cell<Option<usize>> = const { Cell::new(None) };
        static SERIALIZATION_FALLBACKS: Cell<usize> = const { Cell::new(0) };
    }

    pub(super) fn record_serialization_fallback() {
        SERIALIZATION_FALLBACKS.with(|count| count.set(count.get() + 1));
    }

    #[test]
    fn campaign_plain_schema_size_avoids_writer_allocation_even_over_limit() {
        let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"></xs:element></xs:schema>"#;
        let document =
            Document::parse(crate::stream::adapters::StringEventReader::from_str(xml)).unwrap();
        SERIALIZATION_FALLBACKS.with(|count| count.set(0));
        assert_eq!(
            serialized_size(&document, usize::MAX).unwrap(),
            Some(xml.len())
        );
        assert_eq!(serialized_size(&document, 0).unwrap(), None);
        assert_eq!(SERIALIZATION_FALLBACKS.with(Cell::get), 0);
    }

    pub(super) fn take_size_seed() -> Option<usize> {
        SIZE_SEED.with(Cell::take)
    }

    #[test]
    fn latest_size_overflows_propagate_without_allocating_huge_documents() {
        let opening = super::element_start_size(0, 3, "schema").unwrap();
        let content = super::element_content_start_size(0).unwrap();
        for (xml, accumulated) in [
            (
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
                usize::MAX,
            ),
            (
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element/></xs:schema>"#,
                usize::MAX - opening,
            ),
            (
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
                usize::MAX - opening,
            ),
            (
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">text</xs:schema>"#,
                usize::MAX - opening - content - 1,
            ),
        ] {
            let document =
                Document::parse(crate::stream::adapters::StringEventReader::from_str(xml)).unwrap();
            SIZE_SEED.with(|seed| seed.set(Some(accumulated)));
            assert_eq!(simple_schema_size(&document), None);
            assert_eq!(SIZE_SEED.with(Cell::get), None);
        }
    }

    #[test]
    fn latest_attribute_fast_path_rejects_external_metadata_and_bounds_duplicates() {
        use super::mutation_test_document::SchemaProvider;
        use crate::dom::SourceDocument;
        for variant in [14, 15, 17, 18, 19] {
            let source = SourceDocument::new(SchemaProvider::new(variant)).unwrap();
            let root = crate::dom::NodeRef::from_position(&source, 1);
            assert_eq!(
                super::simple_attributes_size(root),
                None,
                "variant {variant}"
            );
        }
        let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        assert_eq!(super::simple_attributes_size(doc.root().as_node()), None);
        for count in [15, 16, 17] {
            let attributes = (0..count)
                .map(|index| format!(" a{index}='v'"))
                .collect::<String>();
            let xml = format!("<r{attributes}/>");
            let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            let root = doc.root().as_node().child_elements().next().unwrap();
            let expected = attributes.len();
            assert_eq!(
                super::simple_attributes_size(root.as_node()),
                (count <= 16).then_some(expected)
            );
        }
    }

    #[test]
    fn mutation_size_components_reject_overflow_without_panicking() {
        use super::mutation_test_document::SchemaProvider;
        use super::{
            element_attributes_size, element_content_start_size, element_end_size,
            element_start_size, empty_element_size, text_size,
        };
        use crate::dom::SourceDocument;
        let source = SourceDocument::new(SchemaProvider::new(13)).unwrap();
        let root = crate::dom::NodeRef::from_position(&source, 1);
        for (result, expected) in [
            (
                element_start_size(usize::MAX - 10, 3, "schema"),
                Some(usize::MAX),
            ),
            (element_start_size(usize::MAX - 9, 3, "schema"), None),
            (
                element_attributes_size(usize::MAX - 6, root),
                Some(usize::MAX),
            ),
            (element_attributes_size(usize::MAX - 5, root), None),
            (element_content_start_size(usize::MAX - 1), Some(usize::MAX)),
            (element_content_start_size(usize::MAX), None),
            (
                empty_element_size(usize::MAX - 13, 3, "schema"),
                Some(usize::MAX),
            ),
            (empty_element_size(usize::MAX - 12, 3, "schema"), None),
            (text_size(usize::MAX - 3, "abc"), Some(usize::MAX)),
            (text_size(usize::MAX - 2, "abc"), None),
            (element_end_size(usize::MAX - 12, 3, root), Some(usize::MAX)),
            (element_end_size(usize::MAX - 11, 3, root), None),
        ] {
            assert_eq!(result, expected);
        }
    }

    #[test]
    fn mutation_external_names_and_bindings_decline_the_fast_size_path() {
        use super::mutation_test_document::SchemaProvider;
        use crate::dom::SourceDocument;
        for variant in 0..9 {
            let source = SourceDocument::new(SchemaProvider::new(variant)).unwrap();
            assert_eq!(simple_schema_size(&source), None, "variant {variant}");
        }
    }

    #[test]
    fn mutation_external_inconsistent_names_and_empty_text_use_the_writer() {
        use super::mutation_test_document::SchemaProvider;
        use crate::dom::SourceDocument;
        for variant in 10..13 {
            let source = SourceDocument::new(SchemaProvider::new(variant)).unwrap();
            assert_eq!(simple_schema_size(&source), None, "variant {variant}");
            if variant == 12 {
                let mut writer = super::PushWriter::with_options(
                    &super::WriterOptions::default().with_write_declaration(false),
                );
                let mut events = super::Events::new(crate::dom::NodeRef::from_position(&source, 0));
                while let Some(event) = events.next_raw_event() {
                    super::forward_event(&event.unwrap(), events.interner(), &mut writer).unwrap();
                }
                let expected = writer.pending().len();
                assert_eq!(serialized_size(&source, expected).unwrap(), Some(expected));
                assert_eq!(serialized_size(&source, expected - 1).unwrap(), None);
            }
        }
    }

    #[test]
    fn counts_the_same_bytes_as_document_serialization() {
        for xml in [
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
            r#"<?xml version="1.0"?><xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:annotation><xs:documentation>A &amp; B</xs:documentation></xs:annotation></xs:schema>"#,
        ] {
            let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
            let expected = doc.to_xml_string().unwrap().len();
            assert_eq!(serialized_size(&doc, usize::MAX).unwrap(), Some(expected));
            assert_eq!(serialized_size(&doc, expected).unwrap(), Some(expected));
            assert_eq!(serialized_size(&doc, expected - 1).unwrap(), None);
        }
    }

    #[test]
    fn simple_schemas_match_serialization_at_each_budget_boundary() {
        for xml in [
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
            r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"><element name="root" type="string"/></schema>"#,
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:include schemaLocation="module-1.xsd"/><xs:simpleType name="T1"><xs:restriction base="xs:string"/></xs:simpleType></xs:schema>"#,
            "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">\n\t<xs:annotation><xs:documentation>text \"and quotes\"</xs:documentation></xs:annotation>\n</xs:schema>",
            "<schema xmlns=\"http://www.w3.org/2001/XMLSchema\"> ~xyz{|}</schema>",
        ] {
            let document = Document::parse(StringEventReader::from_str(xml)).unwrap();
            let expected = document.to_xml_string().unwrap().len();
            assert_eq!(simple_schema_size(&document), Some(expected), "{xml}");
            for limit in [0, expected - 1, expected, expected + 1, usize::MAX] {
                assert_eq!(
                    serialized_size(&document, limit).unwrap(),
                    (expected <= limit).then_some(expected),
                    "{xml}: limit {limit}"
                );
            }
        }
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn simple_size_rejects_text_that_the_writer_must_normalize_or_escape() {
        use crate::dom::Document;

        for text in ["\r", "\u{1f}", "\u{7f}", "é", "<", "&", ">"] {
            let mut document = Document::parse(StringEventReader::from_str(
                r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"/>"#,
            ))
            .unwrap();
            let root = document.document_element().unwrap().handle();
            document
                .edit_element(root)
                .unwrap()
                .append_text(text)
                .unwrap();
            assert_eq!(simple_schema_size(&document), None, "{text:?}");
        }
    }

    #[test]
    fn complex_xml_uses_the_general_serializer_without_changing_byte_budgets() {
        for xml in [
            r#"<xs:element xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
            r#"<schema xmlns="urn:not-xsd"/>"#,
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/><!-- trailing -->"#,
            r#"<?xml version="1.0"?><xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="A&amp;B"/></xs:schema>"#,
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="é"/></xs:schema>"#,
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:q="urn:other"/>"#,
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:annotation xmlns:q="urn:other"/></xs:schema>"#,
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:annotation xml:lang="en"/></xs:schema>"#,
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:annotation><!--comment--><?pi data?><xs:documentation><![CDATA[raw]]></xs:documentation></xs:annotation></xs:schema>"#,
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:annotation><xs:documentation>A &amp; B</xs:documentation></xs:annotation></xs:schema>"#,
            r#"<!DOCTYPE xs:schema><xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
            r#"<é:schema xmlns:é="http://www.w3.org/2001/XMLSchema"/>"#,
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" a0="" a1="" a2="" a3="" a4="" a5="" a6="" a7="" a8="" a9="" a10="" a11="" a12="" a13="" a14="" a15="" a16=""/>"#,
        ] {
            let document = Document::parse(StringEventReader::from_str(xml)).unwrap();
            let expected = document.to_xml_string().unwrap().len();
            assert_eq!(simple_schema_size(&document), None, "{xml}");
            assert_eq!(
                serialized_size(&document, expected).unwrap(),
                Some(expected),
                "{xml}"
            );
            assert_eq!(serialized_size(&document, expected - 1).unwrap(), None);
            assert_eq!(serialized_size(&document, 0).unwrap(), None);
        }
    }

    #[test]
    #[cfg(feature = "readwrite-dom")]
    fn general_counting_preserves_empty_text_and_multibyte_chunk_boundaries() {
        use crate::dom::Document;
        let text = format!("{}😀", "a".repeat(4094));
        let mut document = Document::parse(
            StringEventReader::from_str(
                &format!(
                    r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:annotation><xs:documentation>{text}</xs:documentation></xs:annotation></xs:schema>"#
                ),
            ),
        )
        .unwrap();
        let empty = document.create_text("").unwrap().into_handle();
        let root = document.document_element().unwrap().handle();
        document
            .edit_element(root)
            .unwrap()
            .append_child(empty)
            .unwrap();
        let expected = document.to_xml_string().unwrap().len();
        assert_eq!(simple_schema_size(&document), None);
        assert_eq!(
            serialized_size(&document, expected).unwrap(),
            Some(expected)
        );
        assert_eq!(serialized_size(&document, expected - 1).unwrap(), None);
    }

    #[cfg(feature = "readonly-dom")]
    #[test]
    fn counts_read_only_navigators_with_declarations_and_non_schema_content() {
        let xml = r#"<?xml version="1.0"?>
            <xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                <!-- retained comment --><?retained instruction?>
                <xs:annotation><xs:documentation><![CDATA[A & B]]>café</xs:documentation></xs:annotation>
            </xs:schema>"#;
        let mutable = Document::parse(StringEventReader::from_str(xml)).unwrap();
        let compact =
            crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
        let size = mutable.to_xml_string().unwrap().len();
        assert_eq!(serialized_size(&compact, usize::MAX).unwrap(), Some(size));
        assert_eq!(serialized_size(&compact, size).unwrap(), Some(size));
        assert_eq!(serialized_size(&compact, size - 1).unwrap(), None);
    }
}
