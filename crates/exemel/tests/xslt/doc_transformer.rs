#![expect(clippy::panic, reason = "test code")]
#![expect(clippy::unwrap_used, reason = "integration test assertions")]

#[cfg(feature = "readonly-dom")]
use crate::legacy_dom::node_provider;
use crate::xslt_collected::CollectTransform as _;
use crate::xslt_collected::memory;
use core::num::NonZeroUsize;
use core::ptr;
#[cfg(feature = "readonly-dom")]
use exemel::dom::NodeAccessError;
#[cfg(feature = "readonly-dom")]
use exemel::dom::NodeHandle;
#[cfg(feature = "readonly-dom")]
use exemel::dom::NodeProvider;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
#[cfg(feature = "readonly-dom")]
use exemel::dom::SourceDocument;
use exemel::dom::{Document, Navigator};
#[cfg(feature = "readonly-dom")]
use exemel::model::Declaration;
#[cfg(feature = "readonly-dom")]
use exemel::model::ExpandedName;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::{DocTransformer, OutputFormat, TransformationItem, TransformationOptions};
use exemel::{Error, Position};
#[cfg(feature = "readonly-dom")]
use node_provider::{provider_links, provider_reads, provider_values};
use std::fmt::Write as _;
use std::io;
use std::sync::Barrier;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

#[test]
fn concurrent_stylesheet_transforms_isolate_parameters_keys_and_sources() {
    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0"
            xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
          <xsl:output method="text"/>
          <xsl:param name="label" select="'default'"/>
          <xsl:key name="by-id" match="item" use="@id"/>
          <xsl:template match="/">
            <xsl:for-each select="r/item">
              <xsl:sort select="@id"/>
              <xsl:value-of select="$label"/><xsl:text>:</xsl:text>
              <xsl:value-of select="key('by-id', @id)/@value"/><xsl:text>;</xsl:text>
            </xsl:for-each>
          </xsl:template>
        </xsl:stylesheet>"#,
    )
    .expect("stylesheet");
    let sources = [
        "<r><item id='b' value='blue'/><item id='a' value='red'/></r>",
        "<r><item id='a' value='green'/><item id='b' value='gold'/></r>",
    ]
    .map(|xml| Document::parse(StringEventReader::from_str(xml)).expect("source"));
    let values = [("red", "blue"), ("green", "gold")];
    let start = Barrier::new(8);
    thread::scope(|scope| {
        for worker in 0..8 {
            let sheet = &sheet;
            let sources = &sources;
            let start = &start;
            scope.spawn(move || {
                start.wait();
                for iteration in 0..32 {
                    let source = (worker + iteration) % 2;
                    let label = format!("{worker}-{iteration}");
                    let options = TransformationOptions::new().with_param("label", &label);
                    let result = sheet
                        .collect_transform_with_options(&sources[source], &options)
                        .expect("concurrent transform");
                    assert_eq!(
                        result.output(),
                        format!("{label}:{};{label}:{};", values[source].0, values[source].1),
                    );
                    assert_eq!(result.messages(), &[] as &[String]);
                }
            });
        }
    });
}

#[test]
fn request_completion_races_session_debug_and_drop() {
    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0"
            xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
          <xsl:output method="text"/>
          <xsl:template match="/"><xsl:value-of select="document('extra.xml')/extra"/></xsl:template>
        </xsl:stylesheet>"#,
    )
    .unwrap();
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    for cancel in [false, true] {
        for _ in 0..64 {
            let mut driver = sheet.transform(&source, memory());
            let request = loop {
                match driver.next().transpose().unwrap() {
                    Some(TransformationItem::Document(request)) => break request,
                    Some(TransformationItem::Output(_) | TransformationItem::Message(_)) => {}
                    None => panic!("missing document request"),
                }
            };
            let auxiliary =
                Document::parse(StringEventReader::from_str("<extra>loaded</extra>")).unwrap();
            let start = Barrier::new(2);
            thread::scope(|scope| {
                let completion = scope.spawn(|| {
                    start.wait();
                    request.provide(auxiliary)
                });
                start.wait();
                for _ in 0..if cancel { 1 } else { 8 } {
                    assert!(format!("{driver:?}").contains("DocTransformer"));
                    if !cancel {
                        thread::yield_now();
                    }
                }
                if cancel {
                    drop(driver);
                    if let Err(error) = completion.join().expect("request completion") {
                        assert!(error.to_string().contains("cancelled"), "{error}");
                    }
                } else {
                    completion
                        .join()
                        .expect("request completion")
                        .expect("live session");
                    let mut output = Vec::new();
                    for item in driver {
                        match item.unwrap() {
                            TransformationItem::Output(bytes) => output.extend(bytes.to_vec()),
                            other => panic!("unexpected item after document completion: {other:?}"),
                        }
                    }
                    assert_eq!(output, b"loaded");
                }
            });
        }
    }
}

#[test]
fn invalid_computed_pi_targets_never_reach_streamed_output() {
    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0"
            xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
          <xsl:output method="xml" omit-xml-declaration="yes"/>
          <xsl:template match="/"><out><xsl:processing-instruction name="{/r/@target}">data</xsl:processing-instruction></out></xsl:template>
        </xsl:stylesheet>"#,
    )
    .unwrap();
    let source = Document::parse(StringEventReader::from_str(
        r#"<r target="x?>&lt;injected/>&lt;?y"/>"#,
    ))
    .unwrap();
    let options =
        TransformationOptions::new().with_output_chunk_size(NonZeroUsize::new(1).unwrap());
    let mut driver = sheet.transform_with_options(&source, options, memory());
    let mut output = Vec::new();
    let error = loop {
        match driver.next() {
            Some(Ok(TransformationItem::Output(bytes))) => output.extend(bytes.to_vec()),
            Some(Err(error)) => break error,
            other => panic!("expected target validation error, got {other:?}"),
        }
    };
    assert!(error.to_string().contains("non-'xml' NCName"), "{error}");
    assert!(!String::from_utf8(output).unwrap().contains("<?"));
    assert_eq!(driver.next(), None);
}

#[cfg(feature = "readonly-dom")]
struct NoCopy<'a> {
    source: &'a ReadOnlyDocument,
    copies: AtomicUsize,
}

#[cfg(feature = "readonly-dom")]
impl NodeProvider for NoCopy<'_> {
    fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
        node_provider::visit(self.source, visitor);
    }
    fn root_handle(&self) -> NodeHandle {
        self.source.root().as_node().handle()
    }
    fn declaration(&self) -> Option<&Declaration> {
        self.source.declaration()
    }
    fn doctype_info(
        &self,
        node: NodeHandle,
    ) -> Result<Option<(&str, Option<&str>, Option<&str>)>, NodeAccessError> {
        Ok(self.source.resolve(node)?.doctype_info())
    }
    fn is_unparsed_entity(&self, name: &str) -> bool {
        self.source.is_unparsed_entity(name)
    }
    fn unparsed_entity_uri(&self, name: &str) -> Option<&str> {
        self.source.unparsed_entity_uri(name)
    }
    fn for_each_unparsed_entity(&self, visit: &mut dyn FnMut(&str, &str)) {
        self.copies.fetch_add(1, Ordering::Relaxed);
        self.source.for_each_unparsed_entity(visit);
    }
    fn for_each_declared_id_attribute<'a>(&'a self, visitor: &mut dyn FnMut(ExpandedName<'a>)) {
        self.source.for_each_declared_id_attribute(visitor);
    }
    provider_reads!(self => self.source);
}

#[test]
fn navigator_driver_drains_deferred_text_after_doctype_header() {
    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:output method="xml" doctype-system="urn:system" omit-xml-declaration="yes"/>
            <xsl:template match="/"><xsl:text>pre</xsl:text><doc/></xsl:template>
        </xsl:stylesheet>"#,
    )
    .unwrap();
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let expected = sheet.collect_transform(&source).unwrap().into_output();
    let mut driver = sheet.transform(&source, memory());
    let Some(TransformationItem::Output(first)) = driver.next().transpose().unwrap() else {
        panic!("missing doctype output");
    };
    let first = first.to_vec();
    assert!(first.starts_with(b"<!DOCTYPE doc SYSTEM \"urn:system\">"));
    let mut rest = Vec::new();
    while let Some(TransformationItem::Output(chunk)) = driver.next().transpose().unwrap() {
        rest.extend_from_slice(&chunk.to_vec());
    }
    assert_ne!(rest.len(), 0);
    assert_eq!([first, rest].concat(), expected.as_bytes());
}

#[test]
fn xml_doctype_is_omitted_without_root_element() {
    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:output method="xml" doctype-system="urn:system" omit-xml-declaration="yes"/>
            <xsl:template match="/"><xsl:text>body</xsl:text></xsl:template>
        </xsl:stylesheet>"#,
    )
    .unwrap();
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let expected = sheet.collect_transform(&source).unwrap().into_output();
    assert_eq!(expected, "body");
    let mut driver = sheet.transform(&source, memory());
    let mut streamed = Vec::new();
    while let Some(TransformationItem::Output(chunk)) = driver.next().transpose().unwrap() {
        streamed.extend_from_slice(&chunk.to_vec());
    }
    assert_eq!(streamed, b"body");
}

#[test]
fn navigator_driver_delivers_declaration_when_result_has_no_nodes() {
    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:output method="xml"/>
            <xsl:template match="/"/>
        </xsl:stylesheet>"#,
    )
    .unwrap();
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let mut driver = sheet.transform(&source, memory());
    let Some(TransformationItem::Output(view)) = driver.next().transpose().unwrap() else {
        panic!("missing XML declaration");
    };
    assert_eq!(view, b"<?xml version=\"1.0\"?>");
    assert_eq!(driver.next().transpose().unwrap(), None);
}

#[test]
fn navigator_driver_debug_and_output_track_delivery() {
    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:output method="xml" omit-xml-declaration="yes"/>
            <xsl:template match="/"><out>payload</out></xsl:template>
        </xsl:stylesheet>"#,
    )
    .unwrap();
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let mut driver = sheet.transform(&source, memory());
    assert!(format!("{driver:?}").contains("started: false"));
    let mut output = Vec::new();
    loop {
        match driver.next().transpose().unwrap() {
            Some(TransformationItem::Output(mut chunk)) => {
                chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
            }
            None => break,
            Some(TransformationItem::Message(_)) => {}
            Some(TransformationItem::Document(request)) => {
                panic!("unexpected document request: {}", request.location())
            }
        }
        assert!(format!("{driver:?}").contains("started: true"));
    }
    assert_eq!(output, b"<out>payload</out>");
    assert_eq!(driver.next().transpose().unwrap(), None);
    assert!(format!("{driver:?}").contains("finished: true"));
}

#[test]
fn owned_output_chunks_survive_partial_writes() {
    use std::io::Write;

    #[derive(Default)]
    struct ShortWriter {
        bytes: Vec<u8>,
        writes: usize,
    }

    impl Write for ShortWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let count = buf.len().min(7);
            self.bytes.extend_from_slice(&buf[..count]);
            self.writes += 1;
            Ok(count)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:output method="text"/>
            <xsl:template match="/"><xsl:value-of select="/r"/></xsl:template>
        </xsl:stylesheet>"#,
    )
    .unwrap();
    let mut expected = String::new();
    for i in 0..4000 {
        write!(expected, "{i:04}:é;").unwrap();
    }
    let source =
        Document::parse(StringEventReader::from_str(&(format!("<r>{expected}</r>")))).unwrap();
    let mut driver = sheet.transform(&source, memory());
    let mut writer = ShortWriter::default();
    let mut chunks = 0;
    loop {
        match driver.next().transpose().unwrap() {
            Some(TransformationItem::Output(mut chunk)) => {
                assert_ne!(chunk.len(), 0);
                assert!(chunk.len() <= TransformationOptions::default().output_chunk_size().get());
                chunks += 1;
                while !chunk.is_empty() {
                    let count = writer.write(chunk.first_slice()).unwrap();
                    assert!(count > 0);
                    chunk.advance(count);
                }
            }
            None => break,
            Some(TransformationItem::Message(_)) => {}
            Some(TransformationItem::Document(request)) => {
                panic!("unexpected document request: {}", request.location())
            }
        }
    }
    assert!(chunks > 3);
    assert!(writer.writes > chunks);
    assert_eq!(writer.bytes, expected.as_bytes());
    for _ in 0..3 {
        assert_eq!(driver.next().transpose().unwrap(), None);
    }
}

#[test]
fn borrowed_navigator_copies_source_text_and_comments_without_mutation() {
    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:output method="xml" omit-xml-declaration="yes"/>
            <xsl:template match="/"><out><xsl:apply-templates select="/r/node()"/></out></xsl:template>
            <xsl:template match="text() | comment()"><xsl:copy/></xsl:template>
        </xsl:stylesheet>"#,
    )
    .unwrap();
    let source =
        Document::parse(StringEventReader::from_str("<r>before<!--memo-->after</r>")).unwrap();
    let expected = sheet.collect_transform(&source).unwrap().into_output();
    assert_eq!(
        drain_with_messages(sheet.transform(&source, memory()), &[]),
        expected.as_bytes()
    );
    assert_eq!(expected, "<out>before<!--memo-->after</out>");
    assert_eq!(
        source.to_xml_string().unwrap(),
        "<r>before<!--memo-->after</r>"
    );
}

const SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="xml" omit-xml-declaration="yes"/>
  <xsl:param name="tag" select="'fallback'"/>
  <xsl:template match="/">
    <xsl:message>started</xsl:message>
    <out tag="{$tag}"><xsl:value-of select="/root"/></out>
  </xsl:template>
</xsl:stylesheet>"#;

fn drain(driver: DocTransformer<'_, impl Navigator + ?Sized>) -> Vec<u8> {
    drain_with_messages(driver, &["started"])
}

fn drain_with_messages(
    driver: DocTransformer<'_, impl Navigator + ?Sized>,
    expected_messages: &[&str],
) -> Vec<u8> {
    drain_with_documents(driver, expected_messages, &|_| None)
}

fn drain_with_documents(
    mut driver: DocTransformer<'_, impl Navigator + ?Sized>,
    expected_messages: &[&str],
    load: &dyn Fn(&str) -> Option<String>,
) -> Vec<u8> {
    let mut messages = Vec::new();
    let mut output = Vec::new();
    loop {
        match driver.next().transpose().unwrap() {
            None => break,
            Some(TransformationItem::Message(message)) => messages.push(message),
            Some(TransformationItem::Document(request)) => match load(request.location()) {
                Some(xml) => request
                    .provide(Document::parse(StringEventReader::from_str(&xml)).unwrap())
                    .unwrap(),
                None => request.unavailable().unwrap(),
            },
            Some(TransformationItem::Output(mut chunk)) => {
                assert_ne!(chunk.len(), 0);
                assert!(chunk.len() <= TransformationOptions::default().output_chunk_size().get());
                while !chunk.is_empty() {
                    let slice = chunk.first_slice();
                    let count = slice.len().min(3);
                    output.extend_from_slice(&slice[..count]);
                    chunk.advance(count);
                }
            }
        }
    }
    assert_eq!(driver.next().transpose().unwrap(), None);
    assert_eq!(messages, expected_messages);
    output
}

#[test]
fn output_is_caller_driven_and_options_and_messages_are_preserved() {
    let sheet = super::support::compile(SHEET).unwrap();
    let source = Document::parse(StringEventReader::from_str(
        &(format!("<root>{}</root>", "é".repeat(5000))),
    ))
    .unwrap();
    let options = TransformationOptions::new().with_param("tag", "custom");
    let expected = sheet
        .collect_transform_with_options(&Document::from_document(&source).unwrap(), &options)
        .unwrap();
    assert_eq!(
        drain(sheet.transform_with_options(&source, options, memory())),
        expected.output().as_bytes()
    );
    assert!(expected.output().contains("tag=\"custom\""));
    assert_eq!(expected.messages(), ["started"]);
    assert_eq!(
        drain(sheet.transform(&source, memory())),
        sheet
            .collect_transform(&Document::from_document(&source).unwrap())
            .unwrap()
            .into_output()
            .as_bytes()
    );
}

#[test]
fn borrowed_driver_preserves_output_method_and_document_metadata() {
    let source = Document::parse(StringEventReader::from_str("<root>text</root>")).unwrap();
    for output in [
        r#"<xsl:output method="xml" doctype-system="urn:doc" encoding="UTF-8"/>"#,
        r#"<xsl:output method="html" omit-xml-declaration="yes"/>"#,
        r#"<xsl:output method="text"/>"#,
    ] {
        let sheet = super::support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                 {output}
                 <xsl:template match="/"><out><xsl:value-of select="/root"/></out></xsl:template>
               </xsl:stylesheet>"#
        ))
        .unwrap();
        let expected = sheet
            .collect_transform(
                &Document::parse(StringEventReader::from_str("<root>text</root>")).unwrap(),
            )
            .unwrap()
            .into_output();
        assert_eq!(
            drain_with_messages(sheet.transform(&source, memory()), &[]),
            expected.as_bytes(),
            "{output}"
        );
    }
}

#[test]
fn automatic_output_matches_the_selected_explicit_serializer() {
    let cases = [
        ("<html><head/><body><br/>hello</body></html>", "html"),
        ("<HtMl><br/></HtMl>", "html"),
        ("<html>leading child text<br/></html>", "html"),
        ("<html><xsl:comment>child</xsl:comment><br/></html>", "html"),
        (
            "<html><xsl:processing-instruction name=\"child\">data</xsl:processing-instruction><br/></html>",
            "html",
        ),
        ("<xsl:text> &#13;\n\t</xsl:text><html><br/></html>", "html"),
        (
            "<xsl:comment>before</xsl:comment><html><br/></html>",
            "html",
        ),
        (
            "<xsl:processing-instruction name=\"before\">data</xsl:processing-instruction><html><br/></html>",
            "html",
        ),
        (
            "<xsl:text> \n</xsl:text><xsl:comment>before</xsl:comment><xsl:processing-instruction name=\"before\">data</xsl:processing-instruction><html/>",
            "html",
        ),
        ("<html xmlns=\"urn:html\"><br/></html>", "xml"),
        ("<h:html xmlns:h=\"urn:html\"><h:br/></h:html>", "xml"),
        ("<htmlish><br/></htmlish>", "xml"),
        ("<xsl:text>text</xsl:text><html><br/></html>", "xml"),
        ("<xsl:text>&#160;</xsl:text><html><br/></html>", "xml"),
        (
            "<xsl:comment>only</xsl:comment><xsl:processing-instruction name=\"only\">data</xsl:processing-instruction><xsl:text> &#13;</xsl:text>",
            "xml",
        ),
        ("", "xml"),
        (
            "<xsl:element name=\"html\" namespace=\"\"><br/></xsl:element>",
            "html",
        ),
        (
            "<xsl:element name=\"html\" namespace=\"urn:computed\"><br/></xsl:element>",
            "xml",
        ),
    ];
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    for (body, method) in cases {
        let compile = |output: &str| {
            super::support::compile(format!(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                    <xsl:output {output}/><xsl:template match="/">{body}</xsl:template>
                </xsl:stylesheet>"#
            ))
            .unwrap()
        };
        let automatic = compile("");
        let explicit = compile(&format!(r#"method="{method}""#));
        assert_eq!(
            drain_with_messages(automatic.transform(&source, memory()), &[]),
            drain_with_messages(explicit.transform(&source, memory()), &[]),
            "{body}"
        );
    }
}

#[test]
fn automatic_selection_keeps_an_undecided_prolog_private_on_failure() {
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    for failure in [
        r#"<xsl:message terminate="yes">selection failed</xsl:message>"#,
        r#"<html><xsl:attribute name="a"><xsl:message terminate="yes">selection failed</xsl:message></xsl:attribute></html>"#,
    ] {
        let sheet = super::support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
              <xsl:template match="/">
                <xsl:text>{}</xsl:text><xsl:comment>before</xsl:comment>
                <xsl:processing-instruction name="before">data</xsl:processing-instruction>
                {failure}
              </xsl:template>
            </xsl:stylesheet>"#,
            " ".repeat(9000)
        ))
        .unwrap();
        let mut transform = sheet.transform(&source, memory());
        assert_eq!(
            transform.next().unwrap().unwrap(),
            TransformationItem::Message("selection failed".into())
        );
        assert!(
            transform
                .next()
                .transpose()
                .unwrap_err()
                .to_string()
                .contains("selection failed")
        );
        assert_eq!(transform.next(), None);
    }
}

#[test]
fn automatic_selection_waits_for_a_requested_computed_namespace() {
    let sheet = super::support::compile(format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:output omit-xml-declaration="yes"/>
            <xsl:template match="/">
                <xsl:text>{}</xsl:text>
                <xsl:processing-instruction name="before">data</xsl:processing-instruction>
                <xsl:element name="html" namespace="{{document('namespace')/d}}"><br/></xsl:element>
            </xsl:template>
        </xsl:stylesheet>"#,
        " ".repeat(9000)
    ))
    .unwrap();
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    for (namespace, suffix) in [
        ("", "<?before data><html><br></html>"),
        (
            "urn:html",
            "<?before data?><html xmlns=\"urn:html\"><br xmlns=\"\"></br></html>",
        ),
    ] {
        let mut transform = sheet.transform(&source, memory());
        let Some(TransformationItem::Document(request)) = transform.next().transpose().unwrap()
        else {
            panic!("output escaped before method selection");
        };
        assert_eq!(request.location(), "namespace");
        request
            .provide(
                Document::parse(StringEventReader::from_str(
                    &(format!("<d>{namespace}</d>")),
                ))
                .unwrap(),
            )
            .unwrap();
        let output = drain_with_messages(transform, &[]);
        assert_eq!(output, format!("{}{suffix}", " ".repeat(9000)).as_bytes());
    }
}

#[test]
fn caller_selected_methods_override_automatic_detection() {
    assert_eq!(TransformationOptions::new().output_format(), None);
    let stylesheet = |method: Option<&str>| {
        super::support::compile(format!(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                     <xsl:output {} omit-xml-declaration="yes"/>
                     <xsl:template match="/"><html><body><xsl:value-of select="/r"/></body></html></xsl:template>
                   </xsl:stylesheet>"#,
                method.map_or(String::new(), |value| format!(r#"method="{value}""#))
            ))
            .unwrap()
    };
    let automatic = stylesheet(None);
    let source = Document::parse(StringEventReader::from_str("<r>hello</r>")).unwrap();
    let auto_result = automatic
        .collect_transform(&Document::parse(StringEventReader::from_str("<r>hello</r>")).unwrap())
        .unwrap()
        .into_output();
    let html_result = stylesheet(Some("html"))
        .collect_transform(&Document::parse(StringEventReader::from_str("<r>hello</r>")).unwrap())
        .unwrap()
        .into_output();
    assert_eq!(auto_result, html_result);
    let options = TransformationOptions::default();
    for (method, name, expected) in [
        (OutputFormat::Xml, "xml", "<html><body>hello</body></html>"),
        (
            OutputFormat::Html,
            "html",
            "<html><body>hello</body></html>",
        ),
        (OutputFormat::Text, "text", "hello"),
    ] {
        for declared in [None, Some("xml"), Some("html"), Some("text")] {
            let sheet = stylesheet(declared);
            assert_eq!(
                drain_with_messages(
                    sheet.transform_with_options(
                        &source,
                        options.clone().with_output_format(method),
                        memory()
                    ),
                    &[]
                ),
                expected.as_bytes(),
                "{declared:?} overridden with {name}"
            );
        }
        let sheet = stylesheet(Some(name));
        assert_eq!(
            drain_with_messages(
                sheet.transform_with_options(&source, options.clone(), memory()),
                &[]
            ),
            expected.as_bytes(),
        );
    }
    for output in ["", "<xsl:output/>"] {
        let sheet = super::support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                 {output}<xsl:template match="/"><out>not emitted</out></xsl:template>
               </xsl:stylesheet>"#
        ))
        .unwrap();
        for driver in [
            sheet.transform(&source, memory()),
            sheet.transform_with_options(&source, options.clone(), memory()),
        ] {
            assert_eq!(
                drain_with_messages(driver, &[]),
                b"<?xml version=\"1.0\"?><out>not emitted</out>"
            );
        }
    }
}

#[cfg(feature = "readonly-dom")]
#[test]
fn read_only_and_dyn_navigator_use_the_same_public_api() {
    let sheet = super::support::compile(SHEET).unwrap();
    let read_only =
        ReadOnlyDocument::parse(StringEventReader::from_str("<root>read only</root>")).unwrap();
    let navigation: &dyn Navigator = &read_only;
    assert_eq!(
        drain(sheet.transform(navigation, memory())),
        sheet
            .collect_transform(&Document::from_document(&read_only).unwrap())
            .unwrap()
            .into_output()
            .as_bytes()
    );
}

#[cfg(feature = "readonly-dom")]
#[test]
fn collected_and_output_drivers_borrow_non_sync_navigators_without_copying() {
    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
             xmlns:exsl="http://exslt.org/common" exclude-result-prefixes="exsl">
          <xsl:output method="xml" omit-xml-declaration="yes"/>
          <xsl:strip-space elements="*"/>
          <xsl:key name="by-id" match="item" use="@id"/>
          <xsl:template match="/">
            <xsl:variable name="fragment"><piece>fragment</piece></xsl:variable>
            <out>
              <count><xsl:value-of select="count(/r/node())"/></count>
              <key><xsl:value-of select="key('by-id', 'a')"/></key>
              <secondary><xsl:value-of select="document('extra.xml')/extra"/></secondary>
              <fragment><xsl:value-of select="exsl:node-set($fragment)/piece"/></fragment>
              <entity><xsl:value-of select="unparsed-entity-uri('pic')"/></entity>
            </out>
          </xsl:template>
        </xsl:stylesheet>"#,
    )
    .unwrap();
    let xml = r#"<!DOCTYPE r [
        <!NOTATION gif SYSTEM "urn:gif">
        <!ENTITY pic SYSTEM "urn:picture" NDATA gif>
    ]><r> <item id="a">found</item> </r>"#;
    let resolver = |uri: &str| (uri == "extra.xml").then(|| "<extra>external</extra>".to_owned());
    let options = TransformationOptions::new();
    let expected = sheet
        .collect_transform_with_documents(
            &Document::parse(StringEventReader::from_str(xml)).unwrap(),
            &options,
            &resolver,
        )
        .unwrap();
    assert_eq!(
        expected.output(),
        "<out><count>1</count><key>found</key><secondary>external</secondary>\
         <fragment>fragment</fragment><entity>urn:picture</entity></out>"
    );

    let read_only = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
    let guarded = NoCopy {
        source: &read_only,
        copies: AtomicUsize::new(0),
    };
    let guarded = SourceDocument::new(guarded).unwrap();
    let source: &dyn Navigator = &guarded;
    for step in [
        sheet.transform(source, memory()),
        sheet.transform_with_options(source, options.clone(), memory()),
    ] {
        assert_eq!(
            super::support::finish_documents(step, &resolver).unwrap(),
            expected,
        );
    }
    assert_eq!(
        drain_with_documents(
            sheet.transform_with_options(source, options, memory()),
            &[],
            &resolver
        ),
        expected.output().as_bytes()
    );
    assert_eq!(
        guarded.provider().copies.load(Ordering::Relaxed),
        0,
        "source tree must not be replayed into Document"
    );
    assert!(
        read_only
            .root()
            .as_node()
            .string_value()
            .contains(" found ")
    );
}

#[cfg(feature = "readonly-dom")]
#[test]
fn namespace_axis_has_distinct_context_nodes_in_source_secondary_and_fragment() {
    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
             xmlns:exsl="http://exslt.org/common" exclude-result-prefixes="exsl">
          <xsl:output method="xml" omit-xml-declaration="yes"/>
          <xsl:template match="/">
            <xsl:variable name="fragment"><outer xmlns:p="urn:fragment"><inner/></outer></xsl:variable>
            <out>
              <source><xsl:value-of select="count(/root/inner/namespace::*)"/></source>
              <secondary><xsl:value-of select="count(document('extra')/outer/inner/namespace::*)"/></secondary>
              <secondary-parent><xsl:value-of select="name(document('extra')/outer/inner/namespace::p/..)"/></secondary-parent>
              <fragment><xsl:value-of select="count(exsl:node-set($fragment)/outer/inner/namespace::*)"/></fragment>
              <fragment-parent><xsl:value-of select="name(exsl:node-set($fragment)/outer/inner/namespace::p/..)"/></fragment-parent>
            </out>
          </xsl:template>
        </xsl:stylesheet>"#,
    )
    .unwrap();
    let xml = "<root xmlns:p='urn:source'><inner/></root>";
    let resolver = |uri: &str| {
        (uri == "extra").then(|| "<outer xmlns:p='urn:extra'><inner/></outer>".to_owned())
    };
    let options = TransformationOptions::new();
    let read_only = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
    let result = drain_with_documents(
        sheet.transform_with_options(&read_only, options, memory()),
        &[],
        &resolver,
    );
    assert_eq!(
        result,
        b"<out><source>2</source><secondary>2</secondary><secondary-parent>inner</secondary-parent>\
          <fragment>2</fragment><fragment-parent>inner</fragment-parent></out>"
    );
}

#[cfg(feature = "readonly-dom")]
#[test]
fn keys_and_typed_ids_remain_scoped_to_each_document() {
    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
          <xsl:output method="xml" omit-xml-declaration="yes"/>
          <xsl:key name="by-id" match="record" use="@id"/>
          <xsl:template match="/">
            <out>
              <primary><xsl:value-of select="id('a')"/></primary>
              <xsl:for-each select="document('extra')/r">
                <secondary><xsl:value-of select="id('a')"/></secondary>
                <key><xsl:value-of select="key('by-id', 'a')"/></key>
              </xsl:for-each>
            </out>
          </xsl:template>
        </xsl:stylesheet>"#,
    )
    .unwrap();
    let source_xml =
        "<!DOCTYPE r [<!ATTLIST record id ID #IMPLIED>]><r><record id='a'>source</record></r>";
    let secondary_xml =
        "<!DOCTYPE r [<!ATTLIST record id ID #IMPLIED>]><r><record id='a'>secondary</record></r>";
    let resolver = |uri: &str| (uri == "extra").then(|| secondary_xml.to_owned());
    let options = TransformationOptions::new();
    let expected = sheet
        .collect_transform_with_documents(
            &Document::parse(StringEventReader::from_str(source_xml)).unwrap(),
            &options,
            &resolver,
        )
        .unwrap();
    assert_eq!(
        expected.output(),
        "<out><primary>source</primary><secondary>secondary</secondary><key>secondary</key></out>"
    );
    let source = ReadOnlyDocument::parse(StringEventReader::from_str(source_xml)).unwrap();
    assert_eq!(
        drain_with_documents(
            sheet.transform_with_options(&source, options, memory()),
            &[],
            &resolver
        ),
        expected.output().as_bytes()
    );
}

#[cfg(feature = "readonly-dom")]
#[test]
fn stylesheet_document_has_a_distinct_root_from_borrowed_source() {
    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
          <xsl:output method="xml" omit-xml-declaration="yes"/>
          <xsl:template match="/"><out><xsl:value-of select="count(/ | document(''))"/></out></xsl:template>
        </xsl:stylesheet>"#,
    )
    .unwrap();
    let source = ReadOnlyDocument::parse(StringEventReader::from_str("<root/>")).unwrap();
    assert_eq!(
        drain_with_messages(sheet.transform(&source, memory()), &[]),
        b"<out>2</out>"
    );
}

#[test]
fn failing_transform_is_not_retried_or_reported_as_complete() {
    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
          <xsl:output method="xml"/>
          <xsl:template match="/"><xsl:message terminate="yes">stop</xsl:message></xsl:template>
        </xsl:stylesheet>"#,
    )
    .unwrap();
    let source = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
    let mut driver = sheet.transform(&source, memory());
    assert_eq!(
        driver.next().unwrap().unwrap(),
        TransformationItem::Message("stop".into())
    );
    assert!(
        driver
            .next()
            .transpose()
            .unwrap_err()
            .to_string()
            .contains("stop")
    );
    assert_eq!(driver.next(), None);
}

#[test]
fn borrowed_driver_preserves_meter_errors_without_retrying_callbacks() {
    let sheet = super::support::compile(SHEET).unwrap();
    let source = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
    let calls = AtomicUsize::new(0);
    let meter = |_units| {
        calls.fetch_add(1, Ordering::Relaxed);
        Err(Error::depth_limit_exceeded(Position::START).with_context("meter stopped transform"))
    };
    let options = TransformationOptions::new().with_work_meter(&meter);
    let mut driver = sheet.transform_with_options(&source, options, memory());
    assert!(
        driver
            .next()
            .transpose()
            .unwrap_err()
            .to_string()
            .contains("meter stopped transform")
    );
    assert_eq!(driver.next(), None);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[test]
fn failed_advance_after_output_is_terminal() {
    let sheet = super::support::compile(format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
             <xsl:output method="xml" omit-xml-declaration="yes"/>
             <xsl:template match="/"><out><xsl:for-each select="/r/n"><xsl:text>{}</xsl:text></xsl:for-each></out></xsl:template>
           </xsl:stylesheet>"#,
        "text".repeat(64)
    ))
    .unwrap();
    let source = Document::parse(StringEventReader::from_str(
        &(format!("<r>{}</r>", "<n/>".repeat(300))),
    ))
    .unwrap();
    let calls = AtomicUsize::new(0);
    let meter = |_units| {
        calls.fetch_add(1, Ordering::Relaxed);
        if calls.load(Ordering::Relaxed) > 500 {
            Err(Error::depth_limit_exceeded(Position::START).with_context("late meter failure"))
        } else {
            Ok(())
        }
    };
    let options = TransformationOptions::new().with_work_meter(&meter);
    let mut driver = sheet.transform_with_options(&source, options, memory());
    let mut yielded = false;
    loop {
        match driver.next().transpose() {
            Ok(Some(TransformationItem::Output(_))) => {
                yielded = true;
            }
            Err(error) => {
                assert!(yielded, "failure must occur after an output chunk");
                assert!(error.to_string().contains("late meter failure"));
                break;
            }
            Ok(None) => panic!("meter must stop execution"),
            Ok(Some(TransformationItem::Message(_))) => {}
            Ok(Some(TransformationItem::Document(request))) => {
                panic!("unexpected document request: {}", request.location())
            }
        }
    }
    let before = calls.load(Ordering::Relaxed);
    assert_eq!(driver.next(), None);
    assert_eq!(calls.load(Ordering::Relaxed), before);
}

#[test]
fn borrowed_navigator_preserves_unparsed_entity_metadata() {
    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
          <xsl:output method="xml" omit-xml-declaration="yes"/>
          <xsl:template match="/"><out><xsl:value-of select="unparsed-entity-uri('pic')"/></out></xsl:template>
        </xsl:stylesheet>"#,
    )
    .unwrap();
    let xml = r#"<?xml version="1.0"?><!DOCTYPE doc [
        <!NOTATION gif SYSTEM "urn:gif">
        <!ENTITY pic SYSTEM "http://example.test/p.gif" NDATA gif>
    ]><doc/>"#;
    let source = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let expected = sheet
        .collect_transform(&Document::parse(StringEventReader::from_str(xml)).unwrap())
        .unwrap()
        .into_output();
    assert_eq!(expected, "<out>http://example.test/p.gif</out>");
    assert_eq!(
        drain_with_messages(sheet.transform(&source, memory()), &[]),
        expected.as_bytes()
    );
}

#[test]
fn framed_driver_matches_nested_external_templates_and_result_construction() {
    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
             xmlns:exsl="http://exslt.org/common" exclude-result-prefixes="exsl">
           <xsl:output method="xml" omit-xml-declaration="yes"/>
           <xsl:template match="/">
             <out><xsl:apply-templates select="document('outer')/r/n"/></out>
           </xsl:template>
           <xsl:template match="n">
             <xsl:element name="{@tag}">
               <xsl:copy><xsl:attribute name="p">value</xsl:attribute><xsl:value-of select="."/></xsl:copy>
               <xsl:variable name="tree"><item>fragment</item></xsl:variable>
               <xsl:copy-of select="exsl:node-set($tree)/item"/>
               <xsl:for-each select="document('inner')/r/v"><xsl:value-of select="."/></xsl:for-each>
             </xsl:element>
             <xsl:message>node</xsl:message>
           </xsl:template>
         </xsl:stylesheet>"#,
    )
    .unwrap();
    let resolver = |uri: &str| match uri {
        "outer" => Some("<r><n tag='a'>one</n><n tag='b'>two</n></r>".to_owned()),
        "inner" => Some("<r><v>x</v><v>y</v></r>".to_owned()),
        _ => None,
    };
    let options = TransformationOptions::new();
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let expected = sheet
        .collect_transform_with_documents(
            &Document::parse(StringEventReader::from_str("<r/>")).unwrap(),
            &options,
            &resolver,
        )
        .unwrap();
    assert_eq!(
        drain_with_documents(
            sheet.transform_with_options(&source, options, memory()),
            &["node", "node"],
            &resolver
        ),
        expected.output().as_bytes()
    );
    assert_eq!(expected.messages(), ["node", "node"]);
}

#[test]
fn copied_comment_and_processing_instruction_match_owned_output() {
    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
             <xsl:output method="xml" omit-xml-declaration="yes"/>
             <xsl:template match="/"><out><xsl:copy-of select="/r/node()"/></out></xsl:template>
           </xsl:stylesheet>"#,
    )
    .unwrap();
    let xml = "<r><!--comment--><?target content?></r>";
    let expected = sheet
        .collect_transform(&Document::parse(StringEventReader::from_str(xml)).unwrap())
        .unwrap()
        .into_output();
    let source = Document::parse(StringEventReader::from_str(xml)).unwrap();
    assert_eq!(
        drain_with_messages(sheet.transform(&source, memory()), &[]),
        expected.as_bytes()
    );
}

#[test]
fn transformation_options_are_inspectable_and_output_outlives_the_driver() {
    use exemel::stream::adapters::StringEventReader;
    use exemel::xslt;

    use exemel::dom::{Navigator, NodeRef};
    use exemel::xpath::Value;
    use xslt::{ExtensionFunction, ExtensionFunctions, TransformationOptions};

    struct Host;
    impl ExtensionFunctions for Host {
        fn declarations(&self) -> &[ExtensionFunction<'_>] {
            &[]
        }
        fn call(
            &self,
            _: usize,
            _: &[Value],
            _: NodeRef<'_, dyn Navigator + '_>,
        ) -> exemel::Result<Option<Value>> {
            Ok(None)
        }
    }
    let defaults = TransformationOptions::new();
    assert!(defaults.functions().is_none());
    assert!(defaults.work_meter().is_none());
    assert!(defaults.params().is_empty());
    assert_eq!(defaults.max_secondary_documents(), 128);
    assert_eq!(defaults.max_secondary_tree_bytes(), 16 * 1024 * 1024);
    assert!(defaults.without_work_limit().work_meter().is_some());

    let host = Host;
    let meter = |_: u64| Ok(());
    let options = TransformationOptions::new()
        .with_functions(&host)
        .with_work_meter(&meter)
        .with_param("name", "Ada")
        .with_max_secondary_documents(2)
        .with_max_secondary_tree_bytes(100);
    assert!(ptr::eq(
        options.functions().unwrap(),
        &host as &(dyn ExtensionFunctions + Sync)
    ));
    assert!(ptr::eq(
        options.work_meter().unwrap(),
        &meter as &(dyn Fn(u64) -> exemel::Result<()> + Sync)
    ));
    assert_eq!(options.params().get("name").unwrap(), "Ada");
    assert_eq!(options.max_secondary_documents(), 2);
    assert_eq!(options.max_secondary_tree_bytes(), 100);

    #[cfg_attr(
        not(feature = "std"),
        expect(unused_variables, reason = "transformation assertions require std")
    )]
    let sheet = xslt::Stylesheet::compile(
        Document::parse(StringEventReader::from_str(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:output method="text"/><xsl:template match="/">
        <xsl:message>first</xsl:message><xsl:text>result</xsl:text>
        <xsl:message>second</xsl:message></xsl:template></xsl:stylesheet>"#,
        ))
        .unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    #[cfg(feature = "std")]
    {
        let memory = bytesbuf::mem::GlobalPool::new();
        let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let mut driver = {
            let options = TransformationOptions::new().with_max_secondary_documents(0);
            sheet.transform_with_options(&doc, options, &memory)
        };
        let mut chunks = Vec::new();
        let mut messages = Vec::new();
        loop {
            match driver.next().transpose().unwrap() {
                Some(xslt::TransformationItem::Message(message)) => messages.push(message),
                Some(xslt::TransformationItem::Output(chunk)) => {
                    chunks.push(chunk);
                }
                None => break,
                Some(xslt::TransformationItem::Document(_)) => panic!("unexpected document"),
            }
        }
        assert_eq!(messages, ["first", "second"]);
        drop(driver);
        let mut output = Vec::new();
        for mut chunk in chunks {
            chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
        }
        assert_eq!(output, b"result");
    }
}
