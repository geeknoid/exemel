//! Shared construction, ownership, and output contracts for both DOM stores.
#![expect(clippy::unwrap_used, reason = "contract assertions")]

use bytesbuf::BytesView;
use bytesbuf::mem::testing::FixedBlockMemory;
use exemel::dom::ByteParser;
use exemel::dom::Document;
#[cfg(feature = "xinclude")]
use exemel::dom::XIncludeOptions;
use exemel::stream::{OutputEncoding, WriterOptions};
use exemel::{Error, ErrorCategory, Position, model::EventKind, model::XmlEvent};
use exemel::{stream::ReaderOptions, stream::adapters::StringEventReader};
use std::borrow::Cow;
use std::hash::{Hash, Hasher};
use std::num::NonZero;
use {exemel::dom::DocumentFilter, exemel::dom::DocumentOptions, exemel::dom::ParserItem};

const XML: &str = "<?xml version='1.0'?><r xmlns:p='urn:p'><p:a>é &amp; 😊</p:a></r><!--tail-->";
const EXTERNAL: &str = "<!DOCTYPE r SYSTEM 'external.dtd'><r id='x'>&greeting;</r><!--tail-->";
const DTD: &str = "<!ELEMENT r (#PCDATA)><!ATTLIST r id ID #REQUIRED code CDATA 'value'><!ENTITY greeting 'hello'><!NOTATION png SYSTEM 'png'><!ENTITY image SYSTEM 'image.bin' NDATA png>";

fn collect_bytes(chunks: impl IntoIterator<Item = exemel::Result<BytesView>>) -> Vec<u8> {
    let mut result = Vec::new();
    for chunk in chunks {
        let mut chunk = chunk.unwrap();
        assert!(!chunk.is_empty());
        assert!(chunk.len() <= 65_536);
        chunk.consume_all_slices(|slice| result.extend_from_slice(slice));
    }
    result
}

macro_rules! contracts {
    ($module:ident, $doc:ident, $byte:ident, $event:ident) => {
        mod $module {
            use super::*;
            use exemel::dom::{$doc as Doc, $byte as Bytes, $event as Events};

            fn push(parser: &mut Bytes, input: impl AsRef<[u8]>) {
                let mut operation = parser.push(input).unwrap();
                assert!(operation.next_item().is_none());
                assert!(operation.next_item().is_none());
            }

            fn finish(parser: Bytes) -> Doc {
                let mut operation = parser.finish().unwrap();
                let ParserItem::Complete(doc) = operation.next_item().unwrap().unwrap() else {
                    panic!("unexpected resource request");
                };
                assert!(operation.next_item().is_none());
                assert!(operation.next_item().is_none());
                doc
            }

            #[test]
            fn bytes_decode_every_boundary_and_preserve_trailing_content() {
                let expected = Doc::parse(exemel::stream::adapters::StringEventReader::from_str(&XML)).unwrap().to_xml_string().unwrap();
                let mut inputs = vec![XML.as_bytes().to_vec()];
                for little in [true, false] {
                    let mut input = if little { vec![0xff, 0xfe] } else { vec![0xfe, 0xff] };
                    for unit in XML.encode_utf16() {
                        input.extend(if little { unit.to_le_bytes() } else { unit.to_be_bytes() });
                    }
                    inputs.push(input);
                }
                for input in inputs {
                    for chunk_size in 1..=input.len() {
                        let mut parser = Bytes::new().unwrap();
                        push(&mut parser, Vec::<u8>::new());
                        for chunk in input.chunks(chunk_size) { push(&mut parser, chunk); }
                        assert_eq!(finish(parser).to_xml_string().unwrap(), expected);
                    }
                    let mut parser = Bytes::new().unwrap();
                    push(&mut parser, input);
                    assert_eq!(finish(parser).to_xml_string().unwrap(), expected);
                }
            }

            #[test]
            fn empty_and_truncated_finalization_never_return_a_document() {
                for input in [b"".as_slice(), b"<r>", b"<r>\xc3", b"\xff"] {
                    let mut parser = Bytes::new().unwrap();
                    let error = {
                        let mut operation = parser.push(input).unwrap();
                        operation.next_item().map(|step| step.unwrap_err())
                    };
                    if let Some(error) = error {
                        assert_eq!(parser.finish().unwrap_err(), error);
                    } else {
                        let mut operation = parser.finish().unwrap();
                        operation.next_item().unwrap().unwrap_err();
                        assert!(operation.next_item().is_none());
                    }
                }
            }

            #[test]
            #[cfg(feature = "xinclude")]
            fn source_uri_requires_unstarted_inclusion_finalization() {
                let mut parser = Bytes::new().unwrap();
                let mut operation = parser.push(b"<r/>").unwrap();
                let error = operation.set_base_uri("urn:push").unwrap_err();
                assert_eq!(
                    error.context(),
                    Some("set the source URI before advancing finalization")
                );
                assert!(operation.next_item().is_none());
                drop(operation);
                let mut completion = parser.finish().unwrap();
                assert_eq!(
                    completion.set_base_uri("urn:disabled").unwrap_err().context(),
                    Some("XInclude loading is disabled")
                );
                assert!(matches!(
                    completion.next_item(),
                    Some(Ok(ParserItem::Complete(_)))
                ));
                assert_eq!(
                    completion.set_base_uri("urn:late").unwrap_err().context(),
                    Some("set the source URI before advancing finalization")
                );
                assert!(completion.next_item().is_none());

                let mut parser = Events::new().unwrap();
                let mut reader = StringEventReader::from_str("<r/>");
                while let Some(event) = reader.next_event() {
                    parser.push(&event.unwrap()).unwrap();
                }
                let mut completion = parser.finish().unwrap();
                assert_eq!(
                    completion.set_base_uri("urn:disabled").unwrap_err().context(),
                    Some("XInclude loading is disabled")
                );
                assert!(matches!(
                    completion.next_item(),
                    Some(Ok(ParserItem::Complete(_)))
                ));
                assert_eq!(
                    completion.set_base_uri("urn:late").unwrap_err().context(),
                    Some("set the source URI before advancing finalization")
                );
                assert!(completion.next_item().is_none());
            }

            #[test]
            fn failures_are_once_per_operation_and_sticky_across_calls() {
                let mut parser = Bytes::new().unwrap();
                let error = {
                    let mut operation = parser.push(b"<r></wrong>").unwrap();
                    let error = operation.next_item().unwrap().unwrap_err();
                    assert_eq!(operation.failure(), Some(&error));
                    assert!(operation.next_item().is_none());
                    error
                };
                assert_eq!(parser.failure(), Some(&error));
                assert_eq!(parser.push(b"<r/>").unwrap_err(), error);
                assert_eq!(parser.finish().unwrap_err(), error);

            }

            #[test]
            fn dropped_and_forgotten_byte_operations_cancel() {
                for forget in [false, true] {
                    let mut parser = Bytes::new().unwrap();
                    let operation = parser.push(b"<r/>").unwrap();
                    if forget { std::mem::forget(operation); } else { drop(operation); }
                    let error = parser.push(b"").unwrap_err();
                    assert_eq!(error.category(), ErrorCategory::Cancelled);
                    assert_eq!(parser.failure(), Some(&error));
                    assert_eq!(parser.finish().unwrap_err(), error);
                }
            }

            #[test]
            #[cfg(feature = "xinclude")]
            fn explicit_event_origins_determine_the_base_of_a_real_inclusion_request() {
                let options = DocumentOptions::new().with_xinclude(exemel::dom::XIncludeOptions::new());
                let mut parser = Events::with_options(&options).unwrap();
                let mut reader = StringEventReader::from_str(
                    "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='leaf.xml'/></r>",
                );
                while let Some(event) = reader.next_event() {
                    parser.push_with_origin(
                        &event.unwrap(),
                        Some(exemel::model::EventOrigin::new(
                            "https://example.test/entity/part.xml",
                        )),
                    ).unwrap();
                }
                let mut finalization = parser.finish().unwrap();
                let ParserItem::Include(request) = finalization.next_item().unwrap().unwrap() else {
                    panic!("the relative inclusion must suspend");
                };
                assert_eq!(request.location(), "https://example.test/entity/leaf.xml");
                let resource = Doc::parse(StringEventReader::from_str("<loaded>from resource</loaded>")).unwrap();
                request.provide(&resource).unwrap();
                let ParserItem::Complete(document) = finalization.next_item().unwrap().unwrap() else {
                    panic!("the supplied inclusion must finish");
                };
                assert!(document.to_xml_string().unwrap().contains("<loaded"));
                assert!(document.to_xml_string().unwrap().contains("from resource"));
                assert!(finalization.next_item().is_none());
            }

            #[test]
            fn public_identifiers_route_bound_dtd_and_entity_requests_to_their_content() {
                let xml = b"<!DOCTYPE r PUBLIC '-//EXEMEL//DTD Root//EN' 'root.dtd'><r>&text;</r>";
                let mut parser = Bytes::with_resource_requests(&DocumentOptions::new()).unwrap();
                let mut routed = Vec::new();
                for chunk in xml.chunks(7) {
                    let mut operation = parser.push(chunk).unwrap();
                    while let Some(step) = operation.next_item() {
                        let ParserItem::Resource(request) = step.unwrap() else {
                            panic!("push must not finish the document");
                        };
                        let public = request.public_id().expect("PUBLIC declaration must survive binding");
                        routed.push(public.to_owned());
                        match public {
                            "-//EXEMEL//DTD Root//EN" => request.provide(
                                "<!ENTITY text PUBLIC '-//EXEMEL//TEXT Body//EN' 'body.ent'>",
                            ),
                            "-//EXEMEL//TEXT Body//EN" => request.provide("resolved by public identifier"),
                            other => panic!("unexpected public resource: {other}"),
                        }
                    }
                }
                let document = finish(parser);
                assert_eq!(
                    routed,
                    ["-//EXEMEL//DTD Root//EN", "-//EXEMEL//TEXT Body//EN"]
                );
                assert_eq!(
                    document.to_xml_string().unwrap().split("<r>").nth(1).unwrap(),
                    "resolved by public identifier</r>"
                );
            }

            #[test]
            fn bound_requests_preserve_metadata_and_apply_filters() {
                let options = DocumentOptions::new().with_filter(
                    DocumentFilter::new().with_strip_comments(true).with_strip_doctype(true),
                );
                let mut parser = Bytes::with_resource_requests(&options).unwrap();
                let mut requests = 0;
                for chunk in EXTERNAL.as_bytes().chunks(1) {
                    let mut operation = parser.push(chunk).unwrap();
                    while let Some(step) = operation.next_item() {
                        let ParserItem::Resource(request) = step.unwrap() else {
                            panic!("push must not finish the document");
                        };
                        assert_eq!(request.public_id(), None);
                        assert_eq!(request.system_id(), "external.dtd");
                        requests += 1;
                        request.provide(DTD.to_owned());
                    }
                }
                let doc = finish(parser);
                assert_eq!(requests, 1);
                assert_eq!(doc.element_by_id("x").map(|element| element.as_node().handle()), doc.document_element_handle().map(exemel::dom::ElementHandle::as_node));
                assert_eq!(doc.resolve(doc.document_element_handle().map(exemel::dom::ElementHandle::as_node).unwrap()).unwrap().as_element().unwrap().attribute("code").as_deref(), Some("value"));
                assert_eq!(doc.unparsed_entity_uri("image"), Some("image.bin"));
                assert_eq!(doc.to_xml_string().unwrap(), "<r id=\"x\" code=\"value\">hello</r>");

                let mut handler = |request: exemel::dom::LoadRequest<'_>| {
                    match request {
                        exemel::dom::LoadRequest::Resource(request) => {
                            assert_eq!(request.system_id(), "external.dtd");
                            request.provide(DTD);
                        }
                        #[cfg(feature = "xinclude")]
                        exemel::dom::LoadRequest::Include(_) => panic!("unexpected inclusion"),
                        _ => panic!("unexpected future API variant"),
                    }
                    Ok(())
                };
                let synchronous = { let load_options: &exemel::dom::DocumentLoadOptions = &exemel::dom::DocumentLoadOptions::from(options); Doc::parse_with_options(exemel::stream::adapters::StringEventReader::from_str_with_options(&EXTERNAL, load_options.document_options().reader_options()), load_options, Some(&mut handler)) }.unwrap();
                assert_eq!(synchronous.to_xml_string().unwrap(), doc.to_xml_string().unwrap());
            }

            #[test]
            fn unanswered_requests_cancel_and_explicit_failures_keep_the_original() {
                for forget in [false, true] {
                    let mut parser = Bytes::with_resource_requests(&DocumentOptions::new()).unwrap();
                    {
                        let mut operation = parser.push(EXTERNAL).unwrap();
                        let ParserItem::Resource(request) = operation.next_item().unwrap().unwrap() else {
                            panic!("missing resource request");
                        };
                        if forget { std::mem::forget(request); } else { drop(request); }
                        let error = operation.next_item().unwrap().unwrap_err();
                        assert_eq!(error.category(), ErrorCategory::Cancelled);
                        assert!(operation.next_item().is_none());
                    }
                    assert_eq!(parser.finish().unwrap_err().category(), ErrorCategory::Cancelled);
                }
                let original = Error::invalid_state(Position::START).with_context("loading failed");
                let mut parser = Bytes::with_resource_requests(&DocumentOptions::new()).unwrap();
                {
                    let mut operation = parser.push(EXTERNAL).unwrap();
                    let ParserItem::Resource(request) = operation.next_item().unwrap().unwrap() else {
                        panic!("missing resource request");
                    };
                    assert_eq!(request.fail(original.clone()).unwrap_err(), original);
                    assert_eq!(operation.next_item().unwrap().unwrap_err(), original);
                    assert!(operation.next_item().is_none());
                }
                assert_eq!(parser.failure(), Some(&original));
                assert_eq!(parser.finish().unwrap_err(), original);

            }

            #[test]
            fn unavailable_resources_resume_and_policy_is_not_bypassed() {
                let mut parser = Bytes::with_resource_requests(&DocumentOptions::new()).unwrap();
                let mut operation = parser.push(EXTERNAL).unwrap();
                let ParserItem::Resource(request) = operation.next_item().unwrap().unwrap() else {
                    panic!("missing resource request");
                };
                request.unavailable();
                assert!(operation.next_item().is_none());
                drop(operation);
                let doc = finish(parser);
                assert_eq!(doc.root().as_node().string_value(), "");

                let options = DocumentOptions::from(ReaderOptions::hardened());
                let expected = { let load_options: &exemel::dom::DocumentLoadOptions = &exemel::dom::DocumentLoadOptions::from(options); Doc::parse_with_options(exemel::stream::adapters::StringEventReader::from_str_with_options(&EXTERNAL, load_options.document_options().reader_options()), load_options, None) }.unwrap_err();
                let mut parser = Bytes::with_options(&options).unwrap();
                let actual = parser.push(EXTERNAL).unwrap().next_item().unwrap().unwrap_err();
                assert_eq!(actual.category(), expected.category());
                assert_eq!(parser.finish().unwrap_err(), actual);
            }

            #[test]
            fn filtered_text_preserves_split_runs_and_inherits_unknown_xml_space_values() {
                let filter = DocumentFilter::new().with_strip_whitespace_only_text(true);
                let mut parser = Events::with_filter(filter).unwrap();
                for event in [
                    XmlEvent::new(EventKind::StartDocument { declaration: None }),
                    XmlEvent::start_element(exemel::model::XmlName::new("r")),
                    XmlEvent::text(" \t"),
                    XmlEvent::text("\n"),
                    XmlEvent::text("value"),
                    XmlEvent::text(" \n"),
                    XmlEvent::end_element(exemel::model::XmlName::new("r")),
                    XmlEvent::new(EventKind::EndDocument),
                ] {
                    parser.push(&event).unwrap();
                }
                let mut completion = parser.finish().unwrap();
                let ParserItem::Complete(doc) = completion.next_item().unwrap().unwrap() else {
                    panic!("unexpected resource request");
                };
                assert_eq!(doc.root().as_node().string_value(), " \t\nvalue \n");
                assert_eq!(doc.to_xml_string().unwrap(), "<r> \t\nvalue \n</r>");
                assert!(completion.next_item().is_none());

                let mut parser = Events::with_filter(filter).unwrap();
                let mut source = StringEventReader::from_str(
                    "<r><drop xml:space='unexpected'> \n </drop>\
                     <keep xml:space='preserve'><inherit xml:space='unexpected'> \n </inherit>\
                     <reset xml:space='default'> \n </reset></keep></r>",
                );
                while let Some(event) = source.next_event() {
                    parser.push(&event.unwrap()).unwrap();
                }
                let mut completion = parser.finish().unwrap();
                let ParserItem::Complete(doc) = completion.next_item().unwrap().unwrap() else {
                    panic!("unexpected resource request");
                };
                let root = doc.document_element().unwrap().as_node();
                let mut children = root.child_elements();
                assert_eq!(children.next().unwrap().as_node().string_value(), "");
                let keep = children.next().unwrap();
                let mut children = keep.as_node().child_elements();
                assert_eq!(children.next().unwrap().as_node().string_value(), " \n ");
                assert_eq!(children.next().unwrap().as_node().string_value(), "");
                assert!(children.next().is_none());
                assert_eq!(root.string_value(), " \n ");
                assert!(completion.next_item().is_none());
            }

            #[test]
            fn events_are_borrowed_and_require_complete_document_boundaries() {
                let mut source = StringEventReader::from_str(XML);
                let mut parser = Events::with_filter(DocumentFilter::new().with_strip_comments(true)).unwrap();
                while let Some(event) = source.next_event() {
                    parser.push(&event.unwrap()).unwrap();
                }
                let mut completion = parser.finish().unwrap();
                let ParserItem::Complete(doc) = completion.next_item().unwrap().unwrap() else {
                    panic!("unexpected inclusion request");
                };
                assert_eq!(doc.root().as_node().string_value(), "é & 😊");
                assert!(!doc.to_xml_string().unwrap().contains("tail"));

                let mut parser = Events::new().unwrap();
                parser.push(&XmlEvent::new(EventKind::StartDocument { declaration: None })).unwrap();
                let error = parser.push(&XmlEvent::new(EventKind::EndDocument)).unwrap_err();
                assert_eq!(parser.failure(), Some(&error));
                assert_eq!(parser.push(&XmlEvent::new(EventKind::EndDocument)).unwrap_err(), error);
                assert_eq!(
                    parser.push_many([XmlEvent::new(EventKind::EndDocument)]).unwrap_err(),
                    error
                );
                assert_eq!(parser.finish().unwrap_err(), error);

                let mut source = StringEventReader::from_str("<r/>");
                let mut parser = Events::new().unwrap();
                while let Some(event) = source.next_event() {
                    let event = event.unwrap();
                    if matches!(event.kind(), EventKind::EndDocument) { break; }
                    parser.push(&event).unwrap();
                }
                parser.finish().unwrap_err();
            }

            #[test]
            fn text_accessors_borrow_single_runs_and_own_concatenations() {
                let doc = Doc::parse(exemel::stream::adapters::StringEventReader::from_str("<r>single</r>")).unwrap();
                let root = doc.document_element().unwrap();
                assert!(matches!(root.as_node().string_value(), Cow::Borrowed("single")));
                assert!(matches!(root.direct_text(), Cow::Borrowed("single")));
                let doc = Doc::parse(exemel::stream::adapters::StringEventReader::from_str("<r>first<a>middle</a>last</r>")).unwrap();
                let root = doc.document_element().unwrap();
                assert!(matches!(root.as_node().string_value(), Cow::Owned(ref text) if text == "firstmiddlelast"));
                assert!(matches!(root.direct_text(), Cow::Owned(ref text) if text == "firstlast"));
            }

            #[test]
            fn all_output_encodings_agree_and_chunks_outlive_source_and_memory() {
                let input = format!("<r xmlns:p='urn:p'><empty/><p:a>{}</p:a><empty/></r>", "é &amp; ".repeat(1500));
                for encoding in [OutputEncoding::Utf8, OutputEncoding::Utf16Le, OutputEncoding::Utf16Be] {
                    let options = WriterOptions::new().with_encoding(encoding).with_write_bom(true)
                        .with_output_chunk_size(NonZero::new(1024).unwrap());
                    let expected = Doc::parse(exemel::stream::adapters::StringEventReader::from_str(&(&input))).unwrap().to_bytes_with_options(&options).unwrap();
                    let retained = {
                        let doc = Doc::parse(exemel::stream::adapters::StringEventReader::from_str(&(&input))).unwrap();
                        let memory = FixedBlockMemory::new(NonZero::new(17).unwrap());
                        let mut operation = doc.to_chunks_with_options(options.clone(), &memory);
                        let chunks = operation.by_ref().collect::<Result<Vec<_>, _>>().unwrap();
                        assert!(operation.next().is_none());
                        assert!(operation.failure().is_none());
                        chunks
                    };
                    assert!(retained.len() > 1);
                    assert_eq!(collect_bytes(retained.into_iter().map(Ok)), expected);
                    let mut parser = Bytes::new().unwrap();
                    push(&mut parser, &expected);
                    let doc = finish(parser);
                    assert_eq!(doc.root().as_node().string_value(), "é & ".repeat(1500));
                    if encoding != OutputEncoding::Utf8 {
                        assert!(doc.to_xml_string_with_options(&options).unwrap_err().is_invalid_encoding());
                    }
                }
                let doc = Doc::parse(exemel::stream::adapters::StringEventReader::from_str(&XML)).unwrap();
                let memory = FixedBlockMemory::new(NonZero::new(23).unwrap());
                assert_eq!(collect_bytes(doc.to_chunks(&memory)), doc.to_bytes().unwrap());
                assert_eq!(doc.to_bytes().unwrap(), doc.to_xml_string().unwrap().into_bytes());
            }

            #[test]
            fn event_structure_is_checked_before_discarded_content() {
                let mut source = StringEventReader::from_str("<!DOCTYPE r><r/>");
                let mut parser = Events::with_filter(DocumentFilter::new().with_strip_doctype(true)).unwrap();
                let mut saw_doctype = false;
                while let Some(event) = source.next_event() {
                    let event = event.unwrap();
                    if matches!(event.kind(), EventKind::Doctype(_)) { saw_doctype = true; }
                    if matches!(event.kind(), EventKind::EndDocument) { break; }
                    parser.push(&event).unwrap();
                }
                assert!(saw_doctype);
                let doctype = XmlEvent::new(EventKind::Doctype(exemel::model::DoctypeInfo { name: "r".into(), public_id: None, system_id: None }));
                let error = parser.push(&doctype).unwrap_err();
                assert_eq!(parser.finish().unwrap_err(), error);

                let mut source = StringEventReader::from_str("<r/>");
                let mut parser = Events::new().unwrap();
                while let Some(event) = source.next_event() {
                    parser.push(&event.unwrap()).unwrap();
                }
                let error = parser.push(&XmlEvent::new(EventKind::EndDocument)).unwrap_err();
                assert_eq!(error.category(), ErrorCategory::InvalidState);
                assert_eq!(parser.finish().unwrap_err(), error);

                let mut source = StringEventReader::from_str("<r/>");
                let mut parser = Events::new().unwrap();
                for _ in 0..2 {
                    parser.push(&source.next_event().unwrap().unwrap()).unwrap();
                }
                let error = parser.push(&XmlEvent::new(EventKind::EntityReference("unexpanded"))).unwrap_err();
                assert_eq!(error.category(), ErrorCategory::UnsupportedFeature);
                assert_eq!(parser.finish().unwrap_err(), error);
            }

            #[test]
            fn chunk_output_matches_collectors_for_nested_empty_nodes_and_pretty_output() {
                let memory = FixedBlockMemory::new(NonZero::new(17).unwrap());
                for input in ["<r/>", "<r><a><b/></a><c/></r>", "<?xml version='1.0'?><r><a/></r>", "<r>before<a/>after</r>"] {
                    let doc = Doc::parse(exemel::stream::adapters::StringEventReader::from_str(&input)).unwrap();
                    for indent in [None, Some("  ".into())] {
                        let options = WriterOptions::new().with_indent(indent);
                        assert_eq!(collect_bytes(doc.to_chunks_with_options(options.clone(), &memory)), doc.to_bytes_with_options(&options).unwrap());
                    }
                }
            }

            #[cfg(feature = "std")]
            #[test]
            fn resource_causes_remain_inspectable() {
                use std::error::Error as _;
                let original = Error::invalid_state(Position::START)
                    .with_context("resource failed")
                    .with_source(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied"));
                let mut parser = Bytes::with_resource_requests(&DocumentOptions::new()).unwrap();
                {
                    let mut operation = parser.push(EXTERNAL).unwrap();
                    let ParserItem::Resource(request) = operation.next_item().unwrap().unwrap() else { panic!("missing request"); };
                    request.fail(original).unwrap_err();
                    operation.next_item().unwrap().unwrap_err();
                }
                let error = parser.finish().unwrap_err();
                assert_eq!(error.source().unwrap().downcast_ref::<std::io::Error>().unwrap().kind(), std::io::ErrorKind::PermissionDenied);
            }

            #[cfg(feature = "std")]
            #[test]
            fn configured_direct_file_output_uses_the_requested_encoding() {
                let scratch = crate::scratch_dir::ScratchDir::new();
                let path = scratch.path().join("encoded.xml");
                let doc = Doc::parse(exemel::stream::adapters::StringEventReader::from_str("<r>é</r>")).unwrap();
                let options = WriterOptions::new().with_encoding(OutputEncoding::Utf16Be).with_write_bom(true);
                doc.write_file_with_options(&path, &options).unwrap();
                let actual = std::fs::read(&path).unwrap();
                std::fs::remove_file(path).unwrap();
                assert_eq!(actual, doc.to_bytes_with_options(&options).unwrap());
            }
        }
    };
}

contracts!(mutable, Document, ByteParser, EventParser);
#[cfg(feature = "readonly-dom")]
contracts!(
    compact,
    ReadOnlyDocument,
    ReadOnlyByteParser,
    ReadOnlyEventParser
);

#[test]
fn configuration_has_value_traits_and_does_not_retain_borrows() {
    fn hash(value: impl Hash) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        value.hash(&mut hasher);
        hasher.finish()
    }
    let default = DocumentOptions::new();
    assert_eq!(default, DocumentOptions::default());
    for filter in [
        DocumentFilter::new().with_strip_comments(true),
        DocumentFilter::new().with_strip_processing_instructions(true),
        DocumentFilter::new().with_strip_whitespace_only_text(true),
        DocumentFilter::new().with_strip_declaration(true),
        DocumentFilter::new().with_strip_doctype(true),
    ] {
        let changed = default.with_filter(filter);
        assert_ne!(changed, default);
        assert_ne!(hash(changed), hash(default));
    }
    let hardened = default.with_reader_options(ReaderOptions::hardened());
    assert_ne!(hardened, default);
    assert_ne!(hash(hardened), hash(default));
    assert_eq!(hardened.reader_options(), &ReaderOptions::hardened());
    let filter = DocumentFilter::new()
        .with_strip_comments(true)
        .with_strip_processing_instructions(true)
        .with_strip_whitespace_only_text(true)
        .with_strip_declaration(true)
        .with_strip_doctype(true);
    assert!(
        filter.strip_comments()
            && filter.strip_processing_instructions()
            && filter.strip_whitespace_only_text()
            && filter.strip_declaration()
            && filter.strip_doctype()
    );
    assert_eq!(default.with_filter(filter).filter(), filter);
    #[cfg(feature = "xinclude")]
    {
        let options = XIncludeOptions::new();
        assert_eq!(options, XIncludeOptions::default());
        for changed in [options.with_base_fixup(true), options.with_lang_fixup(true)] {
            assert_ne!(changed, options);
            assert_ne!(hash(changed), hash(options));
        }
    }
    let mut parser = {
        let options = DocumentOptions::new();
        ByteParser::with_options(&options).unwrap()
    };
    assert!(parser.push(b"<r/>").unwrap().next_item().is_none());
    assert!(matches!(
        parser.finish().unwrap().next_item(),
        Some(Ok(ParserItem::Complete(_)))
    ));
}

#[test]
fn chunk_errors_appear_once_and_early_drop_does_not_poison_the_document() {
    let mut doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let memory = FixedBlockMemory::new(NonZero::new(17).unwrap());
    let comment = doc.create_comment("bad--comment").unwrap().into_handle();
    doc.edit(doc.root_handle())
        .unwrap()
        .append_child(comment)
        .unwrap();
    let mut chunks = doc.to_chunks(&memory);
    let error = loop {
        if let Err(error) = chunks.next().unwrap() {
            break error;
        }
    };
    assert_eq!(error.category(), ErrorCategory::InvalidInput);
    assert_eq!(chunks.failure(), Some(&error));
    assert!(chunks.next().is_none());
    assert!(chunks.next().is_none());
    drop(chunks);
    doc.edit(comment).unwrap().detach().unwrap();
    drop(doc.to_chunks(&memory));
    assert_eq!(collect_bytes(doc.to_chunks(&memory)), b"<r></r>");
}
