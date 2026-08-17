//! Known-XML-exploit regression suite for Schematron.
//!
//! Schematron parses a schema and validates a document (both via the hardened reader) and evaluates
//! XPath per rule. Its one retrieval vector is `<sch:include href="…"/>`, which — like XInclude /
//! XSLT / XSD — is **resolver-gated**: `compile` (no resolver) never dereferences an `href`, and
//! Compilation requests route every `href` through the caller. These tests pin that guarantee.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::doc_markdown,
    reason = "test code"
)]

use core::cell::RefCell;
use exemel::Error;
use exemel::ErrorCategory;
use exemel::Position;
use std::thread;
#[test]
fn include_is_not_dereferenced_without_a_resolver() {
    use exemel::compile::CompilationStep;
    use exemel::schematron::Schematron;
    let location = "file:///untrusted/probe.sch";
    let schema = format!(
        r#"<schema xmlns="{SCH}"><include href="file://{href}"/>
           <pattern><rule context="*"><assert test="true()">ok</assert></rule></pattern></schema>"#,
        href = "/untrusted/probe.sch",
    );
    let source = ReadOnlyDocument::parse(StringEventReader::from_str(&schema)).unwrap();
    let CompilationStep::Document(request) = Schematron::compile(source).unwrap() else {
        panic!("an include must suspend compilation for the caller's decision");
    };
    assert_eq!(request.location(), location);
    let error = request.unavailable().unwrap_err();
    assert!(matches!(error, CompilationError::Schema(_)), "{error:?}");
    assert!(error.to_string().contains(location), "{error}");
}

#[test]
fn include_href_is_gated_by_the_resolver() {
    let schema = format!(
        r#"<schema xmlns="{SCH}"><include href="file:///etc/passwd"/>
           <pattern><rule context="*"><assert test="true()">ok</assert></rule></pattern></schema>"#
    );
    let requested = RefCell::new(Vec::<String>::new());
    let error = support::compile_schema(&schema, |href: &str| {
        requested.borrow_mut().push(href.to_owned());
        None // deny everything
    })
    .unwrap_err();
    assert!(matches!(error, CompilationError::Schema(_)), "{error:?}");
    // The engine consulted the resolver rather than reaching for the filesystem itself.
    assert_eq!(requested.borrow().as_slice(), &["file:///etc/passwd"]);
}

use crate::support::{self, SCH};

use exemel::dom::ReadOnlyDocument;
use exemel::schematron::{CompilationError, CompilationResource, ValidationItem};
use exemel::stream::adapters::StringEventReader;

#[test]
fn include_and_extends_reject_control_characters_before_requesting_a_document() {
    for body in [
        r#"<include href="https://example.test/&#10;rules.sch"/>"#,
        r#"<pattern><rule context="doc"><extends href="https://example.test/&#10;rules.sch"/></rule></pattern>"#,
    ] {
        let requested = RefCell::new(Vec::new());
        let error =
            support::compile_schema(format!(r#"<schema xmlns="{SCH}">{body}</schema>"#), |uri| {
                requested.borrow_mut().push(uri.to_owned());
                None
            })
            .unwrap_err();
        let CompilationError::Schema(diagnostics) = error else {
            panic!("expected a URI-policy schema error, got {error:?}");
        };
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].category(), ErrorCategory::InvalidInput);
        assert!(diagnostics[0].message().contains("control characters"));
        assert!(
            requested.borrow().is_empty(),
            "{body}: policy must run before the resolver"
        );
    }
}

#[test]
fn auxiliary_documents_reject_control_characters_before_exposing_a_request() {
    for body in [
        r#"<pattern><rule context="doc"><assert test="document('https://example.test/&#10;aux.xml')/aux">aux</assert></rule></pattern>"#,
        r#"<pattern documents="/doc/ref"><rule context="aux"><assert test="true()">ok</assert></rule></pattern>"#,
    ] {
        let schema =
            support::compile_schema(format!(r#"<schema xmlns="{SCH}">{body}</schema>"#), |_| {
                None
            })
            .unwrap();
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
            "<doc><ref>https://example.test/&#10;aux.xml</ref></doc>",
        ))
        .unwrap();
        let mut validator = schema.validate(&doc);
        let error = validator.next().unwrap().unwrap_err();
        assert!(error.is_well_formedness(), "{error}");
        assert_eq!(
            error.context(),
            Some("document request location contains control characters")
        );
        assert!(
            validator.next().is_none(),
            "a URI-policy failure is terminal"
        );
    }
}

#[test]
fn auxiliary_document_locations_remain_caller_gated() {
    for location in [
        "file:///etc/passwd",
        "http://127.0.0.1/private",
        "../../outside.xml",
    ] {
        let schema = support::compile_schema(
            format!(
                r#"<schema xmlns="{SCH}"><pattern><rule context="doc">
                <assert test="document('{location}')/aux">aux</assert>
                </rule></pattern></schema>"#
            ),
            |_| None,
        )
        .unwrap();
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<doc/>")).unwrap();
        let mut validator = schema.validate(&doc);
        let ValidationItem::Document(request) = validator.next().unwrap().unwrap() else {
            panic!("external access must be offered to the caller, not performed implicitly");
        };
        assert_eq!(request.location(), location);
        let denied =
            Error::unsupported_feature(Position::START).with_context("caller denied auxiliary URI");
        assert_eq!(
            request.fail(denied.clone()).unwrap_err().context(),
            denied.context()
        );
        let error = validator.next().unwrap().unwrap_err();
        assert_eq!(error.category(), ErrorCategory::UnsupportedFeature);
        assert_eq!(error.context(), denied.context());
        assert!(validator.next().is_none());
    }
}

#[test]
fn abstract_param_substitution_charges_expansion_budget() {
    // 1,000 occurrences of `$p` expanded with a 40 KiB param exceeds the 32 MiB expansion cap.
    let expr = format!("'{}'", "$p".repeat(1_000));
    let param = "a".repeat(40_000);
    let schema = format!(
        r#"<schema xmlns="{SCH}">
             <pattern id="abs" abstract="true">
               <rule context="doc">
                 <assert test="{expr}">ok</assert>
               </rule>
             </pattern>
             <pattern is-a="abs">
               <param name="p" value="{param}"/>
             </pattern>
           </schema>"#
    );
    let error = support::compile_schema(&schema, |_| None).unwrap_err();
    assert!(
        matches!(
            error,
            CompilationError::ResourceLimit {
                resource: CompilationResource::ExpansionBytes,
                ..
            }
        ),
        "expected ExpansionBytes limit error, got {error:?}"
    );
}

#[test]
fn repeated_cached_documents_deduplicate_workspace_storage() {
    let schema = support::compile_schema(
        format!(
            r#"<schema xmlns="{SCH}">
                 <pattern documents="/root/ref">
                   <rule context="/aux">
                     <assert test="true()">ok</assert>
                   </rule>
                 </pattern>
               </schema>"#
        ),
        |_| None,
    )
    .unwrap();
    let main_xml = format!("<root>{}</root>", "<ref>aux.xml</ref>".repeat(50_000));
    let main = ReadOnlyDocument::parse(StringEventReader::from_str(&main_xml)).unwrap();
    let aux_xml = format!("<aux>{}</aux>", "<n/>".repeat(10_000));
    let mut requests = 0usize;
    let mut findings = 0usize;
    for item in schema.validate(&main) {
        match item.unwrap() {
            ValidationItem::Document(request) => {
                assert_eq!(request.location(), "aux.xml");
                requests += 1;
                let aux = ReadOnlyDocument::parse(StringEventReader::from_str(&aux_xml)).unwrap();
                request.provide(aux).unwrap();
            }
            ValidationItem::Message(_) => findings += 1,
        }
    }
    assert_eq!(requests, 1);
    assert_eq!(findings, 0);
}

#[test]
fn comment_dag_in_let_fragment_fails_closed_within_expansion_bytes() {
    // 12-level binary include DAG inside <let> expanding a 32 KiB comment (2^12 * 32 KiB = 128 MiB).
    let leaf = format!("<c><!--{}--></c>", "x".repeat(32_768));
    let schema = format!(
        r#"<schema xmlns="{SCH}">
             <let name="payload"><include href="d0.sch"/></let>
             <pattern><rule context="doc"><assert test="true()">ok</assert></rule></pattern>
           </schema>"#
    );
    let error = support::compile_schema(&schema, |href| {
        if href == "leaf.sch" {
            return Some(leaf.clone());
        }
        let level: usize = href
            .strip_prefix('d')
            .and_then(|s| s.strip_suffix(".sch"))?
            .parse()
            .ok()?;
        let next = if level + 1 >= 12 {
            "leaf.sch".to_owned()
        } else {
            format!("d{}.sch", level + 1)
        };
        Some(format!(
            r#"<n xmlns="{SCH}"><include href="{next}"/><include href="{next}"/></n>"#
        ))
    })
    .unwrap_err();
    assert!(
        matches!(
            error,
            CompilationError::ResourceLimit {
                resource: CompilationResource::ExpansionBytes,
                ..
            }
        ),
        "expected ExpansionBytes limit error, got {error:?}"
    );
}

#[test]
fn multiple_let_fragments_share_schema_expansion_budget() {
    // 6-level binary DAG over a 150 KiB text leaf: ~9.6 MiB per traversal (~19.2 MiB per <let>
    // across charge + copy plan). One <let> fits within 32 MiB; two exceed it together.
    let leaf = format!("<c>{}</c>", "a".repeat(150_000));
    let resolve = |href: &str| {
        if href == "leaf.sch" {
            return Some(leaf.clone());
        }
        let level: usize = href
            .strip_prefix('d')
            .and_then(|s| s.strip_suffix(".sch"))?
            .parse()
            .ok()?;
        let next = if level + 1 >= 6 {
            "leaf.sch".to_owned()
        } else {
            format!("d{}.sch", level + 1)
        };
        Some(format!(
            r#"<n xmlns="{SCH}"><include href="{next}"/><include href="{next}"/></n>"#
        ))
    };
    let single = format!(
        r#"<schema xmlns="{SCH}">
             <let name="a"><include href="d0.sch"/></let>
             <pattern><rule context="doc"><assert test="true()">ok</assert></rule></pattern>
           </schema>"#
    );
    support::compile_schema(&single, resolve).unwrap();

    let doubled = format!(
        r#"<schema xmlns="{SCH}">
             <let name="a"><include href="d0.sch"/></let>
             <let name="b"><include href="d0.sch"/></let>
             <pattern><rule context="doc"><assert test="true()">ok</assert></rule></pattern>
           </schema>"#
    );
    let error = support::compile_schema(&doubled, resolve).unwrap_err();
    assert!(
        matches!(
            error,
            CompilationError::ResourceLimit {
                resource: CompilationResource::ExpansionBytes,
                ..
            }
        ),
        "expected shared ExpansionBytes limit error, got {error:?}"
    );
}

#[test]
fn large_phase_pattern_matrix_compiles_linearly_and_activates_selected_patterns() {
    use core::fmt::Write as _;

    let prefix = "shared-pattern-identifier-prefix-for-phase-scheduling-";
    let mut xml = format!(r#"<schema xmlns="{SCH}">"#);
    for i in 0..50 {
        write!(xml, r#"<ns prefix="ns{i}" uri="urn:ns:{i}"/>"#).unwrap();
    }
    for p in 0..100 {
        write!(xml, r#"<phase id="ph-{p}">"#).unwrap();
        for a in 0..50 {
            let pat_id = (p + a) % 4_000;
            write!(xml, r#"<active pattern="{prefix}{pat_id}"/>"#).unwrap();
        }
        xml.push_str("</phase>");
    }
    for i in 0..4_000 {
        if i == 42 {
            write!(
                xml,
                r#"<pattern id="{prefix}{i}"><rule context="doc"><report test="true()">hit-42</report></rule></pattern>"#
            )
            .unwrap();
        } else {
            write!(xml, r#"<pattern id="{prefix}{i}"/>"#).unwrap();
        }
    }
    xml.push_str("</schema>");

    let schema = support::compile_schema(&xml, |_| None).unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<doc/>")).unwrap();
    let active_report =
        support::validate_documents(&schema, &doc, Some("ph-42"), |_| None).unwrap();
    assert_eq!(active_report.messages().count(), 1);
    assert_eq!(active_report.messages().next().unwrap().text(), "hit-42");

    let inactive_report =
        support::validate_documents(&schema, &doc, Some("ph-60"), |_| None).unwrap();
    assert_eq!(inactive_report.messages().count(), 0);
}

#[test]
fn schematron_include_and_auxiliary_caches_deduplicate_normalized_uri_aliases() {
    use exemel::compile::CompilationStep;
    use exemel::schematron::{Schematron, SchematronOptions, ValidationOptions};

    // 1. Compilation <include> deduplication across case, dot-segment, and percent-encoded aliases.
    let schema_doc = ReadOnlyDocument::parse(StringEventReader::from_str(&format!(
        r#"<schema xmlns="{SCH}">
             <include href="HTTPS://EXAMPLE.ORG/dir/part.sch"/>
             <include href="https://example.org/dir/sub/../part.sch"/>
             <include href="https://example.org/dir/%70art.sch"/>
           </schema>"#
    )))
    .unwrap();
    let mut step = Schematron::compile_with_options(
        schema_doc,
        &SchematronOptions::default().with_max_referenced_documents(1),
    )
    .unwrap();
    let mut include_requests = Vec::new();
    while let CompilationStep::Document(request) = step {
        include_requests.push(request.location().to_owned());
        let part = ReadOnlyDocument::parse(StringEventReader::from_str(&format!(
            r#"<pattern xmlns="{SCH}" documents="/root/ref">
                 <rule context="/aux">
                   <assert test="true()">ok</assert>
                 </rule>
               </pattern>"#
        )))
        .unwrap();
        step = request.provide(part).unwrap();
    }
    assert_eq!(include_requests, ["https://example.org/dir/part.sch"]);
    let schema = step.into_result().unwrap();

    // 2. Auxiliary document deduplication across normalized URI aliases + forwarded base_uri.
    let instance = ReadOnlyDocument::parse(
        StringEventReader::from_str(
            "<root>
                 <ref>HTTPS://EXAMPLE.ORG/aux.xml</ref>
                 <ref>https://example.org/sub/../aux.xml</ref>
                 <ref>https://example.org/%61ux.xml</ref>
               </root>",
        )
        .with_base_uri("https://instance.test/doc.xml"),
    )
    .unwrap();
    let mut aux_requests = Vec::new();
    for item in schema.validate_with_options(
        &instance,
        ValidationOptions::default().with_max_referenced_documents(1),
    ) {
        match item.unwrap() {
            ValidationItem::Document(request) => {
                aux_requests.push((
                    request.location().to_owned(),
                    request.base_uri().map(str::to_owned),
                ));
                let aux = ReadOnlyDocument::parse(StringEventReader::from_str("<aux/>")).unwrap();
                request.provide(aux).unwrap();
            }
            ValidationItem::Message(_) => {}
        }
    }
    assert_eq!(
        aux_requests,
        [(
            "https://example.org/aux.xml".to_owned(),
            Some("https://instance.test/doc.xml".to_owned()),
        )]
    );
}

#[test]
fn sec99_many_sequential_schematron_lets_drop_without_stack_overflow() {
    use exemel::schematron::{Schematron, ValidationOptions};

    use std::fmt::Write as _;

    const LET_COUNT: usize = 3_000;
    let mut schema_xml = format!(r#"<schema xmlns="{SCH}"><pattern><rule context="/r">"#);
    for i in 0..LET_COUNT {
        let _ = write!(schema_xml, r#"<let name="v{i}" value="1"/>"#);
    }
    let _ = write!(
        schema_xml,
        r#"<assert test="$v{} = 1">ok</assert></rule></pattern></schema>"#,
        LET_COUNT - 1
    );

    let handle = thread::Builder::new()
        .name("sec99-schematron-lets".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            let schema_doc =
                ReadOnlyDocument::parse(StringEventReader::from_str(&schema_xml)).unwrap();
            let schema = Schematron::compile(schema_doc)
                .unwrap()
                .into_result()
                .unwrap();
            let instance = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).unwrap();
            let messages: Vec<_> = schema
                .validate_with_options(&instance, ValidationOptions::default())
                .map(Result::unwrap)
                .collect();
            assert!(
                messages.is_empty(),
                "expected valid instance, got {messages:?}"
            );
        })
        .unwrap();
    handle.join().unwrap();
}
