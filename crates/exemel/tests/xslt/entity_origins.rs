#![expect(clippy::unwrap_used, clippy::panic, reason = "regression assertions")]

use std::cell::RefCell;

use exemel::dom::{
    ByteParser, Document, DocumentFilter, DocumentLoadOptions, DocumentOptions, LoadRequest,
    Navigator, ParserItem, ReadOnlyByteParser, ReadOnlyDocument,
};
use exemel::model::{EventOrigin, XmlEvent};
use exemel::stream::adapters::{EventReader, IoEventReader, StringEventReader};
use exemel::stream::{ReaderOptions, ResourceRequest};
use exemel::xslt::TransformationOptions;

use super::support::{compile, finish_parsed_documents};
use exemel::dom::EventParser;
use exemel::dom::ReadOnlyEventParser;
use exemel::xslt::Stylesheet;

const SOURCE: &str = r#"<!DOCTYPE r [
<!ENTITY outer SYSTEM "https://origin.test/a/outer.ent">
<!ENTITY inner SYSTEM "https://origin.test/b/inner.ent">
]><r xml:base="https://principal.test/root/"><ref>before.xml</ref>lead &outer; tail<ref>after.xml</ref></r>"#;
const OUTER: &str = r#"<?outer meta.xml?><group xml:base="sub/"><ref>one.xml</ref>&inner;<ref>two.xml</ref></group><ref>outside.xml</ref>"#;
const INNER: &str = r#"<group xml:base="../other/"><ref>three.xml</ref></group><?inner pi.xml?>"#;
const EXPECTED: &[&str] = &[
    "https://principal.test/root/before.xml",
    "https://origin.test/a/meta.xml",
    "https://origin.test/a/sub/one.xml",
    "https://origin.test/other/three.xml",
    "https://origin.test/b/pi.xml",
    "https://origin.test/a/sub/two.xml",
    "https://origin.test/a/outside.xml",
    "https://principal.test/root/after.xml",
];
const SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
<xsl:output method="text"/><xsl:template match="/">
<xsl:for-each select="//ref | //processing-instruction()"><xsl:value-of select="document(.)/v"/><xsl:text>|</xsl:text></xsl:for-each>
</xsl:template></xsl:stylesheet>"#;

fn provide(request: ResourceRequest<'_>) {
    let text = match request.system_id() {
        "https://origin.test/a/outer.ent" => OUTER,
        "https://origin.test/b/inner.ent" => INNER,
        uri => panic!("unexpected resource {uri}"),
    };
    request.provide(text);
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "the DOM load handler requires a fallible signature"
)]
fn resource(request: LoadRequest<'_>) -> exemel::Result<()> {
    match request {
        LoadRequest::Resource(request) => provide(request),
        other => panic!("unexpected load request {other:?}"),
    }
    Ok(())
}

fn verify(source: &(impl Navigator + ?Sized), expected: &[&str]) {
    let sheet = compile(SHEET).unwrap();
    let requested = RefCell::new(Vec::new());
    let result = finish_parsed_documents(
        sheet.transform_with_options(
            source,
            TransformationOptions::default(),
            crate::xslt_collected::memory(),
        ),
        &|uri| {
            requested.borrow_mut().push(uri.to_owned());
            Document::parse(StringEventReader::from_str(&format!("<v>{uri}</v>"))).map(Some)
        },
    )
    .unwrap();
    assert_eq!(requested.into_inner(), expected);
    assert_eq!(result.output(), format!("{}|", expected.join("|")));
}

#[derive(Debug)]
struct Forward<R>(R);

impl<'a, R: EventReader<'a>> EventReader<'a> for Forward<R> {
    fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'a>>> {
        self.0.next_event()
    }
    fn base_uri(&self) -> Option<&str> {
        self.0.base_uri()
    }
    fn event_origin(&self) -> Option<EventOrigin<'_>> {
        self.0.event_origin()
    }
    fn next_event_with_resources(
        &mut self,
        base_uri: Option<&str>,
        on_resource: &mut dyn FnMut(ResourceRequest<'_>) -> exemel::Result<()>,
    ) -> Option<exemel::Result<XmlEvent<'_, 'a>>> {
        self.0.next_event_with_resources(base_uri, on_resource)
    }
}

#[test]
fn nested_origins_survive_native_stores_copies_and_filters() {
    for coalesce in [false, true] {
        for strip_pi in [false, true] {
            let reader_options = ReaderOptions::default().with_coalesce_character_data(coalesce);
            let options = DocumentLoadOptions::default().with_document_options(
                DocumentOptions::default().with_filter(
                    DocumentFilter::NONE
                        .with_strip_comments(true)
                        .with_strip_processing_instructions(strip_pi),
                ),
            );
            let source = Document::parse_with_options(
                Forward(StringEventReader::from_str_with_options(
                    SOURCE,
                    &reader_options,
                )),
                &options,
                Some(&mut resource),
            )
            .unwrap();
            let compact = ReadOnlyDocument::parse_with_options(
                Forward(IoEventReader::from_reader_with_options(
                    SOURCE.as_bytes(),
                    &reader_options,
                )),
                &options,
                Some(&mut resource),
            )
            .unwrap();
            let xml = source.to_xml_string().unwrap();
            let expanded = SOURCE.replace("&outer;", &OUTER.replace("&inner;", INNER));
            let reference = Document::parse_with_options(
                StringEventReader::from_str(&expanded),
                &options,
                None,
            )
            .unwrap();
            assert_eq!(xml, reference.to_xml_string().unwrap());
            assert_eq!(xml.matches("xml:base=").count(), 3);
            assert_eq!(compact.to_xml_string().unwrap(), xml);
            let expected: Vec<_> = EXPECTED
                .iter()
                .copied()
                .filter(|uri| !strip_pi || !uri.ends_with("/meta.xml") && !uri.ends_with("/pi.xml"))
                .collect();
            verify(&source, &expected);
            verify(&compact, &expected);
            for copy in [
                source.clone_deep().unwrap(),
                Document::from_document(&source).unwrap(),
                Document::from_document(&compact).unwrap(),
                Document::parse(source.events()).unwrap(),
            ] {
                assert_eq!(copy.to_xml_string().unwrap(), xml);
                verify(&copy, &expected);
                let packed = ReadOnlyDocument::from_document(&copy).unwrap();
                assert_eq!(packed.to_xml_string().unwrap(), xml);
                verify(&packed, &expected);
            }
            let mut appended = Document::new().unwrap();
            let extra = appended.append_document(&source).unwrap();
            let root = appended
                .resolve(extra.as_node())
                .unwrap()
                .children()
                .find(|node| node.as_element().is_some())
                .unwrap()
                .handle();
            appended.root_mut().append_child(root).unwrap();
            verify(&appended, &expected);
        }
    }
}

#[test]
fn incremental_native_builders_keep_origins_across_resource_retries() {
    macro_rules! exercise {
        ($parser:ty) => {
            for size in [1, 7, SOURCE.len()] {
                for coalesce in [false, true] {
                    let options = DocumentOptions::default().with_reader_options(
                        ReaderOptions::default().with_coalesce_character_data(coalesce),
                    );
                    let mut parser = <$parser>::with_resource_requests(&options).unwrap();
                    for part in SOURCE.as_bytes().chunks(size) {
                        let mut operation = parser.push(part).unwrap();
                        while let Some(item) = operation.next_item() {
                            match item.unwrap() {
                                ParserItem::Resource(request) => provide(request),
                                other => panic!("unexpected push result {other:?}"),
                            }
                        }
                    }
                    let mut operation = parser.finish().unwrap();
                    let document = loop {
                        match operation.next_item().unwrap().unwrap() {
                            ParserItem::Resource(request) => provide(request),
                            ParserItem::Complete(document) => break document,
                            other => panic!("unexpected completion {other:?}"),
                        }
                    };
                    verify(&document, EXPECTED);
                }
            }
        };
    }
    exercise!(ByteParser);
    exercise!(ReadOnlyByteParser);
}

#[test]
fn reader_boundaries_do_not_replace_configured_source_uri() {
    let mut reader =
        Forward(StringEventReader::from_str(SOURCE).with_base_uri("https://source.test/main.xml"));
    let mut boundaries = Vec::new();
    while let Some(event) = reader.next_event_with_resources(None, &mut |request| {
        provide(request);
        Ok(())
    }) {
        event.unwrap();
        assert_eq!(reader.base_uri(), Some("https://source.test/main.xml"));
        if let Some(origin) = reader.event_origin() {
            boundaries.push(origin.base_uri().to_owned());
        }
    }
    assert_eq!(
        boundaries,
        [
            "https://origin.test/a/outer.ent",
            "https://origin.test/a/outer.ent",
            "https://origin.test/b/inner.ent",
            "https://origin.test/b/inner.ent",
            "https://origin.test/a/outer.ent",
        ]
    );
    assert_eq!(reader.event_origin(), None);
}

#[test]
fn copied_subtree_keeps_its_inherited_entity_scope() {
    let source = Document::parse_with_options(
        StringEventReader::from_str(SOURCE),
        &DocumentLoadOptions::default(),
        Some(&mut resource),
    )
    .unwrap();
    let one = source
        .root()
        .as_node()
        .descendants()
        .find(|node| node.local_name() == Some("ref") && node.string_value() == "one.xml")
        .unwrap()
        .as_element()
        .unwrap();
    let mut target = Document::new().unwrap();
    target.root_mut().append_events(one.events()).unwrap();
    verify(&target, &["https://origin.test/a/sub/one.xml"]);
    assert!(!target.to_xml_string().unwrap().contains("xml:base"));
}

#[test]
fn auxiliary_document_views_preserve_entity_origins() {
    let source = Document::parse(StringEventReader::from_str("<input/>")).unwrap();
    let sheet = compile(SHEET.replace(
        "//ref | //processing-instruction()",
        "document('fixture')//ref",
    ))
    .unwrap();
    let requested = RefCell::new(Vec::new());
    let result = finish_parsed_documents(
        sheet.transform_with_options(
            &source,
            TransformationOptions::default(),
            crate::xslt_collected::memory(),
        ),
        &|uri| {
            if uri == "fixture" {
                Document::parse_with_options(
                    StringEventReader::from_str(SOURCE),
                    &DocumentLoadOptions::default(),
                    Some(&mut resource),
                )
                .map(Some)
            } else {
                requested.borrow_mut().push(uri.to_owned());
                Document::parse(StringEventReader::from_str("<v>loaded</v>")).map(Some)
            }
        },
    )
    .unwrap();
    assert_eq!(
        result.output(),
        "loaded|loaded|loaded|loaded|loaded|loaded|"
    );
    let expected: Vec<_> = EXPECTED
        .iter()
        .copied()
        .filter(|uri| !uri.ends_with("/meta.xml") && !uri.ends_with("/pi.xml"))
        .collect();
    assert_eq!(requested.into_inner(), expected);
}

#[test]
fn event_sessions_retain_explicit_origin_metadata() {
    macro_rules! exercise {
        ($parser:ty) => {{
            let mut reader = StringEventReader::from_str(SOURCE);
            let mut parser = <$parser>::new().unwrap();
            while let Some(event) = reader.next_event_with_resources(None, &mut |request| {
                provide(request);
                Ok(())
            }) {
                let event = event.unwrap();
                parser
                    .push_with_origin(&event, event.event_origin())
                    .unwrap();
            }
            let mut finish = parser.finish().unwrap();
            let ParserItem::Complete(document) = finish.next_item().unwrap().unwrap() else {
                panic!("unexpected resource request");
            };
            verify(&document, EXPECTED);
        }};
    }
    exercise!(EventParser);
    exercise!(ReadOnlyEventParser);
}

#[test]
fn custom_reader_implementations_need_no_origin_method() {
    struct Legacy<'a>(StringEventReader<'a>);
    impl<'a> EventReader<'a> for Legacy<'a> {
        fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'a>>> {
            self.0.next_event()
        }
    }

    let mut reader = Legacy(StringEventReader::from_str("<r/>"));
    while let Some(event) = reader.next_event() {
        event.unwrap();
        assert_eq!(reader.event_origin(), None);
    }
}

#[test]
fn stylesheet_views_retain_template_entity_origins() {
    let xml = r#"<!DOCTYPE xsl:stylesheet [
    <!ENTITY template SYSTEM "https://origin.test/templates/part.ent">
    ]><xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
    xml:base="https://principal.test/wrong/"><xsl:output method="text"/>&template;</xsl:stylesheet>"#;
    let document = ReadOnlyDocument::parse_with_options(
            StringEventReader::from_str(xml),
            &DocumentLoadOptions::default(),
            Some(&mut |request| {
                let LoadRequest::Resource(request) = request else {
                    panic!("unexpected load request");
                };
                assert_eq!(request.system_id(), "https://origin.test/templates/part.ent");
                request.provide(r#"<xsl:template match="/" xml:base="sub/"><xsl:value-of select="document('target.xml')/v"/></xsl:template>"#);
                Ok(())
            }),
        ).unwrap();
    let sheet = Stylesheet::compile(document)
        .unwrap()
        .into_result()
        .unwrap();
    let source = Document::parse(StringEventReader::from_str("<input/>")).unwrap();
    let result = finish_parsed_documents(
        sheet.transform_with_options(
            &source,
            TransformationOptions::default(),
            crate::xslt_collected::memory(),
        ),
        &|uri| {
            assert_eq!(uri, "https://origin.test/templates/sub/target.xml");
            Document::parse(StringEventReader::from_str("<v>correct</v>")).map(Some)
        },
    )
    .unwrap();
    assert_eq!(result.output(), "correct");
}
