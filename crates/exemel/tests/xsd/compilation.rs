//! Schema compilation from caller-supplied inputs: strings, byte slices, events, documents,
//! readers and files, and the request/answer protocol of `CompilationStep`.
#![expect(clippy::panic, clippy::unwrap_used, reason = "test code")]

use crate::support::{ValidateLoadedDocument as _, complete, parse_chunks, parse_events, request};
use crate::tiny_document::TinyDocument;
use core::cmp::Ordering;
use core::error::Error;
use exemel::ErrorCategory;
use exemel::Position;
use exemel::compile::{CompilationDiagnostic, CompilationStep};
#[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dom::ReadOnlyDocument;
use exemel::dom::{
    NodeAccessError, NodeHandle, NodeProvider, ParserItem, ReadOnlyByteParser as ByteParser,
    SourceDocument,
};
use exemel::model::{Declaration, ExpandedName, NodeKind, QName};
#[cfg(feature = "std")]
use exemel::stream::adapters::IoEventReader;
use exemel::stream::adapters::StringEventReader;
#[cfg(feature = "readonly-dom")]
use exemel::xsd;
use exemel::xsd::{
    AssessmentError, CompilationError, CompilationResource, Schema, SchemaOptions, SchemaVersion,
};
use std::borrow::Cow;
#[cfg(feature = "std")]
use std::fs;
#[cfg(feature = "std")]
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

const XSD: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
<xs:element name="café" type="xs:string"/>
</xs:schema>"#;

#[test]
#[cfg(feature = "readwrite-dom")]
fn edited_schema_serialization_failures_keep_their_main_or_referenced_origin() {
    for referenced in [false, true] {
        let mut invalid = Document::parse(StringEventReader::from_str(XSD)).unwrap();
        let root = invalid.document_element().unwrap().handle();
        invalid
            .edit_element(root)
            .unwrap()
            .append_text("\0")
            .unwrap();
        let expected = invalid.to_xml_string().unwrap_err();
        let error = if referenced {
            let main = ReadOnlyDocument::parse(StringEventReader::from_str(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:include schemaLocation="broken.xsd"/></xs:schema>"#,
            ))
            .unwrap();
            request(Schema::compile(main).unwrap())
                .provide(invalid)
                .unwrap_err()
        } else {
            Schema::compile(invalid).unwrap_err()
        };
        let CompilationError::Navigator { location, error } = error else {
            panic!("expected original navigator serialization failure: {error}");
        };
        assert_eq!(location.as_deref(), referenced.then_some("broken.xsd"));
        assert_eq!(error.category(), expected.category());
        assert_eq!(error.context(), expected.context());
    }
}

#[test]
#[cfg(feature = "readwrite-dom")]
fn an_included_document_without_an_element_is_reported_at_its_location_without_a_path() {
    let main = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:include schemaLocation="empty.xsd"/></xs:schema>"#,
    ))
    .unwrap();
    let error = request(Schema::compile(main).unwrap())
        .provide(Document::new().unwrap())
        .unwrap_err();
    let diagnostics = error.diagnostics();
    let [diagnostic, include] = diagnostics.as_slice() else {
        panic!("expected two diagnostics: {error}");
    };
    assert_eq!(
        diagnostic.message(),
        r#"referenced schema "empty.xsd" is not an xs:schema"#
    );
    assert_eq!(diagnostic.location(), Some("empty.xsd"));
    assert_eq!(diagnostic.path(), None);
    assert_eq!(
        include.message(),
        r#"xs:include "empty.xsd" does not resolve to a schema"#
    );
    assert_eq!(include.location(), None);
}

#[test]
fn errors_in_each_namespace_copy_of_an_included_document_name_its_location() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:a">
      <xs:include schemaLocation="c.xsd"/>
      <xs:import namespace="urn:b" schemaLocation="b.xsd"/>
      <xs:import namespace="urn:d" schemaLocation="d.xsd"/>
    </xs:schema>"#;
    let resolver = |location: &str| {
        match location {
        "b.xsd" | "d.xsd" => Some(format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:{}"><xs:include schemaLocation="c.xsd"/></xs:schema>"#,
            &location[..1]
        )),
        "c.xsd" => Some(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e" type="nope:t"/></xs:schema>"#
                .to_string(),
        ),
        _ => None,
    }
    };
    let error = crate::support::compile_str(main, resolver).unwrap_err();
    let locations: Vec<_> = error
        .diagnostics()
        .iter()
        .filter(|diagnostic| diagnostic.message() == r#"invalid type reference "nope:t""#)
        .map(|diagnostic| diagnostic.location().map(str::to_owned))
        .collect();
    assert_eq!(locations, vec![Some("c.xsd".to_owned()); 3], "{error}");
}

#[test]
#[cfg(feature = "readwrite-dom")]
fn main_schema_byte_count_stops_at_the_schema_byte_limit() {
    // The writer rejects the text at the end, so a full count fails with a navigator error.
    let mut schema = Document::parse(StringEventReader::from_str(XSD)).unwrap();
    let root = schema.document_element().unwrap().handle();
    schema
        .edit_element(root)
        .unwrap()
        .append_text("\0")
        .unwrap();
    let options = SchemaOptions::default().with_max_schema_serialized_bytes(16);
    let error = Schema::compile_with_options(schema, options).unwrap_err();
    assert!(
        matches!(
            error,
            CompilationError::ResourceLimit {
                resource: CompilationResource::SchemaSerializedBytes,
                limit: 16,
                location: None,
            }
        ),
        "{error}"
    );
}

#[test]
fn streaming_compilation_diagnostics_preserve_finding_paths() {
    let schema = crate::support::compile_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
           <xs:element name="count" type="xs:integer"/>
           </xs:schema>"#,
        |_| None,
    )
    .unwrap();
    let document =
        ReadOnlyDocument::parse(StringEventReader::from_str("<count>invalid</count>")).unwrap();
    let findings = schema
        .validate(&document)
        .unwrap()
        .into_result()
        .unwrap_err();
    let original = findings.clone();
    let error = CompilationError::Streaming(findings);
    let diagnostics = error.diagnostics();
    assert_eq!(diagnostics.len(), original.len());
    assert_ne!(diagnostics.len(), 0);
    for (diagnostic, finding) in diagnostics.iter().zip(&original) {
        assert_eq!(diagnostic.message(), finding.message());
        assert_eq!(diagnostic.path(), finding.path());
        assert!(diagnostic.path().is_some());
        assert_eq!(diagnostic.category(), error.category());
    }
    crate::format_failure::assert_display_preserves_destination_failure(&error);
}

#[test]
fn compilation_diagnostics_preserve_resource_names_limits_and_locations() {
    for (resource, description) in [
        (CompilationResource::SchemaDocuments, "cumulative schema"),
        (
            CompilationResource::SchemaSerializedBytes,
            "cumulative schema",
        ),
        (
            CompilationResource::SchemaRequests,
            "cumulative resolver request",
        ),
        (
            CompilationResource::TypeDerivationDepth,
            "type derivation depth",
        ),
        (
            CompilationResource::CompositorDepth,
            "content-model compositor depth",
        ),
        (
            CompilationResource::ComponentExpansions,
            "component expansion",
        ),
        (
            CompilationResource::RegexInstructions,
            "compiled regex instruction",
        ),
    ] {
        for location in [None, Some("schema.xsd")] {
            let error = CompilationError::ResourceLimit {
                resource,
                limit: 7,
                location: location.map(String::from),
            };
            let suffix = location.map_or_else(String::new, |value| format!(" at {value:?}"));
            let message =
                format!("XSD {description} limit exceeded ({resource:?}, maximum 7){suffix}");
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
fn compilation_diagnostics_preserve_original_loading_and_navigator_failures() {
    let cause =
        exemel::Error::well_formedness(Position::START).with_context("original schema failure");
    let original = cause.diagnostics();
    for navigator in [false, true] {
        for location in [None, Some("schema.xsd")] {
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
                "schema navigator serialization failed"
            } else {
                "schema loading failed"
            };
            let suffix = location.map_or_else(String::new, |value| format!(" at {value:?}"));
            let message = format!("{prefix}{suffix}");
            let navigator_message = format!("{message}: {cause}");
            assert_eq!(error.to_string(), message);
            crate::format_failure::assert_display_preserves_destination_failure(&error);
            assert_eq!(error.category(), cause.category());
            assert_eq!(error.source().unwrap().to_string(), cause.to_string());
            let diagnostics = error.diagnostics();
            assert_eq!(diagnostics.len(), 1);
            assert_eq!(diagnostics[0].category(), cause.category());
            assert_eq!(diagnostics[0].location(), location);
            assert_eq!(
                diagnostics[0].message(),
                if navigator {
                    navigator_message.as_str()
                } else {
                    original[0].message()
                }
            );
        }
    }
}

#[test]
fn compilation_diagnostics_keep_schema_findings_in_their_original_order() {
    let first = CompilationDiagnostic::new("missing name");
    let second = CompilationDiagnostic::new("invalid type").with_path("/schema/element");
    let expected = vec![first.clone(), second.clone()];
    let error = CompilationError::Schema(expected.clone());
    assert_eq!(error.to_string(), format!("{first}; {second}"));
    crate::format_failure::assert_display_preserves_destination_failure(&error);
    assert_eq!(error.diagnostics(), expected);
    assert_eq!(error.category(), ErrorCategory::InvalidInput);
    assert!(error.source().is_none());
}

#[test]
fn document_origins_and_inherited_xml_base_resolve_nested_schema_references() {
    #[cfg(feature = "readwrite-dom")]
    use exemel::dom::Document;
    #[cfg(not(feature = "readwrite-dom"))]
    use exemel::dom::ReadOnlyDocument as Document;
    use exemel::dom::{DocumentLoadOptions, Navigator};

    fn check(main: impl Navigator + Send + 'static, prefix: &str) {
        let pending = request(Schema::compile(main).unwrap());
        assert_eq!(pending.location(), format!("{prefix}/shared/one.xsd"));
        assert_eq!(
            pending.base_uri(),
            Some(format!("{prefix}/shared/").as_str())
        );
        let child = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:include xml:base="nested/" schemaLocation="two.xsd"/></xs:schema>"#,
        ))
        .unwrap();
        let pending = request(pending.provide(child).unwrap());
        assert_eq!(
            pending.location(),
            format!("{prefix}/shared/nested/two.xsd")
        );
        assert_eq!(
            pending.base_uri(),
            Some(format!("{prefix}/shared/nested/").as_str())
        );
        pending
            .provide(Document::parse(StringEventReader::from_str(XSD)).unwrap())
            .unwrap()
            .into_result()
            .unwrap()
            .validate_loaded_document(Document::parse(StringEventReader::from_str(
                "<café>ok</café>",
            )))
            .unwrap();
    }

    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xml:base="parts/">
        <xs:include xml:base="../shared/" schemaLocation="./one.xsd"/></xs:schema>"#;
    for (origin, prefix) in [
        (
            "https://schemas.test/root/main.xsd",
            "https://schemas.test/root",
        ),
        ("schemas/main.xsd", "schemas"),
    ] {
        let options = DocumentLoadOptions::new().with_base_uri(origin);
        check(
            Document::parse_with_options(StringEventReader::from_str(xml), &options, None).unwrap(),
            prefix,
        );
        #[cfg(feature = "readonly-dom")]
        check(
            ReadOnlyDocument::parse_with_options(StringEventReader::from_str(xml), &options, None)
                .unwrap(),
            prefix,
        );
    }
}

#[test]
fn supplied_schema_origin_takes_precedence_over_the_requested_location() {
    use exemel::dom::ReadOnlyDocument as Document;

    let main = Document::parse(
        StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:types">
            <xs:import namespace="urn:types" schemaLocation="types/parts.xsd"/>
            <xs:element name="item" type="t:Count"/></xs:schema>"#,
        )
        .with_base_uri("https://requested.test/main.xsd"),
    )
    .unwrap();
    let pending = request(Schema::compile(main).unwrap());
    assert_eq!(pending.location(), "https://requested.test/types/parts.xsd");
    let imported = Document::parse(
        StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            targetNamespace="urn:types" xml:base="../common/">
            <xs:include schemaLocation="count.xsd"/></xs:schema>"#,
        )
        .with_base_uri("https://cdn.test/copy/schemas/main.xsd"),
    )
    .unwrap();
    #[cfg(feature = "readonly-dom")]
    let imported = ReadOnlyDocument::from_document(&imported).unwrap();
    let pending = request(pending.provide(imported).unwrap());
    assert_eq!(pending.base_uri(), Some("https://cdn.test/copy/common/"));
    assert_eq!(pending.location(), "https://cdn.test/copy/common/count.xsd");
    let schema = pending
        .provide(
            Document::parse(StringEventReader::from_str(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:types">
                <xs:simpleType name="Count"><xs:restriction base="xs:int"/></xs:simpleType>
                </xs:schema>"#,
            ))
            .unwrap(),
        )
        .unwrap()
        .into_result()
        .unwrap();
    schema
        .validate_loaded_document(Document::parse(StringEventReader::from_str(
            "<item>42</item>",
        )))
        .unwrap();
    assert!(
        schema
            .validate_loaded_document(Document::parse(StringEventReader::from_str(
                "<item>bad</item>"
            )))
            .is_err()
    );
}

#[test]
fn absent_document_origin_allows_xml_base_without_inventing_metadata() {
    use exemel::dom::ReadOnlyDocument as Document;

    for (base, reference, location) in [
        (None, "shared.xsd", "shared.xsd"),
        (None, "./shared.xsd", "shared.xsd"),
        (Some("parts/"), "shared.xsd", "parts/shared.xsd"),
        (
            Some("https://explicit.test/"),
            "shared.xsd",
            "https://explicit.test/shared.xsd",
        ),
    ] {
        let attribute = base.map_or_else(String::new, |base| format!(" xml:base='{base}'"));
        let xml = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"{attribute}>
            <xs:include schemaLocation="{reference}"/></xs:schema>"#
        );
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        assert_eq!(doc.base_uri(), None);
        let pending = request(Schema::compile(doc).unwrap());
        assert_eq!(pending.base_uri(), base);
        assert_eq!(pending.location(), location);
        pending
            .provide(Document::parse(StringEventReader::from_str(XSD)).unwrap())
            .unwrap()
            .into_result()
            .unwrap()
            .validate_loaded_document(Document::parse(StringEventReader::from_str(
                "<café>ok</café>",
            )))
            .unwrap();
    }
}

#[test]
fn schema_requests_distinguish_base_scopes_and_deduplicate_resolved_aliases() {
    use exemel::dom::ReadOnlyDocument as Document;

    let main = Document::parse(
        StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:include xml:base="left/" schemaLocation="shared.xsd"/>
            <xs:include xml:base="right/" schemaLocation="shared.xsd"/>
            <xs:include schemaLocation="./left/shared.xsd"/></xs:schema>"#,
        )
        .with_base_uri("https://schemas.test/main.xsd"),
    )
    .unwrap();
    let mut step =
        Schema::compile_with_options(main, SchemaOptions::default().with_max_schema_requests(2))
            .unwrap();
    for name in ["left", "right"] {
        let pending = request(step);
        assert_eq!(
            pending.location(),
            format!("https://schemas.test/{name}/shared.xsd")
        );
        let xml = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:element name="{name}" type="xs:string"/></xs:schema>"#
        );
        step = pending
            .provide(Document::parse(StringEventReader::from_str(&xml)).unwrap())
            .unwrap();
    }
    let schema = step.into_result().unwrap();
    for xml in ["<left/>", "<right/>"] {
        schema
            .validate_loaded_document(Document::parse(StringEventReader::from_str(xml)))
            .unwrap();
    }
}

#[test]
fn schema_references_keep_external_entity_origins_separate_from_document_metadata() {
    use exemel::dom::{DocumentLoadOptions, LoadRequest, ReadOnlyDocument as Document};

    let main = Document::parse_with_options(
        StringEventReader::from_str(
            r#"<!DOCTYPE xs:schema [<!ENTITY reference SYSTEM "https://entities.test/schema/ref.ent">]>
            <xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xml:base="https://principal.test/wrong/">&reference;</xs:schema>"#,
        )
        .with_base_uri("https://principal.test/main.xsd"),
        &DocumentLoadOptions::default(),
        Some(&mut |request| {
            let LoadRequest::Resource(request) = request else {
                panic!("expected an entity request");
            };
            assert_eq!(request.system_id(), "https://entities.test/schema/ref.ent");
            request.provide(r#"<xs:include xml:base="nested/" schemaLocation="leaf.xsd"/>"#);
            Ok(())
        }),
    )
    .unwrap();
    assert_eq!(main.base_uri(), Some("https://principal.test/main.xsd"));
    let pending = request(Schema::compile(main).unwrap());
    assert_eq!(
        pending.base_uri(),
        Some("https://entities.test/schema/nested/")
    );
    assert_eq!(
        pending.location(),
        "https://entities.test/schema/nested/leaf.xsd"
    );
    pending
        .provide(Document::parse(StringEventReader::from_str(XSD)).unwrap())
        .unwrap()
        .into_result()
        .unwrap()
        .validate_loaded_document(Document::parse(StringEventReader::from_str(
            "<café>ok</café>",
        )))
        .unwrap();
}

#[test]
fn document_and_event_compilation_share_schema_resolution_and_options() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
<xs:include schemaLocation="shared.xsd"/></xs:schema>"#;
    let shared = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
<xs:element name="included" type="xs:int"/></xs:schema>"#;
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(main)).unwrap();
    let options = SchemaOptions::default().with_version(SchemaVersion::Xsd10);
    let resolve = |location: &str| {
        assert_eq!(location, "shared.xsd");
        Some(shared.to_owned())
    };
    let mut nav_events = doc.events();
    let mut text_events = StringEventReader::from_str(main);
    for schema in [
        crate::support::compile_document(ReadOnlyDocument::from_document(&doc).unwrap(), resolve)
            .unwrap(),
        crate::support::compile_document_with_options(
            ReadOnlyDocument::from_document(&doc).unwrap(),
            resolve,
            &options,
        )
        .unwrap(),
        crate::support::compile_events(&mut nav_events, resolve).unwrap(),
        crate::support::compile_events_with_options(&mut text_events, resolve, &options).unwrap(),
    ] {
        schema
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                "<included>42</included>",
            )))
            .unwrap();
        assert!(
            schema
                .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                    "<included>bad</included>"
                )))
                .is_err()
        );
    }
    assert!(
        doc.document_element_handle()
            .map(ElementHandle::as_node)
            .is_some()
    );
}

#[cfg(feature = "readonly-dom")]
#[test]
fn read_only_schema_document_compiles_without_source_text() {
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(XSD)).unwrap();
    let schema = Schema::compile(doc).unwrap().into_result().unwrap();
    schema
        .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
            "<café>ok</café>",
        )))
        .unwrap();
    Schema::compile_with_options(
        ReadOnlyDocument::parse(StringEventReader::from_str(XSD)).unwrap(),
        SchemaOptions::default().with_version(SchemaVersion::Xsd10),
    )
    .unwrap()
    .into_result()
    .unwrap()
    .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
        "<café>ok</café>",
    )))
    .unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(XSD)).unwrap();
    let mut events = doc.events();
    crate::support::compile_events(&mut events, |_| None)
        .unwrap()
        .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
            "<café>ok</café>",
        )))
        .unwrap();
}

#[cfg(feature = "readonly-dom")]
#[test]
fn read_only_referenced_schema_is_supplied_as_owned_navigator() {
    let main = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:include schemaLocation="shared.xsd"/>
            <xs:include schemaLocation="other.xsd"/></xs:schema>"#,
    ))
    .unwrap();
    let referenced = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:element name="shared" type="xs:int"/></xs:schema>"#,
    ))
    .unwrap();
    let compiler = Schema::compile(main).unwrap();
    let pending = request(compiler);
    assert_eq!(pending.location(), "shared.xsd");
    let compiler = pending.provide(referenced).unwrap();
    let pending = request(compiler);
    assert_eq!(pending.location(), "other.xsd");
    let compiler = pending
        .provide(
            ReadOnlyDocument::parse(StringEventReader::from_str(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                <xs:element name="other" type="xs:string"/></xs:schema>"#,
            ))
            .unwrap(),
        )
        .unwrap();
    let schema = compiler.into_result().unwrap();
    schema
        .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
            "<shared>42</shared>",
        )))
        .unwrap();
    schema
        .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
            "<other>ok</other>",
        )))
        .unwrap();
}

#[cfg(feature = "readonly-dom")]
#[test]
fn code_generation_accepts_a_borrowed_read_only_schema() {
    let doc = ReadOnlyDocument::parse(
        StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:annotation><xs:documentation xml:lang="en">Retained schema text</xs:documentation></xs:annotation>
            <xs:element name="item" xml:lang="en"><xs:complexType><xs:sequence>
                <xs:element name="value" type="xs:int"/>
            </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#,
        ),
    )
    .unwrap();
    let generated = xsd::generate(&doc).unwrap();
    assert_eq!(generated.type_names, ["Item"]);
    assert!(generated.source.contains("pub value: i64"));
    assert!(
        doc.document_element_handle()
            .map(ElementHandle::as_node)
            .is_some()
    );
}

#[test]
fn document_and_event_compilation_report_invalid_schema_limits_and_reader_errors() {
    let invalid = ReadOnlyDocument::parse(StringEventReader::from_str("<not-a-schema/>")).unwrap();
    crate::support::compile_document(invalid, |_| None).unwrap_err();
    let mut invalid_events = StringEventReader::from_str("<not-a-schema/>");
    crate::support::compile_events(&mut invalid_events, |_| None).unwrap_err();
    let mut malformed_events = StringEventReader::from_str("<xs:schema");
    crate::support::compile_events(&mut malformed_events, |_| None).unwrap_err();

    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(XSD)).unwrap();
    let size = doc.to_xml_string().unwrap().len();
    let too_small = SchemaOptions::default().with_max_schema_serialized_bytes(size - 1);
    crate::support::compile_document_with_options(
        ReadOnlyDocument::from_document(&doc).unwrap(),
        |_| None,
        &too_small,
    )
    .unwrap_err();
    let mut events = StringEventReader::from_str(XSD);
    crate::support::compile_events_with_options(&mut events, |_| None, &too_small).unwrap_err();
    crate::support::compile_document_with_options(
        ReadOnlyDocument::from_document(&doc).unwrap(),
        |_| None,
        &SchemaOptions::default().with_max_schema_serialized_bytes(size),
    )
    .unwrap();
}

#[test]
fn schema_loader_deduplicates_normalized_main_origin_and_baseless_relatives() {
    use exemel::dom::ReadOnlyDocument as Document;

    // (a) Main document with unnormalized base_uri (and separately baseless <xs:schema xml:base>)
    // transitively included back as `main.xsd` must deduplicate to Document(0).
    for (doc_base, xml_base_attr) in [
        (Some("https://example.com/dir/../main.xsd"), ""),
        (None, r#" xml:base="https://example.com/dir/../main.xsd""#),
    ] {
        let main_xml = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"{xml_base_attr}>
              <xs:include schemaLocation="sub.xsd"/>
              <xs:element name="root" type="xs:string"/>
            </xs:schema>"#
        );
        let reader = StringEventReader::from_str(&main_xml);
        let reader = match doc_base {
            Some(base) => reader.with_base_uri(base),
            None => reader,
        };
        let main = Document::parse(reader).unwrap();
        let step = Schema::compile_with_options(
            main,
            SchemaOptions::default().with_max_schema_requests(1),
        )
        .unwrap();
        let pending = request(step);
        assert_eq!(pending.location(), "https://example.com/sub.xsd");
        let sub = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:include schemaLocation="main.xsd"/>
              <xs:element name="sub" type="xs:string"/>
            </xs:schema>"#,
        ))
        .unwrap();
        let schema = pending.provide(sub).unwrap().into_result().unwrap();
        schema
            .validate_loaded_document(Document::parse(StringEventReader::from_str(
                "<root>a</root>",
            )))
            .unwrap();
    }

    // (b) Without a base URI, `sub/a.xsd` and `./sub/a.xsd` deduplicate to one request.
    let baseless = Document::parse(StringEventReader::from_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:include schemaLocation="sub/a.xsd"/>
          <xs:include schemaLocation="./sub/a.xsd"/>
        </xs:schema>"#,
    ))
    .unwrap();
    let pending = request(
        Schema::compile_with_options(
            baseless,
            SchemaOptions::default().with_max_schema_requests(1),
        )
        .unwrap(),
    );
    assert_eq!(pending.location(), "sub/a.xsd");
    let schema = pending
        .provide(
            Document::parse(StringEventReader::from_str(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                  <xs:element name="onlyOnce" type="xs:string"/>
                </xs:schema>"#,
            ))
            .unwrap(),
        )
        .unwrap()
        .into_result()
        .unwrap();
    schema
        .validate_loaded_document(Document::parse(StringEventReader::from_str(
            "<onlyOnce>ok</onlyOnce>",
        )))
        .unwrap();
}

#[test]
fn schema_loader_deduplicates_relative_hints_against_main_base_uri() {
    use exemel::dom::ReadOnlyDocument as Document;
    use exemel::xsd::SchemaHint;

    // `enqueue_hints` resolves a relative hint against the main base URI before checking
    // `loaded_schemas`, avoiding duplicate loading when `https://example.com/dir/a.xsd` is already loaded.
    let hinted_main = Document::parse(
        StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:main">
              <xs:include schemaLocation="a.xsd"/>
            </xs:schema>"#,
        )
        .with_base_uri("https://example.com/dir/main.xsd"),
    )
    .unwrap();
    let step = Schema::compile_with_options(
        hinted_main,
        SchemaOptions::default()
            .with_max_schema_requests(1)
            .with_hints(vec![SchemaHint::new(None, "a.xsd")]),
    )
    .unwrap();
    let pending = request(step);
    assert_eq!(pending.location(), "https://example.com/dir/a.xsd");
    let schema = pending
        .provide(
            Document::parse(StringEventReader::from_str(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:main">
                  <xs:element name="item" type="xs:string"/>
                </xs:schema>"#,
            ))
            .unwrap(),
        )
        .unwrap()
        .into_result()
        .unwrap();
    schema
        .validate_loaded_document(Document::parse(StringEventReader::from_str(
            r#"<item xmlns="urn:main">ok</item>"#,
        )))
        .unwrap();
}

#[test]
fn document_and_event_compilation_preserve_resolver_failure_context() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
<xs:include schemaLocation="shared.xsd"/></xs:schema>"#;
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(main)).unwrap();
    let failure = |_: &str| {
        Err::<Option<String>, _>(
            exemel::Error::invalid_encoding(Position::START).with_context("schema fetch failed"),
        )
    };
    let error =
        crate::support::compile_document(ReadOnlyDocument::from_document(&doc).unwrap(), failure)
            .unwrap_err();
    assert!(
        matches!(error, CompilationError::Loading { ref error, .. } if error.is_invalid_encoding())
    );
    assert!(error.to_string().contains("shared.xsd"));
    let mut reader = StringEventReader::from_str(main);
    let error = crate::support::compile_events(&mut reader, failure).unwrap_err();
    assert!(
        matches!(error, CompilationError::Loading { ref error, .. } if error.is_invalid_encoding())
    );
    assert!(error.to_string().contains("shared.xsd"));
}

#[test]
fn resolver_accepts_preparsed_schema_and_rejects_invalid_root() {
    let schema =
        Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(XSD)).unwrap())
            .unwrap()
            .into_result()
            .unwrap();
    schema
        .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
            "<café>ok</café>",
        )))
        .unwrap();
    crate::support::compile_str(XSD, |_| None)
        .unwrap()
        .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
            "<café>ok</café>",
        )))
        .unwrap();
    assert!(
        schema
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                "<other/>"
            )))
            .is_err()
    );
    Schema::compile_with_options(
        ReadOnlyDocument::parse(StringEventReader::from_str("<not-schema/>")).unwrap(),
        SchemaOptions::default(),
    )
    .unwrap_err();
}

#[test]
fn resolver_accepts_dom_built_from_split_xml_tokens() {
    let (start, end) = XSD.split_once("<xs:element").unwrap();
    let mut parser = ByteParser::new().unwrap();
    for chunk in [format!("{start}<xs:ele"), format!("ment{end}")] {
        assert!(parser.push(chunk).unwrap().next_item().is_none());
    }
    let mut completion = parser.finish().unwrap();
    let ParserItem::Complete(doc) = completion.next_item().unwrap().unwrap() else {
        panic!("unexpected resource request");
    };
    let schema = Schema::compile(doc).unwrap().into_result().unwrap();
    schema
        .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
            "<café>ok</café>",
        )))
        .unwrap();
}

#[test]
fn resolver_preserves_options_resolution_and_limits() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
<xs:include schemaLocation="shared.xsd"/></xs:schema>"#;
    let shared = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
<xs:element name="included" type="xs:string"/></xs:schema>"#;
    let compiler = Schema::compile_with_options(
        ReadOnlyDocument::parse(StringEventReader::from_str(main)).unwrap(),
        SchemaOptions::default(),
    )
    .unwrap();
    let pending = request(compiler);
    assert_eq!(pending.location(), "shared.xsd");
    let compiler = pending
        .provide(ReadOnlyDocument::parse(StringEventReader::from_str(shared)).unwrap())
        .unwrap();
    compiler
        .into_result()
        .unwrap()
        .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
            "<included/>",
        )))
        .unwrap();
    let compiler = Schema::compile_with_options(
        ReadOnlyDocument::parse(StringEventReader::from_str(main)).unwrap(),
        SchemaOptions::default().with_version(SchemaVersion::Xsd10),
    )
    .unwrap();
    let pending = request(compiler);
    assert_eq!(pending.location(), "shared.xsd");
    let compiler = pending
        .provide(ReadOnlyDocument::parse(StringEventReader::from_str(shared)).unwrap())
        .unwrap();
    compiler
        .into_result()
        .unwrap()
        .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
            "<included/>",
        )))
        .unwrap();

    let limit = ReadOnlyDocument::parse(StringEventReader::from_str(XSD))
        .unwrap()
        .to_xml_string()
        .unwrap()
        .len();
    let limited = Schema::compile_with_options(
        ReadOnlyDocument::parse(StringEventReader::from_str(XSD)).unwrap(),
        SchemaOptions::default().with_max_schema_serialized_bytes(limit),
    )
    .unwrap();
    limited
        .into_result()
        .unwrap()
        .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
            "<café/>",
        )))
        .unwrap();
    Schema::compile_with_options(
        ReadOnlyDocument::parse(StringEventReader::from_str(XSD)).unwrap(),
        SchemaOptions::default().with_max_schema_serialized_bytes(limit - 1),
    )
    .unwrap_err();
}

#[cfg(feature = "std")]
#[test]
fn pull_compilation_decodes_xml_bytes_and_preserves_resolvers_and_options() {
    use std::io::Cursor;

    let xml = format!("<?xml version=\"1.0\" encoding=\"UTF-16\"?>{XSD}");
    let mut bytes = vec![0xff, 0xfe];
    bytes.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
    crate::support::compile_reader(Cursor::new(bytes.clone()), |_| None)
        .unwrap()
        .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
            "<café/>",
        )))
        .unwrap();
    crate::support::compile_reader_with_options(
        Cursor::new(bytes),
        |_| None,
        &SchemaOptions::default().with_version(SchemaVersion::Xsd10),
    )
    .unwrap()
    .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
        "<café/>",
    )))
    .unwrap();
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
<xs:include schemaLocation="shared.xsd"/></xs:schema>"#;
    let resolver = |uri: &str| {
        (uri == "shared.xsd").then(|| {
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
<xs:element name="included" type="xs:string"/></xs:schema>"#
                .to_owned()
        })
    };
    crate::support::compile_reader(main.as_bytes(), resolver)
        .unwrap()
        .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
            "<included/>",
        )))
        .unwrap();
    crate::support::compile_reader_with_options(
        main.as_bytes(),
        resolver,
        &SchemaOptions::default(),
    )
    .unwrap()
    .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
        "<included/>",
    )))
    .unwrap();
}

#[cfg(feature = "std")]
#[test]
fn pull_compilation_rejects_invalid_encoding_and_io_errors() {
    use std::io::{self, Read};

    struct Failing;
    impl Read for Failing {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("read failed"))
        }
    }
    crate::support::compile_reader(b"\xff".as_slice(), |_| None).unwrap_err();
    crate::support::compile_reader(Failing, |_| None).unwrap_err();
    crate::support::compile_reader(b"<xs:schema".as_slice(), |_| None).unwrap_err();
}

#[test]
fn explicit_string_and_slice_constructors_preserve_schema_options() {
    let model = crate::support::compile_str(XSD, |_| None).unwrap();
    model
        .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
            "<café/>",
        )))
        .unwrap();
    let from_slice = crate::support::compile_slice(XSD.as_bytes(), |_| None).unwrap();
    from_slice
        .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
            "<café/>",
        )))
        .unwrap();
    assert!(
        from_slice
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                "<other/>"
            )))
            .is_err()
    );
    let options = SchemaOptions::default().with_version(SchemaVersion::Xsd10);
    for model in [
        crate::support::compile_str_with_options(XSD, |_| None, &options).unwrap(),
        crate::support::compile_slice_with_options(XSD.as_bytes(), |_| None, &options).unwrap(),
    ] {
        model
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                "<café/>",
            )))
            .unwrap();
    }
    crate::support::compile_slice([0xff], |_| None).unwrap_err();
}

#[test]
fn parsed_input_adapters_require_explicit_owned_navigator_answers() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:include schemaLocation="shared.xsd"/></xs:schema>"#;
    let shared = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:element name="included" type="xs:int"/></xs:schema>"#;
    let options = SchemaOptions::default().with_version(SchemaVersion::Xsd10);
    let mut events = StringEventReader::from_str(main);
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(main)).unwrap();
    let mut navigated = doc.events();
    let compilers = [
        ReadOnlyDocument::parse(StringEventReader::from_str(main))
            .map_err(CompilationError::from)
            .and_then(Schema::compile)
            .unwrap(),
        ReadOnlyDocument::parse(StringEventReader::from_str(main))
            .map_err(CompilationError::from)
            .and_then(|document| Schema::compile_with_options(document, options.clone()))
            .unwrap(),
        parse_chunks(ByteParser::new().unwrap(), [main.as_bytes()])
            .map_err(CompilationError::from)
            .and_then(Schema::compile)
            .unwrap(),
        parse_chunks(ByteParser::new().unwrap(), [main.as_bytes()])
            .map_err(CompilationError::from)
            .and_then(|document| Schema::compile_with_options(document, options.clone()))
            .unwrap(),
        parse_events(&mut events)
            .map_err(CompilationError::from)
            .and_then(Schema::compile)
            .unwrap(),
        parse_events(&mut navigated)
            .map_err(CompilationError::from)
            .and_then(|document| Schema::compile_with_options(document, options))
            .unwrap(),
        Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(main)).unwrap())
            .unwrap(),
    ];
    for compiler in compilers {
        let pending = request(compiler);
        assert_eq!(pending.location(), "shared.xsd");
        let compiler = pending
            .provide(ReadOnlyDocument::parse(StringEventReader::from_str(shared)).unwrap())
            .unwrap();
        let schema = compiler.into_result().unwrap();
        schema
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                "<included>42</included>",
            )))
            .unwrap();
        assert!(
            schema
                .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                    "<included>bad</included>"
                )))
                .is_err()
        );
    }
}

#[test]
fn referenced_dom_size_limits_are_exact_and_nested_includes_are_loaded() {
    let main = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                <xs:include schemaLocation="middle.xsd"/></xs:schema>"#,
    ))
    .unwrap();
    let middle = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                <xs:include schemaLocation="leaf.xsd"/></xs:schema>"#,
    ))
    .unwrap();
    let leaf = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                <xs:element name="nested" type="xs:int"/></xs:schema>"#,
    ))
    .unwrap();
    let size = [(&main), (&middle), (&leaf)]
        .iter()
        .map(|doc| doc.to_xml_string().unwrap().len())
        .sum::<usize>();
    for (budget, succeeds) in [(size, true), (size - 1, false)] {
        let compiler = Schema::compile_with_options(
            ReadOnlyDocument::from_document(&main).unwrap(),
            SchemaOptions::default().with_max_schema_serialized_bytes(budget),
        )
        .unwrap();
        let pending = request(compiler);
        assert_eq!(pending.location(), "middle.xsd");
        let compiler = pending
            .provide(ReadOnlyDocument::from_document(&middle).unwrap())
            .unwrap();
        let pending = request(compiler);
        assert_eq!(pending.location(), "leaf.xsd");
        let answer = pending.provide(ReadOnlyDocument::from_document(&leaf).unwrap());
        assert_eq!(answer.is_ok(), succeeds);
        if succeeds {
            answer
                .unwrap()
                .into_result()
                .unwrap()
                .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                    "<nested>3</nested>",
                )))
                .unwrap();
        } else {
            assert!(
                answer
                    .unwrap_err()
                    .to_string()
                    .contains("cumulative schema limit")
            );
        }
    }
}

#[test]
fn compiler_distinguishes_unavailable_imports_and_loading_errors() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:import namespace="urn:optional" schemaLocation="optional.xsd"/>
            <xs:element name="item" type="xs:string"/></xs:schema>"#;
    let unavailable = ReadOnlyDocument::parse(StringEventReader::from_str(main))
        .map_err(CompilationError::from)
        .and_then(Schema::compile)
        .unwrap();
    let pending = request(unavailable);
    assert_eq!(pending.location(), "optional.xsd");
    pending
        .unavailable()
        .unwrap()
        .into_result()
        .unwrap()
        .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
            "<item>ok</item>",
        )))
        .unwrap();

    let failed = ReadOnlyDocument::parse(StringEventReader::from_str(main))
        .map_err(CompilationError::from)
        .and_then(Schema::compile)
        .unwrap();
    let pending = request(failed);
    assert_eq!(pending.location(), "optional.xsd");
    let error = pending
        .fail(exemel::Error::invalid_encoding(Position::START).with_context("schema fetch failed"))
        .unwrap_err();
    assert!(
        matches!(error, CompilationError::Loading { ref error, .. } if error.is_invalid_encoding())
    );
    assert!(error.to_string().contains("optional.xsd"));
    assert!(!error.to_string().contains("schema fetch failed"));
    assert!(
        error
            .source()
            .unwrap()
            .to_string()
            .contains("schema fetch failed")
    );
}

#[test]
fn main_without_references_compiles_directly_to_complete() {
    let compiler = Schema::compile(
        ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
        ))
        .unwrap(),
    )
    .unwrap();
    assert!(matches!(compiler, CompilationStep::Complete(_)));
}

#[test]
fn single_answer_completes_with_an_exact_one_request_budget() {
    let compiler = Schema::compile_with_options(
        ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:include schemaLocation="child.xsd"/>
               </xs:schema>"#,
        ))
        .unwrap(),
        SchemaOptions::default().with_max_schema_requests(1),
    )
    .unwrap();
    let pending = request(compiler);
    assert_eq!(pending.location(), "child.xsd");
    assert!(format!("{pending:?}").contains("child.xsd"));
    let compiler = pending
        .provide(
            ReadOnlyDocument::parse(StringEventReader::from_str(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
            ))
            .unwrap(),
        )
        .unwrap();
    assert!(matches!(compiler, CompilationStep::Complete(_)));
}

#[test]
fn schema_resource_limits_are_inspectable() {
    let defaults = SchemaOptions::default();
    assert_eq!(defaults.max_schema_documents(), 256);
    assert_eq!(defaults.max_schema_serialized_bytes(), 32 * 1024 * 1024);
    assert_eq!(defaults.max_schema_requests(), 512);
    for limit in [0, 1, usize::MAX] {
        let options = SchemaOptions::default()
            .with_max_schema_documents(limit)
            .with_max_schema_serialized_bytes(limit)
            .with_max_schema_requests(limit);
        assert_eq!(options.max_schema_documents(), limit);
        assert_eq!(options.max_schema_serialized_bytes(), limit);
        assert_eq!(options.max_schema_requests(), limit);
    }
}

#[test]
fn malformed_include_fails_when_the_caller_parses_its_dom() {
    let compiler = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:include schemaLocation="broken.xsd"/></xs:schema>"#,
    ))
    .map_err(CompilationError::from)
    .and_then(Schema::compile)
    .unwrap();
    let pending = request(compiler);
    assert_eq!(pending.location(), "broken.xsd");
    let error = ReadOnlyDocument::parse(StringEventReader::from_str("<xs:schema"))
        .expect_err("malformed include cannot be provided as a DOM");
    let expected = error.clone();
    let error = pending.fail(error).unwrap_err();
    let CompilationError::Loading { location, error } = error else {
        panic!("expected a loading failure")
    };
    assert_eq!(location.as_deref(), Some("broken.xsd"));
    assert_eq!(error, expected);
}

#[cfg(feature = "std")]
#[test]
fn reader_and_file_documents_compile_with_owned_navigator_answers() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/xsd/data/constructor_included_schema.xsd");
    let origin = IoEventReader::from_file(&path)
        .unwrap()
        .base_uri()
        .unwrap()
        .to_owned();
    let location = origin.replace("constructor_included_schema.xsd", "include.xsd");
    for (index, compiler) in [
        parse_events(&mut IoEventReader::from_reader(
            fs::File::open(&path).unwrap(),
        ))
        .map_err(CompilationError::from)
        .and_then(Schema::compile)
        .unwrap(),
        parse_events(&mut IoEventReader::from_reader(
            fs::File::open(&path).unwrap(),
        ))
        .map_err(CompilationError::from)
        .and_then(|document| Schema::compile_with_options(document, SchemaOptions::default()))
        .unwrap(),
        IoEventReader::from_file(&path)
            .and_then(ReadOnlyDocument::parse)
            .map_err(CompilationError::from)
            .and_then(Schema::compile)
            .unwrap(),
        IoEventReader::from_file(&path)
            .and_then(ReadOnlyDocument::parse)
            .map_err(CompilationError::from)
            .and_then(|document| Schema::compile_with_options(document, SchemaOptions::default()))
            .unwrap(),
    ]
    .into_iter()
    .enumerate()
    {
        let pending = request(compiler);
        if index < 2 {
            assert_eq!(pending.location(), "include.xsd");
            assert_eq!(pending.base_uri(), None);
        } else {
            assert_eq!(pending.location(), location);
            assert_eq!(pending.base_uri(), Some(origin.as_str()));
        }
        let compiler = pending
            .provide(
                ReadOnlyDocument::parse(StringEventReader::from_str(
                    r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                        <xs:element name="included" type="xs:string"/></xs:schema>"#,
                ))
                .unwrap(),
            )
            .unwrap();
        compiler
            .into_result()
            .unwrap()
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                "<included/>",
            )))
            .unwrap();
    }
}

#[test]
fn slice_compilation_decodes_xml_encodings_with_options_and_resolvers() {
    let xml = format!("<?xml version=\"1.0\" encoding=\"UTF-16\"?>{XSD}");
    let mut utf16 = vec![0xff, 0xfe];
    utf16.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
    let options = SchemaOptions::default().with_version(SchemaVersion::Xsd10);
    for model in [
        crate::support::compile_slice(&utf16, |_| None).unwrap(),
        crate::support::compile_slice_with_options(&utf16, |_| None, &options).unwrap(),
        crate::support::compile_slice(&utf16, |_| None).unwrap(),
        crate::support::compile_slice_with_options(&utf16, |_| None, &options).unwrap(),
    ] {
        model
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                "<café/>",
            )))
            .unwrap();
    }

    let (prefix, suffix) = XSD.split_once('é').unwrap();
    let mut latin1 = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?>".to_vec();
    latin1.extend_from_slice(prefix.as_bytes());
    latin1.push(0xe9);
    latin1.extend_from_slice(suffix.as_bytes());
    crate::support::compile_slice(&latin1, |_| None)
        .unwrap()
        .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
            "<café/>",
        )))
        .unwrap();

    let mut mismatched = vec![0xef, 0xbb, 0xbf];
    mismatched.extend_from_slice(b"<?xml version=\"1.0\" encoding=\"UTF-16\"?>");
    mismatched.extend_from_slice(XSD.as_bytes());
    assert!(matches!(
        crate::support::compile_slice(mismatched, |_| None).unwrap_err(),
        CompilationError::Loading { error, .. } if error.is_invalid_encoding()
    ));
}

#[test]
fn caller_parsed_bytes_preserve_encoding_and_validation_errors() {
    let schema = crate::support::compile_str(XSD, |_| None).unwrap();
    schema
        .validate_loaded_document(parse_chunks(
            ByteParser::new().unwrap(),
            ["<café/>".as_bytes()],
        ))
        .unwrap();
    schema
        .validate_loaded_document(parse_chunks(
            ByteParser::new().unwrap(),
            [b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><caf\xc3\xa9/>"],
        ))
        .unwrap();
    schema
        .validate_loaded_document(parse_chunks(
            ByteParser::new().unwrap(),
            [b"\xef\xbb\xbf<caf\xc3\xa9/>"],
        ))
        .unwrap();

    let xml = "<?xml version=\"1.0\" encoding=\"UTF-16\"?><café/>";
    let mut utf16 = vec![0xff, 0xfe];
    utf16.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
    schema
        .validate_loaded_document(parse_chunks(ByteParser::new().unwrap(), [&utf16]))
        .unwrap();
    schema
        .validate_loaded_document(parse_chunks(ByteParser::new().unwrap(), [&utf16[2..]]))
        .expect("UTF-16 can be detected without a BOM");

    let mut latin1 = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><caf".to_vec();
    latin1.push(0xe9);
    latin1.extend_from_slice(b"/>");
    schema
        .validate_loaded_document(parse_chunks(ByteParser::new().unwrap(), [latin1]))
        .unwrap();

    assert!(matches!(
        schema.validate_loaded_document(parse_chunks(ByteParser::new().unwrap(), [b"<other/>"])),
        Err(AssessmentError::Processing(_))
    ));
    assert!(matches!(
        schema.validate_loaded_document(parse_chunks(ByteParser::new().unwrap(), [b"<caf"])),
        Err(AssessmentError::Parse(_))
    ));
    assert!(matches!(
        schema.validate_loaded_document(parse_chunks(ByteParser::new().unwrap(), [b"\xff"])),
        Err(AssessmentError::Parse(error)) if error.is_invalid_encoding()
    ));
    assert!(matches!(
        schema.validate_loaded_document(parse_chunks(ByteParser::new().unwrap(), [b"\xef\xbb\xbf<?xml version=\"1.0\" encoding=\"UTF-16\"?><caf\xc3\xa9/>"])),
        Err(AssessmentError::Parse(error)) if error.is_invalid_encoding()
    ));
}

#[test]
fn explicit_string_and_slice_resolver_paths_are_equivalent() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
<xs:include schemaLocation="shared.xsd"/></xs:schema>"#;
    let resolver = |uri: &str| {
        (uri == "shared.xsd").then(|| {
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
<xs:element name="included" type="xs:string"/></xs:schema>"#
                .to_owned()
        })
    };
    let options = SchemaOptions::default();
    for model in [
        crate::support::compile_str(main, resolver).unwrap(),
        crate::support::compile_slice(main.as_bytes(), resolver).unwrap(),
        crate::support::compile_str_with_options(main, resolver, &options).unwrap(),
        crate::support::compile_slice_with_options(main.as_bytes(), resolver, &options).unwrap(),
    ] {
        model
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                "<included/>",
            )))
            .unwrap();
    }
}

#[cfg(feature = "std")]
#[test]
fn file_constructors_cover_resolvers_options_and_open_failures() {
    use std::path::Path;

    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/xsd/data/constructor_schema.xsd");
    for model in [
        crate::support::compile_file(&path, |_| None).unwrap(),
        crate::support::compile_file_with_options(&path, |_| None, &SchemaOptions::default())
            .unwrap(),
        crate::support::compile_file(&path, |_| None).unwrap(),
        crate::support::compile_file_with_options(&path, |_| None, &SchemaOptions::default())
            .unwrap(),
    ] {
        model
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                "<file/>",
            )))
            .unwrap();
    }
    let include = path.with_file_name("constructor_included_schema.xsd");
    let location = IoEventReader::from_file(&include)
        .unwrap()
        .base_uri()
        .unwrap()
        .replace("constructor_included_schema.xsd", "include.xsd");
    let resolver = |uri: &str| {
        (uri == location).then(|| {
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
<xs:element name="included" type="xs:string"/></xs:schema>"#
                .to_owned()
        })
    };
    for model in [
        crate::support::compile_file(&include, resolver).unwrap(),
        crate::support::compile_file_with_options(&include, resolver, &SchemaOptions::default())
            .unwrap(),
    ] {
        model
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                "<included/>",
            )))
            .unwrap();
    }
    crate::support::compile_file(path.with_extension("missing"), |_| None).unwrap_err();
}

#[test]
fn unavailable_include_is_skipped_by_every_validation_path() {
    const XSD: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:include schemaLocation="not-resolvable.xsd"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    const XML: &str = "<root/>";

    let document =
        ReadOnlyDocument::parse(StringEventReader::from_str(XML)).expect("valid instance");
    let compiler = ReadOnlyDocument::parse(StringEventReader::from_str(XSD))
        .map_err(CompilationError::from)
        .and_then(Schema::compile)
        .unwrap();
    let CompilationStep::Document(request) = compiler else {
        panic!("expected the unresolved include");
    };
    assert_eq!(request.location(), "not-resolvable.xsd");
    let schema = complete(request.unavailable().unwrap());
    schema
        .validate(&document)
        .expect("assessment completed")
        .into_result()
        .expect("valid document");
    schema
        .validate_psvi(&document)
        .expect("assessment completed")
        .into_result()
        .expect("valid document");
    let mut reader = StringEventReader::from_str(XML);
    let from_reader = crate::support::parse_events(&mut reader).expect("valid event stream");
    schema
        .validate(&from_reader)
        .expect("assessment completed")
        .into_result()
        .expect("an unresolved include is left alone");
}

#[cfg(feature = "std")]
#[test]
fn streaming_compilation_preserves_document_continuations() {
    use crate::xsd_reader::ValidateReader as _;
    use exemel::stream::adapters::StringEventReader;
    use exemel::xsd;

    let compile = || {
        let options = xsd::SchemaOptions::new().with_max_schema_documents(3);
        xsd::SchemaForStreaming::compile_with_options(
            ReadOnlyDocument::parse(StringEventReader::from_str(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                <xs:include schemaLocation="a.xsd"/><xs:include schemaLocation="b.xsd"/>
                <xs:element name="r" type="xs:string"/></xs:schema>"#,
            ))
            .unwrap(),
            options,
        )
        .unwrap()
    };
    let CompilationStep::Document(first) = compile() else {
        panic!("missing first include")
    };
    assert_eq!(first.location(), "a.xsd");
    let empty = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#;
    let CompilationStep::Document(second) = first
        .provide(ReadOnlyDocument::parse(StringEventReader::from_str(empty)).unwrap())
        .unwrap()
    else {
        panic!("missing second include")
    };
    assert_eq!(second.location(), "b.xsd");
    let schema = second
        .provide(ReadOnlyDocument::parse(StringEventReader::from_str(empty)).unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    schema
        .collect_reader(&mut StringEventReader::from_str("<r/>"))
        .unwrap();

    let CompilationStep::Document(request) = compile() else {
        panic!("missing include")
    };
    let CompilationStep::Document(next) = request.unavailable().unwrap() else {
        panic!("missing next include")
    };
    next.unavailable().unwrap().into_result().unwrap();

    let CompilationStep::Document(first) = compile() else {
        panic!("missing include");
    };
    let CompilationStep::Document(second) = first
        .provide(
            ReadOnlyDocument::parse(StringEventReader::from_str(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:element name="other" type="xs:double"/></xs:schema>"#,
            ))
            .unwrap(),
        )
        .unwrap()
    else {
        panic!("support check ran before references resolved");
    };
    let error = second
        .provide(ReadOnlyDocument::parse(StringEventReader::from_str(empty)).unwrap())
        .unwrap_err();
    let xsd::CompilationError::Streaming(errors) = &error else {
        panic!("missing streaming support error");
    };
    assert_ne!(errors.as_slice(), []);
    assert!(Error::source(&error).is_none());

    let CompilationStep::Document(request) = compile() else {
        panic!("missing include")
    };
    let error = exemel::Error::well_formedness(Position::START).with_context("loading failed");
    let expected = error.clone();
    let xsd::CompilationError::Loading { location, error } = request.fail(error).unwrap_err()
    else {
        panic!("missing loading error")
    };
    assert_eq!(location.as_deref(), Some("a.xsd"));
    assert_eq!(error, expected);
    assert!(matches!(
        compile().into_result(),
        Err(xsd::CompilationError::Loading { .. })
    ));
}

#[test]
fn upa_work_limit_error_formats_resource_name() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r"><xs:complexType><xs:sequence>
        <xs:element name="a" type="xs:string" minOccurs="0"/>
        <xs:element name="b" type="xs:string"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let error = crate::support::compile_str_with_options(
        xsd,
        |_| None,
        &SchemaOptions::new().with_max_upa_work(0),
    )
    .unwrap_err();
    assert!(matches!(
        error,
        CompilationError::ResourceLimit {
            resource: CompilationResource::UpaWork,
            limit: 0,
            ..
        }
    ));
    let rendered = error.to_string();
    assert!(rendered.contains("UPA work"), "{rendered}");
    assert!(rendered.contains("UpaWork"), "{rendered}");
}

struct CorruptSecondTextRead {
    inner: TinyDocument,
    text_reads: AtomicUsize,
}

impl NodeProvider for CorruptSecondTextRead {
    fn base_uri(&self) -> Option<&str> {
        self.inner.base_uri()
    }
    fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
        self.inner.visit_nodes(visitor);
    }
    fn root_handle(&self) -> NodeHandle {
        self.inner.root_handle()
    }
    fn declaration(&self) -> Option<&Declaration> {
        self.inner.declaration()
    }
    fn for_each_declared_id_attribute<'a>(&'a self, visitor: &mut dyn FnMut(ExpandedName<'a>)) {
        self.inner.for_each_declared_id_attribute(visitor);
    }
    fn same_node(&self, a: NodeHandle, b: NodeHandle) -> Result<bool, NodeAccessError> {
        self.inner.same_node(a, b)
    }
    fn document_order(&self, a: NodeHandle, b: NodeHandle) -> Result<Ordering, NodeAccessError> {
        self.inner.document_order(a, b)
    }
    fn kind(&self, node: NodeHandle) -> Result<NodeKind, NodeAccessError> {
        self.inner.kind(node)
    }
    fn expanded_name(&self, node: NodeHandle) -> Result<Option<ExpandedName<'_>>, NodeAccessError> {
        self.inner.expanded_name(node)
    }
    fn qname(&self, node: NodeHandle) -> Result<Option<QName<'_>>, NodeAccessError> {
        self.inner.qname(node)
    }
    fn pi_target(&self, node: NodeHandle) -> Result<Option<&str>, NodeAccessError> {
        self.inner.pi_target(node)
    }
    fn namespace_node_name(&self, node: NodeHandle) -> Result<Option<&str>, NodeAccessError> {
        self.inner.namespace_node_name(node)
    }
    fn namespace_binding(
        &self,
        node: NodeHandle,
    ) -> Result<Option<(Option<&str>, &str)>, NodeAccessError> {
        self.inner.namespace_binding(node)
    }
    fn string_value(&self, node: NodeHandle) -> Result<Cow<'_, str>, NodeAccessError> {
        if self.inner.kind(node)? == NodeKind::Text
            && self.text_reads.fetch_add(1, AtomicOrdering::Relaxed) >= 1
        {
            return Ok(Cow::Borrowed("\0"));
        }
        self.inner.string_value(node)
    }
    fn parent(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        self.inner.parent(node)
    }
    fn first_child(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        self.inner.first_child(node)
    }
    fn next_sibling(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        self.inner.next_sibling(node)
    }
    fn prev_sibling(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        self.inner.prev_sibling(node)
    }
    fn first_attribute(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        self.inner.first_attribute(node)
    }
    fn next_attribute(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        self.inner.next_attribute(node)
    }
    fn first_namespace(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        self.inner.first_namespace(node)
    }
    fn next_namespace(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        self.inner.next_namespace(node)
    }
}

#[test]
fn first_chameleon_copy_enforces_serialized_byte_budget_and_navigator_errors() {
    let main_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:import namespace="urn:a" schemaLocation="a.xsd"/>
      <xs:import namespace="urn:b" schemaLocation="b.xsd"/>
    </xs:schema>"#;
    let a_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:a">
      <xs:include schemaLocation="c.xsd"/>
    </xs:schema>"#;
    let b_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:b">
      <xs:include schemaLocation="c.xsd"/>
    </xs:schema>"#;
    let c_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:annotation><xs:documentation>ok</xs:documentation></xs:annotation>
      <xs:element name="shared" type="xs:string"/>
    </xs:schema>"#;

    let parse = |xml| ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
    let total_four = [main_xml, a_xml, b_xml, c_xml]
        .into_iter()
        .map(|xml| parse(xml).to_xml_string().unwrap().len())
        .sum::<usize>();

    // Exact budget for main + a + b + first c: the first chameleon copy for b fails with SchemaSerializedBytes.
    let mut step = Schema::compile_with_options(
        parse(main_xml),
        SchemaOptions::default().with_max_schema_serialized_bytes(total_four),
    )
    .unwrap();
    let limit_err = loop {
        match step {
            CompilationStep::Complete(_) => panic!("expected chameleon copy byte limit"),
            CompilationStep::Document(req) => {
                let doc = match req.location() {
                    "a.xsd" => parse(a_xml),
                    "b.xsd" => parse(b_xml),
                    "c.xsd" => parse(c_xml),
                    other => panic!("unexpected schema request: {other}"),
                };
                match req.provide(doc) {
                    Ok(next) => step = next,
                    Err(err) => break err,
                }
            }
        }
    };
    assert!(matches!(
        limit_err,
        CompilationError::ResourceLimit {
            resource: CompilationResource::SchemaSerializedBytes,
            location: Some(ref loc),
            ..
        } if loc == "c.xsd"
    ));

    // Corrupting the chameleon source on its second serialization reports CompilationError::Navigator.
    let mut step = Schema::compile(parse(main_xml)).unwrap();
    let nav_err = loop {
        match step {
            CompilationStep::Complete(_) => panic!("expected chameleon copy navigator error"),
            CompilationStep::Document(req) => {
                let next = match req.location() {
                    "a.xsd" => req.provide(parse(a_xml)),
                    "b.xsd" => req.provide(parse(b_xml)),
                    "c.xsd" => req.provide(
                        SourceDocument::new(CorruptSecondTextRead {
                            inner: TinyDocument::parse_provider(c_xml),
                            text_reads: AtomicUsize::new(0),
                        })
                        .unwrap(),
                    ),
                    other => panic!("unexpected schema request: {other}"),
                };
                match next {
                    Ok(next) => step = next,
                    Err(err) => break err,
                }
            }
        }
    };
    assert!(matches!(
        nav_err,
        CompilationError::Navigator {
            location: Some(ref loc),
            ..
        } if loc == "c.xsd"
    ));
}
