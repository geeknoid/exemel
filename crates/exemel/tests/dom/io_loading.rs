#![expect(clippy::unwrap_used, clippy::panic, reason = "test assertions")]

use crate::io_input::{Input, assert_io_source};
use exemel::dom::DocumentOptions;
use exemel::dom::{Document, DocumentLoadOptions, LoadRequest};
use exemel::stream::{ReaderOptions, adapters::IoEventReader};

macro_rules! stores {
    ($store:ident, $body:block) => {{
        {
            type $store = Document;
            $body
        }
        #[cfg(feature = "readonly-dom")]
        {
            type $store = exemel::dom::ReadOnlyDocument;
            $body
        }
    }};
}

#[test]
fn document_readers_decode_borrowed_sources_and_validate_eof() {
    stores!(D, {
        let mut source = Input::new("<r>caf\u{e9}</r>");
        let doc = D::parse(IoEventReader::from_reader(&mut source)).unwrap();
        assert_eq!(doc.root().as_node().string_value(), "caf\u{e9}");
        assert_eq!(source.position, source.bytes.len());
        let doc = {
            let load_options: &DocumentLoadOptions = &DocumentLoadOptions::default();
            D::parse_with_options(
                IoEventReader::from_reader_with_options(
                    Input::new("<r>caf\u{e9}</r>"),
                    load_options.document_options().reader_options(),
                ),
                load_options,
                None,
            )
        }
        .unwrap();
        assert_eq!(doc.root().as_node().string_value(), "caf\u{e9}");
        for invalid in ["", "<r>", "<r/>tail", "<r/><!--", "<r/><extra/>"] {
            D::parse(IoEventReader::from_reader(Input::new(invalid))).unwrap_err();
        }
        assert_io_source(
            &D::parse(IoEventReader::from_reader(Input::failing("<r/>"))).unwrap_err(),
        );
        let options = DocumentLoadOptions::new().with_document_options(DocumentOptions::from(
            ReaderOptions::default().with_max_depth(1),
        ));
        {
            let load_options: &DocumentLoadOptions = &options;
            D::parse_with_options(
                IoEventReader::from_reader_with_options(
                    Input::new("<r><child/></r>"),
                    load_options.document_options().reader_options(),
                ),
                load_options,
                None,
            )
        }
        .unwrap_err();
    });
}

#[test]
fn document_readers_resolve_resources_only_through_the_handler() {
    stores!(D, {
        let xml = "<!DOCTYPE r SYSTEM 'types.dtd'><r>&value;</r>";
        let plain = D::parse(IoEventReader::from_reader(Input::new(xml))).unwrap();
        assert_eq!(plain.root().as_node().string_value(), "");
        let options =
            DocumentLoadOptions::new().with_base_uri("https://example.test/base/main.xml");
        let mut calls = 0;
        let doc = {
            let load_options: &DocumentLoadOptions = &options;
            D::parse_with_options(
                IoEventReader::from_reader_with_options(
                    Input::new(xml),
                    load_options.document_options().reader_options(),
                ),
                load_options,
                Some(&mut |request| {
                    match request {
                        LoadRequest::Resource(request) => {
                            assert_eq!(request.system_id(), "https://example.test/base/types.dtd");
                            calls += 1;
                            request.provide("<!ENTITY value 'resolved'>");
                        }
                        #[cfg(feature = "xinclude")]
                        LoadRequest::Include(_) => panic!("unexpected inclusion"),
                        _ => panic!("unexpected future API variant"),
                    }
                    Ok(())
                }),
            )
        }
        .unwrap();
        assert_eq!(calls, 1);
        assert_eq!(doc.root().as_node().string_value(), "resolved");
    });
}

#[cfg(feature = "xinclude")]
#[test]
fn reader_inclusions_use_explicit_origin_and_finish_before_filtering() {
    use exemel::dom::{DocumentFilter, DocumentOptions, XIncludeOptions};
    let options = DocumentLoadOptions::from(
        DocumentOptions::new()
            .with_xinclude(XIncludeOptions::new())
            .with_filter(DocumentFilter::new().with_strip_comments(true)),
    )
    .with_base_uri("https://example.test/input/main.xml");
    let xml = r#"<r xmlns:xi="http://www.w3.org/2001/XInclude" xml:base="nested/"><xi:include href="part.xml"/></r>"#;
    stores!(D, {
        let mut calls = 0;
        let doc = {
            let load_options: &DocumentLoadOptions = &options;
            D::parse_with_options(
                IoEventReader::from_reader_with_options(
                    Input::new(xml),
                    load_options.document_options().reader_options(),
                ),
                load_options,
                Some(&mut |request| {
                    let LoadRequest::Include(request) = request else {
                        panic!("expected inclusion");
                    };
                    assert_eq!(
                        request.location(),
                        "https://example.test/input/nested/part.xml"
                    );
                    calls += 1;
                    request.provide_xml("<loaded><!--remove-->content</loaded>")
                }),
            )
        }
        .unwrap();
        assert_eq!(calls, 1);
        assert_eq!(doc.root().as_node().string_value(), "content");
        assert!(!doc.to_xml_string().unwrap().contains("<!--"));
    });
}
