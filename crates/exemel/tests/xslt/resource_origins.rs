//! XML base propagation through caller-driven XSLT resource requests.
#![cfg(all(feature = "xslt", feature = "std"))]
#![expect(clippy::unwrap_used, clippy::panic, reason = "regression assertions")]

use bytesbuf::mem::GlobalPool;
use exemel::compile::CompilationStep;
use exemel::dom::Document;
use exemel::xslt::{
    CompilationError, CompilationResource, Stylesheet, StylesheetOptions, TransformationItem,
    TransformationOptions,
};
use exemel::{Error, Position};

use crate::xslt_collected::CollectTransform;
use exemel::stream::adapters::StringEventReader;
use std::cell::Cell;

const NS: &str = "http://www.w3.org/1999/XSL/Transform";

fn sheet(body: &str) -> String {
    format!(r#"<xsl:stylesheet xmlns:xsl="{NS}" version="1.0">{body}</xsl:stylesheet>"#)
}

fn document(xml: &str) -> Document {
    Document::parse(StringEventReader::from_str(xml)).unwrap()
}

#[test]
fn nested_modules_keep_origins_and_same_basename_resources_separate() {
    let main = format!(
        r#"<xsl:stylesheet xmlns:xsl="{NS}" version="1.0" xml:base="https://example.test/pkg/">
        <xsl:include href="left/entry.xsl"/><xsl:include href="right/entry.xsl"/>
        <xsl:output method="text"/>
        <xsl:template match="/"><xsl:call-template name="left"/><xsl:call-template name="right"/></xsl:template>
        </xsl:stylesheet>"#,
    );
    let left = format!(
        r#"<xsl:stylesheet xmlns:xsl="{NS}" version="1.0" xml:base="deep/">
        <xsl:include xml:base="inner/" href="../../same.xsl"/></xsl:stylesheet>"#
    );
    let right = sheet(r#"<xsl:include href="deep/../same.xsl"/>"#);
    let left_leaf = sheet(r#"<xsl:template name="left">L</xsl:template>"#);
    let right_leaf = sheet(r#"<xsl:template name="right">R</xsl:template>"#);
    let resources = [
        ("https://example.test/pkg/left/entry.xsl", left.as_str()),
        ("https://example.test/pkg/right/entry.xsl", right.as_str()),
        ("https://example.test/pkg/left/same.xsl", left_leaf.as_str()),
        (
            "https://example.test/pkg/right/same.xsl",
            right_leaf.as_str(),
        ),
    ];
    let mut requests = Vec::new();
    let mut step = Stylesheet::compile(document(&main)).unwrap();
    let compiled = loop {
        step = match step {
            CompilationStep::Complete(sheet) => break sheet,
            CompilationStep::Document(request) => {
                requests.push((
                    request.location().to_string(),
                    request.base_uri().map(str::to_string),
                ));
                let xml = resources
                    .iter()
                    .find(|(uri, _)| *uri == request.location())
                    .unwrap()
                    .1;
                request.provide(document(xml)).unwrap()
            }
        };
    };
    assert_eq!(requests.len(), 4);
    assert_eq!(
        requests[1],
        (
            "https://example.test/pkg/left/same.xsl".into(),
            Some("https://example.test/pkg/left/deep/inner/".into())
        )
    );
    assert_eq!(
        requests[3],
        (
            "https://example.test/pkg/right/same.xsl".into(),
            Some("https://example.test/pkg/right/entry.xsl".into())
        )
    );
    assert_eq!(
        compiled
            .collect_transform(&document("<r/>"))
            .unwrap()
            .output(),
        "LR"
    );
}

#[test]
fn import_precedence_and_xml_base_on_root_and_reference_are_preserved() {
    let main = format!(
        r#"<xsl:stylesheet xmlns:xsl="{NS}" version="1.0" xml:base="https://example.test/styles/">
        <xsl:import xml:base="old/" href="../first.xsl"/>
        <xsl:import xml:base="new/" href="second.xsl?edition=2#sheet"/>
        <xsl:output method="text"/>
        <xsl:template match="/">main:<xsl:apply-imports/></xsl:template></xsl:stylesheet>"#
    );
    let mut requests = Vec::new();
    let mut step = Stylesheet::compile(document(&main)).unwrap();
    let compiled = loop {
        step = match step {
            CompilationStep::Complete(sheet) => break sheet,
            CompilationStep::Document(request) => {
                requests.push((
                    request.location().to_string(),
                    request.base_uri().map(str::to_string),
                ));
                let text = if requests.len() == 1 {
                    "first"
                } else {
                    "second"
                };
                request
                    .provide(document(&sheet(&format!(
                        r#"<xsl:template match="/">{text}</xsl:template>"#
                    ))))
                    .unwrap()
            }
        };
    };
    assert_eq!(
        requests,
        [
            (
                "https://example.test/styles/first.xsl".into(),
                Some("https://example.test/styles/old/".into())
            ),
            (
                "https://example.test/styles/new/second.xsl?edition=2#sheet".into(),
                Some("https://example.test/styles/new/".into())
            ),
        ]
    );
    assert_eq!(
        compiled
            .collect_transform(&document("<r/>"))
            .unwrap()
            .output(),
        "main:second"
    );
}

#[test]
fn unresolved_relative_origins_keep_leading_parent_segments() {
    let main = format!(
        r#"<xsl:stylesheet xmlns:xsl="{NS}" version="1.0" xml:base="../main.xsl">
        <xsl:include xml:base="../modules/" href="../../shared.xsl"/></xsl:stylesheet>"#
    );
    let CompilationStep::Document(request) = Stylesheet::compile(document(&main)).unwrap() else {
        panic!("missing request")
    };
    assert_eq!(request.location(), "../../../shared.xsl");
    request
        .provide(document(&sheet("")))
        .unwrap()
        .into_result()
        .unwrap();
}

#[test]
fn defining_nodes_and_secondary_documents_keep_xml_bases() {
    let main = format!(
        r#"<xsl:stylesheet xmlns:xsl="{NS}" version="1.0" xml:base="https://example.test/pkg/">
        <xsl:include href="modules/part.xsl"/><xsl:output method="text"/>
        <xsl:template match="/" xml:base="data/">
        <xsl:value-of xml:base="leaf/" select="document('../main.xml')/r"/>
        <xsl:call-template name="included"/></xsl:template></xsl:stylesheet>"#
    );
    let included = sheet(
        r#"<xsl:template name="included" xml:base="../data/">
        <xsl:value-of select="document('included.xml')/r"/>
        <xsl:value-of select="count(document('') | document('../modules/part.xsl'))"/>
        </xsl:template>"#,
    );
    let CompilationStep::Document(request) = Stylesheet::compile(document(&main)).unwrap() else {
        panic!("missing request")
    };
    assert_eq!(
        request.location(),
        "https://example.test/pkg/modules/part.xsl"
    );
    let compiled = request
        .provide(document(&included))
        .unwrap()
        .into_result()
        .unwrap();
    let input = document("<r/>");
    let memory = GlobalPool::new();
    let mut requests = Vec::new();
    let mut output = Vec::new();
    for item in compiled.transform(&input, &memory) {
        match item.unwrap() {
            TransformationItem::Document(request) => {
                requests.push((
                    request.location().to_string(),
                    request.base_uri().map(str::to_string),
                ));
                request.provide(document("<r>X</r>")).unwrap();
            }
            TransformationItem::Output(bytes) => output.extend(bytes.to_vec()),
            TransformationItem::Message(_) => panic!("unexpected message"),
        }
    }
    assert_eq!(output, b"XX2");
    assert_eq!(
        requests,
        [
            (
                "https://example.test/pkg/data/main.xml".into(),
                Some("https://example.test/pkg/data/leaf/".into())
            ),
            (
                "https://example.test/pkg/data/included.xml".into(),
                Some("https://example.test/pkg/data/".into())
            ),
            (
                "https://example.test/pkg/modules/part.xsl".into(),
                Some("https://example.test/pkg/data/".into())
            ),
        ]
    );
}

#[test]
fn node_set_and_second_argument_bases_use_input_xml_base() {
    let compiled = Stylesheet::compile(document(&sheet(
        r#"<xsl:output method="text"/>
        <xsl:template match="/"><xsl:value-of select="document(/r/link/@href)/r"/>
        <xsl:value-of select="document('other.xml?x=1#item', /r/base)/r"/>
        </xsl:template>"#,
    )))
    .unwrap()
    .into_result()
    .unwrap();
    let input = document(
        r#"<r xml:base="https://input.test/data/"><link xml:base="links/" href="../target.xml"/><base xml:base="bases/"/></r>"#,
    );
    let memory = GlobalPool::new();
    let mut requests = Vec::new();
    let mut output = Vec::new();
    for item in compiled.transform(&input, &memory) {
        match item.unwrap() {
            TransformationItem::Document(request) => {
                requests.push((
                    request.location().to_string(),
                    request.base_uri().map(str::to_string),
                ));
                request.provide(document("<r>ok</r>")).unwrap();
            }
            TransformationItem::Output(bytes) => output.extend(bytes.to_vec()),
            TransformationItem::Message(_) => panic!("unexpected message"),
        }
    }
    assert_eq!(output, b"okok");
    assert_eq!(
        requests,
        [
            (
                "https://input.test/data/target.xml".into(),
                Some("https://input.test/data/links/".into())
            ),
            (
                "https://input.test/data/bases/other.xml?x=1#item".into(),
                Some("https://input.test/data/bases/".into())
            ),
        ]
    );
}

#[test]
fn normalized_requests_share_cache_and_secondary_document_bases() {
    let source = format!(
        r#"<xsl:stylesheet xmlns:xsl="{NS}" version="1.0" xml:base="https://example.test/sheets/main.xsl">
        <xsl:output method="text"/><xsl:template match="/">
        <xsl:value-of select="count(document('data/../doc.xml') | document('./doc.xml'))"/>
        <xsl:value-of select="document(document('doc.xml')/r/link/@href)/r"/>
        <xsl:value-of select="count(document('', /) | /)"/>
        </xsl:template></xsl:stylesheet>"#
    );
    let compiled = Stylesheet::compile(document(&source))
        .unwrap()
        .into_result()
        .unwrap();
    let input = document("<r/>");
    let memory = GlobalPool::new();
    let mut requests = Vec::new();
    let mut output = Vec::new();
    let options = TransformationOptions::new().with_max_secondary_documents(2);
    for item in compiled.transform_with_options(&input, options, &memory) {
        match item.unwrap() {
            TransformationItem::Document(request) => {
                requests.push((
                    request.location().to_string(),
                    request.base_uri().map(str::to_string),
                ));
                let xml = if requests.len() == 1 {
                    r#"<r xml:base="../data/"><link xml:base="nested/" href="../next.xml"/></r>"#
                } else {
                    "<r>next</r>"
                };
                request.provide(document(xml)).unwrap();
            }
            TransformationItem::Output(bytes) => output.extend(bytes.to_vec()),
            TransformationItem::Message(_) => panic!("unexpected message"),
        }
    }
    assert_eq!(output, b"1next1");
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].0, "https://example.test/sheets/doc.xml");
    assert_eq!(
        requests[1],
        (
            "https://example.test/data/next.xml".into(),
            Some("https://example.test/data/nested/".into())
        )
    );
}

#[test]
fn unavailable_and_failed_requests_preserve_messages_and_causes() {
    let source = sheet(
        r#"<xsl:output method="text"/><xsl:template match="/">
        <xsl:message>before</xsl:message>
        <xsl:value-of select="count(document('data/../missing.xml'))"/>
        <xsl:value-of select="count(document('./missing.xml'))"/>
        <xsl:message>after</xsl:message></xsl:template>"#,
    );
    let compiled = Stylesheet::compile(document(&source))
        .unwrap()
        .into_result()
        .unwrap();
    let input = document("<r/>");
    let memory = GlobalPool::new();
    let options = TransformationOptions::new().with_max_secondary_documents(1);
    let expected =
        Error::invalid_encoding(Position::new(11, 2, 3)).with_context("auxiliary failed");
    for fail in [false, true] {
        let mut requests = 0;
        let mut messages = Vec::new();
        let mut output = Vec::new();
        let mut error = None;
        for item in compiled.transform_with_options(&input, options.clone(), &memory) {
            match item {
                Ok(TransformationItem::Document(request)) => {
                    requests += 1;
                    assert_eq!(request.location(), "missing.xml");
                    if fail {
                        assert_eq!(request.fail(expected.clone()).unwrap_err(), expected);
                    } else {
                        request.unavailable().unwrap();
                    }
                }
                Ok(TransformationItem::Output(bytes)) => output.extend(bytes.to_vec()),
                Ok(TransformationItem::Message(message)) => messages.push(message),
                Err(cause) => error = Some(cause),
            }
        }
        assert_eq!(requests, 1);
        if fail {
            assert_eq!(messages, ["before"]);
            assert_eq!(error, Some(expected.clone()));
        } else {
            assert_eq!(messages, ["before", "after"]);
            assert_eq!(output, b"00");
            assert!(error.is_none());
        }
    }
}

#[test]
fn repeated_include_answers_retain_their_own_content() {
    let main = sheet(
        r#"<xsl:include href="part.xsl"/><xsl:include href="./part.xsl"/>
        <xsl:output method="text"/>
        <xsl:template match="/"><xsl:call-template name="part1"/><xsl:call-template name="part2"/></xsl:template>"#,
    );
    let mut requests = 0;
    let mut step = Stylesheet::compile(document(&main)).unwrap();
    let compiled = loop {
        step = match step {
            CompilationStep::Complete(sheet) => break sheet,
            CompilationStep::Document(request) => {
                requests += 1;
                assert_eq!(request.location(), "part.xsl");
                let module = format!(
                    r#"<xsl:stylesheet xmlns:xsl="{NS}" xmlns:m="urn:metadata" m:label="{requests}" version="1.0">
                    <xsl:template name="part{requests}"><xsl:value-of select="document('')/*/@m:label"/>
                    <xsl:value-of select="count(document('') | document(''))"/></xsl:template></xsl:stylesheet>"#
                );
                request.provide(document(&module)).unwrap()
            }
        };
    };
    assert_eq!(requests, 2);
    assert_eq!(
        compiled
            .collect_transform_with_options(
                &document("<r/>"),
                &TransformationOptions::new().with_max_secondary_documents(2)
            )
            .unwrap()
            .output(),
        "1121"
    );
}

#[test]
fn repeated_imports_retain_separate_self_document_identities() {
    let imported = sheet(
        r#"<xsl:template match="/">
        <xsl:value-of select="count(document('') | document('./imported.xsl'))"/>
        </xsl:template>"#,
    );
    let main = sheet(
        r#"<xsl:import href="imported.xsl"/><xsl:import href="./imported.xsl"/>
        <xsl:output method="text"/>"#,
    );
    let mut requests = 0;
    let mut step = Stylesheet::compile(document(&main)).unwrap();
    let compiled = loop {
        step = match step {
            CompilationStep::Complete(sheet) => break sheet,
            CompilationStep::Document(request) => {
                requests += 1;
                assert_eq!(request.location(), "imported.xsl");
                request.provide(document(&imported)).unwrap()
            }
        };
    };
    assert_eq!(requests, 2);
    assert_eq!(
        compiled
            .collect_transform_with_documents(
                &document("<r/>"),
                &TransformationOptions::new().with_max_secondary_documents(2),
                &|uri| {
                    assert_eq!(uri, "imported.xsl");
                    Some(imported.clone())
                },
            )
            .unwrap()
            .output(),
        "2",
    );
}

#[test]
fn explicit_module_uris_require_runtime_answers_after_intrinsic_access() {
    for kind in ["include", "import"] {
        for allow in [false, true] {
            let module = sheet(
                r#"<xsl:template name="read">
                <xsl:value-of select="count(document('')/*)"/><xsl:text>:</xsl:text>
                <xsl:value-of select="count(document(/r/@href))"/><xsl:text>:</xsl:text>
                <xsl:value-of select="count(document('part.xsl'))"/><xsl:text>:</xsl:text>
                <xsl:value-of select="document(/r/@href)/r"/><xsl:text>:</xsl:text>
                <xsl:value-of select="count(document('')/*)"/>
                </xsl:template>"#,
            );
            let main = sheet(&format!(
                r#"<xsl:{kind} href="part.xsl"/><xsl:output method="text"/>
                <xsl:template match="/"><xsl:call-template name="read"/></xsl:template>"#
            ));
            let CompilationStep::Document(request) = Stylesheet::compile(document(&main)).unwrap()
            else {
                panic!("missing compilation request")
            };
            let compiled = request
                .provide(document(&module))
                .unwrap()
                .into_result()
                .unwrap();
            for source in ["<r href='part.xsl'/>", "<r xml:base='part.xsl' href=''/>"] {
                let requests = Cell::new(0);
                let result = compiled
                    .collect_transform_with_documents(
                        &document(source),
                        &TransformationOptions::new().with_max_secondary_documents(2),
                        &|uri| {
                            assert_eq!(uri, "part.xsl");
                            requests.set(requests.get() + 1);
                            allow.then(|| "<r>caller</r>".to_string())
                        },
                    )
                    .unwrap();
                assert_eq!(requests.get(), 1);
                assert_eq!(
                    result.output(),
                    if allow { "1:1:1:caller:1" } else { "1:0:0::1" }
                );
            }
        }
    }
}

#[test]
fn empty_references_distinguish_stylesheet_and_input_without_source_origins() {
    let source = sheet(
        r#"<xsl:output method="text"/><xsl:template match="/">
        <xsl:value-of select="count(document('') | /)"/>
        <xsl:value-of select="count(document('', /) | /)"/>
        <xsl:value-of select="count(document(/r/link) | /)"/>
        </xsl:template>"#,
    );
    let compiled = Stylesheet::compile(document(&source))
        .unwrap()
        .into_result()
        .unwrap();
    assert_eq!(
        compiled
            .collect_transform(&document("<r><link/></r>"))
            .unwrap()
            .output(),
        "211"
    );
}

#[test]
fn query_and_fragment_references_preserve_authority_and_base_path() {
    let source = format!(
        r#"<xsl:stylesheet xmlns:xsl="{NS}" version="1.0" xml:base="https://example.test/dir/main.xsl?v=1">
        <xsl:output method="text"/><xsl:template match="/">
        <xsl:value-of select="count(document('?v=2'))"/><xsl:value-of select="count(document('#section'))"/>
        <xsl:value-of select="count(document('//other.test/dir/../doc.xml'))"/>
        <xsl:value-of select="count(document('/root.xml'))"/></xsl:template></xsl:stylesheet>"#
    );
    let compiled = Stylesheet::compile(document(&source))
        .unwrap()
        .into_result()
        .unwrap();
    let input = document("<r/>");
    let memory = GlobalPool::new();
    let mut seen = Vec::new();
    let mut output = Vec::new();
    for item in compiled.transform(&input, &memory) {
        match item.unwrap() {
            TransformationItem::Document(request) => {
                seen.push(request.location().to_string());
                request.unavailable().unwrap();
            }
            TransformationItem::Output(bytes) => output.extend(bytes.to_vec()),
            TransformationItem::Message(_) => panic!("unexpected message"),
        }
    }
    assert_eq!(output, b"0000");
    assert_eq!(
        seen,
        [
            "https://example.test/dir/main.xsl?v=2",
            "https://example.test/dir/main.xsl?v=1#section",
            "https://other.test/doc.xml",
            "https://example.test/root.xml"
        ]
    );
}

#[test]
fn cyclic_modules_stop_at_request_budget_and_keep_resolved_location() {
    let main = format!(
        r#"<xsl:stylesheet xmlns:xsl="{NS}" version="1.0" xml:base="https://example.test/main.xsl"><xsl:include href="./main.xsl"/></xsl:stylesheet>"#
    );
    let options = StylesheetOptions::new().with_max_stylesheet_requests(3);
    let mut count = 0;
    let mut step = Stylesheet::compile_with_options(document(&main), options);
    let error = loop {
        step = match step {
            Err(error) => break error,
            Ok(CompilationStep::Complete(_)) => panic!("cycle compiled"),
            Ok(CompilationStep::Document(request)) => {
                count += 1;
                assert_eq!(request.location(), "https://example.test/main.xsl");
                request.provide(document(&main))
            }
        };
    };
    assert_eq!(count, 3);
    assert!(matches!(error, CompilationError::ResourceLimit {
        resource: CompilationResource::StylesheetRequests, limit: 3, location: Some(location),
    } if location == "https://example.test/main.xsl"));
}

#[test]
fn module_loading_errors_retain_resolved_locations() {
    let main =
        sheet(r#"<xsl:include xml:base="https://example.test/modules/" href="missing.xsl"/>"#);
    for fail in [false, true] {
        let CompilationStep::Document(request) = Stylesheet::compile(document(&main)).unwrap()
        else {
            panic!("missing request")
        };
        let error = if fail {
            request.fail(Error::well_formedness(Position::START).with_context("denied"))
        } else {
            request.unavailable()
        }
        .unwrap_err();
        assert!(
            matches!(error, CompilationError::Loading { location: Some(location), .. } if location == "https://example.test/modules/missing.xsl")
        );
    }
}
