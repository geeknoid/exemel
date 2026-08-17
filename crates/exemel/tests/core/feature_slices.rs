//! One integration test per opt-in façade feature, each reaching through the re-exported module.
//!
//! Each test is gated on the feature that provides its module and calls through the corresponding
//! `pub use`. The component crates test behavior; this suite verifies that every façade path exists
//! and resolves in its intended feature slice.
#![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]

use core::error::Error;
#[cfg(all(feature = "derive", feature = "readwrite-dom"))]
use core::fmt;
#[cfg(feature = "catalog")]
use exemel::Catalog;
use exemel::ErrorCategory;
#[cfg(all(feature = "derive", feature = "readwrite-dom"))]
use exemel::Position;
#[cfg(feature = "internal-bench")]
use exemel::bench_core;
#[cfg(feature = "internal-bench")]
use exemel::bench_reader;
#[cfg(feature = "internal-bench")]
use exemel::bench_writer;
#[cfg(all(
    feature = "c14n",
    any(feature = "readonly-dom", feature = "readwrite-dom")
))]
use exemel::c14n::CanonicalizationEngine;
#[cfg(all(
    feature = "c14n",
    any(feature = "readonly-dom", feature = "readwrite-dom")
))]
use exemel::c14n::EventCanonicalizer;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
#[cfg(feature = "readonly-dom")]
use exemel::dom::NodeAccessError;
use exemel::model::EventKind;
#[cfg(feature = "schematron")]
use exemel::schematron;
#[cfg(feature = "schematron")]
use exemel::schematron::Schematron;
#[cfg(feature = "schematron")]
use exemel::schematron::ValidationItem;
use exemel::serialization;
use exemel::serialization::ParseValueError;
#[cfg(feature = "std")]
use exemel::serialization::ReadOptions;
#[cfg(all(feature = "derive", feature = "std"))]
use exemel::serialization::ToXmlEvents;
#[cfg(all(
    feature = "c14n",
    any(feature = "readonly-dom", feature = "readwrite-dom")
))]
use exemel::stream::ByteReader;
#[cfg(all(
    feature = "c14n",
    any(feature = "readonly-dom", feature = "readwrite-dom")
))]
use exemel::stream::ReaderItem;
#[cfg(all(
    feature = "c14n",
    any(feature = "readonly-dom", feature = "readwrite-dom")
))]
use exemel::stream::ReaderItems;
use exemel::stream::WriterOptions;
use exemel::stream::adapters::BytesWriter;
#[cfg(feature = "readwrite-dom")]
use exemel::stream::adapters::EventReader;
#[cfg(all(feature = "derive", feature = "std"))]
use exemel::stream::adapters::IoEventReader;
#[cfg(all(feature = "derive", feature = "std"))]
use exemel::stream::adapters::IoEventWriter;
use exemel::stream::adapters::StringEventReader;
#[cfg(all(
    feature = "xpath",
    any(feature = "readonly-dom", feature = "readwrite-dom")
))]
use exemel::xpath::XPath;
#[cfg(feature = "xsd")]
use exemel::xsd;
#[cfg(feature = "xsd")]
use exemel::xsd::Schema;
#[cfg(feature = "xslt")]
use exemel::xslt;
#[cfg(feature = "xslt")]
use exemel::xslt::Stylesheet;
#[cfg(feature = "xslt")]
use exemel::xslt::TransformationItem;

#[cfg(feature = "dsig")]
use crate::dsig_crypto;

#[test]
fn baseline_reads_writes_and_maps_xml_events() -> Result<(), Box<dyn Error>> {
    use bytesbuf::mem::GlobalPool;
    use exemel::model::EventKind;
    use exemel::serialization::FromXmlEvents;
    use exemel::stream::WriterOptions;
    use exemel::stream::adapters::{BytesWriter, StringEventReader};

    let input = "<message>A &amp; B</message>";
    let memory = GlobalPool::new();
    let options = WriterOptions::new().with_write_declaration(false);
    let mut writer = BytesWriter::with_options(options, &memory);
    let mut reader = StringEventReader::from_str(input);
    let mut text = String::new();
    while let Some(event) = reader.next_event() {
        let event = event?;
        if let EventKind::Text(value) = event.kind() {
            text.push_str(value);
        }
        writer.push(&event)?;
    }
    assert_eq!(text, "A & B");
    assert_eq!(writer.finish_string()?, input);
    assert_eq!(u32::from_xml_str("<count>42</count>")?, 42);
    Ok(())
}

#[test]
#[expect(
    clippy::bool_assert_comparison,
    clippy::assertions_on_result_states,
    reason = "lexical conversion assertions"
)]
fn lexical_values_preserve_text_and_parse_specials() {
    use exemel::serialization::FromXmlValue;

    assert_eq!(String::parse_xml_value(" a & b ").unwrap(), " a & b ");
    assert_eq!(char::parse_xml_value(" ").unwrap(), ' ');
    assert!(
        char::parse_xml_value("ab")
            .unwrap_err()
            .is_invalid_character()
    );
    assert!(
        char::parse_xml_value("")
            .unwrap_err()
            .is_invalid_character()
    );
    assert_eq!(bool::parse_xml_value(" 0 ").unwrap(), false);
    assert_eq!(f32::parse_xml_value("INF").unwrap(), f32::INFINITY);
    assert_eq!(f64::parse_xml_value(" -INF ").unwrap(), f64::NEG_INFINITY);
    assert!(f64::parse_xml_value("NaN").unwrap().is_nan());
    assert!(f64::parse_xml_value("inf").is_err());
    assert!(f64::parse_xml_value("nan").is_err());
    assert!(f64::parse_xml_value("bad").unwrap_err().is_invalid_float());
}

#[test]
fn serialization_scalar_conversions_are_available_without_dom() {
    use exemel::serialization::{FromXmlValue, ParseValueError, ToXmlValue};

    let value = u32::parse_xml_value(" 42 ").unwrap();
    assert_eq!(value.xml_value().to_string(), "42");
    assert!(bool::parse_xml_value("1").unwrap());
    assert_eq!(f64::INFINITY.xml_value().to_string(), "INF");
    let error: ParseValueError = u32::parse_xml_value("not an integer").unwrap_err();
    assert!(error.is_invalid_integer());
    let custom = ParseValueError::custom("unknown domain value");
    assert_eq!(custom.to_string(), "unknown domain value");
    assert_eq!(custom, custom.clone());
    assert!(!custom.is_invalid_bool());
    assert!(!custom.is_invalid_integer());
    assert!(!custom.is_invalid_float());
    assert!(!custom.is_invalid_character());
    assert!(Error::source(&custom).is_none());
}

#[cfg(feature = "readwrite-dom")]
fn parse_document(input: impl AsRef<str>) -> exemel::Result<Document> {
    use exemel::dom::{ByteParser, ParserItem};
    let mut parser = ByteParser::new()?;
    let mut operation = parser.push(input.as_ref().as_bytes())?;
    assert!(operation.next_item().transpose()?.is_none());
    drop(operation);
    let mut operation = parser.finish()?;
    match operation.next_item().expect("completion")? {
        ParserItem::Complete(document) => Ok(document),
        _ => panic!("unexpected resource request"),
    }
}

#[cfg(all(
    not(feature = "readwrite-dom"),
    feature = "readonly-dom",
    any(feature = "xpath", feature = "c14n")
))]
fn parse_document(input: impl AsRef<str>) -> exemel::Result<exemel::dom::ReadOnlyDocument> {
    exemel::dom::ReadOnlyDocument::parse(StringEventReader::from_str(input.as_ref()))
}

#[test]
#[cfg(feature = "readwrite-dom")]
fn dom_slice_appends_events() {
    use exemel::dom::Document;

    let source = Document::parse(StringEventReader::from_str("<item>value</item>")).unwrap();
    let mut doc = Document::new().unwrap();
    doc.append_element("items")
        .unwrap()
        .append_events(source.events())
        .unwrap()
        .append_events(StringEventReader::from_str("<second/>"))
        .unwrap();
    assert_eq!(
        doc.to_xml_string().unwrap(),
        "<items><item>value</item><second></second></items>"
    );
    #[cfg(feature = "readonly-dom")]
    {
        let packed = exemel::dom::ReadOnlyDocument::from_document(&source).unwrap();
        let mut target = Document::new().unwrap();
        target.append_events(packed.events()).unwrap();
        assert_eq!(target.to_xml_string().unwrap(), "<item>value</item>");
    }
}

#[test]
#[cfg(feature = "readwrite-dom")]
fn dom_slice_exposes_events() {
    use exemel::dom::Document;
    use exemel::model::EventKind;

    fn count<'input>(mut reader: impl EventReader<'input>) -> usize {
        let mut count = 0;
        while let Some(event) = reader.next_event() {
            event.unwrap();
            count += 1;
        }
        count
    }

    let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let mut events = doc.events();
    assert!(matches!(
        events.next().unwrap().unwrap().kind(),
        EventKind::StartDocument { .. }
    ));
    let event = events.next().unwrap().unwrap();
    let EventKind::StartElement { name, .. } = event.kind() else {
        panic!("missing element");
    };
    assert_eq!(name.local, "r");
    drop(event);
    assert!(matches!(
        events.next().unwrap().unwrap().kind(),
        EventKind::EndElement { .. }
    ));
    assert!(matches!(
        events.next().unwrap().unwrap().kind(),
        EventKind::EndDocument
    ));
    assert!(events.next().is_none());
    assert_eq!(count(doc.document_element().unwrap().events()), 2);
    assert_eq!(count(doc.root().events()), 4);
    #[cfg(feature = "readonly-dom")]
    {
        let packed = exemel::dom::ReadOnlyDocument::from_document(&doc).unwrap();
        assert_eq!(count(packed.events()), 4);
        assert_eq!(count(packed.root().events()), 4);
        assert_eq!(count(packed.document_element().unwrap().events()), 2);
    }
}

#[test]
#[cfg(feature = "readwrite-dom")]
fn dom_slice_supports_fluent_construction() {
    use exemel::dom::Document;

    let mut doc = Document::new().unwrap();
    doc.append_element_with("items", |root| {
        for value in ["one", "two"] {
            root.append_element_with("item", |item| item.set_text(value))?;
        }
        root.set_attribute("count", "2")
    })
    .unwrap();
    assert_eq!(
        doc.to_xml_string().unwrap(),
        "<items count=\"2\"><item>one</item><item>two</item></items>"
    );
    #[cfg(feature = "readonly-dom")]
    {
        let packed = exemel::dom::ReadOnlyDocument::from_document(&doc).unwrap();
        assert_eq!(
            packed.to_xml_string().unwrap(),
            doc.to_xml_string().unwrap()
        );
    }
}

#[test]
#[cfg(feature = "readonly-dom")]
fn compact_slice_builds_documents() {
    use exemel::dom::{Navigator, ParserItem, ReadOnlyByteParser, ReadOnlyEventParser};
    use exemel::stream::{ByteReader, ReaderItem};

    let xml = "<r>é</r>";
    let mut bytes = ReadOnlyByteParser::new().unwrap();
    assert!(bytes.push(xml).unwrap().next_item().is_none());
    let mut completion = bytes.finish().unwrap();
    let ParserItem::Complete(document) = completion.next_item().unwrap().unwrap() else {
        panic!("unexpected request");
    };
    let expected = document.to_xml_string().unwrap();
    assert_eq!(Navigator::root(&document).string_value(), "é");
    let root = document.root().handle();
    assert_eq!(document.resolve_document(root).unwrap().handle(), root);
    let element = document.document_element().unwrap().handle();
    assert_eq!(
        document
            .resolve_element(element)
            .unwrap()
            .as_node()
            .string_value(),
        "é"
    );
    assert!(matches!(
        document.events().next().unwrap().unwrap().kind(),
        EventKind::StartDocument { .. }
    ));
    let other =
        exemel::dom::ReadOnlyDocument::parse(StringEventReader::from_str("<other/>")).unwrap();
    assert_eq!(
        other.resolve_element(element).unwrap_err(),
        NodeAccessError::InvalidHandle
    );

    let mut reader = ByteReader::new();
    let mut compact = ReadOnlyEventParser::new().unwrap();
    {
        let mut items = reader.push(xml).unwrap();
        while let Some(item) = items.next_item() {
            let ReaderItem::Event(event) = item.unwrap() else {
                panic!("unexpected resource");
            };
            compact.push(&event).unwrap();
        }
    }
    let mut items = reader.finish().unwrap();
    while let Some(item) = items.next_item() {
        let ReaderItem::Event(event) = item.unwrap() else {
            panic!("unexpected resource");
        };
        compact.push(&event).unwrap();
    }
    let ParserItem::Complete(document) = compact.finish().unwrap().next_item().unwrap().unwrap()
    else {
        panic!("unexpected request");
    };
    assert_eq!(document.to_xml_string().unwrap(), expected);
}

#[test]
fn model_foundations_are_always_available() {
    use exemel::model::{ExpandedName, NodeKind, QName, XmlName, XmlText};

    let local = String::from("tag");
    let name = QName::local(&local);
    let expanded = ExpandedName::local(&local);
    assert_eq!(name.to_string(), "tag");
    assert_eq!(expanded.local, "tag");
    assert_eq!(expanded.local.as_ptr(), local.as_ptr());
    assert_eq!(XmlName::new("tag").local, "tag");
    assert_eq!(XmlText::from("text").as_str(), "text");
    assert!(NodeKind::Text.is_character_data());
}

#[test]
#[cfg(feature = "internal-bench")]
fn benchmark_facades_call_their_underlying_helpers() {
    assert_eq!(
        bench_core::split_qname_validated("p:item"),
        Some((Some("p"), "item"))
    );
    assert_eq!(bench_core::collapse_xml_whitespace("  a \n b  "), "a b");
    assert_eq!(bench_core::decode_predefined_entity("amp"), Some('&'));

    assert_eq!(bench_reader::decode(b"<r/>").unwrap().as_ref(), "<r/>");
}

#[test]
#[cfg(feature = "internal-bench")]
fn benchmark_name_workloads_measure_every_input_name() {
    use exemel::bench_core::{
        AtomResolutionCorpus, ExpandedNameCorpus, QNameDisplayCorpus, intern_many, intern_scale,
    };
    use std::num::NonZeroUsize;

    let names = ["benchmark-first", "benchmark-second", "benchmark-first"].map(String::from);
    let initial = intern_many(&[]);
    assert_eq!(intern_scale(&[]), initial);
    assert_eq!(intern_many(&names), initial + 2);
    assert_eq!(intern_scale(&names), initial + 2);
    for count in [0, 3, 121] {
        assert_eq!(ExpandedNameCorpus::new(count).run(), count);
        assert_eq!(
            QNameDisplayCorpus::new(count).run(),
            (0..count)
                .map(|index| format!("ns{}:local{index}", index % 10).len())
                .sum::<usize>()
        );
        assert_eq!(
            AtomResolutionCorpus::new(count, NonZeroUsize::new(13).unwrap()).run(),
            (0..count)
                .map(|index| format!("name{}", index % 13).len())
                .sum::<usize>()
        );
    }
}

#[test]
#[cfg(feature = "internal-bench")]
fn benchmark_stream_workloads_preserve_event_counts_and_namespace_output() {
    assert_eq!(bench_reader::resource_event_count("<r/>", "").unwrap(), 4);
    assert_eq!(
        bench_reader::resource_event_count(
            "<!DOCTYPE r SYSTEM 'main.dtd'><r/>",
            "<!ELEMENT r EMPTY>",
        )
        .unwrap(),
        6
    );
    assert_eq!(
        bench_reader::resource_event_count("<r>", "")
            .unwrap_err()
            .category(),
        ErrorCategory::InvalidInput
    );
    for (count, expected) in [
        (0, "<root></root>"),
        (2, "<root><item></item><item></item></root>"),
    ] {
        assert_eq!(
            bench_writer::elements(None, "item", count).unwrap(),
            expected.len()
        );
    }
    let output =
        bench_writer::namespaced_elements("p", &[(Some("p"), "urn:parts&more")], 2).unwrap();
    assert_eq!(
        String::from_utf8(output).unwrap(),
        "<root xmlns:p=\"urn:parts&amp;more\"><p:item p:id=\"0\"></p:item>\
         <p:item p:id=\"1\"></p:item></root>"
    );
}

#[test]
fn reader_slice_parses_events() {
    let mut reader = StringEventReader::from_str("<r><a/></r>");
    let mut elements = 0;
    while let Some(event) = reader.next_event() {
        if matches!(event.unwrap().kind(), EventKind::StartElement { .. }) {
            elements += 1;
        }
    }
    assert_eq!(elements, 2);
}

#[test]
fn reader_adapters_and_decoding_helpers_need_only_stream() {
    use exemel::model::{EventKind, is_valid_name};
    use exemel::serialization::Records;
    use exemel::stream::adapters::{EventReader, StringEventReader};

    let mut source = StringEventReader::from_str(
        "<root><skip><nested/></skip><value id='7'>a<b/>b</value></root>",
    );
    let reader: &mut dyn EventReader<'_> = &mut source;
    assert!(matches!(
        reader.next_event().unwrap().unwrap().kind(),
        EventKind::StartDocument { .. }
    ));
    for _ in 0..2 {
        assert!(matches!(
            reader.next_event().unwrap().unwrap().kind(),
            EventKind::StartElement { .. }
        ));
    }
    reader.skip_element().unwrap();
    let event = reader.next_event().unwrap().unwrap();
    let EventKind::StartElement {
        name, attributes, ..
    } = event.kind()
    else {
        panic!("expected value after skipped subtree");
    };
    assert!(name.matches(None, "value"));
    assert_eq!(attributes.get(None, "id"), Some("7"));
    drop(event);
    assert_eq!(reader.read_element_text().unwrap(), "ab");
    let mut remaining = 0;
    while let Some(event) = reader.next_event() {
        event.unwrap();
        remaining += 1;
    }
    assert_eq!(remaining, 2);

    assert!(is_valid_name("value"));
    assert!(!is_valid_name("7value"));
    let missing = serialization::Error::MissingField("id".into());
    assert_eq!(missing.category(), ErrorCategory::InvalidInput);
    assert_eq!(missing.to_string(), "missing field 'id'");
    let duplicate = serialization::Error::DuplicateField("id".into());
    assert_eq!(duplicate.category(), ErrorCategory::InvalidInput);
    assert_eq!(duplicate.to_string(), "duplicate field 'id'");
    assert!(matches!(
        serialization::Error::invalid_value("id", ParseValueError::invalid_integer()),
        serialization::Error::InvalidValue { field, source } if field == "id" && source.is_invalid_integer()
    ));

    let mut records = Records::<_, String>::new(StringEventReader::from_str(
        "<items><item>one</item><item>two</item></items>",
    ));
    assert_eq!(records.next().unwrap().unwrap(), "one");
    records.finish().unwrap();
    let records = Records::<_, String>::new(StringEventReader::from_str(
        "<items><item>one</item></items>bad",
    ));
    assert!(records.finish().is_err());
}

#[test]
#[cfg(feature = "std")]
fn blocking_reader_adapters_need_stream_and_std() {
    use exemel::stream::{
        ReaderOptions,
        adapters::{EventReader, IoEventReader},
    };
    let mut source = IoEventReader::from_reader(b"<item>value</item>".as_slice());
    let reader: &mut dyn EventReader<'_> = &mut source;
    reader.next_event().unwrap().unwrap();
    reader.next_event().unwrap().unwrap();
    assert_eq!(reader.read_element_text().unwrap(), "value");
    let input = b"<items><item>one</item><item>two</item></items>";
    assert_eq!(
        exemel::serialization::Records::<_, String>::from_reader(input.as_slice())
            .collect::<Result<Vec<_>, _>>()
            .unwrap(),
        ["one", "two"]
    );
    let options = ReaderOptions::new().with_max_depth(1);
    let error = exemel::serialization::Records::<_, String>::from_reader_with_options(
        input.as_slice(),
        &ReadOptions::new().with_reader_options(options),
    )
    .unwrap()
    .next()
    .unwrap()
    .unwrap_err();
    assert_eq!(error.category(), ErrorCategory::ResourceLimit);
}

#[test]
fn writer_slice_emits_markup() {
    let mut input = StringEventReader::from_str("<r>x</r>");
    let options = WriterOptions::new().with_write_declaration(false);
    let memory = bytesbuf::mem::GlobalPool::new();
    let mut writer = BytesWriter::with_utf8_options(options, &memory).unwrap();
    while let Some(event) = input.next_event() {
        writer.push(&event.unwrap()).unwrap();
    }
    assert_eq!(writer.finish_string().unwrap(), "<r>x</r>");
}

#[test]
fn serialization_slice_exposes_typed_write_errors() {
    use exemel::serialization::StreamWriteError;

    let error = StreamWriteError::Sink(7_u8);
    assert_eq!(error.sink_error(), Some(&7));
    assert!(error.is_sink());
    let error =
        StreamWriteError::<exemel::Error>::Encode(serialization::Error::mapping("invalid value"));
    assert!(
        matches!(error.encoding_error(), Some(serialization::Error::Mapping(message)) if message == "invalid value")
    );
    assert_eq!(error.category(), ErrorCategory::InvalidInput);
}

#[test]
#[cfg(feature = "std")]
fn blocking_writer_adapter_needs_stream_and_std() {
    use exemel::stream::{adapters::IoEventWriter, adapters::StringEventReader};

    let mut input = StringEventReader::from_str("<item>a&amp;b</item>");
    let memory = bytesbuf::mem::GlobalPool::new();
    let mut writer = IoEventWriter::new(Vec::new(), &memory);
    while let Some(event) = input.next_event() {
        writer.push(&event.unwrap()).unwrap();
    }
    let xml = String::from_utf8({
        writer.finish().unwrap();
        writer.into_inner().unwrap()
    })
    .unwrap();
    assert_eq!(xml, "<?xml version=\"1.0\"?><item>a&amp;b</item>");
}

#[test]
fn xml_model_metadata_needs_only_stream() {
    use exemel::model::{
        Attribute, AttributeDefaultDecl, Declaration, DeclaredIdAttribute, DoctypeInfo, EventKind,
        NamespaceBinding, XmlSpace,
    };
    use exemel::stream::adapters::StringEventReader;

    let mut reader = StringEventReader::from_str(
        r#"<?xml version="1.0"?><!DOCTYPE item [
            <!ATTLIST item id ID #IMPLIED color CDATA "blue">
        ]><item xmlns:p="urn:example" id="x" xml:space="preserve">  text  </item>"#,
    );
    let mut saw_declaration = false;
    let mut saw_doctype = false;
    let mut saw_element = false;
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        let is_element = matches!(event.kind(), EventKind::StartElement { .. });
        match event.kind() {
            EventKind::StartDocument { declaration } => {
                let declaration: &Declaration = declaration.unwrap();
                assert_eq!(declaration.version.as_deref(), Some("1.0"));
                saw_declaration = true;
            }
            EventKind::Doctype(info) => {
                let info: DoctypeInfo<'_> = info;
                assert_eq!(info.name.as_str(), "item");
                saw_doctype = true;
            }
            EventKind::StartElement {
                attributes,
                namespaces,
                ..
            } => {
                let attributes: Vec<Attribute<'_>> = attributes.iter().collect();
                let namespaces: Vec<NamespaceBinding<'_>> = namespaces.iter().collect();
                assert!(attributes.iter().any(|attr| attr.value == "blue"));
                assert!(namespaces.iter().any(|ns| ns.uri == "urn:example"));
                saw_element = true;
            }
            _ => {}
        }
        drop(event);
        if is_element {
            assert_eq!(reader.xml_space(), XmlSpace::Preserve);
        }
    }
    assert!(saw_declaration);
    assert!(saw_doctype);
    assert!(saw_element);
    let defaults: Vec<AttributeDefaultDecl<'_>> = reader.attribute_defaults().collect();
    assert_eq!(defaults.len(), 1);
    assert_eq!(defaults[0].attribute(), "color");
    assert_eq!(defaults[0].value(), "blue");
    let ids: Vec<DeclaredIdAttribute<'_>> = reader.declared_id_attributes().collect();
    assert_eq!(ids.len(), 1);
    assert_eq!(ids[0].attribute(), "id");
}

#[test]
#[cfg(feature = "readwrite-dom")]
fn dom_slice_round_trips() {
    let doc = parse_document("<r><a>x</a></r>").unwrap();
    assert_eq!(doc.to_xml_string().unwrap(), "<r><a>x</a></r>");
}

#[test]
#[cfg(feature = "catalog")]
fn catalog_slice_resolves_from_crate_root() {
    let catalog = Catalog::parse(
        r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
            <uri name="https://example.org/data.xml" uri="local/data.xml"/>
        </catalog>"#,
        |_| Ok(None),
    )
    .unwrap();
    assert_eq!(
        catalog
            .resolve_uri("https://example.org/data.xml")
            .as_deref(),
        Some("local/data.xml")
    );
}

#[test]
#[cfg(all(
    feature = "xpath",
    any(feature = "readonly-dom", feature = "readwrite-dom")
))]
fn xpath_slice_evaluates() {
    use exemel::dom::Navigator;
    let doc = parse_document("<r><a/><a/></r>").unwrap();
    let xp = XPath::compile("count(//a)").unwrap();
    assert_eq!(
        xp.evaluate(Navigator::root(&doc)).unwrap().to_number(&doc),
        2.0
    );
}

#[test]
#[cfg(all(feature = "xpath", feature = "xinclude", feature = "readwrite-dom"))]
fn xpath_slice_answers_include_selection() {
    use exemel::dom::{Document, XIncludeOptions};
    use exemel::xpath::resolve_xinclude_selection;

    let mut doc = Document::parse(StringEventReader::from_str(r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="part.xml" xpointer="xpointer(//chosen)"/></r>"#)).unwrap();
    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    for request in session.by_ref() {
        let request = request.unwrap();
        if request.selection().is_some() {
            resolve_xinclude_selection(request).unwrap();
        } else {
            request
                .provide_xml("<items><skipped>wrong</skipped><chosen>selected</chosen></items>")
                .unwrap();
        }
    }
    session.finish().unwrap();
    assert_eq!(doc.root().as_node().string_value(), "selected");
}

#[test]
#[cfg(feature = "xslt")]
fn xslt_slice_transforms() {
    let sheet = Stylesheet::compile(
        parse_document(r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template match="/"><n><xsl:value-of select="/a/b"/></n></xsl:template></xsl:stylesheet>"#).unwrap(),
    ).and_then(exemel::compile::CompilationStep::<_, xslt::CompilationError>::into_result).unwrap();
    let source = parse_document("<a><b>x</b></a>").unwrap();
    let memory =
        bytesbuf::mem::testing::FixedBlockMemory::new(core::num::NonZero::new(17).unwrap());
    let mut out = Vec::new();
    for item in sheet.transform(&source, &memory) {
        let TransformationItem::Output(mut bytes) = item.unwrap() else {
            panic!("the stylesheet has no messages or secondary documents");
        };
        bytes.consume_all_slices(|slice| out.extend_from_slice(slice));
    }
    assert_eq!(out, b"<?xml version=\"1.0\"?><n>x</n>");
}

#[test]
#[cfg(all(
    feature = "c14n",
    any(feature = "readonly-dom", feature = "readwrite-dom")
))]
fn c14n_slice_canonicalizes() {
    fn forward(
        mut items: ReaderItems<'_, impl AsRef<[u8]>>,
        session: &mut EventCanonicalizer<'_>,
        streamed: &mut Vec<u8>,
    ) {
        while let Some(item) = items.next_item() {
            let ReaderItem::Event(event) = item.unwrap() else {
                panic!("input has no external resources");
            };
            for chunk in session.push(&event).unwrap() {
                chunk
                    .unwrap()
                    .consume_all_slices(|slice| streamed.extend_from_slice(slice));
            }
        }
    }
    let doc = parse_document(r#"<r b="2" a="1"/>"#).unwrap();
    let memory =
        bytesbuf::mem::testing::FixedBlockMemory::new(core::num::NonZero::new(17).unwrap());
    let engine = CanonicalizationEngine::builder().build();
    let mut out = Vec::new();
    for chunk in engine.canonicalize(&doc, &memory) {
        chunk
            .unwrap()
            .consume_all_slices(|slice| out.extend_from_slice(slice));
    }
    // Canonical XML orders attributes by namespace URI then local name, whatever the source order.
    assert_eq!(out, br#"<r a="1" b="2"></r>"#);

    let mut reader = ByteReader::new();
    let mut session = engine.canonicalize_events(&memory);
    let mut streamed = Vec::new();
    forward(
        reader.push(br#"<r b="2" a="1"/>"#).unwrap(),
        &mut session,
        &mut streamed,
    );
    forward(reader.finish().unwrap(), &mut session, &mut streamed);
    session.finish().unwrap();
    assert_eq!(streamed, out);
}

#[test]
#[cfg(feature = "xsd")]
fn xsd_slice_validates() {
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r" type="xs:integer"/></xs:schema>"#;
    let step = parse_document(schema_xml)
        .map_err(xsd::CompilationError::from)
        .and_then(Schema::compile)
        .unwrap();
    let exemel::compile::CompilationStep::Complete(schema) = step else {
        panic!("test schema has no references");
    };
    assert!(
        schema
            .validate(&parse_document("<r>1</r>").expect("instance XML must parse"))
            .expect("valid instance can be assessed")
            .is_valid()
    );
    assert!(
        !schema
            .validate(&parse_document("<r>nope</r>").expect("instance XML must parse"))
            .expect("invalid instance can be assessed")
            .is_valid()
    );
}

#[test]
#[cfg(feature = "schematron")]
fn schematron_slice_reports_a_failed_assertion() {
    let schema_xml = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron"><pattern><rule context="r"><assert test="@id">r needs an id</assert></rule></pattern></schema>"#;
    let step = parse_document(schema_xml)
        .map_err(schematron::CompilationError::from)
        .and_then(Schematron::compile)
        .unwrap();
    let exemel::compile::CompilationStep::Complete(schema) = step else {
        panic!("unexpected schema reference");
    };
    let doc = parse_document("<r/>").unwrap();
    assert!(
        matches!(
            schema.validate(&doc).next().unwrap().unwrap(),
            ValidationItem::Message(_)
        ),
        "the assertion must fire for an <r> with no id"
    );
}

#[cfg(any(feature = "xsd", feature = "schematron", feature = "xslt"))]
macro_rules! compiler_namespace {
    ($test:ident, $module:ident, $compiled:ident, $xml:literal, $location:literal) => {
        #[test]
        fn $test() {
            use exemel::compile::{CompilationDiagnostic, CompilationStep, DocumentRequest};
            use exemel::$module::{CompilationError, $compiled};
            use exemel::{Error, Position};

            let step = $compiled::compile(parse_document($xml).unwrap()).unwrap();
            let CompilationStep::Document(request) = step else {
                panic!("expected referenced document");
            };
            let request: DocumentRequest<
                'static,
                CompilationStep<$compiled, CompilationError>,
                CompilationError,
            > = request;
            assert_eq!(request.location(), $location);

            let original =
                Error::invalid_encoding(Position::new(17, 3, 5)).with_context("load failed");
            let direct: Vec<CompilationDiagnostic> = original.diagnostics();
            assert_eq!(direct.len(), 1);
            assert_eq!(direct[0].position(), Some(original.position()));
            assert_eq!(direct[0].location(), None);
            let diagnostics: Vec<CompilationDiagnostic> =
                request.fail(original).unwrap_err().diagnostics();
            assert_eq!(diagnostics.len(), 1);
            assert_eq!(diagnostics[0].message(), direct[0].message());
            assert_eq!(diagnostics[0].category(), direct[0].category());
            assert_eq!(diagnostics[0].position(), direct[0].position());
            assert_eq!(diagnostics[0].location(), Some($location));
        }
    };
}

#[cfg(feature = "xsd")]
compiler_namespace!(
    xsd_exposes_compiler_types,
    xsd,
    Schema,
    r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:include schemaLocation="child.xsd"/></xs:schema>"#,
    "child.xsd"
);
#[cfg(feature = "schematron")]
compiler_namespace!(
    schematron_exposes_compiler_types,
    schematron,
    Schematron,
    r#"<schema><include href="child.sch"/></schema>"#,
    "child.sch"
);
#[cfg(feature = "xslt")]
compiler_namespace!(
    xslt_exposes_compiler_types,
    xslt,
    Stylesheet,
    r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:include href="child.xsl"/></xsl:stylesheet>"#,
    "child.xsl"
);

#[cfg(feature = "dsig")]
struct NoCrypto;

#[cfg(feature = "dsig")]
impl crate::feature_slices::dsig_crypto::CryptoProvider for NoCrypto {
    fn digest(&self, _algorithm: &str, _data: &[u8]) -> Option<Vec<u8>> {
        None
    }

    fn verify(&self, _algorithm: &str, _data: &[u8], _signature: &[u8]) -> bool {
        false
    }

    fn sign(&self, _algorithm: &str, _data: &[u8]) -> Option<Vec<u8>> {
        None
    }
}

#[test]
#[cfg(feature = "dsig")]
#[expect(
    clippy::assertions_on_result_states,
    reason = "this feature smoke test only needs to verify rejection"
)]
fn dsig_slice_rejects_a_document_without_a_signature() {
    let doc = parse_document("<r/>").unwrap();
    assert!(crate::feature_slices::dsig_crypto::verify_first(&doc, &NoCrypto).is_err());
}

/// The macros and traits resolve through `exemel::dom`.
/// The type is at file scope because the generated code refers to items at the crate root.
#[cfg(all(feature = "derive", feature = "readwrite-dom"))]
#[derive(
    Debug, PartialEq, Eq, exemel::serialization::ToXmlElement, exemel::serialization::FromXmlElement,
)]
struct Endpoint {
    #[xml(attribute)]
    id: u32,
    #[xml(rename = "display-name")]
    name: String,
}

#[test]
#[cfg(all(feature = "derive", feature = "readwrite-dom"))]
fn derive_slice_generates_working_code() {
    use {exemel::serialization::FromXmlElement, exemel::serialization::ToXmlElement};
    let endpoint = Endpoint {
        id: 7,
        name: "front door".into(),
    };
    let xml = endpoint
        .to_xml_element_string(exemel::model::XmlName::new("endpoint"))
        .unwrap();
    assert_eq!(
        xml,
        r#"<endpoint id="7"><display-name>front door</display-name></endpoint>"#
    );
    assert_eq!(Endpoint::from_xml(&xml).unwrap(), endpoint);
}

#[cfg(all(feature = "derive", feature = "readwrite-dom"))]
#[derive(
    Debug, PartialEq, Eq, exemel::serialization::FromXmlElement, exemel::serialization::ToXmlElement,
)]
#[xml(rename = "service", namespace = "urn:service", prefix = "s")]
struct Service<T> {
    #[xml(nested)]
    endpoint: T,
}

#[test]
#[cfg(all(feature = "derive", feature = "readwrite-dom"))]
fn dom_derives_preserve_nested_generics_and_root_checks() {
    use exemel::serialization::{FromXmlElement, ToXmlElement};

    let service = Service {
        endpoint: Endpoint {
            id: 8,
            name: "nested".into(),
        },
    };
    let xml = service
        .to_xml_element_string(exemel::model::XmlName::new("service"))
        .unwrap();
    assert_eq!(Service::<Endpoint>::from_xml(&xml).unwrap(), service);
    let doc = service
        .to_xml_document(exemel::model::XmlName::new("service"))
        .unwrap();
    assert_eq!(
        Service::<Endpoint>::from_xml_element(doc.document_element().unwrap()).unwrap(),
        service
    );

    for invalid in [
        xml.replace("s:service", "s:other"),
        xml.replace("urn:service", "urn:other"),
    ] {
        assert!(matches!(
            Service::<Endpoint>::from_xml(&invalid).unwrap_err(),
            serialization::Error::Mapping(message) if message == "unexpected root element"
        ));
        let doc = parse_document(&invalid).unwrap();
        assert_eq!(
            Service::<Endpoint>::from_xml_element(doc.document_element().unwrap()).unwrap(),
            service
        );
    }
    Service::<Endpoint>::from_xml("<").unwrap_err();
}

#[test]
#[cfg(all(feature = "derive", feature = "readwrite-dom"))]
fn dom_mapping_errors_retain_parser_details() {
    use core::error::Error as _;
    use exemel::serialization::{Error, FromXmlElement};

    let xml = "<endpoint>\n</wrong>";
    let error = Endpoint::from_xml(xml).unwrap_err();
    let Error::Parse(parser) = &error else {
        panic!("malformed XML must retain the parser error");
    };
    assert!(parser.is_mismatched_end_tag());
    assert_eq!(parser, &parse_document(xml).unwrap_err());
    assert!(error.source().is_none());
    assert_eq!(error.to_string(), parser.to_string());

    let error = Endpoint::from_xml("<endpoint/>").unwrap_err();
    assert!(matches!(error.cause(), Error::MissingField(field) if field == "id"));
    let error = Endpoint::from_xml("<endpoint id='bad'/>").unwrap_err();
    assert!(
        matches!(error.cause(), Error::InvalidValue { source, .. } if source.is_invalid_integer())
    );
    assert!(error.cause().source().unwrap().is::<ParseValueError>());

    let original = exemel::Error::invalid_state(Position::new(5, 2, 3))
        .with_context("parser context")
        .with_source(fmt::Error);
    let error = Error::from(original);
    let Error::Parse(parser) = &error else {
        panic!("a core error must convert to a parse error");
    };
    assert_eq!(parser.position(), Position::new(5, 2, 3));
    assert_eq!(parser.context(), Some("parser context"));
    assert!(error.source().unwrap().is::<fmt::Error>());
}

#[test]
#[cfg(all(feature = "derive", feature = "readwrite-dom"))]
fn dom_mapping_returns_a_parent_borrow_and_accepts_borrowed_names() {
    use exemel::model::XmlName;
    use exemel::{
        dom::Document,
        serialization::{FromXmlElement, ToXmlElement},
    };

    let mut document = Document::new().unwrap();
    let mut parent = document.root_mut().into_node();
    let mut element = {
        let local = String::from("renamed");
        let namespace = String::from("urn:borrowed");
        let prefix = String::from("b");
        let value = Endpoint {
            id: 4,
            name: "borrowed".into(),
        };
        let name = XmlName {
            local: &local,
            namespace: Some(&namespace),
            prefix: Some(&prefix),
        };
        let mut output = String::from("before:");
        value.write_xml_element(name, &mut output).unwrap();
        assert_eq!(
            output,
            r#"before:<b:renamed xmlns:b="urn:borrowed" id="4"><display-name>borrowed</display-name></b:renamed>"#
        );
        value.append_xml_element(&mut parent, name).unwrap()
    };
    element.set_attribute("id", "9").unwrap();
    let handle = element.into_handle();
    let element = document.resolve_element(handle).unwrap();
    assert_eq!(element.local_name(), "renamed");
    assert_eq!(element.namespace_uri(), Some("urn:borrowed"));
    assert_eq!(
        element.as_node().display_name().as_deref(),
        Some("b:renamed")
    );
    assert_eq!(Endpoint::from_xml_element(element).unwrap().id, 9);
}

#[test]
#[cfg(all(feature = "derive", feature = "readwrite-dom"))]
fn nested_dom_types_can_have_different_container_names() {
    use exemel::serialization::{FromXmlElement, ToXmlElement};

    let value = Service {
        endpoint: Service {
            endpoint: Endpoint {
                id: 3,
                name: "inner".into(),
            },
        },
    };
    let xml = value
        .to_xml_element_string(exemel::model::XmlName::new("ignored"))
        .unwrap();
    assert_eq!(Service::<Service<Endpoint>>::from_xml(&xml).unwrap(), value);
    let document = value
        .to_xml_document(exemel::model::XmlName::new("ignored"))
        .unwrap();
    assert_eq!(
        Service::<Service<Endpoint>>::from_xml_element(document.document_element().unwrap())
            .unwrap(),
        value
    );
}

#[cfg(feature = "derive")]
#[derive(Debug, PartialEq, Eq, exemel::serialization::FromXmlEvents)]
#[xml(rename = "entry", deny_unknown)]
struct StreamEntry {
    #[xml(attribute)]
    id: u32,
    #[xml(text)]
    text: String,
}

#[test]
#[cfg(feature = "derive")]
fn stream_derive_deserializes_without_a_dom() {
    let mut source = StringEventReader::from_str("<entry id=\"2\">hello</entry>");
    assert_eq!(
        <StreamEntry as exemel::serialization::FromXmlEvents>::from_events(&mut source).unwrap(),
        StreamEntry {
            id: 2,
            text: "hello".into()
        }
    );
    let mut invalid = StringEventReader::from_str("<entry id=\"2\"><unexpected/></entry>");
    <StreamEntry as exemel::serialization::FromXmlEvents>::from_events(&mut invalid).unwrap_err();
}

#[test]
#[cfg(all(feature = "derive", feature = "std"))]
fn read_reader_derive_deserializes_without_a_dom() {
    let mut source = IoEventReader::from_reader(b"<entry id=\"2\">hello</entry>".as_slice());
    assert_eq!(
        <StreamEntry as exemel::serialization::FromXmlEvents>::from_events(&mut source).unwrap(),
        StreamEntry {
            id: 2,
            text: "hello".into()
        }
    );
}

#[cfg(all(feature = "derive", feature = "std"))]
#[derive(exemel::serialization::ToXmlEvents)]
#[xml(rename = "entry")]
struct OutputEntry {
    #[xml(attribute)]
    id: u32,
    #[xml(text)]
    text: String,
}

#[test]
#[cfg(all(feature = "derive", feature = "std"))]
fn stream_derive_serializes_without_a_dom() {
    let mut output = Vec::new();
    ToXmlEvents::to_writer(
        &OutputEntry {
            id: 2,
            text: "a & b".into(),
        },
        exemel::model::XmlName::new("ignored"),
        &mut output,
    )
    .unwrap();
    assert!(
        String::from_utf8(output)
            .unwrap()
            .contains("<entry id=\"2\">a &amp; b</entry>")
    );
}

#[cfg(all(feature = "derive", feature = "std"))]
#[derive(
    Debug, PartialEq, Eq, exemel::serialization::FromXmlEvents, exemel::serialization::ToXmlEvents,
)]
#[xml(rename = "entry", deny_unknown)]
struct SharedEntry {
    #[xml(attribute)]
    id: u32,
    #[xml(text)]
    text: String,
}

#[test]
#[cfg(all(feature = "derive", feature = "std"))]
fn shared_xml_annotations_stream_records_in_both_directions() {
    use exemel::model::{EventKind, XmlEvent, XmlName};
    use exemel::serialization::ToXmlEvents as _;
    let memory = bytesbuf::mem::GlobalPool::new();
    let mut writer = IoEventWriter::new(Vec::new(), &memory);
    writer
        .push(&XmlEvent::new(EventKind::StartDocument {
            declaration: None,
        }))
        .unwrap();
    writer
        .push(&XmlEvent::start_element(XmlName::new("entries")))
        .unwrap();
    for id in 0..3 {
        let value = SharedEntry {
            id,
            text: "a & b".into(),
        };
        let mut encoder = value.element_encoder(XmlName::new("entry"));
        while let Some(frame) = encoder.next_event().unwrap() {
            writer.push(&frame).unwrap();
        }
    }
    writer
        .push(&XmlEvent::end_element(XmlName::new("entries")))
        .unwrap();
    writer.push(&XmlEvent::new(EventKind::EndDocument)).unwrap();
    let xml = {
        writer.finish().unwrap();
        writer.into_inner().unwrap()
    };
    let values: Vec<_> =
        exemel::serialization::Records::<_, SharedEntry>::from_reader(xml.as_slice())
            .collect::<Result<_, _>>()
            .unwrap();
    assert_eq!(values.len(), 3);
    assert_eq!(
        values[2],
        SharedEntry {
            id: 2,
            text: "a & b".into()
        }
    );
}
