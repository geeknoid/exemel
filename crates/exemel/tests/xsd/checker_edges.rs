//! Rarely taken paths of instance assessment: references into unloaded namespaces, work limits
//! that run out between steps, large attribute sets and content models, and identity fields with
//! unusual types or owners.
#![expect(
    clippy::literal_string_with_formatting_args,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::support::{bad, compile_str, messages, ok, wrap_in_schema};
use crate::tiny_document::{OwnedExpandedName, OwnedQName, Row, TinyDocument};
use exemel::ErrorCategory;
use exemel::dom::Navigator;
use exemel::dom::ReadOnlyDocument as Document;
use exemel::dom::SourceDocument;
use exemel::model::NodeKind;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::Schema;
use exemel::xsd::TypeKind;
use std::fmt::Write as _;
use std::thread::Builder;

/// Validates `xml` under every work limit from zero up until one admits the whole assessment,
/// asserting that every smaller limit fails as a resource limit and that the first admitted
/// verdict matches the verdict without a limit. Returns that verdict.
fn assess_under_every_work_limit(xsd: &str, xml: &str) -> bool {
    let document = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let mut schema = compile_str(xsd, |_| None).unwrap();
    let unlimited = schema.validate(&document).unwrap().is_valid();
    for limit in 0..1_000_000 {
        schema = schema.with_max_validation_work(limit);
        match schema.validate(&document) {
            Ok(report) => {
                assert_eq!(report.is_valid(), unlimited, "work limit {limit}");
                return unlimited;
            }
            Err(error) => assert_eq!(
                error.category(),
                ErrorCategory::ResourceLimit,
                "work limit {limit}: {error}"
            ),
        }
    }
    panic!("no work limit below a million admits the assessment");
}

/// The messages of every finding that `schema` reports for `document`.
fn findings<N: Navigator + ?Sized>(schema: &Schema, document: &N) -> Vec<String> {
    schema
        .validate(document)
        .unwrap()
        .findings()
        .iter()
        .map(|finding| finding.message().to_string())
        .collect()
}

const UNLOADED_NAMESPACE: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
    xmlns:o="urn:other">
  <xs:import namespace="urn:other"/>
  <xs:element name="opaque" type="o:Missing"/>
  <xs:element name="open" type="xs:anyType"/>
  <xs:element name="chosen" type="xs:anyType">
    <xs:alternative test="@kind = 'other'" type="o:Missing"/>
  </xs:element>
</xs:schema>"#;

#[test]
fn types_in_an_unloaded_namespace_fail_only_the_elements_that_use_them() {
    let errors = messages(UNLOADED_NAMESPACE, "<opaque/>");
    assert!(
        errors
            .iter()
            .any(|e| e.contains("element type has an unresolved schema reference")),
        "{errors:?}"
    );
    let errors = messages(UNLOADED_NAMESPACE, r#"<chosen kind="other"/>"#);
    assert!(
        errors
            .iter()
            .any(|e| e.contains("selected type has an unresolved schema reference")),
        "{errors:?}"
    );
    ok(UNLOADED_NAMESPACE, r#"<chosen kind="same"/>"#);
    ok(UNLOADED_NAMESPACE, "<open/>");
    let errors = messages(
        UNLOADED_NAMESPACE,
        r#"<open xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:o="urn:other"
            xsi:type="o:Other"/>"#,
    );
    assert!(
        errors
            .iter()
            .any(|e| e.contains("xsi:type 'o:Other' does not resolve to a declared type")),
        "{errors:?}"
    );
}

#[test]
fn a_substitution_member_is_not_rejected_against_a_head_typed_in_an_unloaded_namespace() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:o="urn:other">
      <xs:import namespace="urn:other"/>
      <xs:element name="head" type="o:Missing"/>
      <xs:element name="member" type="xs:int" substitutionGroup="head"/>
    </xs:schema>"#;
    compile_str(xsd, |_| None).expect("unloaded head type must not falsely reject a member");
}

#[test]
fn every_work_limit_stops_complex_type_assertions_cleanly() {
    let xsd = wrap_in_schema(
        r#"<xs:element name="r"><xs:complexType>
          <xs:sequence><xs:element name="i" type="xs:int" maxOccurs="unbounded"/></xs:sequence>
          <xs:assert test="count(i) gt 1"/>
          <xs:assert test="sum(i) gt 2"/>
          <xs:assert test="every $i in i satisfies $i gt 0"/>
        </xs:complexType></xs:element>"#,
    );
    assert!(assess_under_every_work_limit(
        &xsd,
        "<r><i>1</i><i>2</i></r>"
    ));
    assert!(!assess_under_every_work_limit(
        &xsd,
        "<r><i>1</i><i>-2</i></r>"
    ));
}

#[test]
fn every_work_limit_stops_type_alternatives_cleanly() {
    let xsd = wrap_in_schema(
        r#"<xs:complexType name="Number"><xs:simpleContent>
          <xs:extension base="xs:int"><xs:attribute name="kind"/></xs:extension>
        </xs:simpleContent></xs:complexType>
        <xs:element name="r" type="xs:anyType">
          <xs:alternative test="@kind = 'text'" type="xs:anyType"/>
          <xs:alternative test="@kind = 'number'" type="Number"/>
        </xs:element>"#,
    );
    assert!(assess_under_every_work_limit(
        &xsd,
        r#"<r kind="number">5</r>"#
    ));
    assert!(!assess_under_every_work_limit(
        &xsd,
        r#"<r kind="number">five</r>"#
    ));
}

#[test]
fn every_work_limit_stops_simple_type_facets_cleanly() {
    let xsd = wrap_in_schema(
        r#"<xs:simpleType name="Small"><xs:restriction base="xs:int">
          <xs:assertion test="$value lt 100"/><xs:assertion test="$value ge 0"/>
        </xs:restriction></xs:simpleType>
        <xs:simpleType name="Word"><xs:restriction base="xs:string">
          <xs:assertion test="$value != 'bad'"/>
        </xs:restriction></xs:simpleType>
        <xs:simpleType name="Inner"><xs:union memberTypes="Word xs:int"/></xs:simpleType>
        <xs:simpleType name="Outer"><xs:restriction>
          <xs:simpleType><xs:union memberTypes="Inner xs:boolean"/></xs:simpleType>
          <xs:enumeration value="good"/><xs:enumeration value="7"/>
        </xs:restriction></xs:simpleType>
        <xs:simpleType name="Words"><xs:list itemType="Inner"/></xs:simpleType>
        <xs:simpleType name="Phrase"><xs:restriction base="Words">
          <xs:enumeration value="good 7"/><xs:enumeration value="good"/>
        </xs:restriction></xs:simpleType>
        <xs:element name="r"><xs:complexType>
          <xs:sequence><xs:element name="v" type="Small" maxOccurs="unbounded"/></xs:sequence>
          <xs:attribute name="a" type="Small"/>
          <xs:attribute name="b" type="Outer"/>
          <xs:attribute name="c" type="Phrase"/>
          <xs:attribute name="d" type="Small"/>
        </xs:complexType></xs:element>"#,
    );
    assert!(assess_under_every_work_limit(
        &xsd,
        r#"<r a="1" b="good" c="good 7" d="2"><v>3</v><v>4</v></r>"#
    ));
    assert!(!assess_under_every_work_limit(
        &xsd,
        r#"<r a="1" b="7" c="good" d="200"><v>3</v></r>"#
    ));
}

#[test]
fn an_atomic_type_with_an_enumeration_and_an_assertion_applies_both() {
    let xsd = wrap_in_schema(
        r#"<xs:simpleType name="Pick"><xs:restriction base="xs:string">
          <xs:enumeration value="a"/><xs:enumeration value="b"/>
          <xs:assertion test="$value != 'b'"/>
        </xs:restriction></xs:simpleType>
        <xs:element name="r" type="Pick"/>"#,
    );
    ok(&xsd, "<r>a</r>");
    bad(&xsd, "<r>b</r>");
    bad(&xsd, "<r>c</r>");
}

#[test]
fn list_enumerations_skip_entries_whose_items_fail_an_item_assertion() {
    let qnames = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:p="urn:p">
      <xs:simpleType name="Name"><xs:restriction base="xs:QName">
        <xs:assertion test="not(ends-with($value, 'bad'))"/>
      </xs:restriction></xs:simpleType>
      <xs:simpleType name="Names"><xs:list itemType="Name"/></xs:simpleType>
      <xs:simpleType name="Picked"><xs:restriction base="Names">
        <xs:enumeration value="p:bad p:good"/><xs:enumeration value="p:good"/>
      </xs:restriction></xs:simpleType>
      <xs:element name="r" type="Picked"/>
    </xs:schema>"#;
    ok(qnames, r#"<r xmlns:q="urn:p">q:good</r>"#);
    let errors = messages(qnames, r#"<r xmlns:p="urn:p">p:other</r>"#);
    assert!(
        errors
            .iter()
            .any(|e| e.contains("is not one of the enumerated values")),
        "{errors:?}"
    );

    let words = wrap_in_schema(
        r#"<xs:simpleType name="Word"><xs:restriction base="xs:string">
          <xs:assertion test="$value != 'bad'"/>
        </xs:restriction></xs:simpleType>
        <xs:simpleType name="Item"><xs:union memberTypes="Word"/></xs:simpleType>
        <xs:simpleType name="Items"><xs:list itemType="Item"/></xs:simpleType>
        <xs:simpleType name="Chosen"><xs:restriction base="Items">
          <xs:enumeration value="bad good"/><xs:enumeration value="good"/>
        </xs:restriction></xs:simpleType>
        <xs:element name="r" type="Chosen"/>"#,
    );
    ok(&words, "<r>good</r>");
    bad(&words, "<r>other</r>");
    bad(&words, "<r>bad good</r>");
}

#[test]
fn inherited_defaults_skip_given_undefaulted_and_prohibited_attributes() {
    let xsd = wrap_in_schema(
        r#"<xs:element name="doc"><xs:complexType>
          <xs:sequence><xs:element ref="inner"/></xs:sequence>
          <xs:attribute name="given" default="d" inheritable="true"/>
          <xs:attribute name="defaulted" default="y" inheritable="true"/>
          <xs:attribute name="bare" inheritable="true"/>
          <xs:attribute name="banned" use="prohibited" inheritable="true"/>
        </xs:complexType></xs:element>
        <xs:element name="inner"><xs:complexType><xs:sequence/>
          <xs:assert test="@given = 'g' and @defaulted = 'y' and empty(@bare) and empty(@banned)"/>
        </xs:complexType></xs:element>"#,
    );
    ok(&xsd, r#"<doc given="g"><inner/></doc>"#);
    bad(&xsd, "<doc><inner/></doc>");
    bad(&xsd, r#"<doc given="g" bare="1"><inner/></doc>"#);
}

#[test]
fn anonymous_types_inside_named_groups_annotate_without_a_name() {
    let xsd = wrap_in_schema(
        r#"<xs:group name="G"><xs:sequence>
          <xs:element name="item"><xs:complexType>
            <xs:attribute name="n" type="xs:int"/>
          </xs:complexType></xs:element>
        </xs:sequence></xs:group>
        <xs:element name="root"><xs:complexType><xs:group ref="G"/></xs:complexType></xs:element>"#,
    );
    let schema = compile_str(&xsd, |_| None).unwrap();
    let document =
        Document::parse(StringEventReader::from_str(r#"<root><item n="1"/></root>"#)).unwrap();
    let psvi = schema
        .validate_psvi(&document)
        .unwrap()
        .into_result()
        .unwrap();
    let item = document
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap();
    let info = psvi.element_type(item.handle()).unwrap();
    assert_eq!(info.name, None);
    assert_eq!(info.namespace, None);
    assert_eq!(info.kind, TypeKind::Complex);
}

/// An element `r` with `count` optional `xs:int` attributes `a0`, `a1`, …, the declarations in
/// `extra`, and a lax attribute wildcard.
fn many_attributes(count: usize, extra: &str) -> String {
    let mut attributes = String::new();
    for index in 0..count {
        write!(
            attributes,
            r#"<xs:attribute name="a{index}" type="xs:int"/>"#
        )
        .unwrap();
    }
    wrap_in_schema(&format!(
        r#"<xs:element name="r"><xs:complexType>
          {attributes}{extra}<xs:anyAttribute processContents="lax"/>
        </xs:complexType></xs:element>"#
    ))
}

#[test]
fn many_declared_attributes_with_a_wildcard_still_require_and_prohibit() {
    let required = many_attributes(8, r#"<xs:attribute name="need" use="required"/>"#);
    let errors = messages(&required, "<r/>");
    assert!(errors.iter().any(|e| e.contains("need")), "{errors:?}");
    ok(&required, r#"<r need="1"/>"#);

    let prohibited = many_attributes(
        32,
        r#"<xs:attribute name="p" type="xs:int" use="prohibited"/>"#,
    );
    ok(&prohibited, r#"<r p="x"/>"#);
    bad(&prohibited, r#"<r p="x" a0="y"/>"#);
}

const QNAME_KEYS: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="r"><xs:complexType><xs:sequence>
    <xs:element name="k" maxOccurs="unbounded"><xs:complexType>
      <xs:attribute name="v" type="xs:QName"/>
    </xs:complexType></xs:element>
    <xs:element name="ref" maxOccurs="unbounded"><xs:complexType>
      <xs:attribute name="v" type="xs:QName"/>
    </xs:complexType></xs:element>
  </xs:sequence></xs:complexType>
    <xs:key name="keys"><xs:selector xpath="k"/><xs:field xpath="@v"/></xs:key>
    <xs:keyref name="refs" refer="keys"><xs:selector xpath="ref"/><xs:field xpath="@v"/></xs:keyref>
  </xs:element>
</xs:schema>"#;

#[test]
fn unmatched_qname_keyrefs_name_the_value_with_its_namespace_only_when_it_has_one() {
    let errors = messages(
        QNAME_KEYS,
        r#"<r xmlns:p="urn:p"><k v="a"/><ref v="b"/><ref v="p:c"/></r>"#,
    );
    assert!(
        errors
            .iter()
            .any(|e| e.contains(r#"keyref 'refs' has no matching key for ["b"]"#)),
        "{errors:?}"
    );
    assert!(
        errors
            .iter()
            .any(|e| e.contains(r#"keyref 'refs' has no matching key for ["{urn:p}c"]"#)),
        "{errors:?}"
    );
}

#[test]
fn identity_fields_on_wildcard_attributes_use_the_global_declaration() {
    let xsd = wrap_in_schema(
        r#"<xs:attribute name="g" type="xs:int"/>
        <xs:element name="r"><xs:complexType><xs:sequence>
          <xs:element name="row" maxOccurs="unbounded"><xs:complexType>
            <xs:anyAttribute processContents="lax"/>
          </xs:complexType></xs:element>
        </xs:sequence></xs:complexType>
          <xs:unique name="u"><xs:selector xpath="row"/><xs:field xpath="@g"/></xs:unique>
        </xs:element>"#,
    );
    ok(&xsd, r#"<r><row g="01"/><row g="2"/></r>"#);
    let errors = messages(&xsd, r#"<r><row g="01"/><row g="1"/></r>"#);
    assert!(
        errors.iter().any(|e| e.contains("duplicate value")),
        "{errors:?}"
    );
}

#[test]
fn identity_fields_on_lax_wildcard_elements_use_global_attribute_types() {
    let xsd = wrap_in_schema(
        r#"<xs:attribute name="id" type="xs:int"/>
        <xs:element name="r"><xs:complexType><xs:sequence>
          <xs:any processContents="lax" maxOccurs="unbounded"/>
        </xs:sequence></xs:complexType>
          <xs:unique name="u"><xs:selector xpath="*"/><xs:field xpath="@id"/></xs:unique>
        </xs:element>"#,
    );
    ok(&xsd, r#"<r><x id="1"/><y id="2"/></r>"#);
    let errors = messages(&xsd, r#"<r><x id="1"/><y id="01"/></r>"#);
    assert!(
        errors.iter().any(|e| e.contains("duplicate value")),
        "{errors:?}"
    );
}

#[test]
fn identity_fields_on_attributes_of_simple_typed_owners_are_untyped() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
      <xs:element name="r"><xs:complexType><xs:sequence>
        <xs:element name="row" type="xs:string" maxOccurs="unbounded"/>
      </xs:sequence></xs:complexType>
        <xs:unique name="u"><xs:selector xpath="row"/><xs:field xpath="@xsi:type"/></xs:unique>
      </xs:element>
    </xs:schema>"#;
    let instance = |second: &str| {
        format!(
            r#"<r xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
                xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <row xsi:type="xs:string">a</row><row xsi:type="xs:{second}">b</row>
            </r>"#
        )
    };
    ok(xsd, &instance("token"));
    let errors = messages(xsd, &instance("string"));
    assert!(
        errors.iter().any(|e| e.contains("duplicate value")),
        "{errors:?}"
    );
}

#[test]
fn empty_field_elements_under_a_simple_typed_parent_have_no_default() {
    let xsd = wrap_in_schema(
        r#"<xs:element name="r"><xs:complexType><xs:sequence>
          <xs:element name="row" type="xs:string" maxOccurs="unbounded"/>
        </xs:sequence></xs:complexType>
          <xs:unique name="u"><xs:selector xpath="row"/><xs:field xpath="code"/></xs:unique>
        </xs:element>"#,
    );
    let errors = messages(&xsd, "<r><row><code/></row><row><code/></row></r>");
    assert!(
        errors.iter().any(|e| e.contains("duplicate value")),
        "{errors:?}"
    );
}

#[test]
fn list_identity_fields_count_their_items_toward_the_equality_depth_limit() {
    Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            let mut types = String::new();
            for index in 0..255 {
                let member = if index == 254 {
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
            let xsd = wrap_in_schema(&format!(
                r#"{types}
                <xs:simpleType name="L"><xs:list itemType="U0"/></xs:simpleType>
                <xs:element name="r"><xs:complexType><xs:sequence>
                  <xs:element name="row" maxOccurs="unbounded"><xs:complexType>
                    <xs:attribute name="code" type="L"/>
                  </xs:complexType></xs:element>
                </xs:sequence></xs:complexType>
                  <xs:unique name="codes">
                    <xs:selector xpath="row"/><xs:field xpath="@code"/>
                  </xs:unique>
                </xs:element>"#
            ));
            let errors = messages(&xsd, r#"<r><row code="a b"/></r>"#);
            assert!(
                errors.iter().any(|e| e
                    .contains("identity field type nesting exceeds the equality depth limit")),
                "{errors:?}"
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn more_identity_constraints_than_the_context_memo_holds_are_all_checked() {
    let mut constraints = String::new();
    for index in 0..65 {
        write!(
            constraints,
            r#"<xs:unique name="u{index}"><xs:selector xpath="row"/><xs:field xpath="@id"/></xs:unique>"#
        )
        .unwrap();
    }
    let xsd = wrap_in_schema(&format!(
        r#"<xs:element name="r"><xs:complexType><xs:sequence>
          <xs:element name="row" maxOccurs="unbounded"><xs:complexType>
            <xs:attribute name="id"/>
          </xs:complexType></xs:element>
        </xs:sequence></xs:complexType>{constraints}</xs:element>"#
    ));
    ok(&xsd, r#"<r><row id="1"/><row id="2"/></r>"#);
    let errors = messages(&xsd, r#"<r><row id="1"/><row id="1"/></r>"#);
    assert_eq!(
        errors
            .iter()
            .filter(|e| e.contains("duplicate value"))
            .count(),
        65,
        "{errors:?}"
    );
    assert!(errors.iter().any(|e| e.contains("'u64'")), "{errors:?}");
}

#[test]
fn every_work_limit_stops_identity_constraints_cleanly() {
    let xsd = wrap_in_schema(
        r#"<xs:element name="r"><xs:complexType><xs:sequence>
          <xs:element name="row" maxOccurs="unbounded"><xs:complexType>
            <xs:attribute name="id" type="xs:int"/><xs:attribute name="code"/>
          </xs:complexType></xs:element>
        </xs:sequence><xs:assert test="count(row/@code) eq count(row)"/></xs:complexType>
          <xs:unique name="ids"><xs:selector xpath="row"/><xs:field xpath="@id"/></xs:unique>
          <xs:key name="codes"><xs:selector xpath="row"/><xs:field xpath="@code"/></xs:key>
          <xs:unique name="pairs">
            <xs:selector xpath="row"/><xs:field xpath="@id"/><xs:field xpath="@code"/>
          </xs:unique>
        </xs:element>"#,
    );
    assert!(assess_under_every_work_limit(
        &xsd,
        r#"<r><row id="1" code="a"/><row id="2" code="b"/></r>"#
    ));
    assert!(!assess_under_every_work_limit(
        &xsd,
        r#"<r><row id="1" code="a"/><row id="01" code="b"/></r>"#
    ));
}

#[test]
fn a_repeated_attribute_from_a_custom_provider_selects_two_field_nodes() {
    let xsd = wrap_in_schema(
        r#"<xs:element name="r"><xs:complexType><xs:sequence>
          <xs:element name="row" maxOccurs="unbounded"><xs:complexType>
            <xs:attribute name="id"/>
          </xs:complexType></xs:element>
        </xs:sequence></xs:complexType>
          <xs:unique name="u"><xs:selector xpath="row"/><xs:field xpath="@id"/></xs:unique>
        </xs:element>"#,
    );
    let schema = compile_str(&xsd, |_| None).unwrap();
    let mut provider = TinyDocument::parse_provider(r#"<r><row id="1"/><row id="2"/></r>"#);
    let owner = provider
        .rows
        .iter()
        .rposition(|r| r.kind == NodeKind::Element)
        .map(|index| u32::try_from(index).unwrap())
        .unwrap();
    let mut attribute = Row::new(NodeKind::Attribute, Some(owner));
    attribute.name = Some(OwnedQName {
        prefix: None,
        local: "id".to_string(),
    });
    attribute.expanded = Some(OwnedExpandedName {
        namespace: None,
        local: "id".to_string(),
    });
    "3".clone_into(&mut attribute.value);
    provider.append(attribute);
    let errors = findings(&schema, &SourceDocument::new(provider).unwrap());
    assert!(
        errors
            .iter()
            .any(|e| e.contains("field in 'u' selects more than one node")),
        "{errors:?}"
    );
}

#[test]
fn xsi_type_verdicts_beyond_the_cache_capacity_are_still_computed() {
    let mut body = String::from(r#"<xs:complexType name="T0"/>"#);
    for index in 1..46 {
        write!(
            body,
            r#"<xs:complexType name="T{index}"><xs:complexContent>
              <xs:extension base="T{}"/>
            </xs:complexContent></xs:complexType>"#,
            index - 1
        )
        .unwrap();
    }
    let mut choices = String::new();
    for index in 0..46 {
        write!(choices, r#"<xs:element name="e{index}" type="T{index}"/>"#).unwrap();
    }
    write!(
        body,
        r#"<xs:element name="r"><xs:complexType>
          <xs:choice maxOccurs="unbounded">{choices}</xs:choice>
        </xs:complexType></xs:element>"#
    )
    .unwrap();
    let xsd = wrap_in_schema(&body);
    let mut xml = String::from(r#"<r xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#);
    for declared in 0..46 {
        for derived in declared..46 {
            write!(xml, r#"<e{declared} xsi:type="T{derived}"/>"#).unwrap();
        }
    }
    ok(&xsd, &format!("{xml}</r>"));
    let errors = messages(&xsd, &format!(r#"{xml}<e45 xsi:type="T0"/></r>"#));
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0].contains("xsi:type 'T0' is not derived from the declared type"),
        "{errors:?}"
    );
}

#[test]
fn content_models_too_large_for_an_automaton_are_still_matched() {
    let mut particles = String::new();
    let mut children = String::new();
    for index in 0..260 {
        write!(particles, r#"<xs:element name="e{index}"/>"#).unwrap();
        write!(children, "<e{index}/>").unwrap();
    }
    let wide = wrap_in_schema(&format!(
        r#"<xs:element name="r"><xs:complexType>
          <xs:sequence>
            {particles}<xs:choice><xs:element name="z1"/><xs:element name="z2"/></xs:choice>
          </xs:sequence>
        </xs:complexType></xs:element>"#
    ));
    ok(&wide, &format!("<r>{children}<z1/></r>"));
    bad(
        &wide,
        &format!("<r>{}<z2/></r>", children.replace("<e7/>", "")),
    );

    let deep = wrap_in_schema(
        r#"<xs:element name="r"><xs:complexType>
          <xs:sequence minOccurs="4" maxOccurs="4">
            <xs:sequence minOccurs="16" maxOccurs="16">
              <xs:element name="a" minOccurs="8" maxOccurs="8"/>
              <xs:element name="b" minOccurs="8" maxOccurs="8"/>
            </xs:sequence>
          </xs:sequence>
        </xs:complexType></xs:element>"#,
    );
    let round = format!("{}{}", "<a/>".repeat(8), "<b/>".repeat(8));
    ok(&deep, &format!("<r>{}</r>", round.repeat(64)));
    bad(&deep, &format!("<r>{}<a/></r>", round.repeat(63)));
}
