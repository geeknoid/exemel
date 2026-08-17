#![expect(clippy::unwrap_used, reason = "test code")]
use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use exemel::dom::Document;
use exemel::dom::DocumentLoadOptions;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyByteParser;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyEventParser;
use exemel::dom::{ByteParser, DocumentFilter, DocumentOptions, EventParser, ParserItem};
use exemel::model::NodeKind;
use exemel::{stream::ReaderOptions, stream::adapters::StringEventReader};
#[cfg(feature = "std")]
use std::fs;
#[cfg(feature = "std")]
use std::path::Path;

const XML: &str = "<?xml version=\"1.0\"?><r><!-- notes --><?app data?> a <![CDATA[b]]> </r>";

#[test]
#[expect(clippy::panic, reason = "unexpected parser items fail this regression")]
fn event_loading_preserves_or_filters_the_declaration_and_both_external_doctype_ids() {
    let xml =
        "<?xml version='1.0' standalone='yes'?><!DOCTYPE r PUBLIC 'urn:public' 'schema.dtd'><r/>";
    for (strip, unrelated_filter) in [(false, false), (false, true), (true, false)] {
        let options = DocumentOptions::default().with_filter(
            DocumentFilter::NONE
                .with_strip_comments(unrelated_filter)
                .with_strip_declaration(strip)
                .with_strip_doctype(strip),
        );
        let mut reader = StringEventReader::from_str(xml);
        let mut parser = EventParser::with_options(&options).unwrap();
        while let Some(event) = reader.next_event() {
            parser.push(&event.unwrap()).unwrap();
        }
        let mut finish = parser.finish().unwrap();
        let ParserItem::Complete(document) = finish.next_item().unwrap().unwrap() else {
            panic!("a complete document was expected")
        };
        assert!(finish.next_item().is_none());
        let output = document.to_xml_string().unwrap();
        if strip {
            assert_eq!(output, "<r></r>");
        } else {
            assert!(
                output.starts_with("<?xml version=\"1.0\" standalone=\"yes\"?>"),
                "{output}"
            );
            assert!(
                output.contains("<!DOCTYPE r PUBLIC \"urn:public\" \"schema.dtd\">"),
                "{output}"
            );
        }
    }
}

#[test]
fn compiler_presets_preserve_semantic_text_and_lossless_default() {
    let original = Document::parse(StringEventReader::from_str(XML)).unwrap();
    assert!(original.to_xml_string().unwrap().contains("<!-- notes -->"));
    assert!(original.to_xml_string().unwrap().contains("<?app data?>"));
    {
        let doc = {
            let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(
                DocumentOptions::default().with_filter(DocumentFilter::XSD),
            );
            Document::parse_with_options(
                StringEventReader::from_str_with_options(
                    XML,
                    load_options.document_options().reader_options(),
                ),
                load_options,
                None,
            )
        }
        .unwrap();
        assert_eq!(doc.string_value(doc.root_handle().as_node()), " a b ");
        assert!(
            doc.cursor_descendants(doc.root_handle().as_node())
                .all(|id| !matches!(
                    doc.kind(id),
                    NodeKind::Comment | NodeKind::ProcessingInstruction
                ))
        );
    };
    for filter in [DocumentFilter::SCHEMATRON, DocumentFilter::XSLT] {
        assert_eq!(
            {
                let load_options: &DocumentLoadOptions =
                    &DocumentLoadOptions::from(DocumentOptions::default().with_filter(filter));
                Document::parse_with_options(
                    StringEventReader::from_str_with_options(
                        XML,
                        load_options.document_options().reader_options(),
                    ),
                    load_options,
                    None,
                )
            }
            .unwrap()
            .to_xml_string()
            .unwrap(),
            original.to_xml_string().unwrap()
        );
    }
}

#[test]
fn whitespace_filter_respects_xml_space_and_complete_character_data_runs() {
    let source = "<r> \n<a> <![CDATA[x]]> </a><b xml:space='preserve'>  <c> </c><d xml:space='default'> </d> </b> </r>";
    let options = DocumentOptions::default()
        .with_filter(DocumentFilter::NONE.with_strip_whitespace_only_text(true));
    let doc = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(options);
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                source,
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
    .unwrap();
    assert_eq!(
        doc.to_xml_string().unwrap(),
        "<r><a> x </a><b xml:space=\"preserve\">  <c> </c><d xml:space=\"default\"></d> </b></r>"
    );
    let doc = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(
            DocumentOptions::default()
                .with_filter(DocumentFilter::XSD.with_strip_whitespace_only_text(true)),
        );
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                "<r> <!-- discarded --> x <?gone data?> </r>",
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
    .unwrap();
    assert_eq!(doc.string_value(doc.root_handle().as_node()), "  x  ");
}

#[test]
fn a_retained_comment_ends_the_filtered_text_run() {
    let options = DocumentLoadOptions::from(
        DocumentOptions::default()
            .with_filter(DocumentFilter::NONE.with_strip_whitespace_only_text(true)),
    );
    let doc = Document::parse_with_options(
        StringEventReader::from_str_with_options(
            "<r>x <!--c--> <a/></r>",
            options.document_options().reader_options(),
        ),
        &options,
        None,
    )
    .unwrap();
    assert_eq!(doc.to_xml_string().unwrap(), "<r>x <!--c--><a></a></r>");
}

#[test]
fn whitespace_filter_retains_text_without_a_pending_whitespace_prefix() {
    let filter = DocumentFilter::XSD.with_strip_whitespace_only_text(true);
    for source in [
        "<r>word</r>",
        "<r><![CDATA[word]]></r>",
        "<r><!-- discarded -->word</r>",
    ] {
        let mut reader = StringEventReader::from_str(source);
        let mut parser = EventParser::with_filter(filter).unwrap();
        while let Some(event) = reader.next_event() {
            parser.push(&event.unwrap()).unwrap();
        }
        let mut completion = parser.finish().unwrap();
        let ParserItem::Complete(document) = completion.next_item().unwrap().unwrap() else {
            unreachable!("no resources requested");
        };
        assert_eq!(document.to_xml_string().unwrap(), "<r>word</r>");
    }
}

#[test]
fn filtered_events_and_chunked_loading_match_one_shot_loading() {
    let options = DocumentOptions::default().with_filter(DocumentFilter::XSD);
    let expected = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(options);
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                XML,
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
    .unwrap()
    .to_xml_string()
    .unwrap();
    let mut reader = StringEventReader::from_str(XML);
    let mut parser = EventParser::with_filter(options.filter()).unwrap();
    while let Some(event) = reader.next_event() {
        parser.push(&event.unwrap()).unwrap();
    }
    let mut completion = parser.finish().unwrap();
    let ParserItem::Complete(doc) = completion.next_item().unwrap().unwrap() else {
        unreachable!("no resources requested");
    };
    assert_eq!(doc.to_xml_string().unwrap(), expected);
    for size in [1, 3, 17] {
        let mut parser = ByteParser::with_options(&options).unwrap();
        for chunk in XML.as_bytes().chunks(size) {
            assert!(parser.push(chunk).unwrap().next_item().is_none());
        }
        let mut completion = parser.finish().unwrap();
        let ParserItem::Complete(doc) = completion.next_item().unwrap().unwrap() else {
            unreachable!("no resources requested");
        };
        assert_eq!(doc.to_xml_string().unwrap(), expected);
    }
}

#[test]
fn discarded_content_is_validated_and_limited() {
    for source in [
        "<r><!-- illegal -- comment --></r>",
        "<r><?xml illegal?></r>",
    ] {
        {
            let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(
                DocumentOptions::default().with_filter(DocumentFilter::XSD),
            );
            Document::parse_with_options(
                StringEventReader::from_str_with_options(
                    source,
                    load_options.document_options().reader_options(),
                ),
                load_options,
                None,
            )
        }
        .unwrap_err();
    }
    let options = DocumentOptions::default()
        .with_filter(DocumentFilter::XSD)
        .with_reader_options(ReaderOptions::default().with_max_document_size(10));
    {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(options);
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                "<r><!-- large comment --></r>",
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
    .unwrap_err();
    let mut parser =
        ByteParser::with_options(&DocumentOptions::default().with_filter(DocumentFilter::XSD))
            .unwrap();
    parser
        .push("<r><!-- bad -- comment --></r>")
        .unwrap()
        .next_item()
        .unwrap()
        .unwrap_err();
}

#[test]
fn discarded_doctype_does_not_remove_id_or_unparsed_entity_metadata() {
    let source = "<?xml version='1.0'?><!DOCTYPE r [<!ATTLIST r id ID #IMPLIED><!NOTATION bin SYSTEM 'bin'><!ENTITY data SYSTEM 'data.bin' NDATA bin>]><r id='item'/>";
    let filter = DocumentFilter::NONE
        .with_strip_declaration(true)
        .with_strip_doctype(true);
    let doc = {
        let load_options: &DocumentLoadOptions =
            &DocumentLoadOptions::from(DocumentOptions::default().with_filter(filter));
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                source,
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
    .unwrap();
    assert!(doc.declaration().is_none());
    assert_eq!(doc.to_xml_string().unwrap(), "<r id=\"item\"></r>");
    assert!(doc.element_by_id("item").is_some());
    assert_eq!(doc.unparsed_entity_uri("data"), Some("data.bin"));
    #[cfg(feature = "readonly-dom")]
    {
        let ro = {
            let load_options: &DocumentLoadOptions =
                &DocumentLoadOptions::from(DocumentOptions::default().with_filter(filter));
            exemel::dom::ReadOnlyDocument::parse_with_options(
                StringEventReader::from_str_with_options(
                    source,
                    load_options.document_options().reader_options(),
                ),
                load_options,
                None,
            )
        }
        .unwrap();
        assert!(ro.declaration().is_none());
        assert_eq!(ro.to_xml_string().unwrap(), doc.to_xml_string().unwrap());
        assert!(ro.element_by_id("item").is_some());
        assert_eq!(ro.unparsed_entity_uri("data"), Some("data.bin"));
    }
}

#[test]
fn byte_loaders_detect_encoding_before_filtering() {
    let source = "<?xml version='1.0' encoding='UTF-16'?><r><!-- omit -->café</r>";
    let mut encoded = vec![0xff, 0xfe];
    encoded.extend(source.encode_utf16().flat_map(u16::to_le_bytes));
    let options = DocumentOptions::default().with_filter(DocumentFilter::XSD);
    let mut parser = ByteParser::with_options(&options).unwrap();
    assert!(parser.push(&encoded).unwrap().next_item().is_none());
    let mut completion = parser.finish().unwrap();
    let ParserItem::Complete(doc) = completion.next_item().unwrap().unwrap() else {
        unreachable!("no resources requested");
    };
    assert_eq!(doc.string_value(doc.root_handle().as_node()), "café");
    assert!(!doc.to_xml_string().unwrap().contains("omit"));
    #[cfg(feature = "readonly-dom")]
    {
        let mut parser = ReadOnlyByteParser::with_options(&options).unwrap();
        assert!(parser.push(&encoded).unwrap().next_item().is_none());
        let mut completion = parser.finish().unwrap();
        let ParserItem::Complete(ro) = completion.next_item().unwrap().unwrap() else {
            unreachable!("no resources requested");
        };
        assert_eq!(ro.to_xml_string().unwrap(), doc.to_xml_string().unwrap());
    }
}

#[cfg(feature = "std")]
#[test]
fn string_and_file_loading_apply_the_same_filter() {
    let options = DocumentOptions::default().with_filter(DocumentFilter::XSD);
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dom/data/read_only_parse_file.xml");
    let doc = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(options);
        exemel::stream::adapters::IoEventReader::from_file_with_options(
            &path,
            load_options.document_options().reader_options(),
        )
        .and_then(|reader| Document::parse_with_options(reader, load_options, None))
    }
    .unwrap();
    let from_str = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(options);
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                &(fs::read_to_string(&path).unwrap()),
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
    .unwrap();
    assert_eq!(
        doc.to_xml_string().unwrap(),
        from_str.to_xml_string().unwrap()
    );
    #[cfg(feature = "readonly-dom")]
    {
        let ro = {
            let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(options);
            exemel::stream::adapters::IoEventReader::from_file_with_options(
                &path,
                load_options.document_options().reader_options(),
            )
            .and_then(|reader| {
                exemel::dom::ReadOnlyDocument::parse_with_options(reader, load_options, None)
            })
        }
        .unwrap();
        assert_eq!(ro.to_xml_string().unwrap(), doc.to_xml_string().unwrap());
    }
}

#[cfg(feature = "readonly-dom")]
#[test]
fn packed_filtered_loading_matches_mutable_events_and_chunks() {
    use exemel::dom::ReadOnlyByteParser;
    let source =
        "<r> <!-- gone --><a> <![CDATA[x]]> </a><b xml:space='preserve'> </b><?gone x?></r>";
    let options = DocumentOptions::default()
        .with_filter(DocumentFilter::XSD.with_strip_whitespace_only_text(true));
    let expected = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(options);
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                source,
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
    .unwrap()
    .to_xml_string()
    .unwrap();
    let ro = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(options);
        exemel::dom::ReadOnlyDocument::parse_with_options(
            StringEventReader::from_str_with_options(
                source,
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
    .unwrap();
    assert_eq!(ro.to_xml_string().unwrap(), expected);
    let mut reader = StringEventReader::from_str(source);
    let mut parser = ReadOnlyEventParser::with_filter(options.filter()).unwrap();
    while let Some(event) = reader.next_event() {
        parser.push(&event.unwrap()).unwrap();
    }
    let mut completion = parser.finish().unwrap();
    let ParserItem::Complete(ro) = completion.next_item().unwrap().unwrap() else {
        unreachable!("no resources requested");
    };
    assert_eq!(ro.to_xml_string().unwrap(), expected);
    for size in [1, 5, 23] {
        let mut parser = ReadOnlyByteParser::with_options(&options).unwrap();
        for chunk in source.as_bytes().chunks(size) {
            assert!(parser.push(chunk).unwrap().next_item().is_none());
        }
        let mut completion = parser.finish().unwrap();
        let ParserItem::Complete(doc) = completion.next_item().unwrap().unwrap() else {
            unreachable!("no resources requested");
        };
        assert_eq!(doc.to_xml_string().unwrap(), expected);
    }
}
