//! Multi-document schemas: `xs:include`, `xs:import`, `xs:redefine`, `xs:override`, chameleon
//! includes, conditional inclusion, and reference resolution across documents.
#![expect(
    clippy::assertions_on_result_states,
    clippy::doc_markdown,
    clippy::format_push_string,
    clippy::needless_borrows_for_generic_args,
    clippy::needless_raw_string_hashes,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::support::{
    ValidateLoadedDocument as _, bad, compile_and_validate, compile_and_validate_configured, ok,
};
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::CompilationError;
use exemel::xsd::CompilationResource;
use exemel::xsd::Schema;
use exemel::xsd::SchemaOptions;
use exemel::xsd::SchemaVersion;
use exemel::xsd::TypeKind;

#[test]
fn redefine_simple_and_simple_content_types_keep_original_value_spaces_and_attributes() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:redefine schemaLocation="base.xsd">
        <xs:simpleType name="Size"><xs:restriction base="Size"><xs:pattern value="\d+"/></xs:restriction></xs:simpleType>
        <xs:complexType name="Text"><xs:simpleContent><xs:restriction base="Text"><xs:pattern value="\d+"/></xs:restriction></xs:simpleContent></xs:complexType>
        <xs:complexType name="Record"><xs:complexContent><xs:restriction base="Record"/></xs:complexContent></xs:complexType>
      </xs:redefine>
      <xs:element name="v" type="Size"/><xs:element name="text" type="Text"/><xs:element name="record" type="Record"/>
    </xs:schema>"#;
    let original = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="Size"><xs:restriction base="xs:int"><xs:maxInclusive value="100"/></xs:restriction></xs:simpleType>
      <xs:complexType name="Text"><xs:simpleContent><xs:extension base="Size"><xs:attribute name="kept" use="required"/></xs:extension></xs:simpleContent></xs:complexType>
      <xs:complexType name="Record"><xs:attribute name="kept" use="required"/></xs:complexType>
    </xs:schema>"#;
    let schema = crate::support::compile_str(main, |_| Some(original.to_string())).unwrap();
    for (xml, valid) in [
        ("<v>50</v>", true),
        ("<v>500</v>", false),
        ("<v>abc</v>", false),
        (r#"<text kept="x">50</text>"#, true),
        (r#"<text kept="x">500</text>"#, false),
        ("<text>50</text>", false),
        (r#"<record kept="x"/>"#, true),
        ("<record/>", false),
    ] {
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
        assert_eq!(schema.validate(&doc).unwrap().is_valid(), valid, "{xml}");
    }
}

#[test]
fn chameleon_and_absent_namespace_components_do_not_collide() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:a="urn:a" targetNamespace="urn:a">
      <xs:include schemaLocation="included.xsd"/><xs:import schemaLocation="imported.xsd"/>
      <xs:element name="v" type="a:T"/>
    </xs:schema>"#;
    let included = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="T"><xs:restriction base="xs:int"/></xs:simpleType></xs:schema>"#;
    let imported = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="T"><xs:restriction base="xs:boolean"/></xs:simpleType></xs:schema>"#;
    let schema = crate::support::compile_str(main, |location| {
        Some(if location == "included.xsd" {
            included.to_string()
        } else {
            imported.to_string()
        })
    })
    .unwrap();
    for (value, valid) in [("42", true), ("true", false)] {
        let xml = format!(r#"<a:v xmlns:a="urn:a">{value}</a:v>"#);
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
        assert_eq!(schema.validate(&doc).unwrap().is_valid(), valid);
    }
}

#[test]
fn a_chameleon_include_is_registered_in_every_including_namespace() {
    let common = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="T"><xs:restriction base="xs:int"/></xs:simpleType>
      <xs:element name="c" type="xs:boolean"/>
      <xs:attribute name="at" type="xs:date"/>
      <xs:group name="g"><xs:sequence><xs:element name="gi" type="xs:int"/></xs:sequence></xs:group>
    </xs:schema>"#;
    let b = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:b="urn:b" targetNamespace="urn:b">
      <xs:include schemaLocation="common.xsd"/>
      <xs:element name="r" type="b:T"/>
      <xs:element name="w"><xs:complexType>
        <xs:sequence><xs:element ref="b:c"/><xs:group ref="b:g"/></xs:sequence>
        <xs:attribute ref="b:at"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    let resolver = |location: &str| match location {
        "common.xsd" => Some(common.to_string()),
        "b.xsd" => Some(b.to_string()),
        _ => None,
    };
    let main = |reference: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:a="urn:a" targetNamespace="urn:a">
              {reference}<xs:import namespace="urn:b" schemaLocation="b.xsd"/>
              <xs:element name="v" type="{}"/>
            </xs:schema>"#,
            if reference.contains("include") {
                "a:T"
            } else {
                "T"
            }
        )
    };
    for reference in [
        r#"<xs:include schemaLocation="common.xsd"/>"#,
        r#"<xs:import schemaLocation="common.xsd"/>"#,
    ] {
        let main = main(reference);
        for (xml, valid) in [
            (r#"<b:r xmlns:b="urn:b">42</b:r>"#, true),
            (r#"<b:r xmlns:b="urn:b">abc</b:r>"#, false),
            (
                r#"<b:w xmlns:b="urn:b" b:at="2024-01-01"><b:c>true</b:c><gi>1</gi></b:w>"#,
                true,
            ),
            (
                r#"<b:w xmlns:b="urn:b" b:at="soon"><b:c>true</b:c><gi>1</gi></b:w>"#,
                false,
            ),
            (r#"<a:v xmlns:a="urn:a">42</a:v>"#, true),
            (r#"<a:v xmlns:a="urn:a">abc</a:v>"#, false),
        ] {
            assert_eq!(
                compile_and_validate(&main, xml, resolver).is_ok(),
                valid,
                "{reference} {xml}"
            );
        }
        let limited = |documents: usize| {
            crate::support::compile_str_with_options(
                &main,
                resolver,
                &SchemaOptions::default().with_max_schema_documents(documents),
            )
        };
        assert!(limited(4).is_ok(), "{reference}");
        assert!(
            matches!(
                limited(3).unwrap_err(),
                CompilationError::ResourceLimit {
                    resource: CompilationResource::SchemaDocuments,
                    limit: 3,
                    ..
                }
            ),
            "{reference}"
        );
    }
}

#[test]
fn chameleon_duplicates_in_the_adopted_namespace_are_rejected() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:a">
      <xs:include schemaLocation="included.xsd"/>
      <xs:simpleType name="T"><xs:restriction base="xs:int"/></xs:simpleType>
    </xs:schema>"#;
    let included = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="T"><xs:restriction base="xs:string"/></xs:simpleType></xs:schema>"#;
    let error = crate::support::compile_str(main, |_| Some(included.to_string())).unwrap_err();
    assert!(
        error.to_string().contains("duplicate top-level type"),
        "{error}"
    );
}

#[test]
fn conditional_component_inclusion_uses_the_requested_schema_version() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:vc="http://www.w3.org/2007/XMLSchema-versioning">
      <xs:element name="e" type="xs:int" vc:minVersion="1.1"/>
      <xs:element name="e" type="xs:string" vc:maxVersion="1.1"/>
    </xs:schema>"#;
    for (version, valid) in [(SchemaVersion::Xsd10, true), (SchemaVersion::Xsd11, false)] {
        let options = SchemaOptions::default().with_version(version);
        let compiled =
            crate::support::compile_str_with_options(schema, |_| None, &options).unwrap();
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<e>abc</e>")).unwrap();
        assert_eq!(
            compiled.validate(&doc).unwrap().is_valid(),
            valid,
            "{version:?}"
        );
    }
}

#[test]
fn conditional_includes_load_only_the_requested_versions_document() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:vc="http://www.w3.org/2007/XMLSchema-versioning">
      <xs:include schemaLocation="eleven.xsd" vc:minVersion="1.1"/>
      <xs:include schemaLocation="ten.xsd" vc:maxVersion="1.1"/>
      <xs:element name="e" type="T"/>
    </xs:schema>"#;
    for (version, requested, base, valid) in [
        (SchemaVersion::Xsd10, "ten.xsd", "xs:string", true),
        (SchemaVersion::Xsd11, "eleven.xsd", "xs:int", false),
    ] {
        let options = SchemaOptions::default().with_version(version);
        let compiled = crate::support::compile_str_with_options(schema, |location| {
            assert_eq!(location, requested);
            Some(format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="T"><xs:restriction base="{base}"/></xs:simpleType></xs:schema>"#))
        }, &options).unwrap();
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<e>abc</e>")).unwrap();
        assert_eq!(
            compiled.validate(&doc).unwrap().is_valid(),
            valid,
            "{version:?}"
        );
    }
}

#[test]
fn typeless_substitution_members_inherit_a_typed_head_beyond_sixty_four_links() {
    let mut schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e0" type="xs:int"/>"#,
    );
    for index in 1..=65 {
        schema.push_str(&format!(
            r#"<xs:element name="e{index}" substitutionGroup="e{}"/>"#,
            index - 1
        ));
    }
    schema.push_str("</xs:schema>");
    ok(&schema, "<e65>42</e65>");
    bad(&schema, "<e65>not-an-integer</e65>");
}

const MAIN: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:include schemaLocation="types.xsd"/>
  <xs:element name="doc">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="when" type="MyDate"/>
        <xs:element ref="shared"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

const TYPES: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:simpleType name="MyDate"><xs:restriction base="xs:date"/></xs:simpleType>
  <xs:element name="shared" type="xs:string"/>
</xs:schema>"#;

const COLLIDING_TYPES: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
    xmlns:a="urn:a" targetNamespace="urn:a">
  <xs:import namespace="urn:b" schemaLocation="b.xsd"/>
  <xs:complexType name="Base"><xs:attribute name="left" use="required"/></xs:complexType>
  <xs:complexType name="Restricted"><xs:complexContent><xs:restriction base="a:Base">
    <xs:sequence/>
  </xs:restriction></xs:complexContent></xs:complexType>
  <xs:complexType name="Extended"><xs:complexContent><xs:extension base="a:Base">
    <xs:attribute name="extra"/>
  </xs:extension></xs:complexContent></xs:complexType>
  <xs:simpleType name="Code"><xs:restriction base="xs:string"><xs:enumeration value="A"/></xs:restriction></xs:simpleType>
  <xs:simpleType name="Narrow"><xs:restriction base="a:Code"/></xs:simpleType>
  <xs:simpleType name="Codes"><xs:list itemType="a:Code"/></xs:simpleType>
  <xs:simpleType name="Choice"><xs:union memberTypes="a:Code xs:int"/></xs:simpleType>
  <xs:complexType name="Text"><xs:simpleContent><xs:extension base="a:Code"/></xs:simpleContent></xs:complexType>
  <xs:element name="restricted" type="a:Restricted"/>
  <xs:element name="extended" type="a:Extended"/>
  <xs:element name="narrow" type="a:Narrow"/>
  <xs:element name="codes" type="a:Codes"/>
  <xs:element name="choice" type="a:Choice"/>
  <xs:element name="text" type="a:Text"/>
</xs:schema>"#;

const COLLIDING_IMPORT: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
    xmlns:b="urn:b" targetNamespace="urn:b">
  <xs:complexType name="Base"><xs:attribute name="right" use="required"/></xs:complexType>
  <xs:complexType name="Restricted"><xs:complexContent><xs:restriction base="b:Base"><xs:sequence/></xs:restriction></xs:complexContent></xs:complexType>
  <xs:simpleType name="Code"><xs:restriction base="xs:string"><xs:enumeration value="B"/></xs:restriction></xs:simpleType>
  <xs:element name="restricted" type="b:Restricted"/>
</xs:schema>"#;

#[test]
fn imported_type_collisions_preserve_restriction_attributes_and_extension_bases() {
    let schema =
        crate::support::compile_str(COLLIDING_TYPES, |_| Some(COLLIDING_IMPORT.to_string()))
            .unwrap();
    for (xml, valid) in [
        (r#"<a:restricted xmlns:a="urn:a" left="yes"/>"#, true),
        (r#"<a:restricted xmlns:a="urn:a" right="yes"/>"#, false),
        (r#"<b:restricted xmlns:b="urn:b" right="yes"/>"#, true),
        (r#"<b:restricted xmlns:b="urn:b" left="yes"/>"#, false),
        (
            r#"<a:extended xmlns:a="urn:a" left="yes" extra="yes"/>"#,
            true,
        ),
        (r#"<a:extended xmlns:a="urn:a" right="yes"/>"#, false),
    ] {
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
        assert_eq!(schema.validate(&doc).unwrap().is_valid(), valid, "{xml}");
    }
}

#[test]
fn imported_type_collisions_preserve_simple_bases_list_items_and_union_members() {
    let schema =
        crate::support::compile_str(COLLIDING_TYPES, |_| Some(COLLIDING_IMPORT.to_string()))
            .unwrap();
    for (element, value, valid) in [
        ("narrow", "A", true),
        ("narrow", "B", false),
        ("text", "A", true),
        ("text", "B", false),
        ("codes", "A A", true),
        ("codes", "A B", false),
        ("choice", "A", true),
        ("choice", "42", true),
        ("choice", "B", false),
    ] {
        let xml = format!(r#"<a:{element} xmlns:a="urn:a">{value}</a:{element}>"#);
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
        assert_eq!(schema.validate(&doc).unwrap().is_valid(), valid, "{xml}");
    }
}

#[test]
fn complex_simple_collisions_do_not_change_named_type_kind_or_alternative_derivation() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:a="urn:a" xmlns:b="urn:b" targetNamespace="urn:a">
      <xs:import namespace="urn:b" schemaLocation="b.xsd"/>
      <xs:simpleType name="T"><xs:restriction base="xs:string"><xs:enumeration value="A"/></xs:restriction></xs:simpleType>
      <xs:simpleType name="Derived"><xs:restriction base="a:T"/></xs:simpleType>
      <xs:element name="root" type="a:Derived"/>
    </xs:schema>"#;
    let imported = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:b">
      <xs:complexType name="T"/>
    </xs:schema>"#;
    let schema = crate::support::compile_str(main, |_| Some(imported.to_string())).unwrap();
    for (value, valid) in [("A", true), ("B", false)] {
        let xml = format!(r#"<a:root xmlns:a="urn:a">{value}</a:root>"#);
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
        assert_eq!(schema.validate(&doc).unwrap().is_valid(), valid);
    }
    let invalid = main.replace(
        r#"<xs:element name="root" type="a:Derived"/>"#,
        r#"<xs:element name="root" type="a:T"><xs:alternative type="b:T"/></xs:element>"#,
    );
    let options = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    let error = crate::support::compile_str_with_options(
        &invalid,
        |_| Some(imported.to_string()),
        &options,
    )
    .unwrap_err();
    assert!(error.to_string().contains("not validly derived"), "{error}");
    let valid = invalid.replace(
        r#"<xs:alternative type="b:T"/>"#,
        r#"<xs:alternative type="a:Derived"/>"#,
    );
    crate::support::compile_str_with_options(&valid, |_| Some(imported.to_string()), &options)
        .unwrap();
}

#[test]
fn no_namespace_type_psvi_does_not_inherit_an_imported_namesakes_namespace() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:import namespace="urn:b" schemaLocation="b.xsd"/>
      <xs:simpleType name="Code"><xs:restriction base="xs:string"><xs:enumeration value="A"/></xs:restriction></xs:simpleType>
      <xs:element name="root" type="Code"/>
    </xs:schema>"#;
    let schema = crate::support::compile_str(main, |_| Some(COLLIDING_IMPORT.to_string())).unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<root>A</root>")).unwrap();
    let root = doc.document_element().unwrap();
    let psvi = schema.validate_psvi(&doc).unwrap().into_result().unwrap();
    let info = psvi.element_type(root.handle()).unwrap();
    assert_eq!(info.name.as_deref(), Some("Code"));
    assert_eq!(info.namespace, None);
    assert_eq!(info.kind, TypeKind::Simple);
}

#[cfg(feature = "std")]
#[test]
fn imported_type_collisions_keep_streaming_and_document_verdicts_equal() {
    use crate::xsd_reader::ValidateReader as _;
    use exemel::stream::adapters::StringEventReader;
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:import namespace="urn:b" schemaLocation="b.xsd"/>
      <xs:simpleType name="Code"><xs:restriction base="xs:string"><xs:enumeration value="A"/></xs:restriction></xs:simpleType>
      <xs:element name="root" type="Code"/>
    </xs:schema>"#;
    let imported = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:b">
      <xs:simpleType name="Code"><xs:restriction base="xs:int"/></xs:simpleType>
    </xs:schema>"#;
    let model = crate::support::compile_str(main, |_| Some(imported.to_string())).unwrap();
    let streaming =
        crate::support::compile_streaming_str(main, |_| Some(imported.to_string())).unwrap();
    for (xml, valid) in [("<root>A</root>", true), ("<root>42</root>", false)] {
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
        assert_eq!(model.validate(&doc).unwrap().is_valid(), valid);
        assert_eq!(
            streaming
                .collect_reader(&mut StringEventReader::from_str(xml))
                .is_ok(),
            valid
        );
        let mut bytes = streaming.byte_validator();
        bytes.push(xml.as_bytes()).unwrap();
        assert_eq!(bytes.finish().unwrap().is_valid(), valid);
    }
}

#[test]
fn include_resolves_cross_document_types_and_refs() {
    let resolver = |loc: &str| (loc == "types.xsd").then(|| TYPES.to_string());
    // Valid: MyDate and the referenced `shared` element both come from the included doc.
    assert!(
        compile_and_validate(
            MAIN,
            "<doc><when>2026-07-14</when><shared>hi</shared></doc>",
            resolver
        )
        .is_ok()
    );
    // Invalid date from the included type.
    assert!(
        compile_and_validate(
            MAIN,
            "<doc><when>nope</when><shared>hi</shared></doc>",
            resolver
        )
        .is_err_and(crate::support::is_invalid_instance)
    );
    // Missing included definitions must not make this instance valid.
    assert!(
        compile_and_validate(MAIN, "<doc><when>x</when><shared>hi</shared></doc>", |_| {
            None
        })
        .is_err_and(crate::support::is_schema_error)
    );
}

const REDEF_MAIN: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:redefine schemaLocation="base.xsd">
    <xs:simpleType name="Code">
      <xs:restriction base="Code">
        <xs:enumeration value="A"/>
        <xs:enumeration value="B"/>
      </xs:restriction>
    </xs:simpleType>
  </xs:redefine>
  <xs:element name="v" type="Code"/>
</xs:schema>"#;

const REDEF_BASE: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:simpleType name="Code"><xs:restriction base="xs:string"/></xs:simpleType>
</xs:schema>"#;

#[test]
fn redefine_overrides_the_included_definition() {
    let resolver = |loc: &str| (loc == "base.xsd").then(|| REDEF_BASE.to_string());
    assert!(compile_and_validate(REDEF_MAIN, "<v>A</v>", resolver).is_ok());
    assert!(
        compile_and_validate(REDEF_MAIN, "<v>Z</v>", resolver)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn deferred_schema_findings_keep_one_order_across_compilations() {
    let mut main = REDEF_MAIN.replace("</xs:schema>", "");
    for i in 0..8 {
        main.push_str(&format!(
            r#"<xs:complexType name="T{i}"><xs:sequence>
            <xs:sequence minOccurs="0"><xs:element name="x"/></xs:sequence><xs:element name="x"/>
            </xs:sequence></xs:complexType>"#
        ));
    }
    main.push_str("</xs:schema>");
    let resolver = |loc: &str| (loc == "base.xsd").then(|| REDEF_BASE.to_string());
    let findings = || {
        crate::support::invalid_messages(
            compile_and_validate(&main, "<v>A</v>", resolver).unwrap_err(),
        )
    };
    let first = findings();
    assert_eq!(first.len(), 8, "{first:?}");
    for _ in 0..20 {
        assert_eq!(findings(), first);
    }
}

#[cfg(feature = "std")]
#[test]
fn streaming_preflight_reports_one_shadowed_type_across_compilations() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:a">
      <xs:import namespace="urn:b" schemaLocation="b.xsd"/>
      <xs:simpleType name="S1"><xs:restriction base="xs:float"/></xs:simpleType>
      <xs:simpleType name="S2"><xs:restriction base="xs:double"/></xs:simpleType>
    </xs:schema>"#;
    let imported = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:b">
      <xs:simpleType name="S1"><xs:restriction base="xs:string"/></xs:simpleType>
      <xs:simpleType name="S2"><xs:restriction base="xs:string"/></xs:simpleType>
    </xs:schema>"#;
    let message = || {
        let error = crate::support::compile_streaming_str(main, |loc: &str| {
            (loc == "b.xsd").then(|| imported.to_string())
        })
        .map(|_| ())
        .unwrap_err();
        assert!(matches!(error, CompilationError::Streaming(_)), "{error:?}");
        error.to_string()
    };
    let first = message();
    assert!(first.contains("float"), "{first}");
    for _ in 0..20 {
        assert_eq!(message(), first);
    }
}

const REDEF_AG_MAIN: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:redefine schemaLocation="ag_base.xsd">
    <xs:attributeGroup name="car">
      <xs:attributeGroup ref="car"/>
      <xs:attributeGroup ref="foo"/>
    </xs:attributeGroup>
  </xs:redefine>
  <xs:attributeGroup name="foo">
    <xs:attribute name="foo1" type="xs:int"/>
  </xs:attributeGroup>
  <xs:element name="doc" type="test"/>
  <xs:complexType name="test">
    <xs:attributeGroup ref="car"/>
  </xs:complexType>
</xs:schema>"#;

const REDEF_AG_BASE: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:attributeGroup name="car">
    <xs:attribute name="att1" type="xs:string"/>
  </xs:attributeGroup>
</xs:schema>"#;

#[test]
fn redefined_attribute_group_self_reference_pulls_in_original_attributes() {
    // The redefined `car` references itself (denoting the *original* `car` = {att1}) and `foo`
    // ({foo1}), so an instance may carry both attributes (XSTS AttributeGroup_w3c/attgC035-038).
    let resolver = |loc: &str| (loc == "ag_base.xsd").then(|| REDEF_AG_BASE.to_string());
    assert!(compile_and_validate(REDEF_AG_MAIN, r#"<doc att1="x" foo1="7"/>"#, resolver).is_ok());
    // An attribute in neither the original nor the added group is still rejected.
    assert!(
        compile_and_validate(REDEF_AG_MAIN, r#"<doc att1="x" nope="1"/>"#, resolver)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn version_conditional_inclusion_prunes_unavailable_constructs() {
    // vc:minVersion beyond 1.1 prunes the guarded construct, so the otherwise-invalid child of the
    // restriction is ignored and the schema is valid (XSTS saxonData/VC/vc003).
    let min_ver = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:vc="http://www.w3.org/2007/XMLSchema-versioning">
      <xs:element name="temp"><xs:simpleType><xs:restriction base="xs:date">
        <xs:last-day-of-month value="true" vc:minVersion="5.0"/>
      </xs:restriction></xs:simpleType></xs:element>
    </xs:schema>"#;
    ok(min_ver, "<temp>2026-07-21</temp>");

    // vc:typeUnavailable naming an available built-in prunes the attribute, so it is not required.
    let type_unavail = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:vc="http://www.w3.org/2007/XMLSchema-versioning">
      <xs:element name="temp"><xs:complexType>
        <xs:attribute name="x" use="required" vc:typeUnavailable="xs:integer"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    ok(type_unavail, "<temp/>");

    // vc:maxVersion below 1.1 on the schema element empties the whole document, so its `temp`
    // declaration is gone and an instance that would otherwise be valid is undeclared.
    let empty_doc = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:vc="http://www.w3.org/2007/XMLSchema-versioning" vc:maxVersion="0.9">
      <xs:element name="temp" type="xs:date"/>
    </xs:schema>"#;
    bad(empty_doc, "<temp>2026-07-21</temp>");
}

const OVERRIDE_DEFAULT_MAIN: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:override schemaLocation="ov_target.xsd">
    <xs:complexType name="beta"><xs:sequence/></xs:complexType>
  </xs:override>
  <xs:defaultOpenContent mode="suffix" appliesToEmpty="true">
    <xs:any namespace="http://open.com/" processContents="lax"/>
  </xs:defaultOpenContent>
  <xs:element name="doc">
    <xs:complexType><xs:sequence><xs:element name="b" type="beta"/></xs:sequence></xs:complexType>
  </xs:element>
</xs:schema>"#;

const OVERRIDE_DEFAULT_TARGET: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:complexType name="beta"><xs:sequence><xs:element name="orig"/></xs:sequence></xs:complexType>
</xs:schema>"#;

#[test]
fn default_open_content_does_not_apply_to_overridden_types() {
    let resolver =
        |loc: &str| (loc == "ov_target.xsd").then(|| OVERRIDE_DEFAULT_TARGET.to_string());
    // `beta` is declared inside xs:override, so it belongs to the overridden target document and
    // does not inherit the main document's default open content (XSTS Open/open043.n2).
    assert!(
        compile_and_validate(
            OVERRIDE_DEFAULT_MAIN,
            r#"<doc><b><extra xmlns="http://open.com/"/></b></doc>"#,
            resolver
        )
        .is_err_and(crate::support::is_invalid_instance)
    );
    // An empty beta is still valid.
    assert!(compile_and_validate(OVERRIDE_DEFAULT_MAIN, "<doc><b/></doc>", resolver).is_ok());
}

const NSCOLLIDE_MAIN: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
    xmlns:a="urn:a" xmlns:b="urn:b" targetNamespace="urn:a"
    elementFormDefault="qualified">
  <xs:import namespace="urn:b" schemaLocation="b.xsd"/>
  <xs:complexType name="T">
    <xs:sequence><xs:element name="v" type="xs:int"/></xs:sequence>
  </xs:complexType>
  <xs:element name="ea" type="a:T"/>
  <xs:element name="eb" type="b:T"/>
</xs:schema>"#;

const NSCOLLIDE_B: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
    targetNamespace="urn:b" elementFormDefault="qualified">
  <xs:complexType name="T">
    <xs:sequence><xs:element name="v" type="xs:boolean"/></xs:sequence>
  </xs:complexType>
</xs:schema>"#;

#[test]
fn same_local_name_types_resolve_by_namespace() {
    // Two complex types both named "T" live in urn:a (child v is xs:int) and urn:b (child v is
    // xs:boolean). An element typed a:T must use the int T, and b:T the boolean T — the reference's
    // namespace disambiguates (W1; XSD Structures §3.15.2).
    let resolver = |loc: &str| (loc == "b.xsd").then(|| NSCOLLIDE_B.to_string());
    // Both `ea` and `eb` are declared in urn:a (the main schema). `ea` has type a:T (child v in
    // urn:a, xs:int); `eb` has type b:T (child v in urn:b, xs:boolean).
    let ea = |v: &str| format!(r#"<a:ea xmlns:a="urn:a"><a:v>{v}</a:v></a:ea>"#);
    let eb = |v: &str| format!(r#"<a:eb xmlns:a="urn:a" xmlns:b="urn:b"><b:v>{v}</b:v></a:eb>"#);
    assert!(compile_and_validate(NSCOLLIDE_MAIN, ea("42"), resolver).is_ok());
    assert!(
        compile_and_validate(NSCOLLIDE_MAIN, ea("true"), resolver)
            .is_err_and(crate::support::is_invalid_instance)
    );
    assert!(compile_and_validate(NSCOLLIDE_MAIN, eb("true"), resolver).is_ok());
    assert!(
        compile_and_validate(NSCOLLIDE_MAIN, eb("42"), resolver)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

// A restriction's base type reference must resolve namespace-correctly even when several documents
// loaded together (via xsi:schemaLocation, no xs:import) each define a same-local-name type. Here
// the main "B" is a permissive `any*` choice and the foo-namespace "B" is a stricter `any{1,1}`;
// resolving R's base to the wrong "B" would spuriously reject the (valid) instance on occurrence
// grounds (XSTS Particles_w3c/particlesOb042,particlesOb057).
const NSCOLL_MAIN: &str = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
    targetNamespace="urn:main" xmlns:m="urn:main">
  <xs:complexType name="B"><xs:choice>
    <xs:any namespace="##any" processContents="skip" minOccurs="0" maxOccurs="unbounded"/>
  </xs:choice></xs:complexType>
  <xs:complexType name="R"><xs:complexContent>
    <xs:restriction base="m:B"><xs:choice>
      <xs:any namespace="##any" processContents="skip" minOccurs="0" maxOccurs="unbounded"/>
    </xs:choice></xs:restriction>
  </xs:complexContent></xs:complexType>
  <xs:element name="doc" type="m:R"/>
</xs:schema>"###;

const NSCOLL_FOO: &str = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
    targetNamespace="urn:foo" xmlns:f="urn:foo">
  <xs:complexType name="B"><xs:choice>
    <xs:any namespace="##any" processContents="skip" minOccurs="1" maxOccurs="1"/>
  </xs:choice></xs:complexType>
  <xs:element name="e1" type="xs:string"/>
</xs:schema>"###;

#[test]
fn restriction_base_resolves_by_namespace_across_schemalocation_docs() {
    let resolver = |loc: &str| (loc == "foo.xsd").then(|| NSCOLL_FOO.to_string());
    let inst = r###"<m:doc xmlns:m="urn:main" xmlns:f="urn:foo"
        xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
        xsi:schemaLocation="urn:foo foo.xsd">
        <f:e1>x</f:e1><f:e1>y</f:e1>
      </m:doc>"###;
    // The main R restricts the permissive main B, so two children are valid; resolving the base to
    // foo's stricter B would wrongly reject it.
    assert!(compile_and_validate(NSCOLL_MAIN, inst, resolver).is_ok());
}

// A complexType redefined inside xs:redefine that extends a base of its own name must resolve that
// base to the ORIGINAL definition in the redefined document, not to the redefinition itself.
// Resolving to the redefinition recurses and doubles the content model, spuriously failing Unique
// Particle Attribution (XSTS IdentityConstraint_w3c/idF025,idG019).
const REDEF_EXT_MAIN: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:redefine schemaLocation="orig.xsd">
    <xs:complexType name="tabletype">
      <xs:complexContent>
        <xs:extension base="tabletype">
          <xs:sequence><xs:element name="c" type="xs:string"/></xs:sequence>
        </xs:extension>
      </xs:complexContent>
    </xs:complexType>
  </xs:redefine>
  <xs:element name="t" type="tabletype"/>
</xs:schema>"#;

const REDEF_EXT_ORIG: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:complexType name="tabletype">
    <xs:sequence><xs:element name="r" type="xs:string"/></xs:sequence>
  </xs:complexType>
</xs:schema>"#;

#[test]
fn redefine_self_extension_resolves_base_to_original() {
    let resolver = |loc: &str| (loc == "orig.xsd").then(|| REDEF_EXT_ORIG.to_string());
    // Effective tabletype is sequence(r, c): the redefinition extends the ORIGINAL (r), not itself.
    assert!(compile_and_validate(REDEF_EXT_MAIN, "<t><r>x</r><c>y</c></t>", resolver).is_ok());
    // Doubling would have made <c> ambiguous / required twice; a single r+c must validate cleanly.
    assert!(
        compile_and_validate(REDEF_EXT_MAIN, "<t><r>x</r></t>", resolver)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

// A group reference inside the redefinition of a group of the same name denotes the ORIGINAL group,
// not the redefinition. Resolving it to the redefinition hits the recursion guard and collapses to a
// repeatable accept-any wildcard, which then spuriously competes with a following element for Unique
// Particle Attribution (XSTS sunData/combined/xsd003b).
const REDEF_GRP_MAIN: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
    targetNamespace="foo" xmlns="foo" elementFormDefault="qualified">
  <xs:redefine schemaLocation="grp.xsd">
    <xs:group name="g">
      <xs:sequence>
        <xs:element name="in"/>
        <xs:group ref="g"/>
        <xs:element name="out"/>
      </xs:sequence>
    </xs:group>
  </xs:redefine>
  <xs:element name="root"><xs:complexType><xs:group ref="g"/></xs:complexType></xs:element>
</xs:schema>"#;

const REDEF_GRP_ORIG: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
    targetNamespace="foo" xmlns="foo" elementFormDefault="qualified">
  <xs:group name="g">
    <xs:sequence><xs:element name="mid" minOccurs="0" maxOccurs="unbounded"/></xs:sequence>
  </xs:group>
</xs:schema>"#;

#[test]
fn redefine_self_referencing_group_resolves_to_original() {
    let resolver = |loc: &str| (loc == "grp.xsd").then(|| REDEF_GRP_ORIG.to_string());
    // Effective g = sequence(in, mid*, out); the self-reference expands the ORIGINAL (mid*), so the
    // content model is well-formed and the instance validates.
    assert!(
        compile_and_validate(
            REDEF_GRP_MAIN,
            "<root xmlns=\"foo\"><in/><mid/><out/></root>",
            resolver
        )
        .is_ok()
    );
    assert!(
        compile_and_validate(
            REDEF_GRP_MAIN,
            "<root xmlns=\"foo\"><in/><out/></root>",
            resolver
        )
        .is_ok()
    );
}

#[test]
fn override_replaces_referenced_top_level_components() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:override schemaLocation="base.xsd">
        <xs:complexType name="T">
          <xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence>
        </xs:complexType>
      </xs:override>
    </xs:schema>"#;
    let base = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="T">
        <xs:sequence><xs:element name="a" type="xs:int"/></xs:sequence>
      </xs:complexType>
      <xs:element name="root" type="T"/>
    </xs:schema>"#;
    assert!(
        compile_and_validate(main, "<root><a>text</a></root>", |loc| {
            (loc == "base.xsd").then(|| base.to_string())
        })
        .is_ok()
    );
    assert!(
        compile_and_validate(main, "<root><a><child/></a></root>", |loc| {
            (loc == "base.xsd").then(|| base.to_string())
        })
        .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn malformed_redefine_target_preserves_the_loading_error() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:redefine schemaLocation="base.xsd">
            <xs:annotation/>
        </xs:redefine>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    let compiler = ReadOnlyDocument::parse(StringEventReader::from_str(schema))
        .map_err(CompilationError::from)
        .and_then(Schema::compile)
        .unwrap();
    let pending = crate::support::request(compiler);
    assert_eq!(pending.location(), "base.xsd");
    let parse_error = ReadOnlyDocument::parse(StringEventReader::from_str("<xs:schema"))
        .expect_err("malformed referenced XML must fail at the caller");
    let position = parse_error.position();
    let error = pending.fail(parse_error).unwrap_err();
    let CompilationError::Loading { location, error } = error else {
        panic!("expected the caller's loading error, got {error}");
    };
    assert_eq!(location.as_deref(), Some("base.xsd"));
    assert_eq!(error.position(), position);
    assert!(error.is_unexpected_eof(), "{error}");
}

#[test]
fn vc_conditional_inclusion_attribute_values_validated_in_xsd11() {
    // XSD 1.1 §4.2.1: vc:minVersion is xs:decimal and vc:typeUnavailable is a list of QNames whose
    // prefixes must be in scope; an ill-formed value invalidates the schema under 1.1, but under 1.0
    // the vc namespace is an ignored foreign namespace so the same schema is valid (XSTS
    // saxonData/VC/vc901, vc904, vc905 are invalid in 1.1; vc902 is valid in 1.0).
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let vc = r#"xmlns:vc="http://www.w3.org/2007/XMLSchema-versioning""#;
    let doc = |extra: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" {vc}>
          <xs:element name="temp"><xs:complexType><xs:sequence/>
            <xs:attribute name="x" use="required" {extra}/>
          </xs:complexType></xs:element>
        </xs:schema>"#
        )
    };
    let v10 = |s: &str| {
        crate::support::compile_str_with_options(
            s,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd10),
        )
    };
    let v11 = |s: &str| {
        crate::support::compile_str_with_options(
            s,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };
    // Invalid decimal minVersion.
    let bad_ver = doc(r#"vc:minVersion="1.1.3""#);
    assert!(
        v11(&bad_ver).is_err(),
        "invalid vc:minVersion is an error in 1.1"
    );
    assert!(v10(&bad_ver).is_ok(), "vc attributes are ignored in 1.0");
    // typeUnavailable with an undeclared prefix.
    let bad_prefix = doc(r#"vc:typeUnavailable="vx:foo xs:integer""#);
    assert!(
        v11(&bad_prefix).is_err(),
        "undeclared vc:typeUnavailable prefix is an error in 1.1"
    );
    assert!(v10(&bad_prefix).is_ok());
    // typeUnavailable with a non-QName token.
    let bad_qname = doc(r#"vc:typeUnavailable="xs:integer 23""#);
    assert!(
        v11(&bad_qname).is_err(),
        "non-QName vc:typeUnavailable token is an error in 1.1"
    );
    // A valid decimal minVersion and in-scope QName list are fine.
    let good = doc(r#"vc:minVersion="1.1" vc:typeAvailable="xs:integer""#);
    assert!(v11(&good).is_ok());
}

#[test]
fn vc_excluded_element_not_validated_as_component() {
    // XSD 1.1 §4.2.1: a conditionally-excluded element is pruned before assembly, so it is not
    // checked as a schema component. A second same-named global element guarded by a
    // vc:typeAvailable naming an unavailable type is dropped — neither a duplicate nor a dangling
    // type reference (XSTS ibmData VC/vc_008, vc_009).
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:vc="http://www.w3.org/2007/XMLSchema-versioning" xmlns:my="http://ex.org">
      <xs:element name="Example" type="xs:int" vc:typeAvailable="xs:int"/>
      <xs:element name="Example" type="my:undefinedType" vc:typeAvailable="my:undefinedType"/>
    </xs:schema>"#;
    let v11 = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    assert!(
        crate::support::compile_str_with_options(schema, |_| None, &v11).is_ok(),
        "the vc-excluded duplicate must be pruned, leaving one Example"
    );
}

#[test]
fn schema_id_uniqueness_skips_excluded_subtrees_and_reports_once() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let v11 = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    let schema = |guard: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:vc="http://www.w3.org/2007/XMLSchema-versioning">
          <xs:element name="a" type="xs:string" id="dup"/>
          <xs:element name="b" type="xs:string" id="dup"{guard}/>
        </xs:schema>"#
        )
    };
    let excluded = schema(r#" vc:minVersion="2.0""#);
    assert!(
        crate::support::compile_str_with_options(&excluded, |_| None, &v11).is_ok(),
        "the excluded declaration's id is not part of the schema"
    );
    let error = crate::support::compile_str_with_options(&schema(""), |_| None, &v11)
        .map(|_| ())
        .unwrap_err()
        .to_string();
    assert_eq!(error.matches("duplicate").count(), 1, "{error}");
    assert!(error.contains(r#"duplicate id "dup""#), "{error}");
}

#[test]
fn chameleon_include_absorbs_refs_and_xpath_target_namespace() {
    // A chameleon include (no targetNamespace of its own) absorbs its no-namespace components into
    // the including namespace: an unprefixed ref="temp" resolves to the absorbed namespace, and an
    // assert's xpathDefaultNamespace="##targetNamespace" resolves to it too, so the XPath matches
    // the instance elements (XSTS saxonData/Assert/assert020, assert021).
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        targetNamespace="http://a.ns/" xmlns:t="http://a.ns/" elementFormDefault="qualified">
      <xs:include schemaLocation="inc.xsd"/>
      <xs:element name="doc"><xs:complexType><xs:sequence>
        <xs:element ref="t:temp" minOccurs="0" maxOccurs="unbounded"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let inc = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xpathDefaultNamespace="##targetNamespace" elementFormDefault="qualified">
      <xs:element name="temp"><xs:complexType><xs:sequence>
        <xs:element ref="temp" minOccurs="0" maxOccurs="unbounded"/>
      </xs:sequence>
      <xs:assert test="empty(temp/temp/temp)"/>
      </xs:complexType></xs:element>
    </xs:schema>"###;
    let opts = || SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    let resolve = |loc: &str| (loc == "inc.xsd").then(|| inc.to_string());
    // Two levels of nesting: empty(temp/temp/temp) is true at every temp -> valid.
    let ok_inst = r#"<doc xmlns="http://a.ns/"><temp><temp/></temp></doc>"#;
    assert!(compile_and_validate_configured(main, ok_inst, resolve, &opts()).is_ok());
    // Four nested temps: from the outermost, temp/temp/temp is non-empty -> the assert fails.
    let bad_inst =
        r#"<doc xmlns="http://a.ns/"><temp><temp><temp><temp/></temp></temp></temp></doc>"#;
    assert!(
        compile_and_validate_configured(main, bad_inst, resolve, &opts())
            .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn mutual_redefine_of_the_same_type_is_a_circular_derivation() {
    // A single xs:redefine of a type is fine, but a mutual redefine (A's c1 extends B's c1 which
    // extends A's c1) is a circular derivation and invalid; a redefine location cycle that
    // redefines *distinct* components is still valid (XSTS cyclicRedefine/s4_2_4si01, Schema_w3c/schU1).
    let a = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="n" xmlns:t="n">
      <xs:redefine schemaLocation="b.xsd">
        <xs:complexType name="c1"><xs:complexContent><xs:extension base="t:c1">
          <xs:sequence><xs:element name="x"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType>
      </xs:redefine>
      <xs:element name="root" type="t:c1"/>
    </xs:schema>"#;
    let b = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="n" xmlns:t="n">
      <xs:redefine schemaLocation="a.xsd">
        <xs:complexType name="c1"><xs:complexContent><xs:extension base="t:c1">
          <xs:sequence><xs:element name="y"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType>
      </xs:redefine>
    </xs:schema>"#;
    let resolve = move |loc: &str| match loc {
        "b.xsd" => Some(b.to_string()),
        "a.xsd" => Some(a.to_string()),
        _ => None,
    };
    assert!(crate::support::compile_str(a, resolve).is_err());
}

#[test]
fn redefine_of_an_unloadable_document_is_invalid() {
    // A redefine whose schemaLocation cannot be loaded has no original for its redefined components
    // to correspond to (XSD src-redefine; XSTS Additional_w3c/addB030).
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:redefine schemaLocation="missing.xsd">
        <xs:complexType name="t"><xs:complexContent><xs:extension base="t">
          <xs:sequence><xs:element name="e"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType>
      </xs:redefine>
      <xs:element name="root" type="t"/>
    </xs:schema>"#;
    assert!(crate::support::compile_str(main, |_| None).is_err());
}

#[test]
fn xs_assert_guarded_by_conditional_inclusion_is_pruned_under_xsd_1_0() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // An xs:assert guarded by vc:minVersion="1.1" or vc:facetAvailable="xs:assertion" is pruned by
    // an XSD 1.0 processor, so it is not evaluated; under XSD 1.1 it applies (XSTS VC/vc001, vc024).
    for guard in [
        r#"vc:minVersion="1.1""#,
        r#"vc:facetAvailable="xs:assertion""#,
    ] {
        let schema = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                 xmlns:vc="http://www.w3.org/2007/XMLSchema-versioning">
              <xs:element name="temp"><xs:complexType>
                <xs:attribute name="x" use="required"/>
                <xs:assert test="@x &gt; 300" {guard}/>
              </xs:complexType></xs:element>
            </xs:schema>"#
        );
        let inst = r#"<temp x="204"/>"#;
        // XSD 1.0: the assert is pruned -> valid.
        let v10 = SchemaOptions::default().with_version(SchemaVersion::Xsd10);
        assert!(
            compile_and_validate_configured(&schema, inst, |_| None, &v10).is_ok(),
            "1.0 should prune {guard}"
        );
        // XSD 1.1: the assert applies and 204 is not > 300 -> invalid.
        let v11 = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
        assert!(
            compile_and_validate_configured(&schema, inst, |_| None, &v11)
                .is_err_and(crate::support::is_invalid_instance),
            "1.1 should apply {guard}"
        );
    }
}

#[test]
fn override_child_that_overrides_nothing_is_ignored() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // XSD 1.1 §4.2.5: an xs:override child that does not override a same-kind, same-named component
    // in the target schema is ignored, so a reference to it is a dangling reference and the schema
    // is invalid (XSTS Override/over026).
    let target = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="para" type="xs:date"/>
    </xs:schema>"#;
    // The override redefines `para` (which exists) but also declares `zonedDate` (which the target
    // lacks); `zonedDate` is ignored, so `type="zonedDate"` is a dangling reference -> invalid.
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:override schemaLocation="t.xsd">
        <xs:element name="para" type="zonedDate"/>
        <xs:simpleType name="zonedDate"><xs:restriction base="xs:date"/></xs:simpleType>
      </xs:override>
    </xs:schema>"#;
    let resolve = move |loc: &str| (loc == "t.xsd").then(|| target.to_string());
    let opts = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    assert!(crate::support::compile_str_with_options(main, resolve, &opts).is_err());

    // When the override child DOES override an existing component, the schema is valid.
    let target2 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="para" type="xs:date"/>
      <xs:simpleType name="zonedDate"><xs:restriction base="xs:string"/></xs:simpleType>
    </xs:schema>"#;
    let resolve2 = move |loc: &str| (loc == "t.xsd").then(|| target2.to_string());
    assert!(crate::support::compile_str_with_options(main, resolve2, &opts).is_ok());
}

/// A self-referencing model-group redefinition that re-adds an element already present in the
/// original produces a duplicate branch in the combined choice — a non-deterministic content model
/// (XSTS Schema_w3c/schN10). Adding only *new* branch names via the self-reference is valid (schN11).
#[test]
fn redefine_group_self_reference_may_not_duplicate_original_element() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    // The original group `g` is a choice of c21/c22.
    let orig = format!(
        r#"<xs:schema {ns}>
             <xs:group name="g"><xs:choice>
               <xs:element name="c21" type="xs:int"/>
               <xs:element name="c22" type="xs:int"/>
             </xs:choice></xs:group>
           </xs:schema>"#
    );
    // Redefine that re-adds c21 (already in the original) beside the self-reference → duplicate.
    let dup = format!(
        r#"<xs:schema {ns}>
             <xs:redefine schemaLocation="orig.xsd">
               <xs:group name="g"><xs:choice>
                 <xs:group ref="g"/>
                 <xs:element name="c21" type="xs:int"/>
                 <xs:element name="c99" type="xs:int"/>
               </xs:choice></xs:group>
             </xs:redefine>
           </xs:schema>"#
    );
    assert!(
        crate::support::compile_str(&dup, |loc: &str| (loc == "orig.xsd").then(|| orig.clone()))
            .is_err()
    );
    // A redefine that only adds genuinely new branch names is valid.
    let ok = format!(
        r#"<xs:schema {ns}>
             <xs:redefine schemaLocation="orig.xsd">
               <xs:group name="g"><xs:choice>
                 <xs:group ref="g"/>
                 <xs:element name="c23" type="xs:int"/>
                 <xs:element name="c24" type="xs:int"/>
               </xs:choice></xs:group>
             </xs:redefine>
           </xs:schema>"#
    );
    assert!(
        crate::support::compile_str(&ok, |loc: &str| (loc == "orig.xsd").then(|| orig.clone()))
            .is_ok()
    );
}

/// An `xs:import` without a `namespace` attribute (importing no-namespace components) requires the
/// enclosing schema to have a `targetNamespace` (XSD src-import.1.2; XSTS Additional_w3c/addB008).
#[test]
fn namespaceless_import_requires_enclosing_target_namespace() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    // No enclosing targetNamespace + namespace-absent import => invalid.
    assert!(crate::support::compile_str(format!(
        r#"<xs:schema {ns}><xs:import schemaLocation="x.xsd"/><xs:element name="e"/></xs:schema>"#
    ), |_| None)
    .is_err());
    // An enclosing targetNamespace makes it legal.
    assert!(crate::support::compile_str(format!(
        r#"<xs:schema {ns} targetNamespace="urn:t"><xs:import schemaLocation="x.xsd"/><xs:element name="e"/></xs:schema>"#
    ), |_| None)
    .is_ok());
}

/// A redefined attributeGroup without a self-reference must be a restriction of the original, so it
/// may not introduce attributes — including ones pulled in via an `attributeGroup` reference
/// (XSTS AttributeGroup_w3c/attgC028).
#[test]
fn redefined_attribute_group_may_not_add_attributes_via_ref() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let orig = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:attributeGroup name="foo"><xs:attribute name="a" type="xs:string"/></xs:attributeGroup></xs:schema>"#;
    // Redefinition (no self-ref) pulls in `car`'s attributes, which are absent from the original.
    let adds = format!(
        r#"<xs:schema {ns}>
             <xs:redefine schemaLocation="orig.xsd">
               <xs:attributeGroup name="foo"><xs:attributeGroup ref="car"/></xs:attributeGroup>
             </xs:redefine>
             <xs:attributeGroup name="car"><xs:attribute name="b" type="xs:int"/></xs:attributeGroup>
           </xs:schema>"#
    );
    assert!(
        crate::support::compile_str(&adds, |loc: &str| (loc == "orig.xsd")
            .then(|| orig.to_string()))
        .is_err()
    );
    // A restriction that only keeps a subset of the original's attributes is fine.
    let restricts = format!(
        r#"<xs:schema {ns}>
             <xs:redefine schemaLocation="orig.xsd">
               <xs:attributeGroup name="foo"><xs:attribute name="a" type="xs:string"/></xs:attributeGroup>
             </xs:redefine>
           </xs:schema>"#
    );
    assert!(
        crate::support::compile_str(&restricts, |loc: &str| (loc == "orig.xsd")
            .then(|| orig.to_string()))
        .is_ok()
    );
}

/// A duplicate attribute that only appears once a *redefined* attribute group's self-reference is
/// expanded to the original definition must still be detected (XSTS Attribute_w3c/attQ011, attQ017):
/// here `g` (redefine of `red`) contributes `a`, and the using group also references `a` directly.
#[test]
fn duplicate_attribute_through_redefined_group_is_detected() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let orig = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:attributeGroup name="red"><xs:attribute name="a" type="xs:string"/></xs:attributeGroup></xs:schema>"#;
    // `use` group references attribute `a` directly and via the redefined `red` (= original `a`).
    let dup = format!(
        r#"<xs:schema {ns}>
             <xs:redefine schemaLocation="orig.xsd">
               <xs:attributeGroup name="red"><xs:attributeGroup ref="red"/></xs:attributeGroup>
             </xs:redefine>
             <xs:attribute name="a" type="xs:string"/>
             <xs:attributeGroup name="use"><xs:attribute ref="a"/><xs:attributeGroup ref="red"/></xs:attributeGroup>
             <xs:complexType name="ct"><xs:attributeGroup ref="use"/></xs:complexType>
           </xs:schema>"#
    );
    assert!(
        crate::support::compile_str(&dup, |loc: &str| (loc == "orig.xsd")
            .then(|| orig.to_string()))
        .is_err()
    );
    // Positive control: removing the duplicate direct reference makes the redefine legal.
    let ok = dup.replace(r#"<xs:attribute ref="a"/>"#, "");
    assert!(
        crate::support::compile_str(&ok, |loc: &str| (loc == "orig.xsd")
            .then(|| orig.to_string()))
        .is_ok()
    );
}

/// A no-self-reference attributeGroup redefinition must preserve an original attribute's `fixed`
/// value constraint; changing `fixed` to `default` (or a different fixed value) is a widening, not a
/// restriction (XSTS Schema_w3c/schM10).
#[test]
fn redefined_attribute_group_must_preserve_fixed_value() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let orig = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:attributeGroup name="g"><xs:attribute name="a" type="xs:string" fixed="abc"/></xs:attributeGroup></xs:schema>"#;
    let redefine = |a2: &str| {
        format!(
            r#"<xs:schema {ns}>
                 <xs:redefine schemaLocation="o.xsd">
                   <xs:attributeGroup name="g"><xs:attribute name="a" type="xs:string" {a2}/></xs:attributeGroup>
                 </xs:redefine>
               </xs:schema>"#
        )
    };
    let compile = |a2: &str| {
        crate::support::compile_str(&redefine(a2), |loc: &str| {
            (loc == "o.xsd").then(|| orig.to_string())
        })
    };
    // Changing fixed="abc" to default="abc" is invalid; keeping fixed="abc" is valid.
    assert!(compile(r#"default="abc""#).is_err());
    assert!(compile(r#"fixed="xyz""#).is_err());
    assert!(compile(r#"fixed="abc""#).is_ok());
}

/// A local element declared inside an imported type lives in *that* schema's namespace, so a
/// complexContent restriction whose local element is in a different namespace than the base's does
/// not satisfy NameAndTypeOK and is invalid (XSTS Particles_w3c/particlesIc002, particlesIc004).
#[test]
fn imported_base_local_element_namespace_is_its_own_schema() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let imp = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:imp">
                   <xs:complexType name="base"><xs:sequence><xs:element name="e"/></xs:sequence></xs:complexType>
                 </xs:schema>"#;
    // Deriving schema is qualified, so its local `e` is in urn:main — a different namespace than the
    // base's unqualified `e`, so the restriction is invalid.
    let main = format!(
        r#"<xs:schema {ns} targetNamespace="urn:main" xmlns:imp="urn:imp" elementFormDefault="qualified">
             <xs:import namespace="urn:imp" schemaLocation="imp.xsd"/>
             <xs:complexType name="d"><xs:complexContent>
               <xs:restriction base="imp:base"><xs:sequence><xs:element name="e"/></xs:sequence></xs:restriction>
             </xs:complexContent></xs:complexType>
           </xs:schema>"#
    );
    assert!(
        crate::support::compile_str(&main, |loc: &str| (loc == "imp.xsd")
            .then(|| imp.to_string()))
        .is_err()
    );
    // Without `elementFormDefault`, the local `e` matches the base and the restriction is valid.
    let ok = main.replace(r#" elementFormDefault="qualified""#, "");
    assert!(
        crate::support::compile_str(&ok, |loc: &str| (loc == "imp.xsd").then(|| imp.to_string()))
            .is_ok()
    );
}

/// Two imported schema documents contributing the *same* named component to the *same*
/// targetNamespace are a conflict (XSD sch-props-correct; XSTS Schema_w3c/schG6). A circular
/// reference back to a document (loaded twice) is the same component and must *not* be flagged.
#[test]
fn conflicting_same_namespace_imports_are_rejected() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let main = format!(
        r#"<xs:schema {ns} targetNamespace="urn:main" xmlns:imp="urn:imp">
             <xs:import namespace="urn:imp" schemaLocation="b.xsd"/>
             <xs:import namespace="urn:imp" schemaLocation="c.xsd"/>
             <xs:element name="e" type="imp:t"/>
           </xs:schema>"#
    );
    // b.xsd and c.xsd both define complexType `t` in urn:imp with *different* content => conflict.
    let b = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:imp"><xs:complexType name="t"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType></xs:schema>"#;
    let c = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:imp"><xs:complexType name="t"><xs:sequence><xs:element name="b" type="xs:int"/></xs:sequence></xs:complexType></xs:schema>"#;
    let resolver = |loc: &str| match loc {
        "b.xsd" => Some(b.to_string()),
        "c.xsd" => Some(c.to_string()),
        _ => None,
    };
    assert!(crate::support::compile_str(&main, resolver).is_err());

    // A circular import (the imported document imports the main back by name) loads the main twice
    // but must remain valid — the reload is the same document, not a duplicate.
    let cyc_main = format!(
        r#"<xs:schema {ns} targetNamespace="urn:m" xmlns:i="urn:i">
             <xs:import namespace="urn:i" schemaLocation="i.xsd"/>
             <xs:complexType name="A"><xs:sequence/></xs:complexType>
           </xs:schema>"#
    );
    let imp = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:i" xmlns:m="urn:m"><xs:import namespace="urn:m" schemaLocation="m.xsd"/><xs:element name="a" type="m:A"/></xs:schema>"#;
    let cyc_resolver = |loc: &str| match loc {
        "i.xsd" => Some(imp.to_string()),
        "m.xsd" => Some(cyc_main.clone()),
        _ => None,
    };
    assert!(crate::support::compile_str(&cyc_main, cyc_resolver).is_ok());
}

/// An xs:include must resolve (when the resolver returns text) to a well-formed schema whose
/// targetNamespace matches the including schema or is absent (chameleon) (XSTS Schema_w3c/schB4,schC2).
#[test]
fn include_target_and_namespace_rules() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:a">
        <xs:include schemaLocation="dep.xsd"/></xs:schema>"#;
    // Target is not well-formed / not a schema.
    assert!(crate::support::compile_str(main, |_| Some("<notwf".to_string())).is_err());
    assert!(crate::support::compile_str(main, |_| Some("<other/>".to_string())).is_err());
    // Target has a different targetNamespace.
    assert!(crate::support::compile_str(main, |_| Some(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:b"><xs:element name="e"/></xs:schema>"#.to_string()
    )).is_err());
    // Matching targetNamespace, and chameleon (absent), are both fine.
    assert!(crate::support::compile_str(main, |_| Some(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:a"><xs:element name="e"/></xs:schema>"#.to_string()
    )).is_ok());
    assert!(crate::support::compile_str(main, |_| Some(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e"/></xs:schema>"#.to_string()
    )).is_ok());
    // Unresolvable target (resolver returns None) is left alone.
    assert!(crate::support::compile_str(main, |_| None).is_ok());
}

/// A resolvable xs:import's targetNamespace must match the import's 'namespace' attribute (XSTS
/// Schema_w3c/schE5,schE6).
#[test]
fn import_namespace_must_match_target() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let main = &format!(
        r#"<xs:schema {ns} targetNamespace="ns-a"><xs:import namespace="foo" schemaLocation="x.xsd"/></xs:schema>"#
    );
    // Imported doc's targetNamespace ("bar") disagrees with the import's namespace ("foo").
    assert!(
        crate::support::compile_str(main, |_| Some(format!(
            r#"<xs:schema {ns} targetNamespace="bar"/>"#
        )))
        .is_err()
    );
    // No-namespace import but the imported doc has a targetNamespace.
    let main2 = &format!(
        r#"<xs:schema {ns} targetNamespace="ns-a"><xs:import schemaLocation="x.xsd"/></xs:schema>"#
    );
    assert!(
        crate::support::compile_str(main2, |_| Some(format!(
            r#"<xs:schema {ns} targetNamespace="bar"/>"#
        )))
        .is_err()
    );
    // Matching namespaces resolve cleanly.
    assert!(
        crate::support::compile_str(main, |_| Some(format!(
            r#"<xs:schema {ns} targetNamespace="foo"/>"#
        )))
        .is_ok()
    );
}

/// A type redefined in xs:redefine must derive from itself, and a redefined group's self-reference
/// must have occurrence 1 (XSTS Schema_w3c/schK2,schR3).
#[test]
fn redefine_self_derivation_rules() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    // A redefined complexType whose base is a different type.
    let main = format!(
        r#"<xs:schema {ns}><xs:redefine schemaLocation="b.xsd"><xs:complexType name="ct"><xs:complexContent><xs:restriction base="other"><xs:sequence/></xs:restriction></xs:complexContent></xs:complexType></xs:redefine></xs:schema>"#
    );
    assert!(crate::support::compile_str(&main, |_| Some(format!(r#"<xs:schema {ns}><xs:complexType name="ct"><xs:sequence/></xs:complexType><xs:complexType name="other"><xs:sequence/></xs:complexType></xs:schema>"#))).is_err());
    // A redefined complexType deriving from itself is valid.
    let ok = format!(
        r#"<xs:schema {ns}><xs:redefine schemaLocation="b.xsd"><xs:complexType name="ct"><xs:complexContent><xs:restriction base="ct"><xs:sequence/></xs:restriction></xs:complexContent></xs:complexType></xs:redefine></xs:schema>"#
    );
    assert!(crate::support::compile_str(&ok, |_| Some(format!(r#"<xs:schema {ns}><xs:complexType name="ct"><xs:sequence/></xs:complexType></xs:schema>"#))).is_ok());
    // A redefined group self-reference with minOccurs=0.
    let grp = format!(
        r#"<xs:schema {ns}><xs:redefine schemaLocation="b.xsd"><xs:group name="g"><xs:sequence><xs:element name="e"/><xs:group ref="g" minOccurs="0"/></xs:sequence></xs:group></xs:redefine></xs:schema>"#
    );
    assert!(crate::support::compile_str(&grp, |_| Some(format!(r#"<xs:schema {ns}><xs:group name="g"><xs:sequence><xs:element name="e"/></xs:sequence></xs:group></xs:schema>"#))).is_err());
}

/// A redefined attributeGroup may not introduce an attribute absent from the original (cross-file
/// comparison via the multi-document engine) (XSTS Schema_w3c/schM3).
#[test]
fn redefine_attribute_group_may_not_add() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let orig = format!(
        r#"<xs:schema {ns}><xs:attributeGroup name="g"><xs:attribute name="a"/><xs:attribute name="b"/></xs:attributeGroup></xs:schema>"#
    );
    // Redefine adds attribute "c" (a superset) without referencing the original.
    let bad = format!(
        r#"<xs:schema {ns}><xs:redefine schemaLocation="o.xsd"><xs:attributeGroup name="g"><xs:attribute name="a"/><xs:attribute name="b"/><xs:attribute name="c"/></xs:attributeGroup></xs:redefine></xs:schema>"#
    );
    assert!(crate::support::compile_str(&bad, |_| Some(orig.clone())).is_err());
    // Redefine narrowing to a subset is valid.
    let ok = format!(
        r#"<xs:schema {ns}><xs:redefine schemaLocation="o.xsd"><xs:attributeGroup name="g"><xs:attribute name="a"/></xs:attributeGroup></xs:redefine></xs:schema>"#
    );
    assert!(crate::support::compile_str(&ok, |_| Some(orig.clone())).is_ok());
    // Adding via a self-reference (the redefine extension idiom) stays valid.
    let selfref = format!(
        r#"<xs:schema {ns}><xs:redefine schemaLocation="o.xsd"><xs:attributeGroup name="g"><xs:attributeGroup ref="g"/><xs:attribute name="c"/></xs:attributeGroup></xs:redefine></xs:schema>"#
    );
    assert!(crate::support::compile_str(&selfref, |_| Some(orig.clone())).is_ok());
}

/// An unprefixed reference resolves in the default namespace; when that is not the schema's target
/// namespace, the referenced component does not exist (XSTS suntest/xsd013, xsd015, xsd018).
#[test]
fn reference_namespace_must_match() {
    let xsd = "http://www.w3.org/2001/XMLSchema";
    // Default namespace is the XSD namespace, so `type="abc"` refers to xsd:abc (undefined).
    let bad = format!(
        r#"<schema xmlns="{xsd}" targetNamespace="foo" xmlns:foo="foo"><complexType name="abc"/><element name="root" type="abc"/></schema>"#
    );
    assert!(crate::support::compile_str(&bad, |_| None).is_err());
    // Prefixing the reference into the target namespace resolves correctly.
    let good = format!(
        r#"<schema xmlns="{xsd}" targetNamespace="foo" xmlns:foo="foo"><complexType name="abc"/><element name="root" type="foo:abc"/></schema>"#
    );
    assert!(crate::support::compile_str(&good, |_| None).is_ok());
}

/// A resolved xs:import target that is not well-formed XML or not an xs:schema makes the importing
/// schema invalid (XSTS Schema_w3c/schE5, schE6).
#[test]
fn import_target_must_be_a_schema() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let main = format!(
        r#"<xs:schema {ns} targetNamespace="a"><xs:import namespace="foo" schemaLocation="b.xsd"/></xs:schema>"#
    );
    // A malformed import cannot be supplied as a DOM: its parse error belongs to the caller.
    let parse_error = ReadOnlyDocument::parse(StringEventReader::from_str("<notwf"))
        .expect_err("malformed imported XML must fail before provision");
    assert!(parse_error.is_unexpected_eof(), "{parse_error}");
    // A missing optional import is different from a failed caller parse.
    assert!(crate::support::compile_str(&main, |_| None).is_ok());
    // A well-formed non-schema import target is invalid.
    assert!(crate::support::compile_str(&main, |_| Some("<notschema/>".to_string())).is_err());
    // A proper imported schema in the declared namespace is valid.
    assert!(
        crate::support::compile_str(&main, |_| Some(format!(
            r#"<xs:schema {ns} targetNamespace="foo"><xs:element name="e"/></xs:schema>"#
        )))
        .is_ok()
    );
}

/// A redefined model group without a self-reference must be a valid restriction of the original
/// group in the redefined document (XSTS Schema_w3c/schL1). A degenerate empty original is exempt.
#[test]
fn redefine_group_must_restrict_original() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    // Original group requires three elements; redefinition drops one -> not a valid restriction.
    let orig = format!(
        r#"<xs:schema {ns}><xs:group name="g"><xs:sequence><xs:element name="a"/><xs:element name="b"/><xs:element name="c"/></xs:sequence></xs:group></xs:schema>"#
    );
    let bad = format!(
        r#"<xs:schema {ns}><xs:redefine schemaLocation="o.xsd"><xs:group name="g"><xs:sequence><xs:element name="a"/><xs:element name="c"/></xs:sequence></xs:group></xs:redefine></xs:schema>"#
    );
    assert!(crate::support::compile_str(&bad, |_| Some(orig.clone())).is_err());
    // Narrowing occurrence (a valid restriction) is accepted.
    let orig2 = format!(
        r#"<xs:schema {ns}><xs:group name="g"><xs:sequence><xs:element name="a" maxOccurs="3"/></xs:sequence></xs:group></xs:schema>"#
    );
    let ok = format!(
        r#"<xs:schema {ns}><xs:redefine schemaLocation="o.xsd"><xs:group name="g"><xs:sequence><xs:element name="a" maxOccurs="2"/></xs:sequence></xs:group></xs:redefine></xs:schema>"#
    );
    assert!(crate::support::compile_str(&ok, |_| Some(orig2.clone())).is_ok());
}

/// A redefined attributeGroup may not change a same-named attribute to an incompatible type (XSTS
/// Schema_w3c/schM4).
#[test]
fn redefine_attribute_group_type_compatible() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let orig = format!(
        r#"<xs:schema {ns}><xs:attributeGroup name="g"><xs:attribute name="a" type="xs:boolean"/></xs:attributeGroup></xs:schema>"#
    );
    // Changing a's type from boolean to int (not a restriction) is invalid.
    let bad = format!(
        r#"<xs:schema {ns}><xs:redefine schemaLocation="o.xsd"><xs:attributeGroup name="g"><xs:attribute name="a" type="xs:int"/></xs:attributeGroup></xs:redefine></xs:schema>"#
    );
    assert!(crate::support::compile_str(&bad, |_| Some(orig.clone())).is_err());
    // Narrowing to a valid restriction (integer -> int) is accepted.
    let orig2 = format!(
        r#"<xs:schema {ns}><xs:attributeGroup name="g"><xs:attribute name="a" type="xs:integer"/></xs:attributeGroup></xs:schema>"#
    );
    let ok = format!(
        r#"<xs:schema {ns}><xs:redefine schemaLocation="o.xsd"><xs:attributeGroup name="g"><xs:attribute name="a" type="xs:int"/></xs:attributeGroup></xs:redefine></xs:schema>"#
    );
    assert!(crate::support::compile_str(&ok, |_| Some(orig2.clone())).is_ok());
}

/// A QName reference to a namespace that is neither the target namespace nor an imported namespace
/// is undeclared, even when other imports are present (XSTS Schema_w3c/schZ011).
#[test]
fn reference_to_unimported_namespace() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    // Imports a and b (with schemaLocation), but references d:d in the un-imported namespace "d".
    let main = format!(
        r#"<xs:schema {ns} xmlns:a="a" xmlns:d="d"><xs:import namespace="a" schemaLocation="a.xsd"/><xs:simpleType name="st"><xs:restriction base="d:d"/></xs:simpleType></xs:schema>"#
    );
    let a = format!(
        r#"<xs:schema {ns} targetNamespace="a"><xs:simpleType name="x"><xs:restriction base="xs:string"/></xs:simpleType></xs:schema>"#
    );
    assert!(crate::support::compile_str(&main, |_| Some(a.clone())).is_err());
    // Referencing the imported namespace resolves.
    let good = format!(
        r#"<xs:schema {ns} xmlns:a="a"><xs:import namespace="a" schemaLocation="a.xsd"/><xs:element name="e" type="a:x"/></xs:schema>"#
    );
    assert!(crate::support::compile_str(&good, |_| Some(a.clone())).is_ok());
}

/// A redefined attributeGroup (restriction, no self-reference) may not drop a required attribute of
/// the original (XSTS AttributeGroup_w3c/attgZ002).
#[test]
fn redefine_attribute_group_keeps_required() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let orig = format!(
        r#"<xs:schema {ns}><xs:attributeGroup name="g"><xs:attribute name="a" type="xs:int"/><xs:attribute name="b" type="xs:string" use="required"/></xs:attributeGroup></xs:schema>"#
    );
    // Redefinition drops required attribute b -> invalid.
    let bad = format!(
        r#"<xs:schema {ns}><xs:redefine schemaLocation="o.xsd"><xs:attributeGroup name="g"><xs:attribute name="a" type="xs:int"/></xs:attributeGroup></xs:redefine></xs:schema>"#
    );
    assert!(crate::support::compile_str(&bad, |_| Some(orig.clone())).is_err());
    // Keeping the required attribute (dropping only the optional one) is valid.
    let ok = format!(
        r#"<xs:schema {ns}><xs:redefine schemaLocation="o.xsd"><xs:attributeGroup name="g"><xs:attribute name="b" type="xs:string" use="required"/></xs:attributeGroup></xs:redefine></xs:schema>"#
    );
    assert!(crate::support::compile_str(&ok, |_| Some(orig.clone())).is_ok());
}

/// A single xs:redefine may not redefine the same component twice, and an xs:import namespace must
/// not be empty (XSTS Schema_w3c/schT2, schZ014).
#[test]
fn redefine_twice_and_empty_import_namespace() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    // Redefining b-g twice in one redefine is invalid.
    let orig = format!(
        r#"<xs:schema {ns}><xs:attributeGroup name="g"><xs:attribute name="a"/></xs:attributeGroup></xs:schema>"#
    );
    let bad = format!(
        r#"<xs:schema {ns}><xs:redefine schemaLocation="o.xsd"><xs:attributeGroup name="g"><xs:attribute name="a"/></xs:attributeGroup><xs:attributeGroup name="g"><xs:attribute name="a"/></xs:attributeGroup></xs:redefine></xs:schema>"#
    );
    assert!(crate::support::compile_str(&bad, |_| Some(orig.clone())).is_err());
    // An empty import namespace is invalid.
    assert!(
        crate::support::compile_str(
            format!(r#"<xs:schema {ns}><xs:import namespace=""/></xs:schema>"#),
            |_| None
        )
        .is_err()
    );
    // A non-empty import namespace is fine.
    assert!(
        crate::support::compile_str(
            format!(r#"<xs:schema {ns}><xs:import namespace="urn:x"/></xs:schema>"#),
            |_| None
        )
        .is_ok()
    );
}

/// A redefined type must derive from itself in the *same namespace*: restricting a same-named type
/// from an imported namespace is not self-derivation (XSTS Schema_w3c/schQ4).
#[test]
fn redefine_type_self_derivation_namespace() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let orig = format!(
        r#"<xs:schema {ns} targetNamespace="a"><xs:complexType name="ct"><xs:sequence><xs:element name="x"/></xs:sequence></xs:complexType></xs:schema>"#
    );
    let imp = format!(
        r#"<xs:schema {ns} targetNamespace="foo"><xs:complexType name="ct"><xs:sequence><xs:element name="y"/></xs:sequence></xs:complexType></xs:schema>"#
    );
    // Redefine ct restricting foo:ct (imported) instead of itself -> invalid.
    let bad = format!(
        r#"<xs:schema {ns} targetNamespace="a" xmlns:foo="foo"><xs:import namespace="foo" schemaLocation="i.xsd"/><xs:redefine schemaLocation="o.xsd"><xs:complexType name="ct"><xs:complexContent><xs:restriction base="foo:ct"><xs:sequence><xs:element name="x"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType></xs:redefine></xs:schema>"#
    );
    assert!(
        crate::support::compile_str(&bad, |l| if l == "i.xsd" {
            Some(imp.clone())
        } else {
            Some(orig.clone())
        })
        .is_err()
    );
}

#[test]
fn redefine_of_nonexistent_component_is_invalid() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    // The redefined document defines attributeGroup "b-g2" only.
    let orig = format!(
        r#"<xs:schema {ns} targetNamespace="a"><xs:attributeGroup name="b-g2"><xs:attribute name="att1"/></xs:attributeGroup></xs:schema>"#
    );
    // Redefining a differently-named attributeGroup "notExist" has no counterpart -> invalid
    // (XSTS Schema_w3c/schT1).
    let bad = format!(
        r#"<xs:schema {ns} targetNamespace="a"><xs:redefine schemaLocation="o.xsd"><xs:attributeGroup name="notExist"><xs:attribute name="att1" type="xs:int"/></xs:attributeGroup></xs:redefine></xs:schema>"#
    );
    assert!(crate::support::compile_str(&bad, |_| Some(orig.clone())).is_err());
    // A redefinition of a component the redefined document DOES define stays valid.
    let good = format!(
        r#"<xs:schema {ns} targetNamespace="a" xmlns="a"><xs:redefine schemaLocation="o.xsd"><xs:attributeGroup name="b-g2"><xs:attributeGroup ref="b-g2"/><xs:attribute name="att2" type="xs:int"/></xs:attributeGroup></xs:redefine></xs:schema>"#
    );
    assert!(crate::support::compile_str(&good, |_| Some(orig.clone())).is_ok());
}

/// A redefined model group without a self-reference must be a valid restriction of the original even
/// when the schema has imports: changing an element's type incompatibly (int -> string) is invalid
/// (XSTS Schema_w3c/schN6,schN7,schN12 — the imports_present bail was too broad).
#[test]
fn redefine_type_incompatible_restriction_runs_with_imports() {
    let ns = "xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"";
    let base = format!(
        "<xs:schema {ns} targetNamespace=\"urn:m\"><xs:group name=\"g\"><xs:sequence><xs:element name=\"e\" type=\"xs:int\"/></xs:sequence></xs:group></xs:schema>"
    );
    let other = format!("<xs:schema {ns} targetNamespace=\"urn:other\"/>");
    let main = |etype: &str| {
        format!(
            "<xs:schema {ns} targetNamespace=\"urn:m\"><xs:import namespace=\"urn:other\" schemaLocation=\"other.xsd\"/><xs:redefine schemaLocation=\"base.xsd\"><xs:group name=\"g\"><xs:sequence><xs:element name=\"e\" type=\"xs:{etype}\"/></xs:sequence></xs:group></xs:redefine></xs:schema>"
        )
    };
    let resolver = |loc: &str| match loc {
        "base.xsd" => Some(base.clone()),
        "other.xsd" => Some(other.clone()),
        _ => None,
    };
    // int -> string is not a valid restriction, even with the import present.
    assert!(crate::support::compile_str(main("string"), resolver).is_err());
    // int -> int (identity) is a valid restriction.
    assert!(crate::support::compile_str(main("int"), resolver).is_ok());
}

/// Imports are not transitive: a document may reference only namespaces it *directly* imports. If A
/// imports B and B imports C, A may not reference C's components (XSD src-resolve; XSTS
/// Schema_w3c/schZ004, schG9).
#[test]
fn imports_are_not_transitive() {
    let c = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:c">
        <xs:complexType name="ctc"><xs:sequence/></xs:complexType></xs:schema>"#;
    let b = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:b">
        <xs:import namespace="urn:c" schemaLocation="c.xsd"/>
        <xs:complexType name="ctb"><xs:sequence/></xs:complexType></xs:schema>"#;
    let resolve = |loc: &str| match loc {
        "b.xsd" => Some(b.to_string()),
        "c.xsd" => Some(c.to_string()),
        _ => None,
    };
    // A imports only B, then references C:ctc (declared in C, which only B imports) -> invalid.
    let main_bad = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:b="urn:b" xmlns:c="urn:c" targetNamespace="urn:a">
        <xs:import namespace="urn:b" schemaLocation="b.xsd"/>
        <xs:element name="e" type="c:ctc"/></xs:schema>"#;
    assert!(crate::support::compile_str(main_bad, resolve).is_err());
    // Referencing B:ctb (directly imported) is fine.
    let main_ok = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:b="urn:b" targetNamespace="urn:a">
        <xs:import namespace="urn:b" schemaLocation="b.xsd"/>
        <xs:element name="e" type="b:ctb"/></xs:schema>"#;
    assert!(crate::support::compile_str(main_ok, resolve).is_ok());
}

#[test]
fn missing_include_and_no_namespace_lookup_remain_distinct() {
    let include = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:include schemaLocation="missing.xsd"/>
    </xs:schema>"#;
    assert!(
        crate::support::compile_str(include, |_| None).is_ok(),
        "an unresolved include is an optional hint"
    );

    let local = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    let compiled = crate::support::compile_str(local, |_| None).unwrap();
    assert!(
        compiled
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                "<root/>"
            )))
            .is_ok()
    );
    assert!(
        compiled
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                "<other/>"
            )))
            .is_err()
    );
}

const DANGLING_REF_SCHEMA: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:import namespace="urn:unrelated"/>
  <xs:complexType name="T"><xs:sequence>
    <xs:element ref="doesNotExist"/>
  </xs:sequence></xs:complexType>
  <xs:element name="v" type="T"/>
</xs:schema>"#;

#[test]
fn dangling_ref_is_reported_even_with_an_unrelated_import() {
    let result = crate::support::compile_str(DANGLING_REF_SCHEMA, |_| None);
    assert!(result.is_err(), "the ref is dangling");
}

#[test]
fn dangling_ref_does_not_silently_change_the_content_model() {
    use crate::support::ValidateLoadedDocument as _;
    let source = DANGLING_REF_SCHEMA.replace(
        "</xs:schema>",
        "<xs:element name='doesNotExist' type='xs:string'/></xs:schema>",
    );
    let schema = crate::support::compile_str(source, |_| None).unwrap();
    let document = |xml: &str| ReadOnlyDocument::parse(StringEventReader::from_str(xml));
    crate::support::invalid_findings(schema.validate_loaded_document(document("<v/>")));
    schema
        .validate_loaded_document(document("<v><doesNotExist/></v>"))
        .unwrap();
}

#[test]
fn missing_type_is_reported_even_with_an_unrelated_import() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:import namespace="urn:unrelated"/>
      <xs:element name="v" type="NoSuchType"/>
    </xs:schema>"#;
    assert!(crate::support::compile_str(xsd, |_| None).is_err());
}

#[test]
fn reference_into_a_genuinely_unloaded_namespace_is_lenient() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:o="urn:unrelated">
      <xs:import namespace="urn:unrelated"/>
      <xs:simpleType name="SomeImportedType"><xs:restriction base="xs:string"/></xs:simpleType>
      <xs:element name="known" type="SomeImportedType"/>
      <xs:element name="v" type="o:SomeImportedType" nillable="true"/>
    </xs:schema>"#;
    let schema = crate::support::compile_str(xsd, |_| None).unwrap();
    for (xml, valid) in [
        ("<known>resolved</known>", true),
        ("<v/>", false),
        ("<v>must not bind to the local namesake</v>", false),
        (
            r#"<v xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="true"/>"#,
            false,
        ),
        (
            r#"<v xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xs="http://www.w3.org/2001/XMLSchema" xsi:type="xs:string">override</v>"#,
            false,
        ),
    ] {
        let document = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
        assert_eq!(
            schema.validate(&document).unwrap().is_valid(),
            valid,
            "{xml}"
        );
    }
}

#[test]
fn unloaded_type_dependencies_compile_but_cannot_be_assessed_as_known_types() {
    for declaration in [
        r#"<xs:complexType name="Derived"><xs:complexContent><xs:extension base="o:Base"/></xs:complexContent></xs:complexType>
           <xs:element name="v" type="Derived" nillable="true"/>"#,
        r#"<xs:simpleType name="Derived"><xs:restriction base="o:string"/></xs:simpleType>
           <xs:element name="v" type="Derived" nillable="true"/>"#,
        r#"<xs:complexType name="Derived"><xs:simpleContent><xs:extension base="o:string"/></xs:simpleContent></xs:complexType>
           <xs:element name="v" type="Derived" nillable="true"/>"#,
        r#"<xs:simpleType name="Derived"><xs:list itemType="o:string"/></xs:simpleType>
           <xs:element name="v" type="Derived" nillable="true"/>"#,
        r#"<xs:simpleType name="Derived"><xs:union memberTypes="xs:string o:string"/></xs:simpleType>
           <xs:element name="v" type="Derived" nillable="true"/>"#,
        r#"<xs:element name="v" nillable="true"><xs:simpleType><xs:restriction base="o:string"/></xs:simpleType></xs:element>"#,
        r#"<xs:element name="v" nillable="true"><xs:complexType><xs:complexContent><xs:extension base="o:Base"/></xs:complexContent></xs:complexType></xs:element>"#,
    ] {
        let xsd = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:o="urn:unloaded">
          <xs:import namespace="urn:unloaded"/>
          <xs:complexType name="Base"/>
          {declaration}
        </xs:schema>"#
        );
        let schema = crate::support::compile_str(&xsd, |_| None).unwrap();
        for xml in [
            "<v/>",
            "<v>text</v>",
            r#"<v xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="true"/>"#,
        ] {
            let document = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
            assert!(
                !schema.validate(&document).unwrap().is_valid(),
                "{declaration}: {xml}"
            );
        }

        #[cfg(feature = "std")]
        assert!(
            matches!(
                crate::support::compile_streaming_str(&xsd, |_| None),
                Err(CompilationError::Streaming(_))
            ),
            "{declaration}"
        );
    }
}

#[test]
fn unloaded_attribute_types_do_not_bind_to_local_namesakes() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:o="urn:unloaded">
              <xs:import namespace="urn:unloaded"/>
              <xs:simpleType name="Code"><xs:restriction base="xs:string"/></xs:simpleType>
              <xs:element name="v"><xs:complexType><xs:attribute name="code" type="o:Code"/></xs:complexType></xs:element>
            </xs:schema>"#;
    let schema = crate::support::compile_str(xsd, |_| None).unwrap();
    for (xml, valid) in [
        ("<v/>", true),
        (r#"<v code="not assessed as local Code"/>"#, false),
    ] {
        let document = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
        assert_eq!(
            schema.validate(&document).unwrap().is_valid(),
            valid,
            "{xml}"
        );
    }
}

#[test]
fn complex_redefine_restriction_keeps_original_attribute_uses() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:redefine schemaLocation="base.xsd"><xs:complexType name="Record">
                <xs:complexContent><xs:restriction base="Record"><xs:sequence/></xs:restriction></xs:complexContent>
              </xs:complexType></xs:redefine>
              <xs:element name="v" type="Record"/>
            </xs:schema>"#;
    let original = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:complexType name="Record"><xs:attribute name="code" type="xs:int" use="required"/></xs:complexType>
            </xs:schema>"#;
    let schema = crate::support::compile_str(main, |_| Some(original.to_string())).unwrap();
    for (xml, valid) in [
        (r#"<v code="7"/>"#, true),
        ("<v/>", false),
        (r#"<v code="bad"/>"#, false),
    ] {
        let document = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
        assert_eq!(
            schema.validate(&document).unwrap().is_valid(),
            valid,
            "{xml}"
        );
    }
}

const SAME_NAMED_GROUPS_A: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
    xmlns:a="urn:a" xmlns:b="urn:b" targetNamespace="urn:a">
  <xs:import namespace="urn:b" schemaLocation="b.xsd"/>
  <xs:group name="g"><xs:sequence><xs:element name="left"/></xs:sequence></xs:group>
  <xs:attributeGroup name="ag"><xs:attribute name="left" use="required"/></xs:attributeGroup>
  <xs:element name="viaA"><xs:complexType>
    <xs:group ref="a:g"/><xs:attributeGroup ref="a:ag"/>
  </xs:complexType></xs:element>
  <xs:element name="viaB"><xs:complexType>
    <xs:group ref="b:g"/><xs:attributeGroup ref="b:ag"/>
  </xs:complexType></xs:element>
</xs:schema>"#;

const SAME_NAMED_GROUPS_B: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
    xmlns:a="urn:a" xmlns:b="urn:b" targetNamespace="urn:b">
  <xs:import namespace="urn:a"/>
  <xs:group name="g"><xs:sequence><xs:element name="right"/><xs:group ref="a:g"/></xs:sequence></xs:group>
  <xs:attributeGroup name="ag">
    <xs:attribute name="right" use="required"/><xs:attributeGroup ref="a:ag"/>
  </xs:attributeGroup>
</xs:schema>"#;

/// Group and attribute-group references resolve by expanded name: two namespaces may each declare
/// `g` and `ag`, and `b:g` may refer to `a:g` without forming a cycle (XSD src-resolve).
#[test]
fn same_named_groups_in_two_namespaces_resolve_by_expanded_name() {
    let schema = crate::support::compile_str(SAME_NAMED_GROUPS_A, |_| {
        Some(SAME_NAMED_GROUPS_B.to_string())
    })
    .unwrap();
    for (xml, valid) in [
        (r#"<a:viaA xmlns:a="urn:a" left="1"><left/></a:viaA>"#, true),
        (
            r#"<a:viaA xmlns:a="urn:a" right="1"><right/></a:viaA>"#,
            false,
        ),
        (
            r#"<a:viaA xmlns:a="urn:a" left="1"><right/></a:viaA>"#,
            false,
        ),
        (
            r#"<a:viaA xmlns:a="urn:a" right="1"><left/></a:viaA>"#,
            false,
        ),
        (
            r#"<a:viaB xmlns:a="urn:a" right="1" left="1"><right/><left/></a:viaB>"#,
            true,
        ),
        (
            r#"<a:viaB xmlns:a="urn:a" right="1"><right/><left/></a:viaB>"#,
            false,
        ),
        (
            r#"<a:viaB xmlns:a="urn:a" right="1" left="1"><right/></a:viaB>"#,
            false,
        ),
    ] {
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
        assert_eq!(schema.validate(&doc).unwrap().is_valid(), valid, "{xml}");
    }
}

/// A reference into a loaded namespace that does not declare the named group is dangling, even when
/// another namespace declares a group with that local name.
#[test]
fn a_group_reference_into_the_wrong_namespace_is_not_defined() {
    for (kind, body) in [
        ("group", r#"<xs:group ref="b:g"/>"#),
        ("attributeGroup", r#"<xs:attributeGroup ref="b:ag"/>"#),
    ] {
        let main = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                xmlns:a="urn:a" xmlns:b="urn:b" targetNamespace="urn:a">
              <xs:import namespace="urn:b" schemaLocation="b.xsd"/>
              <xs:group name="g"><xs:sequence><xs:element name="x"/></xs:sequence></xs:group>
              <xs:attributeGroup name="ag"><xs:attribute name="x"/></xs:attributeGroup>
              <xs:element name="r"><xs:complexType>{body}</xs:complexType></xs:element>
            </xs:schema>"#
        );
        let imported = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:b">
              <xs:element name="unrelated"/>
            </xs:schema>"#;
        let error = crate::support::compile_str(&main, |_| Some(imported.to_string())).unwrap_err();
        assert!(
            error.to_string().contains(&format!("referenced {kind}"))
                && error.to_string().contains("is not defined"),
            "{kind}: {error}"
        );
    }
}

/// Element, attribute, and type references resolve by expanded name, so a same-local-name
/// component in another namespace does not satisfy them (XSD src-resolve).
#[test]
fn a_component_reference_into_the_wrong_namespace_is_not_defined() {
    let imported = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:b">
          <xs:element name="unrelated"/>
        </xs:schema>"#;
    for (body, expected) in [
        (
            r#"<xs:element name="r"><xs:complexType><xs:sequence>
                 <xs:element ref="P:e"/>
               </xs:sequence></xs:complexType></xs:element>"#,
            r#"referenced element "b:e" is not defined"#,
        ),
        (
            r#"<xs:complexType name="C"><xs:attribute ref="P:a"/></xs:complexType>"#,
            r#"referenced attribute "b:a" is not defined"#,
        ),
        (
            r#"<xs:element name="r" type="P:T"/>"#,
            r#"type "b:T" is not defined"#,
        ),
        (
            r#"<xs:simpleType name="R"><xs:restriction base="P:T"/></xs:simpleType>"#,
            r#"base type "b:T" is not defined"#,
        ),
        (
            r#"<xs:simpleType name="L"><xs:list itemType="P:T"/></xs:simpleType>"#,
            r#"itemType "b:T" is not defined"#,
        ),
        (
            r#"<xs:simpleType name="U"><xs:union memberTypes="P:T"/></xs:simpleType>"#,
            r#"member type "b:T" is not defined"#,
        ),
    ] {
        let main = |prefix: &str| {
            format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                    xmlns:a="urn:a" xmlns:b="urn:b" targetNamespace="urn:a">
                  <xs:import namespace="urn:b" schemaLocation="b.xsd"/>
                  <xs:element name="e"/>
                  <xs:attribute name="a"/>
                  <xs:simpleType name="T"><xs:restriction base="xs:string"/></xs:simpleType>
                  {}
                </xs:schema>"#,
                body.replace("P:", prefix)
            )
        };
        crate::support::compile_str(&main("a:"), |_| Some(imported.to_string()))
            .unwrap_or_else(|error| panic!("{expected}: the a: reference resolves: {error}"));
        let error =
            crate::support::compile_str(&main("b:"), |_| Some(imported.to_string())).unwrap_err();
        assert!(error.to_string().contains(expected), "{expected}: {error}");
    }
}

/// A group or attribute-group reference into an imported namespace whose document was never loaded
/// fails compilation instead of silently dropping the reference (XSD §5.3 Missing Sub-components).
#[test]
fn unresolvable_group_references_fail_compilation() {
    for (body, expected) in [
        (
            r#"<xs:sequence><xs:group ref="e:g"/><xs:element name="z"/></xs:sequence>"#,
            r#"group reference "e:g" could not be resolved"#,
        ),
        (
            r#"<xs:sequence><xs:element name="z"/></xs:sequence><xs:attributeGroup ref="e:ag"/>"#,
            r#"attribute group reference "e:ag" could not be resolved"#,
        ),
    ] {
        let schema = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:e="urn:ext">
              <xs:import namespace="urn:ext"/>
              <xs:element name="r"><xs:complexType>{body}</xs:complexType></xs:element>
            </xs:schema>"#
        );
        let error = compile_and_validate(&schema, "<r><z/></r>", |_| None).unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
    }
}

/// A model group and an attribute group may share a name: expanding one must not mistake the other
/// for a recursive reference to itself.
#[test]
fn a_group_and_an_attribute_group_with_one_name_expand_independently() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:attributeGroup name="x"><xs:attribute name="a" use="required"/></xs:attributeGroup>
      <xs:group name="x"><xs:sequence>
        <xs:element name="e"><xs:complexType><xs:attributeGroup ref="x"/></xs:complexType></xs:element>
      </xs:sequence></xs:group>
      <xs:element name="r"><xs:complexType><xs:group ref="x"/></xs:complexType></xs:element>
    </xs:schema>"#;
    ok(schema, r#"<r><e a="1"/></r>"#);
    bad(schema, "<r><e/></r>");
}
