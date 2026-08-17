#![expect(clippy::panic, reason = "test code")]
#![expect(clippy::unwrap_used, reason = "integration test assertions")]

use crate::xslt_collected::CollectTransform as _;
use std::cell::RefCell;

use core::error::Error;
use exemel::ErrorCategory;
use exemel::Position;
use exemel::compile::CompilationStep;
use exemel::dom::NodeProvider;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::dom::{Document, DocumentFilter, DocumentLoadOptions, DocumentOptions, NodeHandle};
use exemel::stream::adapters::StringEventReader;
#[cfg(all(feature = "xslt", feature = "std"))]
use exemel::xslt::TransformationItem;
use exemel::xslt::{
    CompilationError, CompilationResource, Stylesheet, StylesheetOptions, TransformationOptions,
};
use std::sync::Arc;
#[cfg(feature = "std")]
use std::thread;

const SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
<xsl:output omit-xml-declaration="yes"/>
<xsl:template match="/"><out>é</out></xsl:template>
</xsl:stylesheet>"#;

#[test]
fn empty_owned_documents_return_a_stylesheet_diagnostic() {
    let error = Stylesheet::compile(Document::new().unwrap()).unwrap_err();
    assert_eq!(
        error.category(),
        exemel::Error::well_formedness(Position::START).category()
    );
    assert!(matches!(
        error,
        CompilationError::Stylesheet { location: None, .. }
    ));
}

#[test]
fn compilation_diagnostics_preserve_resource_limits_and_locations() {
    for location in [None, Some("module.xsl")] {
        let error = CompilationError::ResourceLimit {
            resource: CompilationResource::StylesheetTreeBytes,
            limit: 7,
            location: location.map(String::from),
        };
        let suffix = location.map_or_else(String::new, |value| format!(" at {value:?}"));
        let message =
            format!("XSLT compilation limit exceeded (StylesheetTreeBytes, maximum 7){suffix}");
        assert_eq!(error.to_string(), message);
        crate::format_failure::assert_display_preserves_destination_failure(&error);
        assert_eq!(error.category(), ErrorCategory::ResourceLimit);
        let diagnostics = error.diagnostics();
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].message(), message);
        assert_eq!(diagnostics[0].location(), location);
        assert_eq!(diagnostics[0].category(), ErrorCategory::ResourceLimit);
        assert!(error.source().is_none());
    }
}

#[test]
fn compilation_diagnostics_preserve_original_causes_and_locations() {
    for cause in [
        exemel::Error::well_formedness(Position::START),
        exemel::Error::resource_limit(Position::START),
    ] {
        let cause = cause.with_context("original stylesheet failure");
        let original = cause.diagnostics();
        for loading in [false, true] {
            for location in [None, Some("module.xsl")] {
                let error = if loading {
                    CompilationError::Loading {
                        location: location.map(String::from),
                        error: cause.clone(),
                    }
                } else {
                    CompilationError::Stylesheet {
                        location: location.map(String::from),
                        error: cause.clone(),
                    }
                };
                let prefix = if loading {
                    "XSLT stylesheet loading failed"
                } else {
                    "XSLT stylesheet error"
                };
                let suffix = location.map_or_else(String::new, |value| format!(" at {value:?}"));
                assert_eq!(error.to_string(), format!("{prefix}{suffix}"));
                crate::format_failure::assert_display_preserves_destination_failure(&error);
                assert_eq!(error.category(), cause.category());
                assert_eq!(error.source().unwrap().to_string(), cause.to_string());
                let diagnostics = error.diagnostics();
                assert_eq!(diagnostics.len(), 1);
                assert_eq!(diagnostics[0].message(), original[0].message());
                assert_eq!(diagnostics[0].category(), cause.category());
                assert_eq!(diagnostics[0].location(), location);
            }
        }
        let streaming = CompilationError::Streaming(cause.clone());
        crate::format_failure::assert_display_preserves_destination_failure(&streaming);
        assert_eq!(streaming.to_string(), cause.to_string());
        assert_eq!(streaming.category(), cause.category());
        assert_eq!(streaming.diagnostics(), original);
        assert!(streaming.source().is_none());
    }
}

fn owned(xml: &str) -> Document {
    {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(
            DocumentOptions::default().with_filter(DocumentFilter::XSLT),
        );
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                xml,
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
    .unwrap()
}

macro_rules! request {
    ($step:expr, $location:expr) => {{
        let CompilationStep::Document(request) = $step else {
            panic!("expected stylesheet module request for {}", $location);
        };
        assert_eq!(request.location(), $location);
        request
    }};
}

#[test]
fn nested_imports_and_includes_request_modules_sequentially() {
    let main = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:import href="sub/import.xsl"/><xsl:include href="tail.xsl"/>
        <xsl:output method="text"/>
        <xsl:template match="/"><xsl:apply-imports/>:<xsl:call-template name="tail"/>:main</xsl:template>
        </xsl:stylesheet>"#;
    let imported = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:import href="base.xsl"/><xsl:include href="parts.xsl"/>
        <xsl:template match="/"><xsl:apply-imports/>:import:<xsl:call-template name="leaf"/></xsl:template>
        </xsl:stylesheet>"#;
    let base = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template match="/">base</xsl:template></xsl:stylesheet>"#;
    let parts = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:include href="leaf.xsl"/></xsl:stylesheet>"#;
    let leaf = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template name="leaf">leaf</xsl:template></xsl:stylesheet>"#;
    let tail = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template name="tail">tail</xsl:template></xsl:stylesheet>"#;

    let step = Stylesheet::compile(owned(main)).unwrap();
    let step = request!(step, "sub/import.xsl")
        .provide(owned(imported))
        .unwrap();
    let base_request = request!(step, "sub/base.xsl");
    #[cfg(feature = "readonly-dom")]
    let step = base_request
        .provide(
            {
                let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(
                    DocumentOptions::default().with_filter(DocumentFilter::XSLT),
                );
                ReadOnlyDocument::parse_with_options(
                    StringEventReader::from_str_with_options(
                        base,
                        load_options.document_options().reader_options(),
                    ),
                    load_options,
                    None,
                )
            }
            .unwrap(),
        )
        .unwrap();
    #[cfg(not(feature = "readonly-dom"))]
    let step = base_request.provide(owned(base)).unwrap();
    let step = request!(step, "sub/parts.xsl")
        .provide(owned(parts))
        .unwrap();
    let step = request!(step, "sub/leaf.xsl").provide(owned(leaf)).unwrap();
    let sheet = request!(step, "tail.xsl")
        .provide(owned(tail))
        .unwrap()
        .into_result()
        .unwrap();
    assert_eq!(
        sheet
            .collect_transform(&Document::parse(StringEventReader::from_str("<root/>")).unwrap())
            .unwrap()
            .into_output(),
        "base:import:leaf:tail:main"
    );
}

#[test]
fn caller_loading_failure_preserves_the_original_error() {
    let main = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:include href="blocked.xsl"/></xsl:stylesheet>"#;
    let position = Position::new(19, 3, 7);
    for original in [
        exemel::Error::malformed_tag(position).with_context("caller parser rejected module"),
        exemel::Error::invalid_encoding(position),
    ] {
        let pending = request!(Stylesheet::compile(owned(main)).unwrap(), "blocked.xsl");
        let location = pending.location().to_owned();
        let expected = original.clone();
        let error = pending.fail(original).unwrap_err();
        let CompilationError::Loading {
            location: requested,
            error,
        } = error
        else {
            panic!("loading error");
        };
        assert_eq!(error, expected);
        assert_eq!(requested.as_deref(), Some("blocked.xsl"));
        assert_eq!(location, "blocked.xsl");
    }

    let error = Stylesheet::compile(owned(main))
        .unwrap()
        .into_result()
        .unwrap_err();
    assert!(error.to_string().contains("blocked.xsl"));
}

#[test]
fn fallible_module_loading_preserves_parser_errors_before_runtime_loading() {
    let main = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:include href="part.xsl"/>
        <xsl:template match="/"><xsl:value-of select="document('data.xml')"/></xsl:template>
        </xsl:stylesheet>"#;
    let malformed = "<xsl:stylesheet";
    let expected = Document::parse(StringEventReader::from_str(malformed)).unwrap_err();
    let requests = RefCell::new(Vec::new());
    let error = super::support::transform_str_with_documents(
        main,
        "<root>",
        &StylesheetOptions::new(),
        &TransformationOptions::new(),
        &|location| {
            requests.borrow_mut().push(location.to_owned());
            Some(malformed.to_owned())
        },
    )
    .unwrap_err();
    assert_eq!(error, expected);
    assert_eq!(*requests.borrow(), ["part.xsl"]);

    requests.borrow_mut().clear();
    let module =
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"/>"#;
    let source_error = Document::parse(StringEventReader::from_str("<root>")).unwrap_err();
    let error = super::support::transform_str_with_documents(
        main,
        "<root>",
        &StylesheetOptions::new(),
        &TransformationOptions::new(),
        &|location| {
            requests.borrow_mut().push(location.to_owned());
            Some(module.to_owned())
        },
    )
    .unwrap_err();
    assert_eq!(error, source_error);
    assert_eq!(*requests.borrow(), ["part.xsl"]);
}

#[test]
fn repeated_locations_consume_the_request_budget_across_suspensions() {
    let main = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:include href="part.xsl"/><xsl:include href="part.xsl"/></xsl:stylesheet>"#;
    let part =
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"/>"#;
    let options = StylesheetOptions::new().with_max_stylesheet_requests(1);
    let step = Stylesheet::compile_with_options(owned(main), options).unwrap();
    let error = request!(step, "part.xsl").provide(owned(part)).unwrap_err();
    assert!(matches!(error, CompilationError::ResourceLimit {
        resource: CompilationResource::StylesheetRequests,
        limit: 1,
        location: Some(ref location),
    } if location == "part.xsl"));

    let options = StylesheetOptions::new().with_max_stylesheet_requests(2);
    let step = Stylesheet::compile_with_options(owned(main), options).unwrap();
    let step = request!(step, "part.xsl").provide(owned(part)).unwrap();
    request!(step, "part.xsl")
        .provide(owned(part))
        .unwrap()
        .into_result()
        .unwrap();
}

#[test]
fn retained_tree_byte_budget_is_cumulative_across_module_answers() {
    fn retained_bytes(xml: &str) -> usize {
        let (mut lower, mut upper) = (0, 1024 * 1024);
        while lower < upper {
            let middle = lower + (upper - lower) / 2;
            match Stylesheet::compile_with_options(
                owned(xml),
                StylesheetOptions::new().with_max_stylesheet_tree_bytes(middle),
            ) {
                Ok(_) => upper = middle,
                Err(error) => {
                    assert!(
                        matches!(error, CompilationError::ResourceLimit {
                        resource: CompilationResource::StylesheetTreeBytes,
                        limit,
                        ..
                    } if limit == middle),
                        "{error}"
                    );
                    lower = middle + 1;
                }
            }
        }
        lower
    }
    let main = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:include href="part.xsl"/><xsl:include href="part.xsl"/></xsl:stylesheet>"#;
    let part = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><!--module payload--></xsl:stylesheet>"#;
    let total = retained_bytes(main) + 2 * retained_bytes(part);
    let options = StylesheetOptions::new().with_max_stylesheet_tree_bytes(total - 1);
    let step = Stylesheet::compile_with_options(owned(main), options).unwrap();
    let step = request!(step, "part.xsl").provide(owned(part)).unwrap();
    let error = request!(step, "part.xsl").provide(owned(part)).unwrap_err();
    assert!(matches!(error, CompilationError::ResourceLimit {
        resource: CompilationResource::StylesheetTreeBytes,
        limit,
        location: Some(ref location),
    } if limit == total - 1 && location == "part.xsl"));

    let options = StylesheetOptions::new().with_max_stylesheet_tree_bytes(total);
    let step = Stylesheet::compile_with_options(owned(main), options).unwrap();
    let step = request!(step, "part.xsl").provide(owned(part)).unwrap();
    request!(step, "part.xsl")
        .provide(owned(part))
        .unwrap()
        .into_result()
        .unwrap();
}

#[test]
fn recursive_include_depth_is_bounded_across_suspensions() {
    let module = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:include href="cycle.xsl"/></xsl:stylesheet>"#;
    let mut step = Stylesheet::compile(owned(module)).unwrap();
    for answer in 1..=65 {
        match request!(step, "cycle.xsl").provide(owned(module)) {
            Ok(next) => step = next,
            Err(error) => {
                assert_eq!(answer, 65);
                assert!(
                    matches!(error, CompilationError::ResourceLimit {
                    resource: CompilationResource::ReferenceDepth,
                    limit: 65,
                    location: Some(ref location),
                } if location == "cycle.xsl"),
                    "{error}"
                );
                return;
            }
        }
    }
    panic!("recursive compilation exceeded its nesting limit");
}

#[test]
fn owned_compilation_and_runtime_loading_use_independent_policies() {
    let main = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:include href="part.xsl"/></xsl:stylesheet>"#;
    let part = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="text"/><xsl:template match="/">[<xsl:value-of select="document('data.xml')/data"/>]</xsl:template></xsl:stylesheet>"#;
    let include_resolver = |uri: &str| (uri == "part.xsl").then(|| owned(part));
    let document_resolver =
        |uri: &str| (uri == "data.xml").then(|| "<data>loaded</data>".to_owned());
    let stylesheet_options = StylesheetOptions::new();
    let runtime_options = TransformationOptions::new();
    let CompilationStep::Document(missing) =
        Stylesheet::compile(Document::parse(StringEventReader::from_str(main)).unwrap()).unwrap()
    else {
        panic!("include must suspend compilation");
    };
    assert_eq!(missing.location(), "part.xsl");
    assert!(
        missing
            .unavailable()
            .unwrap_err()
            .to_string()
            .contains("part.xsl")
    );
    let compiled = Stylesheet::compile_with_options(
        Document::parse(StringEventReader::from_str(main)).unwrap(),
        stylesheet_options,
    )
    .and_then(|step| super::support::finish_compilation(step, &include_resolver))
    .unwrap();
    assert_eq!(
        compiled
            .collect_transform_with_documents(
                &Document::parse(StringEventReader::from_str("<root/>")).unwrap(),
                &TransformationOptions::new(),
                &|_| None,
            )
            .unwrap()
            .into_output(),
        "[]"
    );
    assert_eq!(
        compiled
            .collect_transform_with_documents(
                &Document::parse(StringEventReader::from_str("<root/>")).unwrap(),
                &runtime_options,
                &document_resolver
            )
            .unwrap()
            .into_output(),
        "[loaded]"
    );
}

#[test]
fn compilation_requests_modules_before_runtime_documents_without_losing_module_identity() {
    let main = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:include href="sub/part.xsl"/><xsl:output omit-xml-declaration="yes"/>
        </xsl:stylesheet>"#;
    let part = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:m="urn:metadata" m:id="part" exclude-result-prefixes="m">
        <xsl:include href="child.xsl"/>
        <xsl:template match="/"><out><xsl:value-of select="document('')/*/@m:id"/>:<xsl:call-template name="child"/></out></xsl:template>
        </xsl:stylesheet>"#;
    let child = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:m="urn:metadata" m:id="child" exclude-result-prefixes="m">
        <xsl:template name="child"><xsl:value-of select="document('')/*/@m:id"/>:<xsl:value-of select="document('data.xml')/data"/></xsl:template>
        </xsl:stylesheet>"#;
    let options = TransformationOptions::new();
    let step = Stylesheet::compile(owned(main)).unwrap();
    let step = request!(step, "sub/part.xsl").provide(owned(part)).unwrap();
    let compiled = request!(step, "sub/child.xsl")
        .provide(owned(child))
        .unwrap()
        .into_result()
        .unwrap();
    let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
    let requests = RefCell::new(Vec::new());
    let result = compiled
        .collect_transform_with_documents(&doc, &options, &|location| {
            requests.borrow_mut().push(location.to_owned());
            Some("<data>loaded</data>".to_owned())
        })
        .unwrap();
    assert_eq!(*requests.borrow(), ["sub/data.xml"]);
    assert_eq!(result.output(), "<out>part:child:loaded</out>");
}

#[test]
fn original_module_comments_pis_and_unflattened_include_nodes_remain_visible() {
    let main = r#"<?before main?><xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">
<!--main--><xsl:include href="sub/part.xsl"/><xsl:output method="text"/>
<xsl:template match="/"><xsl:value-of select="count(document('')/processing-instruction())"/>:<xsl:value-of select="count(document('')/*/comment())"/>:<xsl:value-of select="count(document('')/*/xsl:include)"/>:<xsl:call-template name="part"/></xsl:template>
</xsl:stylesheet><?after main?>"#;
    let part = r#"<?before module?><xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0"><!--module--><xsl:template name="part"><xsl:value-of select="count(document('')/processing-instruction())"/>:<xsl:value-of select="count(document('')/*/comment())"/>:<xsl:value-of select="count(document('')/*/xsl:template)"/></xsl:template></xsl:stylesheet>"#;
    let resolver = |uri: &str| (uri == "sub/part.xsl").then(|| owned(part));
    let sheet = Stylesheet::compile_with_options(owned(main), StylesheetOptions::new())
        .and_then(|step| super::support::finish_compilation(step, &resolver))
        .unwrap();
    // No runtime stylesheet resolver is needed: both original module navigators are retained.
    assert_eq!(
        sheet
            .collect_transform(&Document::parse(StringEventReader::from_str("<root/>")).unwrap())
            .unwrap()
            .into_output(),
        "2:1:1:1:1:1"
    );
}

#[test]
fn repeated_include_answers_keep_their_own_original_navigator() {
    use std::cell::Cell;
    let calls = Cell::new(0);
    let resolver = |uri: &str| {
        if uri != "part.xsl" {
            return None;
        }
        let index = calls.get() + 1;
        calls.set(index);
        Some(owned(&format!(
            r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:m="urn:metadata" m:label="{index}" version="1.0"><xsl:template name="part{index}"><xsl:value-of select="document('')/*/@m:label"/></xsl:template></xsl:stylesheet>"#
        )))
    };
    let main = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0"><xsl:include href="part.xsl"/><xsl:include href="part.xsl"/><xsl:output method="text"/><xsl:template match="/"><xsl:call-template name="part1"/><xsl:call-template name="part2"/></xsl:template></xsl:stylesheet>"#;
    let sheet = Stylesheet::compile_with_options(
        Document::parse(StringEventReader::from_str(main)).unwrap(),
        StylesheetOptions::new(),
    )
    .and_then(|step| super::support::finish_compilation(step, &resolver))
    .unwrap();
    assert_eq!(calls.get(), 2);
    assert_eq!(
        sheet
            .collect_transform(&Document::parse(StringEventReader::from_str("<root/>")).unwrap())
            .unwrap()
            .into_output(),
        "12"
    );
}

#[cfg(feature = "readonly-dom")]
#[test]
fn read_only_main_and_imports_preserve_module_scope_and_self_document() {
    let main = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:p="urn:main" version="1.0">
<xsl:import href="sub/import.xsl"/><xsl:output method="text"/>
<xsl:template match="/"><xsl:apply-imports/>:main</xsl:template></xsl:stylesheet>"#;
    let imported = r#"<?module before?><xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:p="urn:module" version="1.0"><!--retained--><xsl:template match="/"><xsl:value-of select="string(document('')/*/namespace::p)"/>:<xsl:value-of select="count(document('')/*/comment())"/>:<xsl:value-of select="count(document('')/processing-instruction())"/></xsl:template></xsl:stylesheet>"#;
    let resolver = |uri: &str| {
        (uri == "sub/import.xsl").then(|| {
            {
                let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(
                    DocumentOptions::default().with_filter(DocumentFilter::XSLT),
                );
                ReadOnlyDocument::parse_with_options(
                    StringEventReader::from_str_with_options(
                        imported,
                        load_options.document_options().reader_options(),
                    ),
                    load_options,
                    None,
                )
            }
            .unwrap()
        })
    };
    let sheet = Stylesheet::compile_with_options(
        {
            let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(
                DocumentOptions::default().with_filter(DocumentFilter::XSLT),
            );
            ReadOnlyDocument::parse_with_options(
                StringEventReader::from_str_with_options(
                    main,
                    load_options.document_options().reader_options(),
                ),
                load_options,
                None,
            )
        }
        .unwrap(),
        StylesheetOptions::new(),
    )
    .and_then(|step| super::support::finish_compilation(step, &resolver))
    .unwrap();
    assert_eq!(
        sheet
            .collect_transform(&Document::parse(StringEventReader::from_str("<root/>")).unwrap())
            .unwrap()
            .into_output(),
        "urn:module:1:1:main"
    );
}

#[test]
fn owned_module_trust_limits_are_independent_of_parser_limits() {
    let main = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0"><xsl:include href="part.xsl"/></xsl:stylesheet>"#;
    Stylesheet::compile_with_options(
        Document::parse(StringEventReader::from_str(main)).unwrap(),
        StylesheetOptions::new().with_max_stylesheet_requests(0),
    )
    .unwrap_err();
    Stylesheet::compile_with_options(
        Document::parse(StringEventReader::from_str(SHEET)).unwrap(),
        StylesheetOptions::new().with_max_stylesheet_tree_bytes(1),
    )
    .unwrap_err();
}

#[test]
fn module_locations_with_control_or_format_characters_are_rejected_before_a_request() {
    for href in ["part&#10;X-Injected: 1.xsl", "part&#x202E;lsx.xsl"] {
        let main = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:include href="{href}"/></xsl:stylesheet>"#
        );
        let error = Stylesheet::compile(owned(&main)).unwrap_err();
        let CompilationError::Stylesheet { error, .. } = error else {
            panic!("expected a stylesheet diagnostic, got {error:?}");
        };
        assert!(error.context().unwrap().contains("control characters"));
    }
}

#[test]
fn compilation_retains_owned_leaf_values_from_external_providers() {
    use crate::legacy_dom::node_provider;
    use exemel::dom::{NodeAccessError, NodeProvider, SourceDocument};
    use exemel::model::{ExpandedName, NodeKind, QName};
    use node_provider::{provider_links, provider_metadata, provider_values};
    use std::borrow::Cow;

    struct OwnedValues(Document);

    impl NodeProvider for OwnedValues {
        fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
            node_provider::visit(&self.0, visitor);
        }

        fn string_value(&self, node: NodeHandle) -> Result<Cow<'_, str>, NodeAccessError> {
            Ok(Cow::Owned(
                self.0.resolve(node)?.string_value().into_owned(),
            ))
        }

        provider_metadata!(self => &self.0);
        provider_values! {
            self => &self.0;
            kind -> NodeKind;
            expanded_name -> Option<ExpandedName<'_>>;
            qname -> Option<QName<'_>>;
            pi_target -> Option<&str>;
            namespace_node_name -> Option<&str>;
            namespace_binding -> Option<(Option<&str>, &str)>;
        }
        provider_links! {
            self => &self.0;
            parent;
            first_child;
            next_sibling;
            prev_sibling;
            first_attribute;
            next_attribute;
            first_namespace;
            next_namespace;
        }
    }

    let source = SourceDocument::new(OwnedValues(owned(concat!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">"#,
        r#"<xsl:output method="text"/><xsl:param name="label" select="'retained'"/>"#,
        r#"<xsl:template match="/"><xsl:value-of select="$label"/></xsl:template>"#,
        "</xsl:stylesheet>",
    ))))
    .unwrap();
    let stylesheet = Stylesheet::compile(source).unwrap().into_result().unwrap();
    let debug = format!("{stylesheet:?}");
    assert!(debug.starts_with("Stylesheet { doc: "));
    assert!(debug.contains("templates: [Template"));
    assert!(debug.contains("output: "));
    assert_eq!(
        stylesheet
            .collect_transform(&owned("<input/>"))
            .unwrap()
            .into_output(),
        "retained"
    );
}

#[test]
fn compilation_retains_the_input_without_replaying_or_serializing_it() {
    use exemel::dom::SourceDocument;
    use exemel::model::Declaration;
    use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

    struct Probe {
        document: Document,
        dropped: Arc<AtomicBool>,
    }

    use crate::legacy_dom::node_provider;
    use node_provider::{provider_links, provider_reads, provider_values};
    impl Drop for Probe {
        fn drop(&mut self) {
            self.dropped.store(true, AtomicOrdering::SeqCst);
        }
    }
    impl Probe {
        fn adapt(self) -> SourceDocument<Self> {
            SourceDocument::new(self).unwrap()
        }
    }
    impl NodeProvider for Probe {
        fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
            node_provider::visit(&self.document, visitor);
        }
        fn root_handle(&self) -> NodeHandle {
            self.document.root().as_node().handle()
        }
        fn declaration(&self) -> Option<&Declaration> {
            panic!("compilation must not replay or serialize the source navigator")
        }
        provider_reads!(self => &self.document);
    }
    let dropped = Arc::new(AtomicBool::new(false));
    let sheet = Stylesheet::compile(
        Probe {
            document: Document::parse(StringEventReader::from_str(SHEET)).unwrap(),
            dropped: Arc::clone(&dropped),
        }
        .adapt(),
    )
    .and_then(CompilationStep::<_, CompilationError>::into_result)
    .unwrap();
    assert!(!dropped.load(AtomicOrdering::SeqCst));
    drop(sheet);
    assert!(dropped.load(AtomicOrdering::SeqCst));

    dropped.store(false, AtomicOrdering::SeqCst);
    let module_dropped = Arc::new(AtomicBool::new(false));
    let resolver = |uri: &str| {
        (uri == "part.xsl").then(|| {
            Probe {
                document: Document::parse(StringEventReader::from_str(SHEET)).unwrap(),
                dropped: Arc::clone(&module_dropped),
            }
            .adapt()
        })
    };
    let sheet = Stylesheet::compile_with_options(Probe {
        document: Document::parse(StringEventReader::from_str(r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0"><xsl:include href="part.xsl"/></xsl:stylesheet>"#)).unwrap(),
        dropped: Arc::clone(&dropped),
    }.adapt(), StylesheetOptions::new()).and_then(|step| super::support::finish_compilation(step, &resolver)).unwrap();
    assert!(!dropped.load(AtomicOrdering::SeqCst));
    assert!(!module_dropped.load(AtomicOrdering::SeqCst));
    drop(sheet);
    assert!(dropped.load(AtomicOrdering::SeqCst));
    assert!(module_dropped.load(AtomicOrdering::SeqCst));

    dropped.store(false, AtomicOrdering::SeqCst);
    let sheet = Stylesheet::compile(Probe {
        document: Document::parse(StringEventReader::from_str(r#"<out xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xsl:version="1.0">simplified</out>"#)).unwrap(),
        dropped: Arc::clone(&dropped),
    }.adapt()).unwrap().into_result().unwrap();
    assert!(!dropped.load(AtomicOrdering::SeqCst));
    drop(sheet);
    assert!(dropped.load(AtomicOrdering::SeqCst));
}

#[cfg(feature = "std")]
#[test]
fn compiled_stylesheet_is_send_sync_and_supports_parallel_transforms() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Stylesheet>();
    let sheet = Arc::new(
        Stylesheet::compile(Document::parse(StringEventReader::from_str(SHEET)).unwrap())
            .unwrap()
            .into_result()
            .unwrap(),
    );
    thread::scope(|scope| {
        for _ in 0..8 {
            let sheet = Arc::clone(&sheet);
            scope.spawn(move || {
                assert_eq!(
                    sheet
                        .collect_transform(
                            &Document::parse(StringEventReader::from_str("<root/>")).unwrap()
                        )
                        .unwrap()
                        .into_output(),
                    "<out>é</out>"
                );
            });
        }
    });
}

#[cfg(not(feature = "std"))]
#[test]
fn stylesheet_is_send_and_sync_without_std() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Stylesheet>();
}

#[cfg(feature = "std")]
#[test]
fn streaming_compilation_checks_support_after_document_requests() {
    use exemel::xslt;
    const STYLESHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:output method="xml" omit-xml-declaration="yes"/>
        <xsl:template match="/"><out><xsl:apply-templates select="root/row"/></out></xsl:template>
        <xsl:template match="row"><value><xsl:value-of select="@id"/></value></xsl:template>
        </xsl:stylesheet>"#;

    use exemel::stream::adapters::StringEventReader;

    let compile = || {
        let source = STYLESHEET.replace(
            "<xsl:output",
            r#"<xsl:include href="a.xsl"/><xsl:include href="b.xsl"/><xsl:output"#,
        );
        let options = xslt::StylesheetOptions::new().with_max_stylesheet_requests(2);
        xslt::StylesheetForStreaming::compile_with_options(
            Document::parse(StringEventReader::from_str(&source)).unwrap(),
            options,
        )
        .unwrap()
    };
    let CompilationStep::Document(first) = compile() else {
        panic!("missing first include")
    };
    assert_eq!(first.location(), "a.xsl");
    let empty =
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"/>"#;
    let CompilationStep::Document(second) = first
        .provide(Document::parse(StringEventReader::from_str(empty)).unwrap())
        .unwrap()
    else {
        panic!("missing second include")
    };
    assert_eq!(second.location(), "b.xsl");
    let error = second
        .provide(Document::parse(StringEventReader::from_str(empty)).unwrap())
        .unwrap_err();
    assert!(matches!(error, xslt::CompilationError::Streaming(_)));
    assert!(Error::source(&error).is_none());

    let CompilationStep::Document(request) = compile() else {
        panic!("missing include")
    };
    assert!(matches!(
        request.unavailable(),
        Err(xslt::CompilationError::Loading { .. })
    ));
    let CompilationStep::Document(request) = compile() else {
        panic!("missing include")
    };
    let error = exemel::Error::well_formedness(Position::START).with_context("loading failed");
    let expected = error.clone();
    let xslt::CompilationError::Loading { location, error } = request.fail(error).unwrap_err()
    else {
        panic!("missing loading error")
    };
    assert_eq!(location.as_deref(), Some("a.xsl"));
    assert_eq!(error, expected);
    assert!(matches!(
        compile().into_result(),
        Err(xslt::CompilationError::Loading { .. })
    ));
}

#[test]
fn compilation_completion_and_runtime_requests_are_distinct() {
    use exemel::stream::adapters::StringEventReader;
    use exemel::xslt;

    let source = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:include href="part.xsl"/></xsl:stylesheet>"#;
    let error =
        xslt::Stylesheet::compile(Document::parse(StringEventReader::from_str(source)).unwrap())
            .unwrap()
            .into_result()
            .unwrap_err();
    assert!(
        matches!(error, xslt::CompilationError::Loading { location: Some(ref location), .. }
        if location == "part.xsl")
    );

    let source = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/">
            <xsl:value-of select="document('aux.xml')/aux"/>
        </xsl:template></xsl:stylesheet>"#;
    #[cfg_attr(
        not(feature = "std"),
        expect(unused_variables, reason = "transformation assertions require std")
    )]
    let sheet =
        xslt::Stylesheet::compile(Document::parse(StringEventReader::from_str(source)).unwrap())
            .unwrap()
            .into_result()
            .unwrap();
    #[cfg_attr(
        not(feature = "std"),
        expect(unused_variables, reason = "transformation assertions require std")
    )]
    let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    #[cfg(feature = "std")]
    {
        let memory = bytesbuf::mem::GlobalPool::new();
        let mut transform = sheet.transform(&doc, &memory);
        let Some(xslt::TransformationItem::Document(request)) =
            transform.next().transpose().unwrap()
        else {
            panic!("expected a runtime document request");
        };
        assert_eq!(request.location(), "aux.xml");
        drop(request);
        assert!(
            transform
                .next()
                .transpose()
                .unwrap_err()
                .to_string()
                .contains("abandoned")
        );
    }
}

#[test]
fn compilation_preserves_error_categories_and_causes() {
    use exemel::stream::adapters::StringEventReader;
    use exemel::xslt;

    use core::error::Error as _;
    let error = xslt::Stylesheet::compile(
        Document::parse(StringEventReader::from_str(
            r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform"/>"#,
        ))
        .unwrap(),
    )
    .unwrap_err();
    let xslt::CompilationError::Stylesheet {
        error: ref cause, ..
    } = error
    else {
        panic!("stylesheet diagnostic");
    };
    assert_eq!(
        error.source().unwrap().downcast_ref::<exemel::Error>(),
        Some(cause)
    );

    let step = xslt::Stylesheet::compile(
        Document::parse(StringEventReader::from_str(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:include href="part.xsl"/></xsl:stylesheet>"#,
        ))
        .unwrap(),
    )
    .unwrap();
    let CompilationStep::Document(request) = step else {
        panic!("module request");
    };
    let original = exemel::Error::invalid_encoding(Position::new(9, 2, 3));
    let error = request.fail(original.clone()).unwrap_err();
    assert_eq!(
        error.source().unwrap().downcast_ref::<exemel::Error>(),
        Some(&original)
    );
    assert!(
        matches!(error, xslt::CompilationError::Loading { location: Some(ref location), .. }
        if location == "part.xsl")
    );

    let error = xslt::Stylesheet::compile(
        Document::parse(StringEventReader::from_str(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:include/></xsl:stylesheet>"#,
        ))
        .unwrap(),
    )
    .unwrap_err();
    assert!(matches!(
        error,
        xslt::CompilationError::Stylesheet { location: None, .. }
    ));
}

#[cfg(all(feature = "xslt", feature = "std"))]
#[test]
fn compiles_custom_stylesheet_and_transforms_custom_input() {
    use crate::tiny_document::TinyDocument;

    use exemel::dom::Navigator;
    const XML: &str = "<r><item id='a'>42</item></r>";

    let stylesheet = TinyDocument::parse(
        "<xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'><xsl:output omit-xml-declaration='yes'/><xsl:include href='templates.xsl'/></xsl:stylesheet>",
    );
    let CompilationStep::Document(request) = Stylesheet::compile(stylesheet).unwrap() else {
        panic!("the stylesheet must request its include");
    };
    assert_eq!(request.location(), "templates.xsl");
    let included = TinyDocument::parse(
        "<xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'><xsl:template match='/'><out><xsl:value-of select='/r/item'/></out></xsl:template></xsl:stylesheet>",
    );
    let stylesheet = request.provide(included).unwrap().into_result().unwrap();
    let input = TinyDocument::parse(XML);
    let memory = bytesbuf::mem::GlobalPool::new();
    let mut bytes = Vec::new();
    for item in stylesheet.transform(&input as &dyn Navigator, &memory) {
        match item.unwrap() {
            TransformationItem::Output(mut chunk) => {
                chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
            }
            other => panic!("unexpected transformation item: {other:?}"),
        }
    }
    assert_eq!(String::from_utf8(bytes).unwrap(), "<out>42</out>");
}
