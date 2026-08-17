//! Whole-document constructors and direct file output.
#![expect(clippy::panic, clippy::unwrap_used, reason = "test code")]

use crate::legacy_dom::LegacyNavigator;
use exemel::dom::ElementHandle;
use exemel::dom::{Document, DocumentFilter, DocumentLoadOptions, DocumentOptions, LoadRequest};
use exemel::model::{EventKind, XmlEvent, XmlName};
use exemel::stream::adapters::EventReader;
use exemel::stream::adapters::StringEventReader;
use exemel::stream::{DtdPolicy, OutputEncoding, ReaderOptions, WriterOptions};
use exemel::{Error, ErrorCategory, Position};
use std::cell::RefCell;
#[cfg(feature = "std")]
use std::fs;
#[cfg(feature = "std")]
use std::path::PathBuf;
use std::rc::Rc;
use std::vec;

struct ScriptedReader {
    events: vec::IntoIter<exemel::Result<XmlEvent<'static, 'static>>>,
}

struct PrematureEnd<'a> {
    reader: StringEventReader<'a>,
    insert_end: bool,
}

impl<'a> EventReader<'a> for PrematureEnd<'a> {
    fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'a>>> {
        if self.insert_end {
            self.insert_end = false;
            return Some(Ok(XmlEvent::new(EventKind::EndDocument)));
        }
        self.reader.next_event().map(|result| {
            result.inspect(|event| {
                self.insert_end = matches!(event.kind(), EventKind::StartDocument { .. });
            })
        })
    }
}

impl EventReader<'static> for ScriptedReader {
    fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'static>>> {
        self.events.next()
    }
}

fn configured(reader: ReaderOptions) -> DocumentLoadOptions {
    DocumentOptions::new().with_reader_options(reader).into()
}

#[cfg(feature = "std")]
struct Files {
    path: PathBuf,
    _directory: crate::scratch_dir::ScratchDir,
}

#[cfg(feature = "std")]
impl Files {
    fn new(store: &str) -> Self {
        let directory = crate::scratch_dir::ScratchDir::new();
        let path = directory.path().join(store);
        fs::create_dir(&path).unwrap();
        Self {
            path,
            _directory: directory,
        }
    }
}

macro_rules! contracts {
    ($module:ident, $doc:ident) => {
        mod $module {
            use super::*;
            use exemel::dom::$doc as Doc;

            #[test]
            fn direct_constructors_preserve_decoded_text_metadata_and_errors() {
                use exemel::stream::adapters::StringEventReader;
                for xml in [
                    "<r a='v'>text&amp;more</r>",
                    "<p:r xmlns:p='urn:p' xml:id='target'><p:c/></p:r>",
                    "<?xml version='1.0' encoding='ISO-8859-1'?><r>caf\u{e9}</r>",
                    "<!DOCTYPE r [<!ATTLIST r id ID #REQUIRED>]><r id='target'/>",
                    "<!DOCTYPE r [<!NOTATION n SYSTEM 'n'><!ENTITY unparsed SYSTEM 'image' NDATA n>]><r/>",
                    "<!DOCTYPE r [<!ENTITY external SYSTEM 'missing'>]><r>&external;</r>",
                    "<?xml version='1.1'?><r>a\u{85}b</r>",
                    "<?xml version='1.1'?><r>&#x80;</r>",
                    "\u{feff}<r>hello</r>",
                ] {
                    let expected = Doc::parse(StringEventReader::from_str(xml)).unwrap();
                    let actual = Doc::parse_str(String::from(xml)).unwrap();
                    assert_eq!(actual.to_xml_string().unwrap(), expected.to_xml_string().unwrap());
                    assert_eq!(
                        actual.element_by_id("target").is_some(),
                        expected.element_by_id("target").is_some(),
                    );
                    assert_eq!(
                        actual.unparsed_entity_uri("unparsed"),
                        expected.unparsed_entity_uri("unparsed"),
                    );
                }
                for xml in ["", "<r>", "<r></s>", "<r/><s/>", "<r a='1' a='2'/>", "<p:r/>", "<r>\0</r>", "<?xml version='1.1'?><r>\u{80}</r>"] {
                    assert!(Doc::parse_str(xml).is_err(), "{xml:?}");
                    assert!(Doc::parse_bytes(xml.as_bytes()).is_err(), "{xml:?}");
                }
            }

            #[test]
            fn direct_constructors_preserve_default_depth_and_text_limits() {
                use exemel::stream::adapters::StringEventReader;
                for depth in [512, 513] {
                    let xml = format!("{}{}", "<r>".repeat(depth), "</r>".repeat(depth));
                    let expected = Doc::parse(StringEventReader::from_str(&xml));
                    for actual in [Doc::parse_str(&xml), Doc::parse_bytes(xml.as_bytes())] {
                        match (&actual, &expected) {
                            (Ok(_), Ok(_)) => {}
                            (Err(actual), Err(expected)) => assert_eq!(actual.category(), expected.category()),
                            _ => panic!("depth limit disagreement at {depth}: {actual:?}, {expected:?}"),
                        }
                    }
                }
                let xml = format!("<r>{}</r>", "x".repeat(16 * 1024 * 1024 + 1));
                let expected = Doc::parse(StringEventReader::from_str(&xml)).unwrap_err();
                for actual in [Doc::parse_str(&xml), Doc::parse_bytes(xml.as_bytes())] {
                    assert_eq!(actual.unwrap_err().category(), expected.category());
                }
            }

            #[cfg(feature = "std")]
            #[test]
            fn direct_bytes_match_existing_encoding_detection() {
                use exemel::stream::adapters::IoEventReader;
                let xml = "<?xml version='1.0' encoding='UTF-16'?><r>caf\u{e9}</r>";
                let mut le = vec![0xff, 0xfe];
                let mut be = vec![0xfe, 0xff];
                for unit in xml.encode_utf16() {
                    le.extend_from_slice(&unit.to_le_bytes());
                    be.extend_from_slice(&unit.to_be_bytes());
                }
                let inputs = [
                    b"<r>UTF-8</r>".to_vec(),
                    b"\xef\xbb\xbf<r>UTF-8 BOM</r>".to_vec(),
                    le,
                    be,
                    b"<?xml version='1.0' encoding='ISO-8859-1'?><r>caf\xe9</r>".to_vec(),
                    b"<?xml version='1.0' encoding='windows-1252'?><r>\x80</r>".to_vec(),
                    b"\xef\xbb\xbf<?xml version='1.0' encoding='UTF-16'?><r/>".to_vec(),
                    b"<r>\xff</r>".to_vec(),
                    b"\xff\xfe<".to_vec(),
                    b"<!DOCTYPE r [<!ATTLIST r id ID #REQUIRED>]><r id='target'/>".to_vec(),
                    b"<!DOCTYPE r [<!ENTITY external SYSTEM 'missing'>]><r>&external;</r>".to_vec(),
                    b"<!DOCTYPE r [<!NOTATION n SYSTEM 'n'><!ENTITY unparsed SYSTEM 'image' NDATA n>]><r/>".to_vec(),
                ];
                for input in inputs {
                    let expected = Doc::parse(IoEventReader::from_reader(input.as_slice()));
                    let actual = Doc::parse_bytes(&input);
                    match (actual, expected) {
                        (Ok(actual), Ok(expected)) => {
                            assert_eq!(
                                actual.to_xml_string().unwrap(),
                                expected.to_xml_string().unwrap(),
                            );
                            assert_eq!(
                                actual.element_by_id("target").is_some(),
                                expected.element_by_id("target").is_some(),
                            );
                            assert_eq!(
                                actual.unparsed_entity_uri("unparsed"),
                                expected.unparsed_entity_uri("unparsed"),
                            );
                        }
                        (Err(actual), Err(expected)) => assert_eq!(actual.category(), expected.category()),
                        (actual, expected) => panic!("encoding disagreement: {actual:?}, {expected:?}"),
                    }
                }
            }

            #[test]
            fn in_memory_reservations_do_not_bypass_adapter_events_or_reader_limits() {
                use exemel::stream::adapters::StringEventReader;

                let xml = format!("<r>{}</r>", "x".repeat(32 * 1024));
                let adapter = PrematureEnd {
                    reader: StringEventReader::from_str(&xml),
                    insert_end: false,
                };
                assert!(Doc::parse(adapter).is_err());
                let options = ReaderOptions::new().with_max_text_len(16);
                assert!(Doc::parse(StringEventReader::from_str_with_options(&xml, &options)).is_err());
                let mut reader = StringEventReader::from_str(&xml);
                reader.next_event().unwrap().unwrap();
                assert!(Doc::parse(&mut reader).is_err());
            }

            #[test]
            fn document_origins_survive_readers_views_and_native_copies() {
                use exemel::dom::{Document, NamespaceAxisView, Navigator};
                use exemel::stream::adapters::StringEventReader;

                let xml = "<r xml:base='https://elements.test/'><child xml:base='nested/'/></r>";
                for (reader_uri, fallback, expected) in [
                    (None, None, None),
                    (None, Some("https://fallback.test/main.xml"), Some("https://fallback.test/main.xml")),
                    (Some("relative/main.xml"), None, Some("relative/main.xml")),
                    (Some("https://reader.test/main.xml"), Some("https://ignored.test/"), Some("https://reader.test/main.xml")),
                ] {
                    let reader = StringEventReader::from_str(xml);
                    let reader = if let Some(uri) = reader_uri { reader.with_base_uri(uri) } else { reader };
                    let options = fallback.map_or_else(DocumentLoadOptions::new, |uri| DocumentLoadOptions::new().with_base_uri(uri));
                    let doc = Doc::parse_with_options(reader, &options, None).unwrap();
                    assert_eq!(doc.base_uri(), expected);
                    assert_eq!(Doc::parse(doc.events()).unwrap().base_uri(), expected);
                    let source: &dyn Navigator = &doc;
                    assert_eq!(source.base_uri(), expected);
                    let view = NamespaceAxisView::new(source).unwrap();
                    assert_eq!(view.base_uri(), expected);
                    let mutable = Document::from_document(&view).unwrap();
                    assert_eq!(mutable.base_uri(), expected);
                    assert_eq!(mutable.clone_deep().unwrap().base_uri(), expected);
                    assert_eq!(mutable.document_element().unwrap().attribute_ns(Some("http://www.w3.org/XML/1998/namespace"), "base").as_deref(), Some("https://elements.test/"));
                    #[cfg(feature = "readonly-dom")]
                    {
                        let packed = exemel::dom::ReadOnlyDocument::from_document(&view).unwrap();
                        assert_eq!(packed.base_uri(), expected);
                        assert_eq!(Document::from_document(&packed).unwrap().base_uri(), expected);
                    }
                }

            }

            #[cfg(feature = "xinclude")]
            #[test]
            fn inclusion_loading_retains_origins_only_for_elements_and_instructions() {
                use exemel::dom::XIncludeOptions;
                use exemel::model::EventOrigin;
                use exemel::stream::adapters::EventReader;

                let source = "https://example.test/entity.xml";
                let events = [
                    XmlEvent::new(EventKind::StartDocument { declaration: None }),
                    XmlEvent::start_element(XmlName::new("root")),
                    XmlEvent::text("value"),
                    XmlEvent::new(EventKind::Comment("comment")),
                    XmlEvent::new(EventKind::ProcessingInstruction { target: "target", data: "data" }),
                    XmlEvent::end_element(XmlName::new("root")),
                    XmlEvent::new(EventKind::EndDocument),
                ]
                .map(|event| Ok(event.with_origin(Some(EventOrigin::new(source)))));
                let reader = ScriptedReader { events: Vec::from(events).into_iter() };
                let options = DocumentLoadOptions::from(
                    DocumentOptions::new().with_xinclude(XIncludeOptions::new())
                );
                let document = Doc::parse_with_options(reader, &options, None).unwrap();
                let root = document.document_element().unwrap().as_node();
                assert_eq!(document.base_uri(), None);
                assert_eq!(root.string_value(), "value");
                let mut instructions = 0;
                let mut events = document.events();
                while let Some(event) = events.next_event() {
                    let event = event.unwrap();
                    match event.kind() {
                        EventKind::StartElement { .. } | EventKind::ProcessingInstruction { .. } => {
                            assert_eq!(event.event_origin().map(|origin| origin.base_uri()), Some(source));
                            if matches!(event.kind(), EventKind::ProcessingInstruction { .. }) {
                                instructions += 1;
                            }
                        }
                        _ => assert!(event.event_origin().is_none()),
                    }
                }
                assert_eq!(instructions, 1);
            }

            #[test]
            fn borrowed_erased_and_document_readers_produce_owned_documents() {
                use exemel::stream::{adapters::{EventReader, StringEventReader}};

                let xml = "<!DOCTYPE r [<!ATTLIST r code ID #REQUIRED>]><r code='typed'>value</r>";
                let mut reader = StringEventReader::from_str(xml);
                let erased: &mut dyn EventReader<'_> = &mut reader;
                let doc = Doc::parse(erased).unwrap();
                assert!(reader.next_event().is_none());
                assert!(doc.element_by_id("typed").is_some());

                let copy = Doc::parse(doc.events()).unwrap();
                drop(doc);
                assert_eq!(copy.root().as_node().string_value(), "value");

                let mut reader = StringEventReader::from_str("<!DOCTYPE r SYSTEM 'types.dtd'><r>&text;</r>");
                let erased: &mut dyn EventReader<'_> = &mut reader;
                let options = DocumentLoadOptions::new().with_base_uri("https://example.test/main.xml");
                let doc = Doc::parse_with_options(erased, &options, Some(&mut |request| {
                    let LoadRequest::Resource(request) = request else { panic!("resource"); };
                    assert_eq!(request.system_id(), "https://example.test/types.dtd");
                    request.provide("<!ENTITY text 'loaded'>");
                    Ok(())
                })).unwrap();
                assert_eq!(doc.root().as_node().string_value(), "loaded");
            }

            #[test]
            fn custom_readers_require_completion_and_preserve_late_failures() {
                for tail in [None, Some(Ok(XmlEvent::new(EventKind::EndDocument))), Some(Err(
                    Error::invalid_state(Position::START).with_context("late source failure"),
                ))] {
                    let mut events = vec![
                        Ok(XmlEvent::new(EventKind::StartDocument { declaration: None })),
                        Ok(XmlEvent::start_element(XmlName::new("r"))),
                        Ok(XmlEvent::end_element(XmlName::new("r"))),
                        Ok(XmlEvent::new(EventKind::EndDocument)),
                    ];
                    if let Some(tail) = tail {
                        events.push(tail);
                    } else {
                        events.pop();
                    }
                    let expected = events.last().and_then(|event| event.as_ref().err()).cloned();
                    let reader = ScriptedReader {
                        events: events.into_iter(),
                    };
                    let error = Doc::parse(reader).unwrap_err();
                    if let Some(expected) = expected {
                        assert_eq!(error, expected);
                    }
                }
            }

            #[test]
            fn reader_policy_controls_recovery_and_entity_references() {
                use exemel::stream::{adapters::{EventReader, StringEventReader}};

                let recovery = ReaderOptions::default().with_recover(true);
                for (xml, roots) in [("", 0), ("just text", 0), ("<a/><b/>", 2), ("<a><b></a><c/>", 2)] {
                    let mut reader = StringEventReader::from_str_with_options(xml, &recovery);
                    let erased: &mut dyn EventReader<'_> = &mut reader;
                    let doc = Doc::parse(erased).unwrap();
                    assert_eq!(doc.root().as_node().child_elements().count(), roots, "{xml}");

                    #[cfg(feature = "std")]
                    {
                        let reader = exemel::stream::adapters::IoEventReader::from_reader_with_options(xml.as_bytes(), &recovery);
                        let doc = Doc::parse(reader).unwrap();
                        assert_eq!(doc.root().as_node().child_elements().count(), roots, "{xml}");
                    }
                }

                let references = ReaderOptions::default().with_entity_references_as_events(true);
                let xml = "<!DOCTYPE r [<!ENTITY e 'expanded'>]><r>&e;</r>";
                let doc = Doc::parse(StringEventReader::from_str_with_options(xml, &references)).unwrap();
                assert_eq!(doc.root().as_node().string_value(), "&e;");
                assert_eq!(Doc::parse(exemel::stream::adapters::StringEventReader::from_str(xml)).unwrap().root().as_node().string_value(), "expanded");

                let options = configured(recovery);
                assert!(Doc::parse_with_options(exemel::stream::adapters::StringEventReader::from_str("<a/><b/>"), &options, None).is_err());
            }

            #[test]
            fn strings_own_input_and_preserve_metadata_and_defaults() {
                let doc = Doc::parse(exemel::stream::adapters::StringEventReader::from_str(&(String::from("<r xml:id='x'><a/>é&amp;</r>")))).unwrap();
                assert!(doc.element_by_id("x").is_some());
                let xml = doc.to_xml_string().unwrap();
                assert_eq!(Doc::parse(exemel::stream::adapters::StringEventReader::from_str(&xml)).unwrap().root().as_node().string_value(), "é&");
                let xml = "<?xml version='1.0'?><!DOCTYPE r [<!ELEMENT r EMPTY>\
                    <!ATTLIST r id ID #REQUIRED code CDATA 'default'>\
                    <!NOTATION png SYSTEM 'image/png'><!ENTITY image SYSTEM 'image.bin' NDATA png>]><r id='typed'/>";
                let doc = Doc::parse(exemel::stream::adapters::StringEventReader::from_str(&(xml.to_owned()))).unwrap();
                assert!(doc.declaration().is_some());
                assert!(doc.element_by_id("typed").is_some());
                assert_eq!(doc.unparsed_entity_uri("image"), Some("image.bin"));
                assert_eq!(doc.document_element().unwrap().attribute("code").as_deref(), Some("default"));
                assert!(doc.to_xml_string().unwrap().contains("<!DOCTYPE r>"));
                let options = DocumentOptions::new().with_filter(
                    DocumentFilter::new().with_strip_doctype(true).with_strip_declaration(true),
                ).into();
                let doc = { let load_options: &exemel::dom::DocumentLoadOptions = &options; Doc::parse_with_options(exemel::stream::adapters::StringEventReader::from_str_with_options(&xml, load_options.document_options().reader_options()), load_options, None) }.unwrap();
                assert!(doc.declaration().is_none());
                assert!(doc.element_by_id("typed").is_some());
                assert_eq!(doc.unparsed_entity_uri("image"), Some("image.bin"));
                assert!(!doc.to_xml_string().unwrap().contains("DOCTYPE"));
            }

            #[test]
            fn malformed_trailing_and_truncated_inputs_never_return_documents() {
                for xml in ["", "<r>", "<r/><late/>", "<r/>trailing", "<r><x></r>", "<r/><!--", "<r a='1' a='2'/>", "<p:r/>"] {
                    assert!(Doc::parse(exemel::stream::adapters::StringEventReader::from_str(&xml)).is_err(), "{xml}");
                    assert!({ let load_options: &exemel::dom::DocumentLoadOptions = &DocumentLoadOptions::new(); Doc::parse_with_options(exemel::stream::adapters::StringEventReader::from_str_with_options(&xml, load_options.document_options().reader_options()), load_options, None) }.is_err(), "{xml}");
                }
            }

            #[test]
            fn reader_limits_survive_configured_loading() {
                let defaults = ReaderOptions::default();
                for (xml, reader) in [
                    ("<r><a/></r>", defaults.with_max_depth(1)),
                    ("<r a='1' b='2'/>", defaults.with_max_attributes_per_element(1)),
                    ("<long/>", defaults.with_max_name_len(2)),
                    ("<r>long text</r>", defaults.with_max_text_len(2)),
                    ("<r/>", defaults.with_max_document_size(3)),
                    ("<!DOCTYPE r><r/>", defaults.with_dtd(DtdPolicy::Prohibit)),
                    ("<!DOCTYPE r [<!ENTITY a 'long'>]><r>&a;</r>", defaults.with_entity_expansion_limit(1)),
                    ("<!DOCTYPE r [<!ENTITY a '&b;'><!ENTITY b 'x'>]><r>&a;</r>", defaults.with_max_entity_depth(1)),
                ] {
                    assert!({ let load_options: &exemel::dom::DocumentLoadOptions = &configured(reader); Doc::parse_with_options(exemel::stream::adapters::StringEventReader::from_str_with_options(&xml, load_options.document_options().reader_options()), load_options, None) }.is_err(), "{xml}");
                }
            }

            #[test]
            fn requests_without_a_handler_are_unavailable() {
                use exemel::stream::adapters::StringEventReader;

                let xml = r#"<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Strict//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd"><html xmlns="http://www.w3.org/1999/xhtml"><head><title>t</title></head><body><p>text</p></body></html>"#;
                let doc = Doc::parse(StringEventReader::from_str(xml)).unwrap();
                assert_eq!(doc.document_element().unwrap().local_name(), "html");
                assert_eq!(doc.root().as_node().string_value(), "ttext");
                let doc = Doc::parse_with_options(StringEventReader::from_str(xml), &DocumentLoadOptions::new(), None).unwrap();
                assert_eq!(doc.root().as_node().string_value(), "ttext");

                let options = configured(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
                let reader = StringEventReader::from_str_with_options(xml, options.document_options().reader_options());
                assert!(Doc::parse_with_options(reader, &options, None).is_err());
            }

            #[test]
            fn dropped_forgotten_and_failed_resource_requests_are_errors() {
                let xml = "<!DOCTYPE r SYSTEM 'external.dtd'><r/>";
                for forget in [false, true] {
                    let error = { let load_options: &exemel::dom::DocumentLoadOptions = &DocumentLoadOptions::new(); Doc::parse_with_options(exemel::stream::adapters::StringEventReader::from_str_with_options(&xml, load_options.document_options().reader_options()), load_options, Some(&mut |request| {
                        if forget { std::mem::forget(request); } else { drop(request); }
                        Ok(())
                    })) }.unwrap_err();
                    assert_eq!(error.category(), ErrorCategory::Cancelled);
                }
                let original = Error::invalid_state(Position::START).with_context("application failure");
                let error = { let load_options: &exemel::dom::DocumentLoadOptions = &DocumentLoadOptions::new(); Doc::parse_with_options(exemel::stream::adapters::StringEventReader::from_str_with_options(&xml, load_options.document_options().reader_options()), load_options, Some(&mut |request| {
                    let LoadRequest::Resource(request) = request else { panic!("resource"); };
                    request.fail(original.clone())
                })) }.unwrap_err();
                assert_eq!(error, original);
                let error = { let load_options: &exemel::dom::DocumentLoadOptions = &DocumentLoadOptions::new(); Doc::parse_with_options(exemel::stream::adapters::StringEventReader::from_str_with_options(&xml, load_options.document_options().reader_options()), load_options, Some(&mut |_| Err(original.clone()))) }.unwrap_err();
                assert_eq!(error, original);
                let doc = { let load_options: &exemel::dom::DocumentLoadOptions = &DocumentLoadOptions::new(); Doc::parse_with_options(exemel::stream::adapters::StringEventReader::from_str_with_options(&xml, load_options.document_options().reader_options()), load_options, Some(&mut |request| {
                    let LoadRequest::Resource(request) = request else { panic!("resource"); };
                    request.unavailable();
                    Ok(())
                })) }.unwrap();
                assert_eq!(doc.document_element().unwrap().local_name(), "r");
            }

            #[test]
            fn borrowed_non_send_handler_resolves_nested_dtd_and_entity_origins() {
                for base in [None, Some("https://example.test/root/main.xml")] {
                    let prefix = base.map_or("", |_| "https://example.test/root/");
                    let options = base.map_or_else(DocumentLoadOptions::new, |base| DocumentLoadOptions::new().with_base_uri(base));
                    let seen = Rc::new(RefCell::new(Vec::new()));
                    let mut calls = 0;
                    let mut handler = |request: LoadRequest<'_>| {
                        let LoadRequest::Resource(request) = request else { panic!("resource"); };
                        seen.borrow_mut().push(request.system_id().to_owned());
                        calls += 1;
                        let relative = request.system_id().strip_prefix(prefix).unwrap();
                        let text = match relative {
                            "dtd/main.dtd" => {
                                assert_eq!(request.public_id(), Some("example"));
                                "<!ENTITY % part SYSTEM 'parts/part.dtd'>%part;\
                                 <!ENTITY tail SYSTEM '../entities/tail.ent'>\
                                 <!ATTLIST r id ID #REQUIRED code CDATA 'default'>"
                            }
                            "dtd/parts/part.dtd" => "<!ENTITY body SYSTEM '../../entities/body.ent'>",
                            "entities/body.ent" => "<a>body&tail;</a>",
                            "entities/tail.ent" => "tail",
                            other => panic!("unexpected location {other}"),
                        };
                        request.provide(text);
                        Ok(())
                    };
                    let doc = { let load_options: &exemel::dom::DocumentLoadOptions = &options; Doc::parse_with_options(exemel::stream::adapters::StringEventReader::from_str_with_options("<!DOCTYPE r PUBLIC 'example' 'dtd/main.dtd'><r id='typed'>&body;</r>", load_options.document_options().reader_options()), load_options, Some(&mut handler)) }.unwrap();
                    assert_eq!(calls, 4);
                    assert_eq!(seen.borrow().len(), 4);
                    assert_eq!(doc.root().as_node().string_value(), "bodytail");
                    assert!(doc.element_by_id("typed").is_some());
                    assert_eq!(doc.document_element().unwrap().attribute("code").as_deref(), Some("default"));
                    assert!(doc.to_xml_string().unwrap().contains("dtd/main.dtd"));
                    let expected_origin = format!("{prefix}entities/body.ent");
                    let mut events = doc.events();
                    assert!(exemel::stream::adapters::EventReader::event_origin(&events).is_none());
                    let mut saw_boundary = false;
                    while let Some(event) = exemel::stream::adapters::EventReader::next_event(&mut events) {
                        let event = event.unwrap();
                        let is_entity_root = matches!(
                            event.kind(),
                            EventKind::StartElement { name, .. } if name.local == "a"
                        );
                        if is_entity_root {
                            assert_eq!(
                                exemel::stream::adapters::EventReader::event_origin(&events)
                                    .map(|origin| origin.base_uri()),
                                Some(expected_origin.as_str())
                            );
                            saw_boundary = true;
                        }
                    }
                    assert!(saw_boundary);
                    assert!(exemel::stream::adapters::EventReader::event_origin(&events).is_none());
                    let entity_root = doc.document_element().unwrap().as_node().child_elements_named("a").next().unwrap();
                    let mut subtree = entity_root.events();
                    assert!(matches!(
                        subtree.next().unwrap().unwrap().kind(),
                        EventKind::StartElement { name, .. } if name.local == "a"
                    ));
                    assert_eq!(
                        exemel::stream::adapters::EventReader::event_origin(&subtree)
                            .map(|origin| origin.base_uri()),
                        Some(expected_origin.as_str())
                    );
                }
            }

            #[test]
            fn internal_subset_external_parameter_entities_keep_their_source() {
                let options = DocumentLoadOptions::new().with_base_uri("https://example.test/main.xml");
                let mut seen = Vec::new();
                let doc = { let load_options: &exemel::dom::DocumentLoadOptions = &options; Doc::parse_with_options(exemel::stream::adapters::StringEventReader::from_str_with_options("<!DOCTYPE r [<!ENTITY % part SYSTEM 'parts/part.dtd'>%part;]><r>&text;</r>", load_options.document_options().reader_options()), load_options, Some(&mut |request| {
                        let LoadRequest::Resource(request) = request else { panic!("resource"); };
                        seen.push(request.system_id().to_owned());
                        match request.system_id() {
                            "https://example.test/parts/part.dtd" => request.provide("<!ENTITY text SYSTEM 'text.ent'>"),
                            "https://example.test/parts/text.ent" => request.provide("included"),
                            other => panic!("{other}"),
                        }
                        Ok(())
                    })) }.unwrap();
                assert_eq!(seen.len(), 2);
                assert_eq!(doc.root().as_node().string_value(), "included");
            }

            #[test]
            fn distinct_relative_entities_and_ignored_declarations_keep_correct_origins() {
                let options = DocumentLoadOptions::new().with_base_uri("root/main.xml");
                let mut seen = Vec::new();
                let doc = { let load_options: &exemel::dom::DocumentLoadOptions = &options; Doc::parse_with_options(exemel::stream::adapters::StringEventReader::from_str_with_options("<!DOCTYPE r SYSTEM 'dtd/main.dtd'><r>&left;&right;</r>", load_options.document_options().reader_options()), load_options, Some(&mut |request| {
                        let LoadRequest::Resource(request) = request else { panic!("resource"); };
                        seen.push(request.system_id().to_owned());
                        let text = match request.system_id() {
                            "root/dtd/main.dtd" => "<!ENTITY % a SYSTEM 'a/part.dtd'>%a;<!ENTITY % b SYSTEM 'b/part.dtd'>%b;",
                            "root/dtd/a/part.dtd" => "<![IGNORE[<!ENTITY right SYSTEM 'wrong.ent'>]]><!ENTITY left PUBLIC 'left' 'same.ent'>",
                            "root/dtd/b/part.dtd" => "<!ENTITY right SYSTEM 'same.ent'>",
                            "root/dtd/a/same.ent" => {
                                assert_eq!(request.public_id(), Some("left"));
                                "left"
                            }
                            "root/dtd/b/same.ent" => "right",
                            other => panic!("wrong origin {other}"),
                        };
                        request.provide(text);
                        Ok(())
                    })) }.unwrap();
                assert_eq!(doc.root().as_node().string_value(), "leftright");
                assert_eq!(seen.len(), 5);
            }

            #[test]
            fn string_output_rejects_non_utf8_but_string_input_is_already_decoded() {
                let doc = Doc::parse(exemel::stream::adapters::StringEventReader::from_str("<?xml version='1.0' encoding='UTF-16'?><r>é</r>")).unwrap();
                let options = WriterOptions::new().with_encoding(OutputEncoding::Utf16Le);
                assert!(doc.to_xml_string_with_options(&options).is_err());
                let output = doc.to_xml_string().unwrap();
                assert!(output.starts_with("<?xml "));
                assert_eq!(doc.declaration().unwrap().encoding.as_deref(), Some("UTF-16"));
                assert!(output.contains("UTF-8"), "declare the actual output encoding");
                assert_eq!(Doc::parse(exemel::stream::adapters::StringEventReader::from_str(&output)).unwrap().root().as_node().string_value(), "é");
            }

            #[cfg(feature = "xinclude")]
            #[test]
            fn inclusions_expand_nested_xml_text_selection_and_fallback_before_filtering() {
                use exemel::dom::{IncludeParseMode, NodeRef, XIncludeOptions};
                let options = DocumentOptions::new()
                    .with_xinclude(XIncludeOptions::new())
                    .with_filter(DocumentFilter::new().with_strip_comments(true));
                let options = DocumentLoadOptions::from(options).with_base_uri("https://example.test/main.xml");
                let xml = r#"<r xmlns:xi="http://www.w3.org/2001/XInclude" xml:base="parts/"><xi:include href="part.xml"/><xi:include href="missing.xml"><xi:fallback><backup>fallback</backup></xi:fallback></xi:include><xi:include href="select.xml" xpointer="xpointer(//wanted)"/></r>"#;
                let mut seen = Vec::new();
                let mut selections = 0;
                let doc = { let load_options: &exemel::dom::DocumentLoadOptions = &options; Doc::parse_with_options(exemel::stream::adapters::StringEventReader::from_str_with_options(&xml, load_options.document_options().reader_options()), load_options, Some(&mut |request| {
                    let LoadRequest::Include(request) = request else { panic!("include"); };
                    if let Some(selection) = request.selection() {
                        selections += 1;
                        assert_eq!(selection.expression(), "//wanted");
                        assert!(selection.holder().descendants().any(|node| node.kind() == exemel::model::NodeKind::Comment));
                        let nodes: Vec<_> = selection.holder().descendants()
                            .filter(|node| node.local_name() == Some("wanted"))
                            .map(NodeRef::handle).collect();
                        return request.provide_selection(nodes);
                    }
                    seen.push(request.location().to_owned());
                    match request.location() {
                        "https://example.test/parts/part.xml" => request.provide_xml(r#"<part xmlns:xi="http://www.w3.org/2001/XInclude" xml:base="nested/"><!--remove--><xi:include href="text.txt" parse="text"/></part>"#),
                        "https://example.test/parts/nested/text.txt" => {
                            assert_eq!(request.parse_mode(), IncludeParseMode::Text);
                            request.provide_text("text<&")
                        }
                        "https://example.test/parts/missing.xml" => request.unavailable(),
                        "https://example.test/parts/select.xml" => request.provide_xml("<resource><!--visible to selection--><skip>no</skip><wanted>yes</wanted></resource>"),
                        other => panic!("unexpected inclusion {other}"),
                    }
                })) }.unwrap();
                assert_eq!(selections, 1);
                assert_eq!(exemel::dom::Navigator::base_uri(&doc), Some("https://example.test/main.xml"));
                assert_eq!(seen.len(), 4);
                assert_eq!(doc.root().as_node().string_value(), "text<&fallbackyes");
                assert!(!doc.to_xml_string().unwrap().contains("<!--"));
                let no_expansion = Doc::parse(exemel::stream::adapters::StringEventReader::from_str(&xml)).unwrap();
                assert!(no_expansion.to_xml_string().unwrap().contains("xi:include"));
                assert!({ let load_options: &exemel::dom::DocumentLoadOptions = &options; Doc::parse_with_options(exemel::stream::adapters::StringEventReader::from_str_with_options(&xml, load_options.document_options().reader_options()), load_options, None) }.is_err());
                assert!({ let load_options: &exemel::dom::DocumentLoadOptions = &options; Doc::parse_with_options(exemel::stream::adapters::StringEventReader::from_str_with_options(&xml, load_options.document_options().reader_options()), load_options, Some(&mut |_| Ok(()))) }.is_err());
                let mut calls = 0;
                let malformed = format!("{xml}<late/>");
                assert!({ let load_options: &exemel::dom::DocumentLoadOptions = &options; Doc::parse_with_options(exemel::stream::adapters::StringEventReader::from_str_with_options(&malformed, load_options.document_options().reader_options()), load_options, Some(&mut |_| { calls += 1; Ok(()) })) }.is_err());
                assert_eq!(calls, 0);
            }

            #[cfg(feature = "std")]
            #[test]
            fn files_decode_and_staged_writes_replace_without_leaking_siblings() {
                let files = Files::new(stringify!($module));
                let path = files.path.join("main.xml");
                let doc = Doc::parse(exemel::stream::adapters::StringEventReader::from_str("<r xml:id='x'>é</r>")).unwrap();
                std::fs::write(&path, vec![b'x'; 4096]).unwrap();
                doc.write_file(&path).unwrap();
                assert_eq!(std::fs::read_to_string(&path).unwrap(), doc.to_xml_string().unwrap());
                assert!(exemel::stream::adapters::IoEventReader::from_file(&path).and_then(Doc::parse).unwrap().element_by_id("x").is_some());
                for encoding in [OutputEncoding::Utf16Le, OutputEncoding::Utf16Be] {
                    let options = WriterOptions::new().with_encoding(encoding).with_write_bom(true);
                    doc.write_file_with_options(&path, &options).unwrap();
                    assert_eq!(std::fs::read(&path).unwrap(), doc.to_bytes_with_options(&options).unwrap());
                    assert_eq!(exemel::stream::adapters::IoEventReader::from_file(&path).and_then(Doc::parse).unwrap().root().as_node().string_value(), "é");
                }
                let xml = format!("<r>{}</r>", "chunk&lt;&amp;".repeat(1024));
                let document = Doc::parse(exemel::stream::adapters::StringEventReader::from_str(&xml)).unwrap();
                for encoding in [OutputEncoding::Utf8, OutputEncoding::Utf16Le] {
                    let options = WriterOptions::new()
                        .with_encoding(encoding)
                        .with_output_chunk_size(core::num::NonZeroUsize::new(32).unwrap());
                    document.write_file_with_options(&path, &options).unwrap();
                    assert_eq!(std::fs::read(&path).unwrap(), document.to_bytes_with_options(&options).unwrap());
                    assert_eq!(
                        exemel::stream::adapters::IoEventReader::from_file(&path).and_then(Doc::parse).unwrap().root().as_node().string_value(),
                        "chunk<&".repeat(1024)
                    );
                }
                assert_eq!(std::fs::read_dir(&files.path).unwrap().count(), 1);
                assert!(exemel::stream::adapters::IoEventReader::from_file(files.path.join("missing.xml")).and_then(Doc::parse).is_err());
                for bytes in [b"<r/>trailing".as_slice(), b"<r>", b"\xff\xfe<\0r"] {
                    std::fs::write(&path, bytes).unwrap();
                    assert!(exemel::stream::adapters::IoEventReader::from_file(&path).and_then(Doc::parse).is_err());
                }
                std::fs::write(&path, "<r>limit</r>").unwrap();
                assert!({ let load_options: &exemel::dom::DocumentLoadOptions = &configured(ReaderOptions::new().with_max_document_size(4)); exemel::stream::adapters::IoEventReader::from_file_with_options(&path, load_options.document_options().reader_options()).and_then(|reader| Doc::parse_with_options(reader, load_options, None)) }.is_err());
            }

            #[cfg(feature = "std")]
            #[test]
            fn file_origins_escape_paths_and_never_implicitly_load_resources() {
                let files = Files::new(stringify!($module));
                let directory = files.path.join("space # é");
                std::fs::create_dir(&directory).unwrap();
                let path = directory.join("main.xml");
                std::fs::write(&path, "<!DOCTYPE r SYSTEM 'nested/part.dtd'><r>&body;</r>").unwrap();
                let plain = exemel::stream::adapters::IoEventReader::from_file(&path).and_then(Doc::parse).unwrap();
                assert_eq!(plain.root().as_node().string_value(), "");
                let options = DocumentLoadOptions::new().with_base_uri("https://ignored.test/main.xml");
                let mut locations = Vec::new();
                let doc = { let load_options: &exemel::dom::DocumentLoadOptions = &options; exemel::stream::adapters::IoEventReader::from_file_with_options(&path, load_options.document_options().reader_options()).and_then(|reader| Doc::parse_with_options(reader, load_options, Some(&mut |request| {
                    let LoadRequest::Resource(request) = request else { panic!("resource"); };
                    let location = request.system_id().to_owned();
                    assert!(location.starts_with("file:///"));
                    assert!(location.contains("space%20%23%20%C3%A9/"));
                    assert!(!location.contains("ignored.test"));
                    if location.ends_with("/nested/part.dtd") {
                        request.provide("<!ENTITY body SYSTEM '../body.ent'>");
                    } else {
                        assert!(location.ends_with("/body.ent"));
                        request.provide("resolved");
                    }
                    locations.push(location);
                    Ok(())
                }))) }.unwrap();
                assert_eq!(locations.len(), 2);
                let origin = exemel::dom::Navigator::base_uri(&doc).unwrap();
                assert!(origin.starts_with("file:///"));
                assert!(origin.ends_with("/space%20%23%20%C3%A9/main.xml"));
                assert_eq!(doc.root().as_node().string_value(), "resolved");
            }

            #[cfg(feature = "std")]
            #[test]
            fn file_errors_and_callback_sources_are_preserved() {
                use std::error::Error as _;
                let files = Files::new(stringify!($module));
                let path = files.path.join("main.xml");
                std::fs::write(&path, "<!DOCTYPE r SYSTEM 'external.dtd'><r/>").unwrap();
                let error = { let load_options: &exemel::dom::DocumentLoadOptions = &DocumentLoadOptions::new(); exemel::stream::adapters::IoEventReader::from_file_with_options(&path, load_options.document_options().reader_options()).and_then(|reader| Doc::parse_with_options(reader, load_options, Some(&mut |request| {
                    let LoadRequest::Resource(request) = request else { panic!("resource"); };
                    request.fail(Error::invalid_state(Position::START).with_source(
                        std::io::Error::new(std::io::ErrorKind::PermissionDenied, "resource denied"),
                    ))
                }))) }.unwrap_err();
                assert_eq!(error.source().unwrap().downcast_ref::<std::io::Error>().unwrap().kind(), std::io::ErrorKind::PermissionDenied);
                let doc = Doc::parse(exemel::stream::adapters::StringEventReader::from_str("<r/>")).unwrap();
                assert!(doc.write_file(&files.path).is_err());
                #[cfg(target_os = "linux")]
                {
                    let error = doc.write_file("/dev/full").unwrap_err();
                    assert_eq!(error.kind(), std::io::ErrorKind::StorageFull);
                }
            }

            #[cfg(all(feature = "std", feature = "xinclude"))]
            #[test]
            fn file_inclusions_use_source_uri_xml_base_and_preserve_failure_sources() {
                use std::error::Error as _;
                use exemel::dom::XIncludeOptions;
                let files = Files::new(stringify!($module));
                let path = files.path.join("space #.xml");
                std::fs::write(&path, r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><part xml:base="nested/"><xi:include href="part.xml"/></part></r>"#).unwrap();
                let options = DocumentLoadOptions::from(DocumentOptions::new().with_xinclude(XIncludeOptions::new()));
                let mut calls = 0;
                let doc = { let load_options: &exemel::dom::DocumentLoadOptions = &options; exemel::stream::adapters::IoEventReader::from_file_with_options(&path, load_options.document_options().reader_options()).and_then(|reader| Doc::parse_with_options(reader, load_options, Some(&mut |request| {
                    let LoadRequest::Include(request) = request else { panic!("include"); };
                    calls += 1;
                    assert!(request.location().starts_with("file:///"));
                    assert!(request.location().ends_with("/nested/part.xml"));
                    request.provide_xml("<loaded/>")
                }))) }.unwrap();
                assert_eq!(calls, 1);
                assert!(doc.to_xml_string().unwrap().contains("<loaded"));
                let error = { let load_options: &exemel::dom::DocumentLoadOptions = &options; exemel::stream::adapters::IoEventReader::from_file_with_options(&path, load_options.document_options().reader_options()).and_then(|reader| Doc::parse_with_options(reader, load_options, Some(&mut |request| {
                    let LoadRequest::Include(request) = request else { panic!("include"); };
                    let _ = request.fail(Error::invalid_state(Position::START).with_source(
                        std::io::Error::new(std::io::ErrorKind::PermissionDenied, "include denied"),
                    ));
                    Ok(())
                }))) }.unwrap_err();
                assert_eq!(error.source().unwrap().downcast_ref::<std::io::Error>().unwrap().kind(), std::io::ErrorKind::PermissionDenied);
            }

            #[cfg(all(feature = "std", unix))]
            #[test]
            fn file_source_non_utf8_path_bytes_are_percent_encoded() {
                use std::os::unix::ffi::OsStringExt;
                let files = Files::new(stringify!($module));
                let directory = files.path.join(std::ffi::OsString::from_vec(b"nonutf-\xff".to_vec()));
                std::fs::create_dir(&directory).unwrap();
                let path = directory.join("main.xml");
                std::fs::write(&path, "<!DOCTYPE r SYSTEM 'part.dtd'><r/>").unwrap();
                let mut count = 0;
                { let load_options: &exemel::dom::DocumentLoadOptions = &DocumentLoadOptions::new(); exemel::stream::adapters::IoEventReader::from_file_with_options(path, load_options.document_options().reader_options()).and_then(|reader| Doc::parse_with_options(reader, load_options, Some(&mut |request| {
                    let LoadRequest::Resource(request) = request else { panic!("resource"); };
                    count += 1;
                    assert!(request.system_id().contains("nonutf-%FF/part.dtd"));
                    request.provide("");
                    Ok(())
                }))) }.unwrap();
                assert_eq!(count, 1);
            }

            #[cfg(all(feature = "std", unix))]
            #[test]
            fn direct_write_follows_symlinks_in_place_without_temp_files() {
                use std::os::unix::fs::{MetadataExt, symlink};
                let files = Files::new(stringify!($module));
                let target = files.path.join("target.xml");
                let link = files.path.join("link.xml");
                std::fs::write(&target, "<previous/>").unwrap();
                symlink(&target, &link).unwrap();
                let inode = std::fs::metadata(&target).unwrap().ino();
                Doc::parse(exemel::stream::adapters::StringEventReader::from_str("<new/>")).unwrap().write_file(&link).unwrap();
                assert_eq!(std::fs::metadata(&target).unwrap().ino(), inode);
                assert_eq!(std::fs::read(&target).unwrap(), b"<new></new>");
                assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
                assert_eq!(std::fs::read_dir(&files.path).unwrap().count(), 2);
            }
        }
    };
}

contracts!(mutable, Document);

#[cfg(feature = "readonly-dom")]
contracts!(compact, ReadOnlyDocument);

#[cfg(feature = "std")]
#[test]
fn serialization_failure_surfaces_writer_error_without_temp_files() {
    let files = Files::new("invalid");
    let path = files.path.join("output.xml");
    fs::write(&path, "<previous/>").unwrap();
    let mut doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let invalid = doc.create_element("bad name").unwrap().into_handle();
    let root = doc.document_element_handle().unwrap();
    doc.edit(root.as_node())
        .unwrap()
        .append_child(invalid.as_node())
        .unwrap();
    let error = doc.write_file(&path).unwrap_err();
    assert!(error.get_ref().unwrap().downcast_ref::<Error>().is_some());
    assert_eq!(fs::read_dir(&files.path).unwrap().count(), 1);
}

#[test]
fn parse_readers_borrow_temporary_owned_and_literal_input() {
    let owned: String = String::from("<r><a/></r>");
    let from_owned =
        Document::parse(StringEventReader::from_str(&String::from("<r><a/></r>"))).unwrap();
    let from_ref = Document::parse(StringEventReader::from_str(&owned)).unwrap();
    let from_slice = Document::parse(StringEventReader::from_str("<r><a/></r>")).unwrap();
    for doc in [&from_owned, &from_ref, &from_slice] {
        assert_eq!(
            doc.local_name(
                doc.document_element_handle()
                    .map(ElementHandle::as_node)
                    .unwrap()
            ),
            Some("r")
        );
    }
}

#[test]
fn parse_str_with_resource_requests_reads_external_entities() {
    use exemel::dom::LoadRequest;
    let xml = r#"<!DOCTYPE doc [ <!ENTITY ext SYSTEM "world.txt"> ]><doc>hello &ext;</doc>"#;
    let plain = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::default();
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                xml,
                load_options.document_options().reader_options(),
            ),
            load_options,
            Some(&mut |request| {
                match request {
                    LoadRequest::Resource(request) => request.unavailable(),
                    #[cfg(feature = "xinclude")]
                    LoadRequest::Include(_) => {
                        unreachable!("inclusion loading is disabled")
                    }
                    _ => panic!("unexpected future API variant"),
                }
                Ok(())
            }),
        )
    }
    .unwrap();
    let root = plain
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert!(!plain.string_value(root).contains("world"));

    // Without a handler, the request is unavailable, as with an explicit answer.
    let parsed = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let parsed_root = parsed
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_eq!(parsed.string_value(parsed_root), plain.string_value(root));

    // With a resolver the external parsed entity is read and expanded.
    let mut handler = |request: LoadRequest<'_>| {
        match request {
            LoadRequest::Resource(request) => {
                assert_eq!(request.public_id(), None);
                assert_eq!(request.system_id(), "world.txt");
                request.provide("world");
            }
            #[cfg(feature = "xinclude")]
            LoadRequest::Include(_) => panic!("unexpected inclusion"),
            _ => panic!("unexpected future API variant"),
        }
        Ok(())
    };
    let doc = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::default();
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                xml,
                load_options.document_options().reader_options(),
            ),
            load_options,
            Some(&mut handler),
        )
    }
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_eq!(doc.string_value(root), "hello world");
}
