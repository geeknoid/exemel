//! Tests for PSVI type annotations (`validate_psvi`).
#![expect(clippy::unwrap_used, reason = "test code")]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::{compile_str, complete, wrap_in_schema};
use core::hash;
use exemel::compile::CompilationDiagnostic;
use exemel::dom::ElementHandle;
use exemel::dom::ElementRef;
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::GeneratedCode;
use exemel::xsd::GenerationIssue;
use exemel::xsd::GenerationIssueKind;
use exemel::xsd::Psvi;
use exemel::xsd::SchemaForStreaming;
use exemel::xsd::SchemaOptions;
use exemel::xsd::SchemaVersion;
use exemel::xsd::TypeInfo;
use exemel::xsd::ValidationErrors;
use exemel::xsd::{CompilationError, Schema, TypeKind};

const XSD: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="order">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="qty" type="xs:int"/>
        <xs:element name="note" type="xs:string"/>
      </xs:sequence>
      <xs:attribute name="id" type="xs:int" use="required"/>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

#[test]
fn annotations_compare_by_value() {
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<order id="7"><qty>3</qty><note>hi</note></order>"#,
    ))
    .unwrap();
    let schema = crate::support::compile_str(XSD, |_| None).unwrap();
    let first = schema
        .validate_psvi(&doc)
        .expect("assessment completed")
        .into_result()
        .unwrap();
    let second = schema
        .validate_psvi(&doc)
        .expect("assessment completed")
        .into_result()
        .unwrap();
    assert_eq!(first, second);
    assert_eq!(first, first.clone());
    assert_ne!(first, Psvi::default());
}

#[test]
fn unprefixed_builtin_types_retain_the_schema_namespace_in_annotations() {
    let schema = compile_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="root"><xs:complexType>
            <xs:sequence>
              <xs:element name="primitive" type="int"/>
              <xs:element name="ur" type="anyType"/>
              <xs:element name="simple" type="anySimpleType"/>
            </xs:sequence>
            <xs:attribute name="value" type="int"/>
          </xs:complexType></xs:element>
        </xs:schema>"#,
        |_| None,
    )
    .unwrap();
    let document = ReadOnlyDocument::parse(StringEventReader::from_str(
        "<root value='7'><primitive>7</primitive><ur>text</ur><simple>text</simple></root>",
    ))
    .unwrap();
    let psvi = schema
        .validate_psvi(&document)
        .unwrap()
        .into_result()
        .unwrap();
    let root = document.document_element().unwrap();
    for (element, (name, kind)) in root.as_node().child_elements().zip([
        ("int", TypeKind::Simple),
        ("anyType", TypeKind::Complex),
        ("anySimpleType", TypeKind::Simple),
    ]) {
        let info = psvi.element_type(element.handle()).unwrap();
        assert_eq!(info.name.as_deref(), Some(name));
        assert_eq!(
            info.namespace.as_deref(),
            Some("http://www.w3.org/2001/XMLSchema")
        );
        assert_eq!(info.kind, kind);
    }
    let attribute = root.attributes().next().unwrap();
    let info = psvi.attribute_type(attribute.handle()).unwrap();
    assert_eq!(info.name.as_deref(), Some("int"));
    assert_eq!(
        info.namespace.as_deref(),
        Some("http://www.w3.org/2001/XMLSchema")
    );
    assert_eq!(info.kind, TypeKind::Simple);
}

#[test]
fn chameleon_attribute_types_use_the_adopted_namespace_in_annotations() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:t="urn:adopted" targetNamespace="urn:adopted">
      <xs:include schemaLocation="types.xsd"/>
      <xs:element name="root" type="t:Record"/>
    </xs:schema>"#;
    let included = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="Code"><xs:restriction base="xs:int"/></xs:simpleType>
      <xs:complexType name="Record"><xs:attribute name="code" type="Code"/></xs:complexType>
    </xs:schema>"#;
    let schema = compile_str(main, |href| {
        assert_eq!(href, "types.xsd");
        Some(included.to_string())
    })
    .unwrap();
    let document = ReadOnlyDocument::parse(StringEventReader::from_str(
        "<t:root xmlns:t='urn:adopted' code='7'/>",
    ))
    .unwrap();
    let psvi = schema
        .validate_psvi(&document)
        .unwrap()
        .into_result()
        .unwrap();
    let attribute = document
        .document_element()
        .unwrap()
        .attributes()
        .next()
        .unwrap();
    let info = psvi.attribute_type(attribute.handle()).unwrap();
    assert_eq!(info.name.as_deref(), Some("Code"));
    assert_eq!(info.namespace.as_deref(), Some("urn:adopted"));
    assert_eq!(info.kind, TypeKind::Simple);
}

#[test]
fn value_and_owned_schema_traits_are_available() {
    fn hashable<T: hash::Hash>() {}
    #[cfg(feature = "std")]
    fn owned<T: Send + Sync + 'static>() {}
    hashable::<CompilationDiagnostic>();
    hashable::<TypeKind>();
    hashable::<TypeInfo>();
    hashable::<GenerationIssueKind>();
    hashable::<GenerationIssue>();
    hashable::<GeneratedCode>();
    hashable::<ValidationErrors>();
    #[cfg(feature = "std")]
    owned::<SchemaForStreaming>();
}

#[test]
fn records_element_and_attribute_types() {
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<order id="7"><qty>3</qty><note>hi</note></order>"#,
    ))
    .unwrap();
    let psvi = crate::support::compile_str(XSD, |_| None)
        .unwrap()
        .validate_psvi(&doc)
        .expect("assessment completed")
        .into_result()
        .unwrap();

    let root = doc.document_element_handle().unwrap();
    let root_ty = psvi.element_type(root).unwrap();
    assert_eq!(root_ty.kind, TypeKind::Complex);
    assert_eq!(root_ty.name, None); // inline anonymous complexType
    assert_eq!(root_ty.namespace, None);

    let qty = doc
        .child_elements(root.as_node())
        .map(ElementRef::handle)
        .next()
        .unwrap();
    let qty_ty = psvi.element_type(qty).unwrap();
    assert_eq!(qty_ty.kind, TypeKind::Simple);
    assert_eq!(qty_ty.name.as_deref(), Some("int"));
    assert_eq!(
        qty_ty.namespace.as_deref(),
        Some("http://www.w3.org/2001/XMLSchema")
    );

    let note = doc
        .child_elements(root.as_node())
        .map(ElementRef::handle)
        .nth(1)
        .unwrap();
    assert_eq!(
        psvi.element_type(note).unwrap().name.as_deref(),
        Some("string")
    );

    // The id attribute node is annotated with its simple type.
    let id_attr = doc
        .resolve_element(root)
        .unwrap()
        .attributes()
        .next()
        .unwrap();
    let id_ty = psvi.attribute_type(id_attr.handle()).unwrap();
    assert_eq!(id_ty.kind, TypeKind::Simple);
    assert_eq!(id_ty.name.as_deref(), Some("int"));
    assert_eq!(
        id_ty.namespace.as_deref(),
        Some("http://www.w3.org/2001/XMLSchema")
    );
}

#[test]
fn typed_handles_distinguish_annotations_from_unannotated_nodes() {
    #[cfg(feature = "readwrite-dom")]
    use exemel::dom::Document;
    #[cfg(not(feature = "readwrite-dom"))]
    use exemel::dom::ReadOnlyDocument as Document;
    let doc = Document::parse(StringEventReader::from_str(
        "<order id='7'><qty>3</qty><note>hi</note></order>",
    ))
    .unwrap();
    let element = doc.document_element().unwrap();
    let attribute = element.first_attribute().unwrap();
    let empty = Psvi::default();
    assert!(empty.element_type(element.handle()).is_none());
    assert!(empty.attribute_type(attribute.handle()).is_none());

    #[cfg(feature = "readonly-dom")]
    {
        let compact = ReadOnlyDocument::from_document(&doc).unwrap();
        let schema = crate::support::compile_str(XSD, |_| None).unwrap();
        let psvi = schema
            .validate_psvi(&compact)
            .unwrap()
            .into_result()
            .unwrap();
        let root = compact.document_element().unwrap();
        assert_eq!(
            psvi.element_type(root.handle()).unwrap().kind,
            TypeKind::Complex
        );
        assert_eq!(
            psvi.attribute_type(root.first_attribute().unwrap().handle())
                .unwrap()
                .name
                .as_deref(),
            Some("int")
        );
        assert!(psvi.element_type(element.handle()).is_none());
    }
}

#[test]
fn invalid_document_yields_errors_not_psvi() {
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<order id="x"><qty>3</qty><note>hi</note></order>"#,
    ))
    .unwrap();
    let err = crate::support::compile_str(XSD, |_| None)
        .unwrap()
        .validate_psvi(&doc)
        .expect("assessment completed")
        .into_result()
        .unwrap_err();
    assert!(!err.is_empty());
}

#[test]
fn xsi_type_override_is_recorded() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="Base"><xs:sequence/></xs:complexType>
      <xs:complexType name="Derived">
        <xs:complexContent><xs:extension base="Base"><xs:sequence><xs:element name="x" type="xs:int"/></xs:sequence></xs:extension></xs:complexContent>
      </xs:complexType>
      <xs:element name="e" type="Base"/>
    </xs:schema>"#;
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(r#"<e xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="Derived"><x>1</x></e>"#))
    .unwrap();
    let psvi = crate::support::compile_str(xsd, |_| None)
        .unwrap()
        .validate_psvi(&doc)
        .expect("assessment completed")
        .into_result()
        .unwrap();
    let root = doc.document_element_handle().unwrap();
    assert_eq!(
        psvi.element_type(root).unwrap().name.as_deref(),
        Some("Derived")
    );
    assert_eq!(psvi.element_type(root).unwrap().namespace, None);
}

#[test]
fn annotations_disambiguate_same_local_types_across_imports() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:a="urn:a" xmlns:b="urn:b" targetNamespace="urn:a" elementFormDefault="qualified">
      <xs:import namespace="urn:b" schemaLocation="b.xsd"/>
      <xs:simpleType name="Code"><xs:restriction base="xs:int"/></xs:simpleType>
      <xs:element name="root"><xs:complexType>
        <xs:sequence><xs:element name="left" type="a:Code"/><xs:element ref="b:right"/></xs:sequence>
        <xs:attribute name="left" type="a:Code"/>
        <xs:attribute name="right" type="b:Code"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    let other = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:b="urn:b" targetNamespace="urn:b">
      <xs:simpleType name="Code"><xs:restriction base="xs:string"/></xs:simpleType>
      <xs:element name="right" type="b:Code"/>
    </xs:schema>"#;
    let schema = crate::support::compile_str(main, |_| Some(other.to_string())).unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<a:root xmlns:a="urn:a" xmlns:b="urn:b" left="7" right="text">
            <a:left>7</a:left><b:right>text</b:right></a:root>"#,
    ))
    .unwrap();
    let psvi = schema
        .validate_psvi(&doc)
        .expect("assessment completed")
        .into_result()
        .unwrap();
    let root = doc.document_element_handle().unwrap();
    for (node, namespace) in doc
        .child_elements(root.as_node())
        .map(ElementRef::handle)
        .zip(["urn:a", "urn:b"])
    {
        let info = psvi.element_type(node).unwrap();
        assert_eq!(info.name.as_deref(), Some("Code"));
        assert_eq!(info.namespace.as_deref(), Some(namespace));
    }
    for node in doc.resolve_element(root).unwrap().attributes() {
        let info = psvi.attribute_type(node.handle()).unwrap();
        let namespace = if node.local_name() == "left" {
            "urn:a"
        } else {
            "urn:b"
        };
        assert_eq!(info.name.as_deref(), Some("Code"));
        assert_eq!(info.namespace.as_deref(), Some(namespace));
    }
    let invalid = ReadOnlyDocument::parse(StringEventReader::from_str(r#"<a:root xmlns:a="urn:a" xmlns:b="urn:b" left="text"><a:left>7</a:left><b:right>text</b:right></a:root>"#)).unwrap();
    assert!(
        schema
            .validate(&invalid)
            .expect("assessment completed")
            .into_result()
            .is_err()
    );
}

#[test]
fn annotations_record_selected_alternative_and_xsi_namespace() {
    let schema = crate::support::compile_str_with_options(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="n" type="xs:anySimpleType">
            <xs:alternative test="true()" type="xs:int"/>
          </xs:element>
        </xs:schema>"#,
        |_| None,
        &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
    )
    .unwrap();
    for xml in [
        "<n>7</n>",
        r#"<n xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
            xmlns:t="http://www.w3.org/2001/XMLSchema" xsi:type="t:int">7</n>"#,
    ] {
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
        let psvi = schema
            .validate_psvi(&doc)
            .expect("assessment completed")
            .into_result()
            .unwrap();
        let info = psvi
            .element_type(doc.document_element_handle().unwrap())
            .unwrap();
        assert_eq!(info.name.as_deref(), Some("int"));
        assert_eq!(
            info.namespace.as_deref(),
            Some("http://www.w3.org/2001/XMLSchema")
        );
    }
}

#[test]
fn inherited_attribute_types_keep_the_defining_namespace() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:a="urn:a" xmlns:b="urn:b" targetNamespace="urn:a">
          <xs:import namespace="urn:b" schemaLocation="b.xsd"/>
          <xs:complexType name="Derived"><xs:complexContent>
            <xs:extension base="b:Base"/>
          </xs:complexContent></xs:complexType>
          <xs:element name="root" type="a:Derived"/>
        </xs:schema>"#;
    let other = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:b="urn:b" targetNamespace="urn:b">
          <xs:simpleType name="Code"><xs:restriction base="xs:string"/></xs:simpleType>
          <xs:complexType name="Base"><xs:attribute name="code" type="b:Code"/></xs:complexType>
        </xs:schema>"#;
    let schema = crate::support::compile_str(main, |_| Some(other.to_string())).unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<a:root xmlns:a="urn:a" code="text"/>"#,
    ))
    .unwrap();
    let psvi = schema
        .validate_psvi(&doc)
        .expect("assessment completed")
        .into_result()
        .unwrap();
    let root = doc.document_element_handle().unwrap();
    let element = psvi.element_type(root).unwrap();
    assert_eq!(element.name.as_deref(), Some("Derived"));
    assert_eq!(element.namespace.as_deref(), Some("urn:a"));
    let attribute = psvi
        .attribute_type(
            doc.resolve_element(root)
                .unwrap()
                .attributes()
                .next()
                .unwrap()
                .handle(),
        )
        .unwrap();
    assert_eq!(attribute.name.as_deref(), Some("Code"));
    assert_eq!(attribute.namespace.as_deref(), Some("urn:b"));
}

#[test]
fn validation_reports_schema_correctness_errors() {
    const XSD: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:o="urn:other">
        <xs:import namespace="urn:other"/>
        <xs:element name="member" type="xs:string" substitutionGroup="o:missing"/>
    </xs:schema>"#;
    const OK_XSD: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="member" type="xs:string"/>
    </xs:schema>"#;
    let document =
        ReadOnlyDocument::parse(StringEventReader::from_str("<member/>")).expect("valid instance");
    let schema = complete(
        ReadOnlyDocument::parse(StringEventReader::from_str(XSD))
            .map_err(CompilationError::from)
            .and_then(Schema::compile)
            .unwrap(),
    );
    let err = schema
        .validate_psvi(&document)
        .expect("assessment completed")
        .into_result()
        .expect_err("the schema is not correct");
    assert!(
        err.iter()
            .any(|error| error.message().contains("not declared")),
        "{err:?}"
    );
    complete(
        ReadOnlyDocument::parse(StringEventReader::from_str(OK_XSD))
            .map_err(CompilationError::from)
            .and_then(Schema::compile)
            .unwrap(),
    )
    .validate_psvi(&document)
    .expect("assessment completed")
    .into_result()
    .expect("a correct schema annotates the instance");
}

#[test]
fn inline_attribute_types_stay_anonymous() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType>
        <xs:attribute name="a"><xs:simpleType><xs:restriction base="xs:int"/></xs:simpleType></xs:attribute>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(r#"<root a="1"/>"#)).unwrap();
    let psvi = crate::support::compile_str(xsd, |_| None)
        .unwrap()
        .validate_psvi(&doc)
        .expect("assessment completed")
        .into_result()
        .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let attr = doc.cursor_attributes(root).next().unwrap();
    let ty = psvi
        .attribute_type(doc.resolve(attr).unwrap().as_attribute().unwrap().handle())
        .unwrap();
    assert_eq!(ty.kind, TypeKind::Simple);
    assert_eq!(ty.name, None);
}

#[test]
fn nilled_psvi_retains_declared_dynamic_and_attribute_types() {
    let xsd = wrap_in_schema(
        r#"<xs:complexType name="Base"><xs:attribute name="a" type="xs:int"/></xs:complexType>
        <xs:complexType name="Derived"><xs:complexContent><xs:extension base="Base"/></xs:complexContent></xs:complexType>
        <xs:element name="simple" type="xs:int" nillable="true"/>
        <xs:element name="complex" type="Base" nillable="true"/>"#,
    );
    let schema = compile_str(&xsd, |_| None).unwrap();
    for (name, attrs, ty, kind) in [
        ("simple", "", "int", TypeKind::Simple),
        ("simple", r#"xsi:type="xs:byte""#, "byte", TypeKind::Simple),
        ("complex", r#"a="1""#, "Base", TypeKind::Complex),
        (
            "complex",
            r#"a="1" xsi:type="Derived""#,
            "Derived",
            TypeKind::Complex,
        ),
    ] {
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
            &(format!(
                r#"<{name} xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
            xmlns:xs="http://www.w3.org/2001/XMLSchema" xsi:nil="true" {attrs}/>"#
            )),
        ))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap();
        let psvi = schema
            .validate_psvi(&doc)
            .expect("assessment completed")
            .into_result()
            .unwrap();
        let info = psvi
            .element_type(doc.resolve(root).unwrap().as_element().unwrap().handle())
            .unwrap();
        assert_eq!(info.name.as_deref(), Some(ty));
        assert_eq!(info.kind, kind);
        if let Some(a) = doc
            .cursor_attributes(root)
            .find(|&a| doc.local_name(a) == Some("a"))
        {
            let attribute = doc.resolve(a).unwrap().as_attribute().unwrap().handle();
            assert_eq!(
                psvi.attribute_type(attribute).unwrap().name.as_deref(),
                Some("int")
            );
        }
    }
    let invalid = ReadOnlyDocument::parse(StringEventReader::from_str(r#"<complex xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="true" a="bad"/>"#)).unwrap();
    schema
        .validate_psvi(&invalid)
        .expect("assessment completed")
        .into_result()
        .unwrap_err();
}

#[test]
fn psvi_new_equals_default_and_hashes_multiple_attributes_deterministically() {
    use core::hash::{Hash as _, Hasher as _};
    use std::collections::hash_map::DefaultHasher;

    assert_eq!(Psvi::new(), Psvi::default());
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="item"><xs:complexType>
        <xs:attribute name="a" type="xs:int" use="required"/>
        <xs:attribute name="b" type="xs:string" use="required"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    let schema = compile_str(xsd, |_| None).unwrap();
    let doc =
        ReadOnlyDocument::parse(StringEventReader::from_str(r#"<item a="1" b="two"/>"#)).unwrap();
    let first = schema.validate_psvi(&doc).unwrap().into_result().unwrap();
    let second = schema.validate_psvi(&doc).unwrap().into_result().unwrap();
    let digest = |psvi: &Psvi| {
        let mut hasher = DefaultHasher::new();
        psvi.hash(&mut hasher);
        hasher.finish()
    };
    assert_eq!(digest(&first), digest(&second));
    assert_ne!(digest(&first), digest(&Psvi::new()));
}
