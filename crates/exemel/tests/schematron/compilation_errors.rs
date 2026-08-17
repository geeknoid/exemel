#![expect(clippy::panic, reason = "test code")]
#![expect(clippy::unwrap_used, reason = "integration assertions")]

use core::error::Error as _;
use core::ptr;
use exemel::Error;
use exemel::ErrorCategory;
use exemel::Position;
use exemel::compile::CompilationDiagnostic;
use exemel::compile::CompilationStep;
use exemel::compile::DocumentRequest;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::ElementHandle;
use exemel::dom::ReadOnlyDocument as Document;
#[cfg(feature = "std")]
use exemel::schematron::SchematronForStreaming;
#[cfg(feature = "std")]
use exemel::schematron::ValidationOptions;
use exemel::schematron::{
    CompilationError, CompilationResource, Schematron, SchematronOptions, ValidationReport,
};
use exemel::stream::ReaderOptions;
use exemel::stream::adapters::StringEventReader;

#[test]
fn compilation_diagnostics_preserve_each_resource_name_limit_and_location() {
    for (resource, description) in [
        (
            CompilationResource::MainDocumentSerializedBytes,
            "document size",
        ),
        (
            CompilationResource::ReferencedDocuments,
            "referenced-document count",
        ),
        (
            CompilationResource::ReferencedSerializedBytes,
            "referenced-document byte",
        ),
        (CompilationResource::ReferenceDepth, "reference depth"),
        (
            CompilationResource::AbstractRuleDepth,
            "abstract-rule depth",
        ),
        (CompilationResource::LetFragments, "let-fragment count"),
        (CompilationResource::ExpansionWork, "expansion work"),
        (CompilationResource::ExpansionBytes, "expanded content byte"),
    ] {
        for location in [None, Some("rules.sch")] {
            let error = CompilationError::ResourceLimit {
                resource,
                limit: 7,
                location: location.map(String::from),
            };
            let suffix = location.map_or_else(String::new, |value| format!(" at {value:?}"));
            let message = format!(
                "Schematron {description} limit exceeded ({resource:?}, maximum 7){suffix}"
            );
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
}

#[test]
fn compilation_diagnostics_preserve_loading_and_navigator_causes() {
    let cause = Error::well_formedness(Position::START).with_context("original schema failure");
    let cause_diagnostics = cause.diagnostics();
    for navigator in [false, true] {
        for location in [None, Some("rules.sch")] {
            let error = if navigator {
                CompilationError::Navigator {
                    location: location.map(String::from),
                    error: cause.clone(),
                }
            } else {
                CompilationError::Loading {
                    location: location.map(String::from),
                    error: cause.clone(),
                }
            };
            let prefix = if navigator {
                "Schematron navigator serialization failed"
            } else {
                "Schematron resolver failed"
            };
            let suffix = location.map_or_else(String::new, |value| format!(" at {value:?}"));
            assert_eq!(error.to_string(), format!("{prefix}{suffix}"));
            let message = format!("{prefix}{suffix}: {cause}");
            crate::format_failure::assert_display_preserves_destination_failure(&error);
            assert_eq!(error.category(), cause.category());
            assert_eq!(
                error
                    .source()
                    .unwrap()
                    .downcast_ref::<Error>()
                    .unwrap()
                    .to_string(),
                cause.to_string()
            );
            let diagnostics = error.diagnostics();
            assert_eq!(diagnostics.len(), 1);
            assert_eq!(diagnostics[0].category(), cause.category());
            assert_eq!(diagnostics[0].location(), location);
            assert_eq!(
                diagnostics[0].message(),
                if navigator {
                    message.as_str()
                } else {
                    cause_diagnostics[0].message()
                }
            );
        }
    }
    let streaming = CompilationError::Streaming(cause.clone());
    crate::format_failure::assert_display_preserves_destination_failure(&streaming);
    assert_eq!(streaming.to_string(), cause.to_string());
    assert_eq!(streaming.category(), cause.category());
    assert_eq!(streaming.diagnostics(), cause.diagnostics());
    assert!(streaming.source().is_none());
}

#[test]
fn compilation_diagnostics_keep_schema_findings_in_their_original_order() {
    let first = CompilationDiagnostic::new("missing context");
    let second = CompilationDiagnostic::new("invalid test").with_path("/schema/pattern/rule");
    let expected = vec![first.clone(), second.clone()];
    let error = CompilationError::Schema(expected.clone());
    assert_eq!(error.to_string(), format!("{first}; {second}"));
    crate::format_failure::assert_display_preserves_destination_failure(&error);
    assert_eq!(error.diagnostics(), expected);
    assert_eq!(error.category(), ErrorCategory::InvalidInput);
    assert!(error.source().is_none());
}

fn document(xml: &str) -> Document {
    Document::parse(StringEventReader::from_str(xml)).unwrap()
}

#[test]
#[cfg(feature = "readwrite-dom")]
fn edited_schema_serialization_errors_identify_main_and_included_documents() {
    use exemel::dom::Document;
    for included in [false, true] {
        let mut invalid = Document::parse(StringEventReader::from_str("<schema/>")).unwrap();
        let root = invalid.document_element().unwrap().handle();
        invalid
            .edit_element(root)
            .unwrap()
            .append_text("\0")
            .unwrap();
        let expected = invalid.to_xml_string().unwrap_err();
        let error = if included {
            request(
                "<schema><include href='broken.sch'/></schema>",
                SchematronOptions::default(),
            )
            .provide(invalid)
            .unwrap_err()
        } else {
            Schematron::compile(invalid).unwrap_err()
        };
        let CompilationError::Navigator { location, error } = error else {
            panic!("expected original navigator serialization failure: {error}");
        };
        assert_eq!(location.as_deref(), included.then_some("broken.sch"));
        assert_eq!(error.category(), expected.category());
        assert_eq!(error.context(), expected.context());
    }
}

fn request(
    xml: &str,
    options: SchematronOptions,
) -> DocumentRequest<'static, CompilationStep<Schematron, CompilationError>, CompilationError> {
    let CompilationStep::Document(request) =
        Schematron::compile_with_options(document(xml), &options).unwrap()
    else {
        panic!("expected request")
    };
    request
}

fn diagnostic(error: &CompilationError) -> &CompilationDiagnostic {
    let CompilationError::Schema(diagnostics) = error else {
        panic!("{error}")
    };
    assert_eq!(diagnostics.len(), 1);
    assert!(error.source().is_none());
    &diagnostics[0]
}

fn assert_limit(
    error: &CompilationError,
    expected: CompilationResource,
    maximum: usize,
    href: Option<&str>,
) {
    let CompilationError::ResourceLimit {
        resource,
        limit,
        location,
    } = error
    else {
        panic!("{error}")
    };
    assert_eq!(*resource, expected);
    assert_eq!(*limit, maximum);
    assert_eq!(location.as_deref(), href);
    assert!(error.source().is_none());
}

#[test]
fn diagnostics_and_options_are_borrowed_comparable_hashable_values() {
    use std::collections::HashSet;
    let message = String::from("application policy");
    let finding = CompilationDiagnostic::new(&message)
        .with_location(String::from("rules.sch"))
        .with_path("/schema[1]");
    assert_eq!(finding.message(), message);
    assert_eq!(finding.location(), Some("rules.sch"));
    assert_eq!(finding.path(), Some("/schema[1]"));
    let mut findings = HashSet::new();
    assert!(findings.insert(finding.clone()));
    assert!(!findings.insert(finding));
    assert_eq!(CompilationDiagnostic::new("plain").location(), None);
    assert_eq!(CompilationDiagnostic::new("plain").path(), None);
    let defaults = SchematronOptions::default();
    assert_eq!(defaults, SchematronOptions::new());
    assert_eq!(defaults.max_referenced_documents(), 256);
    assert_eq!(defaults.max_referenced_serialized_bytes(), 32 * 1024 * 1024);
    assert_eq!(
        defaults.max_main_document_serialized_bytes(),
        ReaderOptions::default().max_document_size()
    );
    let configured = defaults
        .with_max_referenced_documents(2)
        .with_max_referenced_serialized_bytes(50)
        .with_max_main_document_serialized_bytes(25);
    assert_eq!(
        (
            configured.max_referenced_documents(),
            configured.max_referenced_serialized_bytes(),
            configured.max_main_document_serialized_bytes()
        ),
        (2, 50, 25)
    );
    let mut options = HashSet::new();
    assert!(options.insert(configured));
    assert!(options.contains(&configured));
    let mut reports = HashSet::new();
    assert!(reports.insert(ValidationReport::default()));
    assert!(reports.contains(&ValidationReport::default()));
}

#[test]
fn schema_and_xpath_defects_report_original_source_nodes_not_loading_failures() {
    for (body, path) in [
        (r#"<let value="1"/>"#, "/schema[1]/let[1]"),
        (
            r"<pattern><rule/></pattern>",
            "/schema[1]/pattern[1]/rule[1]",
        ),
        (
            r#"<pattern><rule context="item"><assert test="("/></rule></pattern>"#,
            "/schema[1]/pattern[1]/rule[1]/assert[1]",
        ),
        (r#"<pattern documents="("/>"#, "/schema[1]/pattern[1]"),
        (
            r#"<phase><let name="x" value="("/></phase>"#,
            "/schema[1]/phase[1]/let[1]",
        ),
        (
            r#"<pattern><rule context="item"><assert test="false()"><value-of select="("/></assert></rule></pattern>"#,
            "/schema[1]/pattern[1]/rule[1]/assert[1]/value-of[1]",
        ),
        (
            r#"<pattern><rule context="item"><assert test="false()"><name path="("/></assert></rule></pattern>"#,
            "/schema[1]/pattern[1]/rule[1]/assert[1]/name[1]",
        ),
    ] {
        let error = Schematron::compile(document(&format!("<schema>{body}</schema>"))).unwrap_err();
        let finding = diagnostic(&error);
        assert_eq!(finding.location(), None);
        assert_eq!(finding.path(), Some(path));
        assert_ne!(finding.message(), "");
    }
    let error = Schematron::compile(document("<schema queryBinding='xslt2'/>")).unwrap_err();
    assert_eq!(diagnostic(&error).path(), Some("/schema[1]"));
    assert!(diagnostic(&error).message().contains("queryBinding"));
    let error = Schematron::compile(crate::tiny_document::TinyDocument::empty()).unwrap_err();
    assert_eq!(diagnostic(&error).path(), None);
}

#[test]
fn nested_included_defects_keep_requested_base_and_source_sibling_indices() {
    let pending = request(
        r#"<schema><include href="dir/main.sch"/></schema>"#,
        SchematronOptions::default(),
    );
    let CompilationStep::Document(pending) = pending
        .provide(document(r#"<schema><include href="leaf.sch"/></schema>"#))
        .unwrap()
    else {
        panic!("expected nested request")
    };
    assert_eq!(pending.location(), "dir/leaf.sch");
    let error = pending
        .provide(document(
            r#"<s:pattern xmlns:s="http://purl.oclc.org/dsdl/schematron" xmlns:f="urn:foreign">
        <s:rule context="item"/><f:rule/><s:rule context="item"><s:assert/></s:rule>
    </s:pattern>"#,
        ))
        .unwrap_err();
    let finding = diagnostic(&error);
    assert_eq!(finding.location(), Some("dir/leaf.sch"));
    assert_eq!(
        finding.path(),
        Some(
            "/Q{http://purl.oclc.org/dsdl/schematron}pattern[1]/Q{http://purl.oclc.org/dsdl/schematron}rule[2]/Q{http://purl.oclc.org/dsdl/schematron}assert[1]"
        )
    );
    assert_eq!(finding.message(), "<assert>/<report> without a test");
}

#[test]
fn external_rule_body_defects_identify_the_original_rule_document() {
    let pending = request(
        r#"<schema><pattern><rule context="item"><extends href="dir/rule.sch"/></rule></pattern></schema>"#,
        SchematronOptions::default(),
    );
    let error = pending
        .provide(document(r#"<rule><assert test="true()"/><assert/></rule>"#))
        .unwrap_err();
    let finding = diagnostic(&error);
    assert_eq!(finding.location(), Some("dir/rule.sch"));
    assert_eq!(finding.path(), Some("/rule[1]/assert[2]"));
    assert_eq!(finding.message(), "<assert>/<report> without a test");
}

#[test]
fn main_and_referenced_byte_limits_include_serialized_declarations_and_escaping() {
    for xml in [
        r#"<?xml version="1.0"?><schema><title>A &amp; B</title></schema>"#,
        r"<schema><title><![CDATA[A & B]]>café</title></schema>",
    ] {
        let size = document(xml).to_xml_string().unwrap().len();
        assert!(matches!(
            Schematron::compile_with_options(
                document(xml),
                &SchematronOptions::default().with_max_main_document_serialized_bytes(size)
            )
            .unwrap(),
            CompilationStep::Complete(_)
        ));
        let error = Schematron::compile_with_options(
            document(xml),
            &SchematronOptions::default().with_max_main_document_serialized_bytes(size - 1),
        )
        .unwrap_err();
        assert_limit(
            &error,
            CompilationResource::MainDocumentSerializedBytes,
            size - 1,
            None,
        );
        let pending = request(
            r#"<schema><include href="child.sch"/></schema>"#,
            SchematronOptions::default().with_max_referenced_serialized_bytes(size - 1),
        );
        assert_limit(
            &pending.provide(document(xml)).unwrap_err(),
            CompilationResource::ReferencedSerializedBytes,
            size - 1,
            Some("child.sch"),
        );
        let pending = request(
            r#"<schema><include href="child.sch"/></schema>"#,
            SchematronOptions::default().with_max_referenced_serialized_bytes(size),
        );
        assert!(matches!(
            pending.provide(document(xml)).unwrap(),
            CompilationStep::Complete(_)
        ));
    }
}

#[test]
fn resource_count_limits_exclude_main_and_report_next_requested_location() {
    let xml = r#"<schema><include href="one.sch"/><include href="one.sch"/><include href="two.sch"/></schema>"#;
    let error = Schematron::compile_with_options(
        document(xml),
        &SchematronOptions::default().with_max_referenced_documents(0),
    )
    .unwrap_err();
    assert_limit(
        &error,
        CompilationResource::ReferencedDocuments,
        0,
        Some("one.sch"),
    );
    let pending = request(
        xml,
        SchematronOptions::default().with_max_referenced_documents(1),
    );
    let error = pending.provide(document("<pattern/>")).unwrap_err();
    assert_limit(
        &error,
        CompilationResource::ReferencedDocuments,
        1,
        Some("two.sch"),
    );
    assert!(matches!(
        Schematron::compile_with_options(
            document("<schema/>"),
            &SchematronOptions::default().with_max_referenced_documents(0)
        )
        .unwrap(),
        CompilationStep::Complete(_)
    ));
}

#[test]
fn unavailable_required_references_are_terminal_schema_defects() {
    for body in [
        r#"<include href="missing.sch"/>"#,
        r#"<pattern><rule context="item"><extends href="missing.sch"/></rule></pattern>"#,
    ] {
        let error = request(
            &format!("<schema>{body}</schema>"),
            SchematronOptions::default(),
        )
        .unavailable()
        .unwrap_err();
        assert_eq!(diagnostic(&error).location(), Some("missing.sch"));
        // No source path is invented in the unavailable target.
        assert_eq!(diagnostic(&error).path(), None);
    }
}

#[test]
#[cfg(feature = "readwrite-dom")]
fn navigator_serialization_failure_retains_its_original_source() {
    use exemel::dom::Document;
    fn invalid(xml: &str) -> Document {
        let mut doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
        let root = doc
            .document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap();
        let comment = doc
            .create_comment("invalid -- comment")
            .unwrap()
            .into_handle();
        doc.edit(root).unwrap().append_child(comment).unwrap();
        doc
    }
    let main_error = Schematron::compile(invalid("<schema/>")).unwrap_err();
    let referenced_error = request(
        r#"<schema><include href="bad.sch"/></schema>"#,
        SchematronOptions::default(),
    )
    .provide(invalid("<pattern/>"))
    .unwrap_err();
    for (failure, expected_location) in [(main_error, None), (referenced_error, Some("bad.sch"))] {
        assert_eq!(failure.category(), ErrorCategory::InvalidInput);
        let CompilationError::Navigator { location, error } = &failure else {
            panic!("{failure}")
        };
        assert_eq!(location.as_deref(), expected_location);
        let original = failure.source().unwrap().downcast_ref::<Error>().unwrap();
        assert!(ptr::eq(original, error));
        let expected = invalid("<schema/>").to_xml_string().unwrap_err();
        assert_eq!(original.to_string(), expected.to_string());
    }
}

#[test]
fn caller_parsing_error_conversion_is_loading_without_fabricated_location() {
    let original = document_error();
    let expected_position = original.position();
    let error = CompilationError::from(original);
    let CompilationError::Loading {
        location,
        error: original,
    } = &error
    else {
        panic!("{error}")
    };
    assert_eq!(location, &None);
    assert_eq!(original.position(), expected_position);
    assert!(ptr::eq(
        error.source().unwrap().downcast_ref::<Error>().unwrap(),
        original
    ));
}

fn document_error() -> Error {
    Document::parse(StringEventReader::from_str("<unclosed")).unwrap_err()
}

#[cfg(feature = "std")]
#[test]
fn canonical_streamable_entry_points_reuse_the_existing_checked_engine() {
    use exemel::schematron::{SchematronForStreaming, SchematronForStreamingOptions};
    let source = r#"<schema><pattern><rule context="item"><assert test="@id">missing id</assert></rule></pattern></schema>"#;
    let CompilationStep::Complete(schema) = Schematron::compile(document(source)).unwrap() else {
        panic!("standalone schema")
    };
    let options = SchematronForStreamingOptions::new().with_phase(String::from("#ALL"));
    let checked = SchematronForStreaming::compile_with_options(document(source), options)
        .unwrap()
        .into_result()
        .unwrap();
    let report = checked
        .collect_reader(&mut StringEventReader::from_str("<item/>"))
        .unwrap();
    let ordinary = schema
        .collect_validation_with_options(
            &Document::parse(StringEventReader::from_str("<item/>")).unwrap(),
            &ValidationOptions::new().with_phase("#ALL"),
        )
        .unwrap();
    assert_eq!(report, ordinary);
    let mut messages = Vec::new();
    checked
        .collect_reader_with(&mut StringEventReader::from_str("<item/>"), |message| {
            messages.push(message);
        })
        .unwrap();
    assert!(report.messages().eq(messages.iter()));
    assert!(
        SchematronForStreaming::compile(document(source))
            .unwrap()
            .into_result()
            .unwrap()
            .collect_reader(&mut StringEventReader::from_str("<item id='ok'/>"))
            .unwrap()
            .is_valid()
    );
}

#[cfg(feature = "std")]
#[test]
fn event_streaming_rejects_unexpanded_entities_instead_of_skipping_instance_nodes() {
    let CompilationStep::Complete(schema) = SchematronForStreaming::compile(document(
        r#"<schema><pattern><rule context="item"><assert test="@id">missing id</assert></rule></pattern></schema>"#,
    )).unwrap() else { panic!("standalone schema") };
    let mut input = StringEventReader::from_str_with_options(
        "<!DOCTYPE root [<!ENTITY child '<item/>'>]><root>&child;</root>",
        &ReaderOptions::default().with_entity_references_as_events(true),
    );
    let error = schema.collect_reader(&mut input).unwrap_err();
    assert!(error.to_string().contains("unresolved entities"), "{error}");
}

#[test]
fn compile_reports_schema_and_xpath_errors() {
    let _ = support::compile_schema("<not-schema/>", |_| None).unwrap_err();
    let _ = support::compile_schema("<schema", |_| None).unwrap_err();

    let missing_context = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <pattern><rule><assert test="true()">unused</assert></rule></pattern>
    </schema>"#;
    let _ = support::compile_schema(missing_context, |_| None).unwrap_err();

    let invalid_assert_xpath = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <pattern><rule context="item"><assert test="@[">bad xpath</assert></rule></pattern>
    </schema>"#;
    let _ = support::compile_schema(invalid_assert_xpath, |_| None).unwrap_err();

    let invalid_value_of_xpath = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <pattern><rule context="item"><assert test="false()"><value-of select="@["/></assert></rule></pattern>
    </schema>"#;
    let _ = support::compile_schema(invalid_value_of_xpath, |_| None).unwrap_err();

    let invalid_phase_let_xpath = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <phase id="bad"><let name="x" value="@["/></phase>
    </schema>"#;
    let _ = support::compile_schema(invalid_phase_let_xpath, |_| None).unwrap_err();

    let invalid_abstract_rule_context = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <pattern abstract="true" id="base"><rule context="["><assert test="true()">unused</assert></rule></pattern>
      <pattern is-a="base"/>
    </schema>"#;
    let _ = support::compile_schema(invalid_abstract_rule_context, |_| None).unwrap_err();
}

/// ISO/IEC 19757-3:2016 §6.4: an implementation that does not support the declared query language
/// binding must fail rather than evaluate the schema's expressions as if they were its own
/// language — the silent-misinterpretation failure mode is the dangerous one.
#[test]
fn unsupported_query_binding_is_rejected_at_compile_time() {
    for binding in [
        "xslt2", "xslt3", "xpath2", "xpath3", "xquery", "exslt", "stx", "XSLT", "",
    ] {
        let schema = format!(
            r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron" queryBinding="{binding}">
                 <pattern><rule context="a"><assert test="@x">x</assert></rule></pattern>
               </schema>"#
        );
        let error = support::compile_schema(&schema, |_| None)
            .err()
            .unwrap_or_else(|| panic!("queryBinding={binding:?} was accepted"));
        assert!(
            error.to_string().contains("unsupported queryBinding"),
            "queryBinding={binding:?}: {error}"
        );
    }
}

/// The `XPath` 1.0 bindings are the ones exemel implements: `xpath` names `XPath` 1.0 directly, and
/// the `xslt` binding's expression language is also `XPath` 1.0. An absent attribute means the
/// implementation's default.
#[test]
fn xpath_1_0_query_bindings_and_absent_binding_are_accepted() {
    for binding in [Some("xpath"), Some("xslt"), None] {
        let attribute = binding.map_or(String::new(), |b| format!(r#" queryBinding="{b}""#));
        let schema = format!(
            r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron"{attribute}>
                 <pattern><rule context="a"><assert test="@x">x</assert></rule></pattern>
               </schema>"#
        );
        let sch = support::compile_schema(&schema, |_| None)
            .unwrap_or_else(|e| panic!("queryBinding={binding:?} was rejected: {e}"));
        let doc = Document::parse(StringEventReader::from_str("<a/>")).unwrap();
        assert!(
            !sch.collect_validation(&doc).unwrap().is_valid(),
            "queryBinding={binding:?}"
        );
    }
}

#[cfg(feature = "std")]
use crate::schematron_collected::CollectStreamingValidation;
use crate::schematron_collected::CollectValidation;
use crate::support;
