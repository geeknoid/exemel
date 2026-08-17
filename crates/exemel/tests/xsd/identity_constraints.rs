//! Identity constraints: `xs:unique`, `xs:key` and `xs:keyref`, with their selectors, fields,
//! value comparison and scoping.
#![expect(
    clippy::assertions_on_result_states,
    clippy::doc_markdown,
    clippy::needless_borrows_for_generic_args,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::support::{
    bad_with, compile_and_validate, compile_str, identity_schema, messages, ok, rejected_with,
};
use exemel::xsd::ValidationErrorCategory;
use std::thread::Builder;

use exemel::dom::Navigator;
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::SchemaOptions;
use exemel::xsd::SchemaVersion;

const IDENTITY: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="catalog">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="book" maxOccurs="unbounded">
          <xs:complexType>
            <xs:sequence>
              <xs:element name="ref" type="xs:string" minOccurs="0"/>
            </xs:sequence>
            <xs:attribute name="id" type="xs:string"/>
          </xs:complexType>
        </xs:element>
      </xs:sequence>
    </xs:complexType>
    <xs:key name="bookKey">
      <xs:selector xpath="book"/>
      <xs:field xpath="@id"/>
    </xs:key>
    <xs:keyref name="bookRef" refer="bookKey">
      <xs:selector xpath="book"/>
      <xs:field xpath="ref"/>
    </xs:keyref>
  </xs:element>
</xs:schema>"#;

#[test]
fn identity_index_ignores_annotation_and_excluded_decoys() {
    for decoy in [
        "<xs:annotation><xs:appinfo><foreign:key xmlns:foreign='urn:foreign' name='ids'/></xs:appinfo></xs:annotation>",
        "<xs:annotation><xs:documentation><xs:element name='quoted'><xs:key name='ids'/></xs:element></xs:documentation></xs:annotation>",
        "<xs:element name='future' vc:minVersion='9'><xs:key name='ids'/></xs:element>",
    ] {
        let schema = format!(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' \
             xmlns:vc='http://www.w3.org/2007/XMLSchema-versioning'>\
             {decoy}<xs:element name='r'>\
             <xs:key name='ids'><xs:selector xpath='row'/><xs:field xpath='@id'/></xs:key>\
             <xs:keyref name='refs' refer='ids'><xs:selector xpath='row'/><xs:field xpath='@ref'/></xs:keyref>\
             </xs:element></xs:schema>"
        );
        assert!(compile_str(&schema, |_| None).is_ok(), "{decoy}");
    }
    let schema = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
        <xs:annotation><xs:appinfo><foreign:key xmlns:foreign='urn:foreign' name='phantom'>\
        <xs:field xpath='@id'/></foreign:key></xs:appinfo></xs:annotation>\
        <xs:element name='r'><xs:keyref name='refs' refer='phantom'>\
        <xs:selector xpath='row'/><xs:field xpath='@ref'/>\
        </xs:keyref></xs:element></xs:schema>";
    let error = compile_str(schema, |_| None).unwrap_err().to_string();
    assert!(
        error.contains("does not name a visible key/unique"),
        "{error}"
    );
}

#[test]
fn identity_index_resolves_cross_namespace_field_counts_and_refs() {
    let imported = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' targetNamespace='urn:other'>\
        <xs:element name='row'><xs:key name='ids'><xs:selector xpath='.'/>\
        <xs:field xpath='@a'/><xs:field xpath='@b'/></xs:key></xs:element></xs:schema>";
    let schema = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' \
        xmlns:o='urn:other' targetNamespace='urn:main'>\
        <xs:import namespace='urn:other' schemaLocation='other.xsd'/>\
        <xs:element name='r'><xs:key name='ids'><xs:selector xpath='.'/><xs:field xpath='@id'/></xs:key>\
        <xs:keyref name='refs' refer='o:ids'><xs:selector xpath='.'/>\
        <xs:field xpath='@a'/><xs:field xpath='@b'/></xs:keyref>\
        </xs:element><xs:element name='again'><xs:key ref='o:ids'/></xs:element>\
        </xs:schema>";
    compile_str(schema, |location| {
        (location == "other.xsd").then(|| imported.to_string())
    })
    .unwrap();
}

#[test]
fn qname_default_identity_fields_use_the_declarations_namespace_context() {
    for field in ["@id", "id"] {
        let row = if field == "@id" {
            "<xs:attribute name='id' type='xs:QName' default='p:a'/>"
        } else {
            "<xs:sequence><xs:element name='id' type='xs:QName' default='p:a'/></xs:sequence>"
        };
        let schema = format!(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' xmlns:p='urn:right'>\
             <xs:element name='r'><xs:complexType><xs:sequence>\
             <xs:element name='row' maxOccurs='unbounded'><xs:complexType>{row}</xs:complexType></xs:element>\
             </xs:sequence></xs:complexType><xs:unique name='ids'>\
             <xs:selector xpath='row'/><xs:field xpath='{field}'/>\
             </xs:unique></xs:element></xs:schema>"
        );
        let defaulted = if field == "@id" {
            "<row/>"
        } else {
            "<row><id/></row>"
        };
        let explicit = if field == "@id" {
            "<row id='q:a'/>"
        } else {
            "<row><id>q:a</id></row>"
        };
        bad_with(
            &schema,
            &format!("<r xmlns:q='urn:right'>{defaulted}{explicit}</r>"),
            ValidationErrorCategory::IdentityConstraint,
            "/r",
        );
        ok(
            &schema,
            &format!("<r xmlns:q='urn:other'>{defaulted}{explicit}</r>"),
        );
    }
}

#[test]
fn identity_fields_default_present_empty_elements_but_not_missing_children() {
    let schema = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
        <xs:element name='r'><xs:complexType><xs:sequence>\
        <xs:element name='row' maxOccurs='unbounded'><xs:complexType><xs:sequence>\
        <xs:element name='id' type='xs:int' default='1' minOccurs='0'/>\
        </xs:sequence></xs:complexType></xs:element>\
        </xs:sequence></xs:complexType>\
        <xs:unique name='ids'><xs:selector xpath='row'/><xs:field xpath='id'/></xs:unique>\
        </xs:element></xs:schema>";
    ok(schema, "<r><row/><row/></r>");
    ok(schema, "<r><row/><row><id/></row></r>");
    let errors = messages(schema, "<r><row><id/></row><row><id>01</id></row></r>");
    assert!(
        errors
            .iter()
            .any(|message| message.contains("duplicate value")),
        "{errors:?}"
    );
    let key_schema = schema.replace("xs:unique", "xs:key");
    bad_with(
        &key_schema,
        "<r><row/></r>",
        ValidationErrorCategory::IdentityConstraint,
        "/r",
    );
    ok(&key_schema, "<r><row><id/></row></r>");
}

#[test]
fn attribute_identity_fields_follow_the_owners_dynamic_restricted_type() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="Base"><xs:attribute name="key" type="xs:anySimpleType"/></xs:complexType>
      <xs:complexType name="Derived"><xs:complexContent><xs:restriction base="Base">
        <xs:attribute name="key" type="xs:int"/>
      </xs:restriction></xs:complexContent></xs:complexType>
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="row" type="Base" maxOccurs="unbounded"/>
      </xs:sequence></xs:complexType>
        <xs:unique name="keys"><xs:selector xpath="row"/><xs:field xpath="@key"/></xs:unique>
      </xs:element>
    </xs:schema>"#;
    let schema = compile_str(xsd, |_| None).unwrap();
    for (second, valid) in [("2", true), ("1", false)] {
        let xml = format!(
            "<root xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance'>\
             <row xsi:type='Derived' key='01'/><row xsi:type='Derived' key='{second}'/></root>"
        );
        let document = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
        let check = |source: &dyn Navigator| {
            let result = schema.validate(source).unwrap().into_result();
            assert_eq!(result.is_ok(), valid);
            if let Err(errors) = result {
                assert!(
                    errors
                        .iter()
                        .any(|error| error.message().contains("duplicate")),
                    "{errors}"
                );
            }
        };
        check(&document);
        #[cfg(feature = "readonly-dom")]
        check(&ReadOnlyDocument::from_document(&document).unwrap());
    }
}

#[test]
fn identity_key_and_keyref() {
    // Unique ids, and a ref pointing at an existing key.
    ok(
        IDENTITY,
        r#"<catalog><book id="a"/><book id="b"><ref>a</ref></book></catalog>"#,
    );
    // Duplicate key id.
    bad_with(
        IDENTITY,
        r#"<catalog><book id="a"/><book id="a"/></catalog>"#,
        ValidationErrorCategory::IdentityConstraint,
        "/catalog",
    );
    // keyref points at a non-existent key.
    bad_with(
        IDENTITY,
        r#"<catalog><book id="a"/><book id="b"><ref>zzz</ref></book></catalog>"#,
        ValidationErrorCategory::IdentityConstraint,
        "/catalog",
    );
}

// Same as IDENTITY but the `xs:keyref` is declared *before* the `xs:key` it refers to. Identity
// constraints are order-independent, so keyref validation must still work.
const IDENTITY_KEYREF_FIRST: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="catalog">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="book" maxOccurs="unbounded">
          <xs:complexType>
            <xs:sequence>
              <xs:element name="ref" type="xs:string" minOccurs="0"/>
            </xs:sequence>
            <xs:attribute name="id" type="xs:string"/>
          </xs:complexType>
        </xs:element>
      </xs:sequence>
    </xs:complexType>
    <xs:keyref name="bookRef" refer="bookKey">
      <xs:selector xpath="book"/>
      <xs:field xpath="ref"/>
    </xs:keyref>
    <xs:key name="bookKey">
      <xs:selector xpath="book"/>
      <xs:field xpath="@id"/>
    </xs:key>
  </xs:element>
</xs:schema>"#;

#[test]
fn keyref_declared_before_key_is_order_independent() {
    // A valid reference still validates even though the keyref precedes the key.
    ok(
        IDENTITY_KEYREF_FIRST,
        r#"<catalog><book id="a"/><book id="b"><ref>a</ref></book></catalog>"#,
    );
    // A dangling reference is still caught regardless of declaration order.
    bad_with(
        IDENTITY_KEYREF_FIRST,
        r#"<catalog><book id="a"/><book id="b"><ref>zzz</ref></book></catalog>"#,
        ValidationErrorCategory::IdentityConstraint,
        "/catalog",
    );
}

const UNIQUE: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="list">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="item" maxOccurs="unbounded">
          <xs:complexType><xs:attribute name="code" type="xs:string"/></xs:complexType>
        </xs:element>
      </xs:sequence>
    </xs:complexType>
    <xs:unique name="u">
      <xs:selector xpath="item"/>
      <xs:field xpath="@code"/>
    </xs:unique>
  </xs:element>
</xs:schema>"#;

#[test]
fn identity_unique() {
    ok(UNIQUE, r#"<list><item code="x"/><item code="y"/></list>"#);
    bad_with(
        UNIQUE,
        r#"<list><item code="x"/><item code="x"/></list>"#,
        ValidationErrorCategory::IdentityConstraint,
        "/list",
    );
}

#[test]
fn identity_field_must_select_one_node() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="row"><xs:complexType><xs:sequence><xs:element name="v" type="xs:string" maxOccurs="2"/></xs:sequence></xs:complexType></xs:element>
      </xs:sequence></xs:complexType>
      <xs:key name="k"><xs:selector xpath="row"/><xs:field xpath="v"/></xs:key>
      </xs:element>
    </xs:schema>"#;
    bad_with(
        schema,
        "<root><row><v>a</v><v>b</v></row></root>",
        ValidationErrorCategory::IdentityConstraint,
        "/root",
    );
}

#[test]
fn identity_constraint_xpath_default_namespace() {
    // Without xpathDefaultNamespace, an unprefixed selector name test matches no-namespace elements
    // only; with it, unprefixed element names resolve to that namespace, so the qualified `emp`/`nr`
    // elements are selected (XSTS Id/id050).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        targetNamespace="urn:t" xmlns:t="urn:t" elementFormDefault="qualified">
      <xs:element name="doc"><xs:complexType><xs:sequence>
        <xs:element name="emp" maxOccurs="unbounded"><xs:complexType><xs:sequence>
          <xs:element name="nr" type="xs:integer"/>
        </xs:sequence></xs:complexType></xs:element>
      </xs:sequence></xs:complexType>
        <xs:unique name="u">
          <xs:selector xpath="emp" xpathDefaultNamespace="urn:t"/>
          <xs:field xpath="nr" xpathDefaultNamespace="urn:t"/>
        </xs:unique>
      </xs:element>
    </xs:schema>"#;
    let doc = |a: &str, b: &str| {
        format!(r#"<doc xmlns="urn:t"><emp><nr>{a}</nr></emp><emp><nr>{b}</nr></emp></doc>"#)
    };
    ok(schema, &doc("1", "2"));
    // The constraint actually selects the qualified nodes, so duplicates are rejected.
    bad_with(
        schema,
        &doc("5", "5"),
        ValidationErrorCategory::IdentityConstraint,
        "/doc",
    );
}

#[test]
fn identity_constraint_ref_form_applies_and_validates_category() {
    // A named `unique` on hi1 is re-applied at hi2 via the XSD 1.1 `ref` form; hi2 gets its own
    // uniqueness scope using u1's selector/field (XSTS identityConstraint/s2_2_4v01).
    let mk = |hi2_ic: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="t"><xs:sequence>
            <xs:element name="e" maxOccurs="unbounded"><xs:complexType>
              <xs:attribute name="a" type="xs:int"/></xs:complexType></xs:element>
          </xs:sequence></xs:complexType>
          <xs:element name="root"><xs:complexType><xs:sequence>
            <xs:element name="hi1" type="t">
              <xs:unique name="u1"><xs:selector xpath="e"/><xs:field xpath="@a"/></xs:unique>
            </xs:element>
            <xs:element name="hi2" type="t">{hi2_ic}</xs:element>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#
        )
    };
    let ref_form = mk(r#"<xs:unique ref="u1"/>"#);
    ok(
        &ref_form,
        "<root><hi1><e a='1'/></hi1><hi2><e a='1'/><e a='2'/></hi2></root>",
    );
    // The ref'd unique is enforced at hi2: duplicate @a values are rejected.
    bad_with(
        &ref_form,
        "<root><hi1><e a='1'/></hi1><hi2><e a='3'/><e a='3'/></hi2></root>",
        ValidationErrorCategory::IdentityConstraint,
        "/root/hi2",
    );
    // Category mismatch: xs:key ref to a unique is an invalid schema (XSTS Id/id041).
    crate::support::bad_schema(&mk(r#"<xs:key ref="u1"/>"#), "different category");
    // ref together with name / selector / refer is invalid.
    crate::support::bad_schema(&mk(r#"<xs:unique ref="u1" name="x"/>"#), "ref");
    crate::support::bad_schema(&mk(r#"<xs:keyref ref="u1" refer="u1"/>"#), "ref");
}

#[test]
fn identity_field_uniqueness_compares_by_value_space() {
    // A field selects an `xs:anySimpleType` element, so each instance's `xsi:type` governs its
    // value space. Values in different value spaces never collide (boolean 1 vs decimal 1), while
    // the whole decimal-derived integer family shares the decimal value space (decimal 1 collides
    // with unsignedByte 1). Mirrors XSTS IdentityConstraint_w3c idF012/idF015.
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="row" maxOccurs="unbounded"><xs:complexType><xs:sequence>
          <xs:element name="uid" type="xs:anySimpleType"/>
        </xs:sequence></xs:complexType></xs:element>
      </xs:sequence></xs:complexType>
      <xs:unique name="u"><xs:selector xpath="row"/><xs:field xpath="uid"/></xs:unique>
      </xs:element>
    </xs:schema>"#;
    let head = r#"<root xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#;
    ok(
        schema,
        &format!(
            r#"{head}<row><uid xsi:type="xs:boolean">1</uid></row><row><uid xsi:type="xs:decimal">1</uid></row></root>"#
        ),
    );
    bad_with(
        schema,
        &format!(
            r#"{head}<row><uid xsi:type="xs:decimal">1</uid></row><row><uid xsi:type="xs:unsignedByte">1</uid></row></root>"#
        ),
        ValidationErrorCategory::IdentityConstraint,
        "/root",
    );
}

#[test]
fn qname_typed_key_compares_by_expanded_name() {
    // A QName-typed key compares by expanded {namespace}local, so two different prefixes bound to
    // the same namespace are the same key value (XSTS suntest identity test002).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        targetNamespace="foo" xmlns:tn="foo" elementFormDefault="qualified">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="key" type="xs:QName" maxOccurs="unbounded"/>
      </xs:sequence></xs:complexType>
      <xs:key name="k"><xs:selector xpath=".//tn:key"/><xs:field xpath="."/></xs:key>
      </xs:element>
    </xs:schema>"#;
    // p:abc and q:abc, both prefixes bound to "abc", are the same QName -> duplicate key.
    let dup = r#"<tn:root xmlns:tn="foo" xmlns:p="abc" xmlns:q="abc"><tn:key>p:abc</tn:key><tn:key>q:abc</tn:key></tn:root>"#;
    rejected_with(
        crate::support::compile_and_validate(schema, dup, |_| None),
        ValidationErrorCategory::IdentityConstraint,
        "/root",
    );
    // Different namespaces -> distinct keys.
    let ok = r#"<tn:root xmlns:tn="foo" xmlns:p="abc" xmlns:q="xyz"><tn:key>p:abc</tn:key><tn:key>q:abc</tn:key></tn:root>"#;
    assert!(crate::support::compile_and_validate(schema, ok, |_| None).is_ok());
}

#[test]
fn keyref_matches_typed_values_not_lexical_forms() {
    let schema = |base: &str| {
        crate::support::wrap_in_schema(&format!(
            r#"<xs:element name="r"><xs:complexType><xs:sequence>
            <xs:element name="k"><xs:complexType>
              <xs:attribute name="id" type="xs:{base}"/></xs:complexType></xs:element>
            <xs:element name="ref"><xs:complexType>
              <xs:attribute name="id" type="xs:{base}"/></xs:complexType></xs:element>
            </xs:sequence></xs:complexType>
            <xs:key name="ids"><xs:selector xpath="k"/><xs:field xpath="@id"/></xs:key>
            <xs:keyref name="refs" refer="ids"><xs:selector xpath="ref"/><xs:field xpath="@id"/>
            </xs:keyref></xs:element>"#
        ))
    };
    let dom = |xsd: &str, xml: &str, valid: bool| {
        let result = compile_and_validate(xsd, xml, |_| None);
        assert_eq!(result.is_ok(), valid, "{xml}: {result:?}");
        if !valid {
            assert!(
                messages(xsd, xml)
                    .iter()
                    .any(|m| m.contains("keyref 'refs' has no matching key")),
                "{xml}"
            );
        }
    };
    for (base, key, reference, valid) in [
        ("string", "7", "007", false),
        ("string", "sku1", "evil:sku1", false),
        ("string", "7", "7", true),
        ("int", "7", "007", true),
    ] {
        let xsd = schema(base);
        let xml = format!(r#"<r><k id="{key}"/><ref id="{reference}"/></r>"#);
        dom(&xsd, &xml, valid);
        let checked = crate::support::compile_streaming_str(&xsd, |_| None).unwrap();
        let mut reader = StringEventReader::from_str(&xml);
        let mut session = checked.validate_events();
        let report = loop {
            let Some(event) = reader.next_event().transpose().unwrap() else {
                break session.finish();
            };
            if let Err(error) = session.push(&event) {
                break Err(error);
            }
        }
        .expect("event assessment completes");
        assert_eq!(report.is_valid(), valid, "streaming {xml}: {report:?}");
        assert_eq!(
            report.findings().iter().any(|finding| finding
                .message()
                .contains("keyref 'refs' has no matching key")),
            !valid,
            "streaming {xml}: {report:?}"
        );
    }
    let xsd = schema("QName");
    for (reference, valid) in [("q:sku1", true), ("evil:sku1", false)] {
        let xml = format!(
            r#"<r xmlns:p="urn:a" xmlns:q="urn:a" xmlns:evil="urn:evil"><k id="p:sku1"/><ref id="{reference}"/></r>"#
        );
        dom(&xsd, &xml, valid);
    }
    let xsd = schema("NMTOKEN");
    let (head, tail) = xsd.rsplit_once(r#"type="xs:NMTOKEN""#).unwrap();
    let list = format!(r#"{head}type="L"{tail}"#).replace(
        "</xs:schema>",
        r#"<xs:simpleType name="L"><xs:list itemType="xs:NMTOKEN"/></xs:simpleType></xs:schema>"#,
    );
    for (version, reference, valid) in [
        (SchemaVersion::Xsd11, "a", true),
        (SchemaVersion::Xsd11, "a b", false),
        (SchemaVersion::Xsd10, "a", false),
    ] {
        let options = SchemaOptions::default().with_version(version);
        let compiled = crate::support::compile_str_with_options(&list, |_| None, &options).unwrap();
        let xml = format!(r#"<r><k id="a"/><ref id="{reference}"/></r>"#);
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
        assert_eq!(
            compiled.validate(&doc).unwrap().is_valid(),
            valid,
            "{version:?} {reference:?}"
        );
    }
}

#[test]
fn keyref_refer_must_be_visible_to_the_declaring_document() {
    // A keyref's refer must name a key/unique in the declaring document's own namespace or a
    // namespace it imports; a key in a namespace the document neither owns nor imports does not
    // resolve, even if a same-local-name key exists elsewhere (XSTS IdentityConstraint_w3c/idC019).
    let main = r#"<xsd:schema xmlns:xsd="http://www.w3.org/2001/XMLSchema">
      <xsd:import namespace="diffNS" schemaLocation="b.xsd"/>
      <xsd:element name="root"><xsd:complexType><xsd:sequence>
        <xsd:element ref="bar:root" xmlns:bar="diffNS"/>
      </xsd:sequence></xsd:complexType>
        <xsd:key name="keyName"><xsd:selector xpath=".//keyElement"/><xsd:field xpath="@k"/></xsd:key>
      </xsd:element>
    </xsd:schema>"#;
    // b.xsd (diffNS) has a keyref referring to "keyName", which lives only in the no-namespace main
    // document that b.xsd does not import -> invalid.
    let b = r#"<xsd:schema xmlns:xsd="http://www.w3.org/2001/XMLSchema" targetNamespace="diffNS" xmlns="diffNS">
      <xsd:element name="root"><xsd:complexType><xsd:sequence>
        <xsd:element name="otherElement"/>
      </xsd:sequence></xsd:complexType>
        <xsd:keyref name="kr" refer="keyName"><xsd:selector xpath=".//otherElement"/><xsd:field xpath="@k"/></xsd:keyref>
      </xsd:element>
    </xsd:schema>"#;
    let resolve = move |loc: &str| (loc == "b.xsd").then(|| b.to_string());
    assert!(crate::support::compile_str(main, resolve).is_err());
}

/// A `keyref` whose referred key was never activated must not be silently accepted.
///
/// `bookKey` is declared on `keyholder`, which is optional, while the `keyref` is declared on the
/// always-present document element. When `keyholder` is absent the key's table is never built, so
/// the lookup in `check_pending_keyrefs` misses. Treating that miss as "no constraint to check"
/// accepts every dangling reference; treating it as an empty table reports them, which is what the
/// sibling IDREF path already does.
///
/// The inconsistency is the tell: with `keyholder` present but empty the table exists, is empty,
/// and the very same reference is correctly rejected.
const KEYREF_ABSENT_KEY: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="keyholder" minOccurs="0">
          <xs:complexType>
            <xs:sequence>
              <xs:element name="k" minOccurs="0" maxOccurs="unbounded">
                <xs:complexType>
                  <xs:attribute name="id" type="xs:string"/>
                </xs:complexType>
              </xs:element>
            </xs:sequence>
          </xs:complexType>
          <xs:key name="bookKey">
            <xs:selector xpath="k"/>
            <xs:field xpath="@id"/>
          </xs:key>
        </xs:element>
        <xs:element name="other" minOccurs="0" maxOccurs="unbounded">
          <xs:complexType>
            <xs:sequence>
              <xs:element name="ref" type="xs:string" minOccurs="0"/>
            </xs:sequence>
          </xs:complexType>
        </xs:element>
      </xs:sequence>
    </xs:complexType>
    <xs:keyref name="bookRef" refer="bookKey">
      <xs:selector xpath="other"/>
      <xs:field xpath="ref"/>
    </xs:keyref>
  </xs:element>
</xs:schema>"#;

#[test]
fn keyref_is_rejected_when_its_referred_key_was_never_activated() {
    // Positive control: an empty key table still reaches keyref checking.
    bad_with(
        KEYREF_ABSENT_KEY,
        "<root><keyholder/><other><ref>a</ref></other></root>",
        ValidationErrorCategory::IdentityConstraint,
        "/root",
    );

    // An absent key table must reject the same dangling reference.
    bad_with(
        KEYREF_ABSENT_KEY,
        "<root><other><ref>a</ref></other></root>",
        ValidationErrorCategory::IdentityConstraint,
        "/root",
    );

    // A document with no references at all stays valid either way.
    ok(KEYREF_ABSENT_KEY, "<root><other/></root>");
}

/// Identity-constraint names must be unique within their target namespace across the whole schema,
/// including included documents (XSTS sun IdConstrDefs/targetNS00101m2); the same name reused in a
/// *different* (imported) namespace is fine.
#[test]
fn identity_constraint_names_unique_across_includes() {
    // Two `key`s named KEY in the same target namespace (one inline, one included) → invalid.
    let included = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:a">
        <xs:element name="roota"><xs:complexType><xs:sequence>
          <xs:element name="p" type="xs:string"/>
        </xs:sequence></xs:complexType>
          <xs:key name="KEY"><xs:selector xpath="./p"/><xs:field xpath="."/></xs:key>
        </xs:element>
      </xs:schema>"#;
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:a">
        <xs:include schemaLocation="inc.xsd"/>
        <xs:element name="root"><xs:complexType><xs:sequence>
          <xs:element name="p" type="xs:string"/>
        </xs:sequence></xs:complexType>
          <xs:key name="KEY"><xs:selector xpath="./p"/><xs:field xpath="."/></xs:key>
        </xs:element>
      </xs:schema>"#;
    let resolve = |loc: &str| (loc == "inc.xsd").then(|| included.to_string());
    assert!(crate::support::compile_str(main, resolve).is_err());

    // The same name in a *different* namespace (imported) does not collide.
    let imported = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:b">
        <xs:element name="rootb"><xs:complexType><xs:sequence>
          <xs:element name="p" type="xs:string"/>
        </xs:sequence></xs:complexType>
          <xs:key name="KEY"><xs:selector xpath="./p"/><xs:field xpath="."/></xs:key>
        </xs:element>
      </xs:schema>"#;
    let main2 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:b="urn:b" targetNamespace="urn:a">
        <xs:import schemaLocation="imp.xsd" namespace="urn:b"/>
        <xs:element name="root"><xs:complexType><xs:sequence>
          <xs:element name="p" type="xs:string"/>
        </xs:sequence></xs:complexType>
          <xs:key name="KEY"><xs:selector xpath="./p"/><xs:field xpath="."/></xs:key>
        </xs:element>
      </xs:schema>"#;
    let resolve2 = |loc: &str| (loc == "imp.xsd").then(|| imported.to_string());
    assert!(crate::support::compile_str(main2, resolve2).is_ok());
}

/// An identity-constraint selector/field XPath that uses an undeclared namespace prefix is invalid
/// (XSTS IdentityConstraint_w3c/idI010, idJ011); a declared prefix (or no prefix) is fine.
#[test]
fn identity_constraint_xpath_undeclared_prefix_is_rejected() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let doc = |sel: &str, field: &str| {
        format!(
            r#"<xs:schema {ns} xmlns:known="urn:k">
                 <xs:element name="root">
                   <xs:complexType><xs:sequence>
                     <xs:element name="tid"><xs:complexType>
                       <xs:attribute name="val" type="xs:string"/>
                     </xs:complexType></xs:element>
                   </xs:sequence></xs:complexType>
                   <xs:unique name="uid">
                     <xs:selector xpath="{sel}"/>
                     <xs:field xpath="{field}"/>
                   </xs:unique>
                 </xs:element>
               </xs:schema>"#
        )
    };
    // Undeclared `imp:` prefix in the selector or the field is rejected.
    assert!(crate::support::compile_str(doc("imp:tid", "@val"), |_| None).is_err());
    assert!(crate::support::compile_str(doc(".//tid", "imp:val"), |_| None).is_err());
    // Declared prefixes and unprefixed name tests are fine.
    assert!(crate::support::compile_str(doc("known:tid", "@val"), |_| None).is_ok());
    assert!(crate::support::compile_str(doc(".//tid", "@val"), |_| None).is_ok());
}

/// An identity constraint (`unique`/`key`/`keyref`) may not precede the inline type definition of an
/// `xs:element` (required child order; XSTS IdentityConstraint_w3c/idZ003).
#[test]
fn element_identity_constraint_may_not_precede_inline_type() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    // <unique> before <complexType> => invalid child order.
    assert!(
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns}><xs:element name="r">
             <xs:unique name="u"><xs:selector xpath="a"/><xs:field xpath="@x"/></xs:unique>
             <xs:complexType><xs:sequence><xs:element name="a"/></xs:sequence></xs:complexType>
           </xs:element></xs:schema>"#
            ),
            |_| None
        )
        .is_err()
    );
    // Correct order (type then constraint) is valid.
    assert!(
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns}><xs:element name="r">
             <xs:complexType><xs:sequence><xs:element name="a"/></xs:sequence></xs:complexType>
             <xs:unique name="u"><xs:selector xpath="a"/><xs:field xpath="@x"/></xs:unique>
           </xs:element></xs:schema>"#
            ),
            |_| None
        )
        .is_ok()
    );
}

/// A selector/field only belongs inside a key/unique/keyref, and a bare "@" is not a valid field
/// XPath (XSTS IdentityConstraint_w3c/idE007,idJ002).
#[test]
fn selector_field_placement_and_xpath() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // A top-level field is misplaced.
    assert!(c(r#"<xs:field xpath="@a"/>"#).is_err());
    // A field with a bare "@" step.
    assert!(c(r#"<xs:element name="e"><xs:complexType/><xs:key name="k"><xs:selector xpath="."/><xs:field xpath="@"/></xs:key></xs:element>"#).is_err());
    // A well-formed identity constraint stays valid.
    assert!(c(r#"<xs:element name="e"><xs:complexType/><xs:key name="k"><xs:selector xpath="."/><xs:field xpath="@a"/></xs:key></xs:element>"#).is_ok());
}

/// Identity-constraint XPath has no function calls, and a keyref's field count must match the key
/// it refers to (XSTS IdentityConstraint_w3c/idE014,idH013).
#[test]
fn identity_constraint_xpath_and_keyref_arity() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // A function call in a field XPath.
    assert!(c(r#"<xs:element name="e"><xs:complexType/><xs:key name="k"><xs:selector xpath="."/><xs:field xpath="document('')"/></xs:key></xs:element>"#).is_err());
    // keyref with a different field count than its key.
    assert!(c(r#"<xs:element name="e"><xs:complexType/><xs:key name="k"><xs:selector xpath="."/><xs:field xpath="@a"/></xs:key><xs:keyref name="r" refer="k"><xs:selector xpath="."/><xs:field xpath="@a"/><xs:field xpath="@b"/></xs:keyref></xs:element>"#).is_err());
    // Matching field counts are valid.
    assert!(c(r#"<xs:element name="e"><xs:complexType/><xs:key name="k"><xs:selector xpath="."/><xs:field xpath="@a"/></xs:key><xs:keyref name="r" refer="k"><xs:selector xpath="."/><xs:field xpath="@a"/></xs:keyref></xs:element>"#).is_ok());
}

/// A keyref matches only a key/unique activated on its **own** scope element, not one on a proper
/// ancestor or a sibling scope (XSD cvc-identity-constraint, W3C Bugzilla 4076; XSTS
/// Additional_w3c/addB049, IdentityConstraint_w3c/idZ010).
#[test]
fn keyref_ancestor_scope_resolution() {
    // key on the outer element, keyref on a descendant: per Bugzilla 4076 the keyref refers to a key
    // activated on the *same* element, so a key on a proper ancestor does not satisfy it even when
    // the values coincide (addB049: matching ref-numbers are still invalid).
    let ancestor = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns="foo" targetNamespace="foo" elementFormDefault="qualified">
      <xs:element name="root">
        <xs:complexType><xs:sequence>
          <xs:element name="inner">
            <xs:complexType><xs:sequence>
              <xs:element name="k"/>
              <xs:element name="deep">
                <xs:complexType><xs:sequence><xs:element name="r"/></xs:sequence></xs:complexType>
                <xs:keyref name="kr" refer="ts:theKey" xmlns:ts="foo">
                  <xs:selector xpath="."/><xs:field xpath="./ts:r"/>
                </xs:keyref>
              </xs:element>
            </xs:sequence></xs:complexType>
          </xs:element>
        </xs:sequence></xs:complexType>
        <xs:key name="theKey" xmlns:ts="foo">
          <xs:selector xpath="ts:inner"/><xs:field xpath="./ts:k"/>
        </xs:key>
      </xs:element>
    </xs:schema>"#;
    // The key `theKey` is activated on `root`, but the keyref `kr` is activated on the descendant
    // `deep`: the keyref finds no key table in its own scope, so it is unsatisfied regardless of the
    // value (both a non-matching "XXX" and a "matching" "YYY" are invalid).
    rejected_with(
        crate::support::compile_and_validate(
            ancestor,
            r#"<root xmlns="foo"><inner><k>YYY</k><deep><r>XXX</r></deep></inner></root>"#,
            |_| None,
        ),
        ValidationErrorCategory::IdentityConstraint,
        "/root/inner/deep",
    );
    rejected_with(
        crate::support::compile_and_validate(
            ancestor,
            r#"<root xmlns="foo"><inner><k>YYY</k><deep><r>YYY</r></deep></inner></root>"#,
            |_| None,
        ),
        ValidationErrorCategory::IdentityConstraint,
        "/root/inner/deep",
    );

    // key and keyref on the same element, two sibling instances: a key in one scope must not
    // satisfy a keyref in a sibling scope.
    let sibling = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns="foo" targetNamespace="foo" elementFormDefault="qualified">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="scope" maxOccurs="unbounded">
          <xs:complexType><xs:choice maxOccurs="unbounded">
            <xs:element name="key" type="xs:token"/><xs:element name="ref" type="xs:token"/>
          </xs:choice></xs:complexType>
          <xs:key name="k" xmlns:ts="foo"><xs:selector xpath=".//ts:key"/><xs:field xpath="."/></xs:key>
          <xs:keyref name="kr" refer="ts:k" xmlns:ts="foo"><xs:selector xpath=".//ts:ref"/><xs:field xpath="."/></xs:keyref>
        </xs:element>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    // The ref "abc" is in a sibling scope from the key "abc" -> invalid.
    rejected_with(
        crate::support::compile_and_validate(
            sibling,
            r#"<root xmlns="foo"><scope><key>abc</key></scope><scope><ref>abc</ref></scope></root>"#,
            |_| None,
        ),
        ValidationErrorCategory::IdentityConstraint,
        "/root/scope",
    );
    // Same scope -> valid.
    assert!(
        crate::support::compile_and_validate(
            sibling,
            r#"<root xmlns="foo"><scope><key>abc</key><ref>abc</ref></scope></root>"#,
            |_| None
        )
        .is_ok()
    );
}

/// Identity-constraint keyref matching compares date/time and duration field values by *value*, not
/// lexically: equal instants/durations with different lexical forms match, but a timezone offset
/// that shifts a time onto an adjacent day stays distinct (XSTS saxonData Zone/zone206, zone301).
#[test]
fn keyref_datetime_and_duration_value_equality() {
    // dayTimeDuration: P1DT5H == PT29H == P01DT300M (all 29h).
    let dur = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" elementFormDefault="qualified">
      <xs:element name="doc"><xs:complexType><xs:sequence>
        <xs:element name="target" type="xs:dayTimeDuration"/>
        <xs:element name="equiv" type="xs:dayTimeDuration" maxOccurs="unbounded"/>
      </xs:sequence></xs:complexType>
      <xs:key name="t"><xs:selector xpath="target"/><xs:field xpath="."/></xs:key>
      <xs:keyref name="r" refer="t"><xs:selector xpath="equiv"/><xs:field xpath="."/></xs:keyref>
      </xs:element></xs:schema>"#;
    assert!(crate::support::compile_and_validate(dur, r"<doc><target>P1DT5H</target><equiv>PT29H0M0.000S</equiv><equiv>P01DT300M</equiv></doc>", |_| None).is_ok());
    rejected_with(
        crate::support::compile_and_validate(
            dur,
            r"<doc><target>P1DT5H</target><equiv>PT29H0M0.001S</equiv></doc>",
            |_| None,
        ),
        ValidationErrorCategory::IdentityConstraint,
        "/doc",
    );

    // xs:time: 12:00:00Z == 12:00:00+00:00 == 13:00:00+01:00, but 02:00:00+14:00 is a different day.
    let tm = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" elementFormDefault="qualified">
      <xs:element name="doc"><xs:complexType><xs:sequence>
        <xs:element name="target" type="xs:time"/>
        <xs:element name="equiv" type="xs:time" maxOccurs="unbounded"/>
      </xs:sequence></xs:complexType>
      <xs:key name="t"><xs:selector xpath="target"/><xs:field xpath="."/></xs:key>
      <xs:keyref name="r" refer="t"><xs:selector xpath="equiv"/><xs:field xpath="."/></xs:keyref>
      </xs:element></xs:schema>"#;
    assert!(crate::support::compile_and_validate(tm, r"<doc><target>12:00:00Z</target><equiv>12:00:00+00:00</equiv><equiv>13:00:00+01:00</equiv></doc>", |_| None).is_ok());
    rejected_with(
        crate::support::compile_and_validate(
            tm,
            r"<doc><target>12:00:00Z</target><equiv>02:00:00+14:00</equiv></doc>",
            |_| None,
        ),
        ValidationErrorCategory::IdentityConstraint,
        "/doc",
    );

    // xs:decimal keyref with surrounding whitespace: 5 == 5.0 (whiteSpace=collapse).
    let dec = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" elementFormDefault="qualified">
      <xs:element name="root"><xs:complexType><xs:choice maxOccurs="unbounded">
        <xs:element name="key" type="xs:decimal"/><xs:element name="ref" type="xs:decimal"/>
      </xs:choice></xs:complexType>
      <xs:key name="k"><xs:selector xpath=".//key"/><xs:field xpath="."/></xs:key>
      <xs:keyref name="r" refer="k"><xs:selector xpath=".//ref"/><xs:field xpath="."/></xs:keyref>
      </xs:element></xs:schema>"#;
    assert!(
        crate::support::compile_and_validate(
            dec,
            "<root><key> 5 </key><ref> 5.0 </ref></root>",
            |_| None
        )
        .is_ok()
    );
}

#[test]
fn key_field_on_skip_wildcard_attribute_is_invalid() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    // key field @bar, but bar is matched by a skip anyAttribute -> unassessed -> invalid.
    let skip = format!(
        r###"<xs:schema {ns}><xs:element name="foo"><xs:complexType><xs:anyAttribute namespace="##any" processContents="skip"/></xs:complexType><xs:key name="k"><xs:selector xpath="."/><xs:field xpath="@bar"/></xs:key></xs:element></xs:schema>"###
    );
    rejected_with(
        crate::support::compile_and_validate(&skip, r#"<foo bar="abc"/>"#, |_| None),
        ValidationErrorCategory::IdentityConstraint,
        "/foo",
    );
    // A declared attribute of a simple type is a valid field.
    let declared = format!(
        r#"<xs:schema {ns}><xs:element name="foo"><xs:complexType><xs:attribute name="bar" type="xs:string"/></xs:complexType><xs:key name="k"><xs:selector xpath="."/><xs:field xpath="@bar"/></xs:key></xs:element></xs:schema>"#
    );
    assert!(
        crate::support::compile_and_validate(&declared, r#"<foo bar="abc"/>"#, |_| None).is_ok()
    );
}

#[test]
fn identity_constraint_xpath_restricted_grammar() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:ns="urn:ns""#;
    // Wrap a selector xpath in a minimal key/unique schema.
    let sel = |xp: &str| {
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns}><xs:element name="r"><xs:complexType><xs:sequence><xs:element name="e"/></xs:sequence></xs:complexType><xs:unique name="u"><xs:selector xpath="{xp}"/><xs:field xpath="@a"/></xs:unique></xs:element></xs:schema>"#
            ),
            |_| None,
        )
    };
    let fld = |xp: &str| {
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns}><xs:element name="r"><xs:complexType><xs:sequence><xs:element name="e"/></xs:sequence></xs:complexType><xs:unique name="u"><xs:selector xpath=".//e"/><xs:field xpath="{xp}"/></xs:unique></xs:element></xs:schema>"#
            ),
            |_| None,
        )
    };
    // Valid selector forms (XSTS IdentityConstraint_w3c/idI*, idF/idG/idH), including whitespace
    // between tokens.
    for ok in [
        ".",
        ".//e",
        "e/f",
        "*",
        "child::e",
        "child ::e",
        "e | f",
        ". //.",
        "ns:*",
    ] {
        assert!(sel(ok).is_ok(), "selector {ok:?} should be valid");
    }
    // Invalid selector forms (idI006/014/018/028/145/148/149).
    for bad in [
        "child::",
        "e :*",
        ".//",
        ".//.//e",
        "self::*",
        "attribute::*",
        "@a",
        "./ /.",
    ] {
        assert!(sel(bad).is_err(), "selector {bad:?} should be invalid");
    }
    // Fields additionally allow a trailing attribute step (idJ021 "@ *").
    for ok in ["@a", "e/@a", ".", "attribute::a", "@ *", "@ns:a"] {
        assert!(fld(ok).is_ok(), "field {ok:?} should be valid");
    }
    for bad in ["attribute::", ".///@a", "self::*", "@a/b"] {
        assert!(fld(bad).is_err(), "field {bad:?} should be invalid");
    }
}

/// Identity-constraint selector/field XPaths resolve prefixed name tests against the schema's
/// namespaces (XSTS Wild/wild101), ignore nodes inside skip-wildcard content (XSTS Wild/wild103),
/// and compare keyref values by typed value (XSTS suntest identity).
#[test]
fn namespaces_resolve_and_skip_wildcard_content_is_ignored() {
    let schema = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" \
          xmlns:s=\"urn:s\" targetNamespace=\"urn:s\" elementFormDefault=\"qualified\">\
        <xs:element name=\"doc\"><xs:complexType><xs:sequence>\
          <xs:choice maxOccurs=\"unbounded\">\
            <xs:element ref=\"s:note\"/><xs:element ref=\"s:wrapper\"/></xs:choice>\
        </xs:sequence></xs:complexType>\
        <xs:key name=\"k\"><xs:selector xpath=\".//s:note\"/><xs:field xpath=\"@id\"/></xs:key>\
        </xs:element>\
        <xs:element name=\"note\"><xs:complexType><xs:attribute name=\"id\" type=\"xs:string\"/></xs:complexType></xs:element>\
        <xs:element name=\"wrapper\"><xs:complexType mixed=\"true\"><xs:sequence>\
          <xs:any namespace=\"##any\" processContents=\"skip\" minOccurs=\"0\" maxOccurs=\"unbounded\"/>\
        </xs:sequence></xs:complexType></xs:element></xs:schema>";
    let doc = |body: &str| format!("<s:doc xmlns:s=\"urn:s\">{body}</s:doc>");
    // Distinct ids -> valid (the prefixed selector resolves and finds the notes).
    assert!(
        crate::support::compile_and_validate(
            schema,
            &doc("<s:note id=\"a\"/><s:note id=\"b\"/>"),
            |_| { None }
        )
        .is_ok()
    );
    // Duplicate ids in normal content -> the key is violated.
    rejected_with(
        crate::support::compile_and_validate(
            schema,
            &doc("<s:note id=\"a\"/><s:note id=\"a\"/>"),
            |_| None,
        ),
        ValidationErrorCategory::IdentityConstraint,
        "/doc",
    );
    // A duplicate id inside skip-wildcard content is not assessed -> still valid.
    assert!(
        crate::support::compile_and_validate(
            schema,
            &doc("<s:note id=\"a\"/><s:wrapper><s:note id=\"a\"/></s:wrapper>"),
            |_| None
        )
        .is_ok()
    );
}

/// A `unique`/`key` constraint over a numeric field compares by value, so lexically-different but
/// numerically-equal values (decimal 3.0 and 3) are duplicates (XSD Identity-constraint; XSTS
/// IdentityConstraint_w3c/idF010). Non-numeric fields still compare lexically.
#[test]
fn unique_over_numeric_field_compares_by_value() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let schema = format!(
        r#"<xs:schema {ns}><xs:element name="root"><xs:complexType><xs:sequence><xs:element ref="uid" maxOccurs="unbounded"/></xs:sequence></xs:complexType><xs:unique name="u"><xs:selector xpath=".//uid"/><xs:field xpath="@val"/></xs:unique></xs:element><xs:element name="uid"><xs:complexType><xs:attribute name="val" type="xs:decimal"/></xs:complexType></xs:element></xs:schema>"#
    );
    // 3.0 and 3 are the same decimal value -> uniqueness violation.
    rejected_with(
        crate::support::compile_and_validate(
            &schema,
            r#"<root><uid val="3.0"/><uid val="3"/></root>"#,
            |_| None,
        ),
        ValidationErrorCategory::IdentityConstraint,
        "/root",
    );
    // Distinct decimals are fine.
    assert!(
        crate::support::compile_and_validate(
            &schema,
            r#"<root><uid val="3.0"/><uid val="4"/></root>"#,
            |_| None
        )
        .is_ok()
    );
}

/// A unique/key field that selects a complex-typed element (no simple value) is invalid, and an
/// absent field whose attribute declaration has a default/fixed takes that value for uniqueness
/// (XSTS IdentityConstraint_w3c/idG006, idK012, idF016, idG011).
#[test]
fn identity_field_typing_complex_and_default() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    // Field selects a complex-typed local element `pid` -> invalid.
    let s_complex = format!(
        r#"<xs:schema {ns}><xs:element name="root"><xs:complexType><xs:sequence><xs:element ref="uid" maxOccurs="unbounded"/></xs:sequence></xs:complexType><xs:key name="k"><xs:selector xpath=".//uid"/><xs:field xpath="pid"/></xs:key></xs:element><xs:element name="uid"><xs:complexType><xs:sequence><xs:element name="pid"><xs:complexType><xs:attribute name="p" type="xs:string"/></xs:complexType></xs:element></xs:sequence></xs:complexType></xs:element></xs:schema>"#
    );
    rejected_with(
        crate::support::compile_and_validate(
            &s_complex,
            r#"<root><uid><pid p="1"/></uid></root>"#,
            |_| None,
        ),
        ValidationErrorCategory::IdentityConstraint,
        "/root",
    );

    // Two uids: one with val="test", one absent (default="test") -> duplicate unique -> invalid.
    let s_default = format!(
        r#"<xs:schema {ns}><xs:element name="root"><xs:complexType><xs:sequence><xs:element ref="uid" maxOccurs="unbounded"/></xs:sequence></xs:complexType><xs:unique name="u"><xs:selector xpath=".//uid"/><xs:field xpath="@val"/></xs:unique></xs:element><xs:element name="uid"><xs:complexType><xs:attribute name="val" type="xs:string" default="test"/></xs:complexType></xs:element></xs:schema>"#
    );
    rejected_with(
        crate::support::compile_and_validate(
            &s_default,
            r#"<root><uid val="test"/><uid/></root>"#,
            |_| None,
        ),
        ValidationErrorCategory::IdentityConstraint,
        "/root",
    );
    // Distinct values are fine.
    assert!(
        crate::support::compile_and_validate(
            &s_default,
            r#"<root><uid val="a"/><uid val="b"/></root>"#,
            |_| None
        )
        .is_ok()
    );
}

#[test]
fn skip_wildcard_subtrees_are_ignored() {
    let xsd = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:any namespace="##any" processContents="skip" maxOccurs="unbounded"/>
      </xs:sequence></xs:complexType>
        <xs:unique name="u"><xs:selector xpath=".//*"/><xs:field xpath="@id"/></xs:unique>
      </xs:element>
    </xs:schema>"###;
    assert!(
        compile_and_validate(
            xsd,
            r#"<root xmlns:f="urn:f"><f:wrapper><item id="same"/></f:wrapper><f:wrapper><item id="same"/></f:wrapper></root>"#,
         |_| None)
        .is_ok()
    );
}

#[test]
fn identity_equality_depth_limits_cover_explicit_and_defaulted_union_fields() {
    Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            use core::fmt::Write as _;

            for depth in [255, 256] {
                let mut types = String::new();
                for index in 0..depth {
                    let member = if index + 1 == depth {
                        "xs:string".to_string()
                    } else {
                        format!("U{}", index + 1)
                    };
                    writeln!(
                        types,
                        r#"<xs:simpleType name="U{index}"><xs:union memberTypes="{member}"/></xs:simpleType>"#
                    )
                    .unwrap();
                }
                let xsd = format!(
                    r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                      {types}
                      <xs:element name="root"><xs:complexType><xs:sequence>
                        <xs:element name="row"><xs:complexType>
                          <xs:attribute name="code" type="U0" default="value"/>
                        </xs:complexType></xs:element>
                      </xs:sequence></xs:complexType>
                        <xs:unique name="codes">
                          <xs:selector xpath="row"/><xs:field xpath="@code"/>
                        </xs:unique>
                      </xs:element>
                    </xs:schema>"#
                );
                let schema = compile_str(&xsd, |_| None).unwrap();
                for source in [
                    "<root><row code='value'/></root>",
                    "<root><row/></root>",
                ] {
                    let document = ReadOnlyDocument::parse(StringEventReader::from_str(source))
                        .unwrap();
                    let result = schema.validate(&document).unwrap().into_result();
                    assert_eq!(result.is_ok(), depth == 255, "depth {depth}, {source}");
                    if let Err(errors) = result {
                        assert!(
                            errors.to_string().contains(
                                "identity field type nesting exceeds the equality depth limit"
                            ),
                            "{errors}"
                        );
                    }
                }
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn defaulted_mixed_content_fields_participate_in_identity_constraints() {
    for constraint in ["unique", "key"] {
        let xsd = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="root"><xs:complexType><xs:sequence>
                <xs:element name="row" maxOccurs="unbounded"><xs:complexType><xs:sequence>
                  <xs:element name="code" minOccurs="0" default="same">
                    <xs:complexType mixed="true"><xs:sequence/></xs:complexType>
                  </xs:element>
                </xs:sequence></xs:complexType></xs:element>
              </xs:sequence></xs:complexType>
                <xs:{constraint} name="codes">
                  <xs:selector xpath="row"/><xs:field xpath="code"/>
                </xs:{constraint}>
              </xs:element>
            </xs:schema>"#
        );
        ok(&xsd, "<root><row><code/></row></root>");
        let errors = messages(&xsd, "<root><row><code/></row><row><code/></row></root>");
        let expected = format!("duplicate value for {constraint} 'codes'");
        assert!(
            errors.iter().any(|error| error.contains(&expected)),
            "{errors:?}"
        );
    }
}

#[test]
fn identity_constraint_defaults_participate_in_duplicate_detection() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="row" maxOccurs="unbounded"><xs:complexType>
          <xs:attribute name="code" type="xs:string" default="same"/>
        </xs:complexType></xs:element>
      </xs:sequence></xs:complexType>
        <xs:unique name="codes"><xs:selector xpath="row"/><xs:field xpath="@code"/></xs:unique>
      </xs:element>
    </xs:schema>"#;
    let errors = messages(xsd, "<root><row/><row/></root>");
    assert!(
        errors
            .iter()
            .any(|e| e.contains("duplicate value for unique 'codes'")),
        "{errors:?}"
    );
}

#[test]
fn typed_binary_and_duration_keys_do_not_lose_value_information() {
    for (base, a, b, valid) in [
        ("base64Binary", "Y Q = =", "YQ==", false),
        ("hexBinary", "af", "AF", false),
        ("duration", "P1DT5H", "PT29H", false),
        (
            "duration",
            "PT1.0000000000000000001S",
            "PT1.0000000000000000002S",
            true,
        ),
        (
            "duration",
            "-PT0.0000000000000000001S",
            "PT0.0000000000000000001S",
            true,
        ),
    ] {
        let xsd = identity_schema(base, false);
        let xml = format!("<r><v>{a}</v><v>{b}</v></r>");
        if valid {
            ok(&xsd, &xml);
        } else {
            bad_with(
                &xsd,
                &xml,
                ValidationErrorCategory::IdentityConstraint,
                "/r",
            );
        }
    }
}

#[test]
fn defaulted_identity_attributes_use_the_same_typed_value_as_explicit_attributes() {
    for (base, default, explicit, valid) in [
        ("boolean", "true", "1", false),
        ("string", " a ", "a", true),
        ("integer", "9007199254740992", "9007199254740993", true),
    ] {
        let xsd = identity_schema(base, true).replace(
            &format!(r#"name="a" type="xs:{base}""#),
            &format!(r#"name="a" type="xs:{base}" default="{default}""#),
        );
        let xml = format!(r#"<r><v/><v a="{explicit}"/></r>"#);
        if valid {
            ok(&xsd, &xml);
        } else {
            bad_with(
                &xsd,
                &xml,
                ValidationErrorCategory::IdentityConstraint,
                "/r",
            );
        }
    }
}

fn check_streaming(xsd: &str, xml: &str, valid: bool) {
    let checked = crate::support::compile_streaming_str(xsd, |_| None).unwrap();
    let mut reader = StringEventReader::from_str(xml);
    let mut session = checked.validate_events();
    let result = loop {
        let Some(event) = reader.next_event().transpose().unwrap() else {
            break session.finish();
        };
        if let Err(error) = session.push(&event) {
            break Err(error);
        }
    };
    let report = result.expect("event assessment completes");
    assert_eq!(report.is_valid(), valid, "event {xml}: {report:?}");
    if !valid {
        assert!(
            report
                .findings()
                .iter()
                .any(|finding| finding.message().contains("duplicate")),
            "{report:?}"
        );
    }
    #[cfg(feature = "std")]
    {
        let mut session = checked.byte_validator();
        let result = session.push(xml.as_bytes()).and_then(|()| session.finish());
        let report = result.expect("byte assessment completes");
        assert_eq!(report.is_valid(), valid, "byte {xml}: {report:?}");
    }
}

#[test]
fn typed_unique_is_lossless_for_element_and_attribute_fields() {
    for attribute in [false, true] {
        for (base, a, b, valid) in [
            ("boolean", "true", "1", false),
            ("boolean", "false", "0", false),
            ("string", " a ", "a", true),
            ("token", " a ", "a", false),
            ("integer", "9007199254740992", "9007199254740993", true),
            (
                "decimal",
                "1.0000000000000000001",
                "1.0000000000000000002",
                true,
            ),
            ("decimal", "+001.000", "1", false),
        ] {
            let xsd = identity_schema(base, attribute);
            let item = |v| {
                if attribute {
                    format!(r#"<v a="{v}"/>"#)
                } else {
                    format!("<v>{v}</v>")
                }
            };
            let xml = format!("<r>{}{}</r>", item(a), item(b));
            let compiled = compile_str(&xsd, |_| None).unwrap();
            let doc = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
            let result = compiled
                .validate(&doc)
                .expect("assessment completed")
                .into_result();
            assert_eq!(result.is_ok(), valid, "{base}: {result:?}");
            if let Err(error) = result {
                assert!(error.iter().any(|m| m.message().contains("duplicate")));
            }
            check_streaming(&xsd, &xml, valid);
        }
    }
}

#[test]
fn uniqueness_uses_effective_union_members_and_list_items() {
    for (definition, a, b, valid) in [
        (
            r#"<xs:union memberTypes="xs:boolean xs:string"/>"#,
            "true",
            "1",
            false,
        ),
        (
            r#"<xs:union memberTypes="xs:integer xs:string"/>"#,
            "9007199254740992",
            "9007199254740993",
            true,
        ),
        (
            r#"<xs:list itemType="xs:boolean"/>"#,
            "true false",
            "1 0",
            false,
        ),
        (
            r#"<xs:list itemType="xs:integer"/>"#,
            "9007199254740992",
            "9007199254740993",
            true,
        ),
    ] {
        let xsd = identity_schema("string", false)
            .replace(r#"<xs:restriction base="xs:string"/>"#, definition);
        let xml = format!("<r><v>{a}</v><v>{b}</v></r>");
        if valid {
            ok(&xsd, &xml);
        } else {
            bad_with(
                &xsd,
                &xml,
                ValidationErrorCategory::IdentityConstraint,
                "/r",
            );
        }
    }
}

/// An identity-constraint `ref` naming a constraint that exists but is itself unparseable (here,
/// an `xs:key` with no `xs:selector`) reports an unresolved reference rather than silently
/// resolving to a half-built constraint.
#[test]
fn identity_constraint_ref_to_an_unparseable_definition_does_not_resolve() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root">
        <xs:complexType><xs:sequence>
          <xs:element name="a" maxOccurs="unbounded"/>
        </xs:sequence></xs:complexType>
        <xs:key name="K"/>
        <xs:key ref="K"/>
      </xs:element>
    </xs:schema>"#;

    let errors = compile_and_validate(schema, "<root><a/></root>", |_| None)
        .expect_err("the selectorless xs:key is not a usable definition");
    let crate::support::TestXsdError::Schema(error) = errors else {
        panic!("expected schema error, got {errors:?}");
    };
    assert_eq!(
        error.to_string(),
        "identity-constraint ref \"K\" does not resolve; xs:key requires exactly one \
         xs:selector; xs:key requires at least one xs:field"
    );
}

/// A key on a qualified attribute field takes the default of that attribute's declaration, found by
/// expanded name, when the attribute is absent.
#[test]
fn a_qualified_field_attribute_takes_its_declared_default() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:t" targetNamespace="urn:t" elementFormDefault="qualified" attributeFormDefault="qualified">
      <xs:element name="root">
        <xs:complexType><xs:sequence>
          <xs:element name="row" maxOccurs="unbounded"><xs:complexType>
            <xs:attribute name="code" type="xs:string" default="x"/>
          </xs:complexType></xs:element>
        </xs:sequence></xs:complexType>
        <xs:key name="k"><xs:selector xpath="t:row"/><xs:field xpath="@t:code"/></xs:key>
      </xs:element>
    </xs:schema>"#;
    ok(schema, r#"<t:root xmlns:t="urn:t"><t:row/></t:root>"#);
    let findings = crate::support::invalid_findings(compile_and_validate(
        schema,
        r#"<t:root xmlns:t="urn:t"><t:row/><t:row/></t:root>"#,
        |_| None,
    ));
    assert!(
        findings.iter().any(|finding| finding.category()
            == ValidationErrorCategory::IdentityConstraint
            && finding.to_string().contains("duplicate value for key 'k'")),
        "{findings:?}"
    );
}

/// A missing qualified field attribute does not take the default of an unqualified attribute that
/// shares its local name.
#[test]
fn a_qualified_field_attribute_ignores_an_unqualified_namesake_default() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:t" targetNamespace="urn:t" elementFormDefault="qualified" attributeFormDefault="qualified">
      <xs:attribute name="code" type="xs:string"/>
      <xs:element name="root">
        <xs:complexType><xs:sequence>
          <xs:element name="row" maxOccurs="unbounded"><xs:complexType>
            <xs:attribute ref="t:code"/>
            <xs:attribute name="code" form="unqualified" type="xs:string" default="y"/>
          </xs:complexType></xs:element>
        </xs:sequence></xs:complexType>
        <xs:key name="k"><xs:selector xpath="t:row"/><xs:field xpath="@t:code"/></xs:key>
      </xs:element>
    </xs:schema>"#;
    ok(
        schema,
        r#"<t:root xmlns:t="urn:t"><t:row t:code="1"/></t:root>"#,
    );
    let findings = crate::support::invalid_findings(compile_and_validate(
        schema,
        r#"<t:root xmlns:t="urn:t"><t:row/></t:root>"#,
        |_| None,
    ));
    assert!(
        findings.iter().any(|finding| finding
            .to_string()
            .contains("key 'k' is missing a field value")),
        "{findings:?}"
    );
}

/// A keyref matches only the key that its `refer` names by expanded name, even when the same element
/// applies another key with the same local name from a different namespace.
#[test]
fn a_keyref_matches_only_the_key_named_by_its_expanded_name() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let options = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    let imported = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:b">
      <xs:element name="holder">
        <xs:complexType/>
        <xs:key name="k"><xs:selector xpath="y"/><xs:field xpath="@v"/></xs:key>
      </xs:element>
    </xs:schema>"#;
    let resolver = |location: &str| (location == "b.xsd").then(|| imported.to_string());
    let main = |refer: &str, foreign_first: bool| {
        let local = r#"<xs:key name="k"><xs:selector xpath="x"/><xs:field xpath="@v"/></xs:key>"#;
        let foreign = r#"<xs:key ref="b:k"/>"#;
        let keys = if foreign_first {
            format!("{foreign}{local}")
        } else {
            format!("{local}{foreign}")
        };
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:a="urn:a" xmlns:b="urn:b" targetNamespace="urn:a">
              <xs:import namespace="urn:b" schemaLocation="b.xsd"/>
              <xs:complexType name="V"><xs:attribute name="v" type="xs:string"/></xs:complexType>
              <xs:element name="root">
                <xs:complexType><xs:sequence>
                  <xs:element name="x" type="a:V" maxOccurs="unbounded"/>
                  <xs:element name="y" type="a:V" maxOccurs="unbounded"/>
                  <xs:element name="r" type="a:V" maxOccurs="unbounded"/>
                </xs:sequence></xs:complexType>
                {keys}
                <xs:keyref name="kr" refer="{refer}"><xs:selector xpath="r"/><xs:field xpath="@v"/></xs:keyref>
              </xs:element>
            </xs:schema>"#
        )
    };
    let instance =
        |r: &str| format!(r#"<a:root xmlns:a="urn:a"><x v="1"/><y v="2"/><r v="{r}"/></a:root>"#);
    for foreign_first in [false, true] {
        for (refer, value, valid) in [
            ("a:k", "1", true),
            ("a:k", "2", false),
            ("b:k", "2", true),
            ("b:k", "1", false),
        ] {
            let xsd = main(refer, foreign_first);
            let xml = instance(value);
            let dom =
                crate::support::compile_and_validate_configured(&xsd, &xml, resolver, &options);
            assert_eq!(
                dom.is_ok(),
                valid,
                "DOM refer={refer} value={value} foreign_first={foreign_first}: {dom:?}"
            );
            if !valid {
                let findings = crate::support::invalid_findings(dom);
                assert!(
                    findings.iter().any(|finding| finding
                        .to_string()
                        .contains("keyref 'kr' has no matching key")),
                    "{findings:?}"
                );
            }
            let checked =
                crate::support::compile_streaming_str_with_options(&xsd, resolver, &options)
                    .unwrap();
            let mut reader = StringEventReader::from_str(&xml);
            let mut session = checked.validate_events();
            let report = loop {
                let Some(event) = reader.next_event().transpose().unwrap() else {
                    break session.finish();
                };
                if let Err(error) = session.push(&event) {
                    break Err(error);
                }
            }
            .expect("event assessment completes");
            assert_eq!(
                report.is_valid(),
                valid,
                "streaming refer={refer} value={value} foreign_first={foreign_first}: {report:?}"
            );
        }
    }
}

/// A selector or field resolves its prefixes with the bindings in scope at its own element, even
/// when the constraint element binds the same prefix to another namespace.
pub(crate) const OWN_PREFIX_IDENTITY: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
    targetNamespace="urn:t" elementFormDefault="qualified" attributeFormDefault="qualified">
  <xs:element name="root"><xs:complexType><xs:sequence>
    <xs:element name="item" maxOccurs="unbounded"><xs:complexType>
      <xs:attribute name="a" type="xs:string"/></xs:complexType></xs:element>
  </xs:sequence></xs:complexType>
  <xs:unique name="values" xmlns:q="urn:wrong">
    <xs:selector xmlns:s="urn:t" xpath="s:item"/>
    <xs:field xmlns:q="urn:t" xpath="@q:a"/>
  </xs:unique>
  </xs:element>
</xs:schema>"#;

#[test]
fn identity_xpaths_resolve_prefixes_declared_on_their_own_selector_and_field() {
    bad_with(
        OWN_PREFIX_IDENTITY,
        r#"<root xmlns="urn:t" xmlns:t="urn:t"><item t:a="1"/><item t:a="1"/></root>"#,
        ValidationErrorCategory::IdentityConstraint,
        "/root",
    );
    ok(
        OWN_PREFIX_IDENTITY,
        r#"<root xmlns="urn:t" xmlns:t="urn:t"><item t:a="1"/><item t:a="2"/></root>"#,
    );
}

#[test]
fn bubbled_keys_handle_conflicting_siblings_shadowing_and_out_of_scope_subtrees() {
    // Three sibling <leaf> scopes under a shared <mid> share the (root, mid) edge, trigger
    // duplicate-key conflict removal on the second sibling, and hit the already-conflicted skip
    // on the third sibling.
    let conflicting_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root">
        <xs:complexType>
          <xs:sequence>
            <xs:element name="mid">
              <xs:complexType>
                <xs:sequence>
                  <xs:element name="leaf" maxOccurs="unbounded">
                    <xs:complexType>
                      <xs:sequence>
                        <xs:element name="item" maxOccurs="unbounded">
                          <xs:complexType><xs:attribute name="id" type="xs:string" use="required"/></xs:complexType>
                        </xs:element>
                      </xs:sequence>
                    </xs:complexType>
                    <xs:key name="k">
                      <xs:selector xpath="item"/>
                      <xs:field xpath="@id"/>
                    </xs:key>
                  </xs:element>
                </xs:sequence>
              </xs:complexType>
            </xs:element>
            <xs:element name="ref" maxOccurs="unbounded">
              <xs:complexType><xs:attribute name="to" type="xs:string" use="required"/></xs:complexType>
            </xs:element>
          </xs:sequence>
        </xs:complexType>
        <xs:keyref name="kr" refer="k">
          <xs:selector xpath="ref"/>
          <xs:field xpath="@to"/>
        </xs:keyref>
      </xs:element>
    </xs:schema>"#;
    ok(
        conflicting_xsd,
        r#"<root><mid><leaf><item id="dup"/><item id="ok"/></leaf><leaf><item id="dup"/></leaf><leaf><item id="dup"/></leaf></mid><ref to="ok"/></root>"#,
    );
    bad_with(
        conflicting_xsd,
        r#"<root><mid><leaf><item id="dup"/><item id="ok"/></leaf><leaf><item id="dup"/></leaf><leaf><item id="dup"/></leaf></mid><ref to="dup"/></root>"#,
        ValidationErrorCategory::IdentityConstraint,
        "/root",
    );

    // An intermediate recursive scope activating the same key shadows deeper descendant
    // activations.
    let shadowed_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="mid">
        <xs:complexType>
          <xs:sequence>
            <xs:element name="item">
              <xs:complexType><xs:attribute name="id" type="xs:string" use="required"/></xs:complexType>
            </xs:element>
            <xs:element ref="mid" minOccurs="0"/>
          </xs:sequence>
        </xs:complexType>
        <xs:key name="k">
          <xs:selector xpath="item"/>
          <xs:field xpath="@id"/>
        </xs:key>
      </xs:element>
      <xs:element name="root">
        <xs:complexType>
          <xs:sequence>
            <xs:element ref="mid"/>
            <xs:element name="ref">
              <xs:complexType><xs:attribute name="to" type="xs:string" use="required"/></xs:complexType>
            </xs:element>
          </xs:sequence>
        </xs:complexType>
        <xs:keyref name="kr" refer="k">
          <xs:selector xpath="ref"/>
          <xs:field xpath="@to"/>
        </xs:keyref>
      </xs:element>
    </xs:schema>"#;
    ok(
        shadowed_xsd,
        r#"<root><mid><item id="mid_key"/><mid><item id="leaf_key"/></mid></mid><ref to="mid_key"/></root>"#,
    );
    bad_with(
        shadowed_xsd,
        r#"<root><mid><item id="mid_key"/><mid><item id="leaf_key"/></mid></mid><ref to="leaf_key"/></root>"#,
        ValidationErrorCategory::IdentityConstraint,
        "/root",
    );
}

#[test]
fn bubbled_keys_ignore_out_of_scope_sibling_subtrees() {
    // Keys declared in a sibling subtree never bubble into a peer keyref scope.
    let out_of_scope_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root">
        <xs:complexType>
          <xs:sequence>
            <xs:element name="other">
              <xs:complexType>
                <xs:sequence>
                  <xs:element name="item">
                    <xs:complexType><xs:attribute name="id" type="xs:string" use="required"/></xs:complexType>
                  </xs:element>
                </xs:sequence>
              </xs:complexType>
              <xs:key name="k">
                <xs:selector xpath="item"/>
                <xs:field xpath="@id"/>
              </xs:key>
            </xs:element>
            <xs:element name="box">
              <xs:complexType>
                <xs:sequence>
                  <xs:element name="ref">
                    <xs:complexType><xs:attribute name="to" type="xs:string" use="required"/></xs:complexType>
                  </xs:element>
                </xs:sequence>
              </xs:complexType>
              <xs:keyref name="kr" refer="k">
                <xs:selector xpath="ref"/>
                <xs:field xpath="@to"/>
              </xs:keyref>
            </xs:element>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    bad_with(
        out_of_scope_xsd,
        r#"<root><other><item id="x"/></other><box><ref to="x"/></box></root>"#,
        ValidationErrorCategory::IdentityConstraint,
        "/root/box",
    );
}

#[test]
fn identity_field_comments_and_multiple_defaulted_descendant_attributes() {
    // Non-text descendants (comments / PIs) inside a field element are skipped when measuring
    // identity string value without affecting duplicate detection.
    let comment_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root">
        <xs:complexType>
          <xs:sequence>
            <xs:element name="item" maxOccurs="unbounded">
              <xs:complexType>
                <xs:sequence><xs:element name="k" type="xs:string"/></xs:sequence>
              </xs:complexType>
            </xs:element>
          </xs:sequence>
        </xs:complexType>
        <xs:unique name="u">
          <xs:selector xpath="item"/>
          <xs:field xpath="k"/>
        </xs:unique>
      </xs:element>
    </xs:schema>"#;
    ok(
        comment_xsd,
        "<root><item><k><!-- note -->a</k></item><item><k><?pi data?>b</k></item></root>",
    );
    bad_with(
        comment_xsd,
        "<root><item><k><!-- note -->a</k></item><item><k>a</k></item></root>",
        ValidationErrorCategory::IdentityConstraint,
        "/root",
    );

    // Descendant attribute fields reject multiple defaulted attributes and mixed explicit +
    // defaulted attributes on sibling descendants of one target.
    let default_attr_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root">
        <xs:complexType>
          <xs:sequence>
            <xs:element name="item" maxOccurs="unbounded">
              <xs:complexType>
                <xs:sequence>
                  <xs:element name="child" maxOccurs="unbounded">
                    <xs:complexType>
                      <xs:attribute name="a" type="xs:string" default="def"/>
                    </xs:complexType>
                  </xs:element>
                </xs:sequence>
              </xs:complexType>
            </xs:element>
          </xs:sequence>
        </xs:complexType>
        <xs:unique name="u">
          <xs:selector xpath="item"/>
          <xs:field xpath="child/@a"/>
        </xs:unique>
      </xs:element>
    </xs:schema>"#;
    ok(default_attr_xsd, "<root><item><child/></item></root>");
    for multi in [
        "<root><item><child/><child/></item></root>",
        r#"<root><item><child a="explicit"/><child/></item></root>"#,
    ] {
        let msgs = messages(default_attr_xsd, multi);
        assert!(
            msgs.iter()
                .any(|m| m.contains("selects more than one node")),
            "{multi}: {msgs:?}"
        );
    }
}
