//! Attribute declarations and uses, attribute groups, default attributes, and inheritable
//! attributes.
#![expect(
    clippy::assertions_on_result_states,
    clippy::doc_markdown,
    clippy::needless_raw_string_hashes,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test code"
)]

#[cfg(feature = "readwrite-dom")]
use crate::support::compile_str;
use crate::support::{
    ValidateLoadedDocument as _, bad, compile_and_validate, compile_and_validate_configured,
    messages, ok, order_errors,
};
#[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::{SchemaOptions, SchemaVersion};

#[test]
fn schema_attribute_use_tokens_collapse_xml_whitespace() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="e"><xs:complexType><xs:attribute name="a" use=" required "/></xs:complexType></xs:element>
    </xs:schema>"#;
    ok(schema, r#"<e a="x"/>"#);
    bad(schema, "<e/>");
    let prohibited = schema.replace(" required ", " prohibited ");
    ok(&prohibited, "<e/>");
    bad(&prohibited, r#"<e a="x"/>"#);
}

#[test]
fn schema_form_and_wildcard_tokens_collapse_xml_whitespace() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:a">
      <xs:element name="e"><xs:complexType>
        <xs:attribute name="a" form=" qualified "/>
        <xs:anyAttribute namespace="urn:other" processContents=" lax "/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    ok(
        schema,
        r#"<a:e xmlns:a="urn:a" xmlns:o="urn:other" a:a="x" o:unknown="y"/>"#,
    );
    bad(schema, r#"<a:e xmlns:a="urn:a" a="x"/>"#);
}

#[test]
fn missing_required_attribute_is_reported() {
    let e = order_errors(r#"<order><id>1</id><item><sku>x</sku><qty>1</qty></item></order>"#);
    assert!(e.iter().any(|m| m.contains("priority")), "{e:?}");
}

#[test]
fn default_attributes_skip_overridden_types() {
    const TARGET: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="beta"><xs:sequence/></xs:complexType>
    </xs:schema>"#;
    // xs:override: the overridden beta belongs to the target document and does not inherit the
    // overriding schema's default attribute group, so xml:lang is not permitted (XSTS
    // Open/open045.n2). A redefined type (xs:redefine) *does* inherit it (open044).
    let overridden = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" defaultAttributes="dag">
      <xs:override schemaLocation="t.xsd"><xs:complexType name="beta"><xs:sequence/></xs:complexType></xs:override>
      <xs:attributeGroup name="dag">
        <xs:anyAttribute namespace="http://www.w3.org/XML/1998/namespace" processContents="lax"/>
      </xs:attributeGroup>
      <xs:element name="doc"><xs:complexType><xs:sequence>
        <xs:element name="b" type="beta"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let resolver = |loc: &str| (loc == "t.xsd").then(|| TARGET.to_string());
    assert!(
        compile_and_validate(overridden, r#"<doc><b xml:lang="de"/></doc>"#, resolver)
            .is_err_and(crate::support::is_invalid_instance)
    );
    assert!(compile_and_validate(overridden, "<doc><b/></doc>", resolver).is_ok());
}

#[test]
fn default_attributes_must_resolve_in_the_target_namespace() {
    // defaultAttributes names an attribute group via a prefix bound to a foreign, unimported
    // namespace, so it cannot resolve even though a same-local-name group exists (XSTS Open/open204).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        defaultAttributes="other:da" xmlns:other="http://other.com/">
      <xs:element name="doc"><xs:complexType><xs:sequence/></xs:complexType></xs:element>
      <xs:attributeGroup name="da"><xs:attribute name="x" type="xs:int"/></xs:attributeGroup>
    </xs:schema>"#;
    assert!(
        compile_and_validate(schema, "<doc/>", |_| None)
            .is_err_and(crate::support::is_schema_error)
    );
    // The same group referenced without the foreign prefix resolves fine.
    let ok_schema = schema.replace(
        r#"defaultAttributes="other:da""#,
        r#"defaultAttributes="da""#,
    );
    assert!(compile_and_validate(&ok_schema, "<doc/>", |_| None).is_ok());
}

/// A two-level schema in which `doc` and `mid` both declare an inheritable `mode`, and `inner`
/// asserts `test` against whatever it inherits.
fn inheritable_chain_schema(test: &str) -> String {
    format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="doc"><xs:complexType>
            <xs:sequence><xs:element ref="mid"/></xs:sequence>
            <xs:attribute name="mode" inheritable="true"/>
          </xs:complexType></xs:element>
          <xs:element name="mid"><xs:complexType>
            <xs:sequence><xs:element ref="inner"/></xs:sequence>
            <xs:attribute name="mode" inheritable="true"/>
          </xs:complexType></xs:element>
          <xs:element name="inner"><xs:complexType><xs:sequence/>
            <xs:assert test="{test}"/>
          </xs:complexType></xs:element>
        </xs:schema>"#
    )
}

#[test]
fn inheritable_attributes_are_visible_to_a_descendant_assertion() {
    // XSD 1.1 §3.3.5.6: an attribute whose declaration is `inheritable="true"` is added to the
    // `[inherited attributes]` of every descendant, where an `xs:assert` (or a conditional type
    // assignment `test`) sees it on the attribute axis as though it were the element's own.
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="doc"><xs:complexType>
        <xs:sequence><xs:element ref="inner"/></xs:sequence>
        <xs:attribute name="mode" inheritable="true"/>
        <xs:attribute name="plain"/>
      </xs:complexType></xs:element>
      <xs:element name="inner"><xs:complexType><xs:sequence/>
        <xs:assert test="@mode = 'strict'"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    ok(schema, r#"<doc mode="strict"><inner/></doc>"#);
    // The oracle is the *value*, not merely the presence of some attribute.
    bad(schema, r#"<doc mode="loose"><inner/></doc>"#);
    bad(schema, r#"<doc><inner/></doc>"#);

    // An attribute that is not declared inheritable contributes nothing, so an assertion that
    // depends on it fails even when the ancestor carries it. Without this half, an implementation
    // that inherited *every* ancestor attribute would pass the cases above.
    let not_inheritable = schema.replace(r#"name="mode" inheritable="true""#, r#"name="mode""#);
    bad(&not_inheritable, r#"<doc mode="strict"><inner/></doc>"#);
}

#[test]
fn nearest_ancestor_wins_when_an_inheritable_attribute_is_respecified() {
    // §3.3.5.6 clause 2 excludes a potentially-inherited attribute when another one with the same
    // expanded name is contributed by a *descendant of its owner*. So when an inheritable
    // attribute is re-specified further down the ancestor chain, the nearer value overrides the
    // farther one and the descendant sees exactly one.
    const OVERRIDDEN: &str = r#"<doc mode="far"><mid mode="near"><inner/></mid></doc>"#;
    ok(&inheritable_chain_schema("@mode = 'near'"), OVERRIDDEN);
    bad(&inheritable_chain_schema("@mode = 'far'"), OVERRIDDEN);
    // The overridden value is gone rather than merely ordered second, so the attribute axis has
    // one `mode` and `string(@mode)` is unambiguous.
    ok(&inheritable_chain_schema("count(@mode) = 1"), OVERRIDDEN);
    ok(
        &inheritable_chain_schema("string(@mode) = 'near'"),
        OVERRIDDEN,
    );

    // Where the nearer ancestor does *not* specify the attribute, the farther one still applies:
    // an override only happens when there is something to override.
    let not_overridden = r#"<doc mode="far"><mid><inner/></mid></doc>"#;
    ok(&inheritable_chain_schema("@mode = 'far'"), not_overridden);
    ok(
        &inheritable_chain_schema("count(@mode) = 1"),
        not_overridden,
    );

    // With no ancestor specifying it at all there is nothing to inherit.
    ok(
        &inheritable_chain_schema("count(@mode) = 0"),
        r#"<doc><mid><inner/></mid></doc>"#,
    );
}

#[test]
fn elements_own_attribute_shadows_an_inherited_one_of_the_same_name() {
    // The element being assessed is nearer than any ancestor, so its own attribute wins -- and
    // again only one is visible on the axis.
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="doc"><xs:complexType>
        <xs:sequence><xs:element ref="inner"/></xs:sequence>
        <xs:attribute name="mode" inheritable="true"/>
      </xs:complexType></xs:element>
      <xs:element name="inner"><xs:complexType><xs:sequence/>
        <xs:attribute name="mode"/>
        <xs:assert test="@mode = 'own' and count(@mode) = 1"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    ok(schema, r#"<doc mode="inherited"><inner mode="own"/></doc>"#);
}

#[test]
fn wildcard_matched_inheritable_attributes_are_visible_to_a_descendant_assertion() {
    // §3.3.5.6: an attribute admitted by a `strict`/`lax` wildcard is governed by its global
    // declaration, so an inheritable global declaration makes it potentially inherited.
    let schema = |process: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:attribute name="mode" inheritable="true"/>
              <xs:attribute name="plain"/>
              <xs:element name="doc"><xs:complexType>
                <xs:sequence><xs:element ref="inner"/></xs:sequence>
                <xs:anyAttribute processContents="{process}"/>
              </xs:complexType></xs:element>
              <xs:element name="inner"><xs:complexType><xs:sequence/>
                <xs:assert test="@mode = 'strict' and empty(@plain)"/>
              </xs:complexType></xs:element>
            </xs:schema>"#
        )
    };
    for process in ["strict", "lax"] {
        let schema = schema(process);
        ok(&schema, r#"<doc mode="strict" plain="x"><inner/></doc>"#);
        bad(&schema, r#"<doc mode="loose"><inner/></doc>"#);
    }
    // A skip wildcard does not assess the attribute, so it has no governing declaration.
    bad(&schema("skip"), r#"<doc mode="strict"><inner/></doc>"#);
}

/// `doc` declares an inheritable `mode` with `value_constraint` (such as `default="strict"`), and
/// `inner` selects its type by `@mode`: `Strict` needs an `x` attribute, `Loose` does not.
fn inherited_default_alternative_schema(value_constraint: &str) -> String {
    format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="Strict"><xs:attribute name="x" use="required"/></xs:complexType>
          <xs:complexType name="Loose"><xs:attribute name="x"/></xs:complexType>
          <xs:element name="doc"><xs:complexType>
            <xs:sequence><xs:element ref="inner"/></xs:sequence>
            <xs:attribute name="mode" {value_constraint} inheritable="true"/>
          </xs:complexType></xs:element>
          <xs:element name="inner">
            <xs:alternative test="@mode = 'strict'" type="Strict"/>
            <xs:alternative type="Loose"/>
          </xs:element>
        </xs:schema>"#
    )
}

#[test]
fn defaulted_inheritable_attribute_selects_a_descendant_type_alternative() {
    // §3.3.5.6 draws [inherited attributes] from the parent's [attributes], which after
    // §3.4.4.2 attribute defaulting hold the defaulted `mode`, so `inner` sees `mode="strict"`.
    let defaulted = inherited_default_alternative_schema(r#"default="strict""#);
    bad(&defaulted, "<doc><inner/></doc>");
    ok(&defaulted, r#"<doc><inner x="1"/></doc>"#);
    // A specified value replaces the default.
    ok(&defaulted, r#"<doc mode="loose"><inner/></doc>"#);

    let fixed = inherited_default_alternative_schema(r#"fixed="strict""#);
    bad(&fixed, "<doc><inner/></doc>");
    ok(&fixed, r#"<doc><inner x="1"/></doc>"#);

    let loose = inherited_default_alternative_schema(r#"default="loose""#);
    ok(&loose, "<doc><inner/></doc>");
}

#[test]
fn defaulted_inheritable_attribute_is_visible_to_a_descendant_assertion() {
    let schema = |test: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                targetNamespace="urn:t" xmlns:t="urn:t" elementFormDefault="qualified">
              <xs:element name="doc"><xs:complexType>
                <xs:sequence><xs:element ref="t:mid"/></xs:sequence>
                <xs:attribute name="mode" default="far" inheritable="true"/>
                <xs:attribute name="scope" form="qualified" default="all" inheritable="true"/>
              </xs:complexType></xs:element>
              <xs:element name="mid"><xs:complexType>
                <xs:sequence><xs:element ref="t:inner"/></xs:sequence>
                <xs:attribute name="mode" inheritable="true"/>
              </xs:complexType></xs:element>
              <xs:element name="inner"><xs:complexType><xs:sequence/>
                <xs:assert test="{test}"/>
              </xs:complexType></xs:element>
            </xs:schema>"#
        )
    };
    let defaulted = r#"<t:doc xmlns:t="urn:t"><t:mid><t:inner/></t:mid></t:doc>"#;
    ok(&schema("@mode = 'far' and count(@mode) = 1"), defaulted);
    bad(&schema("@mode = 'near'"), defaulted);
    // A defaulted attribute in a namespace keeps its expanded name.
    ok(&schema("@t:scope = 'all' and empty(@scope)"), defaulted);
    ok(&schema("count(@*) = 2"), defaulted);
    // A nearer specified attribute shadows the farther defaulted one.
    let nearer = r#"<t:doc xmlns:t="urn:t"><t:mid mode="near"><t:inner/></t:mid></t:doc>"#;
    ok(&schema("@mode = 'near' and count(@mode) = 1"), nearer);
}

#[test]
fn defaulted_inheritable_attributes_end_with_their_owner() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="doc"><xs:complexType>
        <xs:sequence><xs:element ref="first"/><xs:element ref="second"/></xs:sequence>
        <xs:attribute name="mode" default="a" inheritable="true"/>
      </xs:complexType></xs:element>
      <xs:element name="first"><xs:complexType>
        <xs:sequence><xs:element ref="inner"/></xs:sequence>
        <xs:attribute name="scope" default="b" inheritable="true"/>
      </xs:complexType></xs:element>
      <xs:element name="second"><xs:complexType>
        <xs:sequence><xs:element ref="inner"/></xs:sequence>
        <xs:attribute name="level" default="c" inheritable="true"/>
      </xs:complexType></xs:element>
      <xs:element name="inner"><xs:complexType><xs:sequence/>
        <xs:assert test="@mode = 'a' and count(@*) = 2
          and (@scope = 'b' and empty(@level) or @level = 'c' and empty(@scope))"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    ok(
        schema,
        "<doc><first><inner/></first><second><inner/></second></doc>",
    );
}

/// `doc` defaults the inheritable `mode`, and `inner` checks `test` over skipped, mixed content.
fn inherited_default_navigation_schema(test: &str) -> String {
    format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="doc"><xs:complexType>
            <xs:sequence><xs:any processContents="lax" maxOccurs="unbounded"/></xs:sequence>
            <xs:attribute name="mode" default="far" inheritable="true"/>
            <xs:attribute name="other"/>
          </xs:complexType></xs:element>
          <xs:element name="inner"><xs:complexType mixed="true">
            <xs:sequence><xs:any processContents="skip" minOccurs="0" maxOccurs="unbounded"/></xs:sequence>
            <xs:anyAttribute processContents="skip"/>
            <xs:assert test="{test}"/>
          </xs:complexType></xs:element>
        </xs:schema>"#
    )
}

const INHERITED_DEFAULT_NAVIGATION_XML: &str = r#"<doc other="o" xmlns:p="urn:p"><pre/><inner a="1" xmlns:q="urn:q" xml:lang="en"><?pi data?><!--c--><x xml:id="i1">t</x><y/>text</inner><post/></doc>"#;

#[test]
fn assertion_beside_a_defaulted_inheritable_attribute_navigates_the_instance() {
    let check = |test: &str| {
        ok(
            &inherited_default_navigation_schema(test),
            INHERITED_DEFAULT_NAVIGATION_XML,
        );
    };
    check("@mode = 'far' and name(..) = 'doc' and count(ancestor::*) = 1");
    check("count(*) = 2 and count(node()) = 5 and exists(y/preceding-sibling::x)");
    check("count(preceding::*) = 1 and count(following::*) = 1 and lang('en')");
    check("name(processing-instruction()) = 'pi' and string(.) = 'ttext'");
    check(
        "count(namespace::*) = 3 and name(namespace::q) = 'q' and in-scope-prefixes(.) = 'p' and in-scope-prefixes(.) = 'q'",
    );
    check("count(//x) = 1 and count(descendant::y) = 1 and exists(id('i1'))");
    // id() from a defaulted attribute searches the document of its owner.
    check("exists(@mode[id('i1')])");
    bad(
        &inherited_default_navigation_schema("count(*) = 3"),
        INHERITED_DEFAULT_NAVIGATION_XML,
    );
}

#[test]
fn defaulted_inheritable_attribute_has_its_owner_as_parent_and_no_descendants() {
    let schema = inherited_default_navigation_schema;
    let xml = INHERITED_DEFAULT_NAVIGATION_XML;
    ok(
        &schema("name(@mode/..) = 'doc' and @mode/../@other = 'o' and string(@mode/..) = 'ttext'"),
        xml,
    );
    ok(
        &schema("empty(@mode/node()) and empty(@mode/descendant::node())"),
        xml,
    );
    bad(&schema("name(@mode/..) = 'inner'"), xml);
}

#[test]
fn defaulted_inheritable_attribute_follows_its_owner_and_its_attributes_in_document_order() {
    let schema = inherited_default_navigation_schema;
    let xml = INHERITED_DEFAULT_NAVIGATION_XML;
    ok(
        &schema("count(@mode | ..) = 2 and name((@mode | ..)[1]) = 'doc'"),
        xml,
    );
    ok(&schema("name((@mode | @mode/../@other)[1]) = 'other'"), xml);
    // The owner's children, and so the descendants of the asserted element, come after it.
    ok(
        &schema("count(@mode | *) = 3 and name((@mode | *)[1]) = 'mode'"),
        xml,
    );
    bad(&schema("name((@mode | ..)[1]) = 'mode'"), xml);
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn indexed_descendant_searches_skip_defaulted_inheritable_attributes() {
    let valid = |test: &str| {
        let schema = compile_str(inherited_default_navigation_schema(test), |_| None).unwrap();
        let doc = Document::parse(StringEventReader::from_str(
            INHERITED_DEFAULT_NAVIGATION_XML,
        ))
        .unwrap();
        assert!(doc.has_element_name_index());
        schema.validate(&doc).unwrap().is_valid()
    };
    assert!(valid("count(//x) = 1 and count(descendant::y) = 1"));
    assert!(valid("empty(@mode/descendant::x)"));
    // No instance element has the name of the defaulted attribute.
    assert!(valid("@mode = 'far' and empty(//mode)"));
    assert!(!valid("empty(//x)"));
}

#[test]
fn prohibited_attributes_are_rejected() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="e"><xs:complexType><xs:attribute name="a" use="prohibited"/></xs:complexType></xs:element>
    </xs:schema>"#;
    ok(schema, "<e/>");
    bad(schema, r#"<e a="x"/>"#);
}

#[test]
fn circular_attribute_group_is_xsd10_only() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let v10 = |s: &str, x: &str| {
        compile_and_validate_configured(
            s,
            x,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd10),
        )
    };
    let v11 = |s: &str, x: &str| {
        compile_and_validate_configured(
            s,
            x,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };
    // A self-referencing attribute group (src-attribute_group.3): forbidden in XSD 1.0, allowed in
    // XSD 1.1 (the attribute-use collection terminates; the self-reference is idempotent).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:attributeGroup name="ag">
        <xs:attribute name="foo" type="xs:string"/>
        <xs:attributeGroup ref="ag"/>
      </xs:attributeGroup>
      <xs:element name="root"><xs:complexType>
        <xs:attributeGroup ref="ag"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    assert!(
        v10(schema, r#"<root foo="x"/>"#).is_err(),
        "1.0 forbids circular attributeGroup"
    );
    assert!(
        v11(schema, r#"<root foo="x"/>"#).is_ok(),
        "1.1 allows circular attributeGroup"
    );
}

#[test]
fn xsi_builtin_attributes_are_referenceable() {
    // The four built-in XSI attributes are predeclared (XSD §3.2.7): a schema may reference them by
    // name without declaring or importing them, and an explicit use="required" is enforced on
    // instances (XSTS Complex/complex003,complex009,complex010).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
      <xs:element name="root" type="RootType"/>
      <xs:complexType name="RootType">
        <xs:sequence><xs:element name="e" type="xs:string" minOccurs="0"/></xs:sequence>
        <xs:attribute ref="xsi:type" use="required"/>
      </xs:complexType>
    </xs:schema>"#;
    assert!(
        crate::support::compile_str(schema, |_| None).is_ok(),
        "xsi:type ref must compile"
    );
    ok(
        schema,
        r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="RootType"><e>x</e></root>"#,
    );
    // The mandatory xsi:type must be present on the instance.
    bad(schema, "<root><e>x</e></root>");
}

#[test]
fn xml_namespace_builtin_attributes_are_referenceable() {
    // The XML-namespace attributes (xml:lang/space/base/id) are predeclared by the standard xml.xsd,
    // so a schema may reference them by name (with only an xs:import of the XML namespace, no
    // schemaLocation) and an instance may carry them (XSTS Additional_w3c/addC001).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:xml="http://www.w3.org/XML/1998/namespace">
      <xs:import namespace="http://www.w3.org/XML/1998/namespace"/>
      <xs:element name="root"><xs:complexType>
        <xs:attribute ref="xml:base" use="required"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    assert!(crate::support::compile_str(schema, |_| None).is_ok());
    ok(
        schema,
        r#"<root xml:base="a" xmlns:xml="http://www.w3.org/XML/1998/namespace"/>"#,
    );
    // The required xml:base must be present.
    bad(schema, "<root/>");
}

#[test]
fn prohibited_attribute_in_attribute_group_is_not_an_attribute_use() {
    // A `use="prohibited"` attribute inside an attributeGroup definition is NOT part of the group's
    // {attribute uses} (XSD 1.1 §3.6.2). Only a `use="prohibited"` attribute declared directly in a
    // restriction removes a base attribute, so referencing such a group does not remove the base's
    // `a` — the derived type still allows it (XSTS Attribute_w3c/attZ015.v).
    let schema = r#"<xsd:schema xmlns:xsd="http://www.w3.org/2001/XMLSchema">
      <xsd:complexType name="base"><xsd:attribute name="a"/></xsd:complexType>
      <xsd:complexType name="derived">
        <xsd:complexContent>
          <xsd:restriction base="base"><xsd:attributeGroup ref="attG"/></xsd:restriction>
        </xsd:complexContent>
      </xsd:complexType>
      <xsd:attributeGroup name="attG">
        <xsd:attribute name="a" use="prohibited"/>
      </xsd:attributeGroup>
      <xsd:element name="doc" type="derived"/>
    </xsd:schema>"#;
    ok(schema, r#"<doc a="a"/>"#);
    // A `use="prohibited"` attribute declared directly in the restriction still removes it.
    let direct = r#"<xsd:schema xmlns:xsd="http://www.w3.org/2001/XMLSchema">
      <xsd:complexType name="base"><xsd:attribute name="a"/></xsd:complexType>
      <xsd:complexType name="derived">
        <xsd:complexContent>
          <xsd:restriction base="base"><xsd:attribute name="a" use="prohibited"/></xsd:restriction>
        </xsd:complexContent>
      </xsd:complexType>
      <xsd:element name="doc" type="derived"/>
    </xsd:schema>"#;
    bad(direct, r#"<doc a="a"/>"#);
}

#[test]
fn prohibited_attribute_with_fixed_is_xsd11_error() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // A prohibited attribute has no value, so a fixed value constraint on it is a schema error in
    // XSD 1.1 (src-attribute; XSTS Attribute_w3c/attKb009 valid in 1.0, invalid in 1.1). fixed with
    // use='required' stays valid in both versions.
    let prohibited_fixed = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="e"><xs:complexType>
        <xs:attribute name="a" use="prohibited" fixed="37"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    assert!(
        crate::support::compile_str_with_options(
            prohibited_fixed,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd10)
        )
        .is_ok()
    );
    assert!(
        crate::support::compile_str_with_options(
            prohibited_fixed,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11)
        )
        .is_err()
    );
    // fixed with use='required' is valid in both versions.
    let required_fixed = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="e"><xs:complexType>
        <xs:attribute name="a" use="required" fixed="37" type="xs:integer"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    assert!(
        crate::support::compile_str_with_options(
            required_fixed,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11)
        )
        .is_ok()
    );
}

#[test]
fn xsd10_forbids_two_id_typed_attributes_on_one_element() {
    // XSD 1.0 §3.4.4: an element must not carry more than one attribute of type xs:ID, including
    // attributes admitted by an anyAttribute wildcard; XSD 1.1 relaxed this (XSTS Attribute_w3c/
    // attZ014a,attZ014b).
    let schema = r#"<xsd:schema xmlns:xsd="http://www.w3.org/2001/XMLSchema" elementFormDefault="qualified">
      <xsd:complexType name="base">
        <xsd:attribute name="att1" type="xsd:string"/>
        <xsd:anyAttribute/>
      </xsd:complexType>
      <xsd:element name="doc" type="base"/>
      <xsd:attribute name="a" type="xsd:ID"/>
      <xsd:attribute name="b" type="xsd:ID"/>
    </xsd:schema>"#;
    // Two ID-typed attributes (both via the wildcard): invalid in 1.0, valid in 1.1.
    let two = r#"<doc att1="q" a="i1" b="i2"/>"#;
    let v10 = SchemaOptions::default().with_version(SchemaVersion::Xsd10);
    let v11 = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    assert!(
        compile_and_validate_configured(schema, two, |_| None, &v10)
            .is_err_and(crate::support::is_invalid_instance)
    );
    assert!(compile_and_validate_configured(schema, two, |_| None, &v11).is_ok());
    // A single ID attribute is fine in 1.0.
    assert!(compile_and_validate_configured(schema, r#"<doc a="i1"/>"#, |_| None, &v10).is_ok());
}

#[test]
fn xsd10_prohibited_attribute_with_fixed_is_optional_not_removed() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // In XSD 1.0, `use="prohibited"` combined with `fixed` is a contradiction resolved leniently:
    // the value constraint wins and the attribute is an ordinary optional use. XSD 1.1 makes
    // prohibited+fixed a schema error (XSTS Attribute_w3c/attP031).
    let with_fixed = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="e"><xs:complexType>
        <xs:attribute name="att" use="prohibited" fixed="37"/>
      </xs:complexType></xs:element>
    </xs:schema>"###;
    let v10 = SchemaOptions::default().with_version(SchemaVersion::Xsd10);
    // 1.0: the attribute is usable and its value must equal the fixed value.
    assert!(
        compile_and_validate_configured(with_fixed, r#"<e att="37"/>"#, |_| None, &v10).is_ok()
    );
    assert!(
        compile_and_validate_configured(with_fixed, r#"<e att="9"/>"#, |_| None, &v10)
            .is_err_and(crate::support::is_invalid_instance)
    );
    // 1.1: prohibited + fixed is a schema error.
    assert!(
        crate::support::compile_str_with_options(
            with_fixed,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11)
        )
        .is_err()
    );

    // A prohibited attribute WITHOUT a value constraint still prohibits in 1.0: a present one is
    // invalid (XSTS Attribute_w3c/attF001).
    let no_value = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="e"><xs:complexType>
        <xs:attribute name="att" use="prohibited"/>
      </xs:complexType></xs:element>
    </xs:schema>"###;
    assert!(
        compile_and_validate_configured(no_value, r#"<e att="1"/>"#, |_| None, &v10)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

/// A complex type may not declare duplicate attributes (counting attributeGroup contents), and a
/// restriction may not relax a required attribute to optional (XSTS Attribute_w3c/attQ009,attZ006).
#[test]
fn duplicate_and_relaxed_attributes() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // Duplicate attribute: one direct, one via attributeGroup.
    assert!(c(r#"<xs:attributeGroup name="g"><xs:attribute name="a" type="xs:int"/></xs:attributeGroup><xs:complexType name="t"><xs:attributeGroup ref="g"/><xs:attribute name="a" type="xs:int"/></xs:complexType>"#).is_err());
    // Two direct duplicate attributes.
    assert!(c(r#"<xs:complexType name="t"><xs:attribute name="a"/><xs:attribute name="a"/></xs:complexType>"#).is_err());
    // Relaxing a required base attribute to optional.
    assert!(c(r#"<xs:complexType name="b"><xs:attribute name="a" type="xs:string" use="required"/></xs:complexType><xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:attribute name="a" type="xs:string" use="optional"/></xs:restriction></xs:complexContent></xs:complexType>"#).is_err());
    // Keeping it required is valid.
    assert!(c(r#"<xs:complexType name="b"><xs:attribute name="a" type="xs:string" use="required"/></xs:complexType><xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:attribute name="a" type="xs:string" use="required"/></xs:restriction></xs:complexContent></xs:complexType>"#).is_ok());
}

/// An attribute reference's fixed value must match the referenced attribute's (XSTS
/// Attribute_w3c/attO025, Additional_w3c/addB108).
#[test]
fn attribute_ref_fixed_must_match() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    assert!(c(r#"<xs:attribute name="a" fixed="123"/><xs:complexType name="t"><xs:attribute ref="a" fixed="456"/></xs:complexType>"#).is_err());
    assert!(c(r#"<xs:attribute name="a" fixed="123"/><xs:complexType name="t"><xs:attribute ref="a" fixed="123"/></xs:complexType>"#).is_ok());
}

/// A value constraint on an xs:ID-typed declaration is invalid in XSD 1.0 but valid in 1.1, and a
/// complexContent restriction may not drop a base attribute's fixed value (XSTS
/// Attribute_w3c/attZ013a,b; attZ008_f).
#[test]
fn id_default_and_attribute_fixed_drop() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    let c10 = |body: &str| {
        crate::support::compile_str_with_options(
            format!("<xs:schema {ns}>{body}</xs:schema>"),
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd10),
        )
    };
    // A default on an xs:ID-typed attribute: invalid in 1.0, valid in 1.1.
    assert!(c10(r#"<xs:attribute name="a" type="xs:ID" default="x"/>"#).is_err());
    assert!(c(r#"<xs:attribute name="a" type="xs:ID" default="x"/>"#).is_ok());
    // A default on a user type restricting xs:ID is likewise 1.0-invalid / 1.1-valid.
    assert!(c10(r#"<xs:simpleType name="myID"><xs:restriction base="xs:ID"/></xs:simpleType><xs:attribute name="a" type="myID" default="x"/>"#).is_err());
    assert!(c(r#"<xs:simpleType name="myID"><xs:restriction base="xs:ID"/></xs:simpleType><xs:attribute name="a" type="myID" default="x"/>"#).is_ok());
    // A fixed value on an xs:ID-typed attribute: also 1.0-invalid, 1.1-valid.
    assert!(c10(r#"<xs:attribute name="a" type="xs:ID" fixed="x"/>"#).is_err());
    assert!(c(r#"<xs:attribute name="a" type="xs:ID" fixed="x"/>"#).is_ok());
    // A restriction may not replace a base attribute's fixed constraint with a plain default
    // (version-independent).
    assert!(c(r#"<xs:complexType name="B"><xs:sequence/><xs:attribute name="att" type="xs:string" fixed="v"/></xs:complexType><xs:complexType name="D"><xs:complexContent><xs:restriction base="B"><xs:sequence/><xs:attribute name="att" type="xs:string" default="v"/></xs:restriction></xs:complexContent></xs:complexType>"#).is_err());
}

/// "Derived from `xs:ID`" is decided by expanded name: a user type that is merely *named* `ID` in
/// another namespace is not `xs:ID` (XSD 1.0 e-props-correct.4, ct-props-correct.5).
#[test]
fn a_user_type_named_id_is_not_xs_id() {
    let c10 = |body: &str| {
        crate::support::compile_str_with_options(
            format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:t" targetNamespace="urn:t">
                  <xs:simpleType name="ID"><xs:restriction base="xs:string"/></xs:simpleType>{body}</xs:schema>"#
            ),
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd10),
        )
    };
    let compiled = c10(r#"<xs:attribute name="a" type="t:ID" default="x"/>"#);
    assert!(compiled.is_ok(), "{compiled:?}");
    let compiled = c10(r#"<xs:element name="e" type="t:ID" fixed="x"/>"#);
    assert!(compiled.is_ok(), "{compiled:?}");
    let compiled = c10(
        r#"<xs:complexType name="two"><xs:attribute name="a" type="t:ID"/><xs:attribute name="b" type="t:ID"/></xs:complexType>"#,
    );
    assert!(compiled.is_ok(), "{compiled:?}");
    let error = c10(r#"<xs:attribute name="a" type="xs:ID" default="x"/>"#).unwrap_err();
    assert!(
        error.to_string().contains("value constraint"),
        "unexpected error: {error}"
    );
    let error = c10(
        r#"<xs:complexType name="two"><xs:attribute name="a" type="xs:ID"/><xs:attribute name="b" type="xs:ID"/></xs:complexType>"#,
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("at most one xs:ID"),
        "unexpected error: {error}"
    );
}

/// A schema targeting the reserved XML Schema Instance namespace may not place an attribute in it
/// (global, or qualified local), though defining types there is allowed (XSTS Attribute_w3c/attKa015,
/// attKb018a; attKb018/attKc018 stay valid).
#[test]
fn reserved_xsi_namespace_attributes() {
    let xsi = "http://www.w3.org/2001/XMLSchema-instance";
    let s = |body: &str, extra: &str| {
        crate::support::compile_str(
            format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="{xsi}" {extra}>{body}</xs:schema>"#
            ),
            |_| None,
        )
    };
    // A global attribute in the xsi namespace is invalid.
    assert!(s(r#"<xs:attribute name="a" type="xs:integer"/>"#, "").is_err());
    // Qualifying local attributes into the xsi namespace is invalid.
    assert!(
        s(
            r#"<xs:complexType name="t"><xs:attribute name="a"/></xs:complexType>"#,
            r#"attributeFormDefault="qualified""#
        )
        .is_err()
    );
    // Defining a type (with unqualified local attributes) in the xsi namespace is allowed.
    assert!(
        s(
            r#"<xs:complexType name="t"><xs:attribute name="a"/></xs:complexType>"#,
            ""
        )
        .is_ok()
    );
}

/// An xs:attributeGroup may only contain attributes, attributeGroup references, and anyAttribute —
/// never element/model-group particles (XSTS AttributeGroup_w3c/attgD012).
#[test]
fn attribute_group_content_is_attributes_only() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // An element inside an attributeGroup is invalid.
    assert!(c(r#"<xs:attributeGroup name="g"><xs:attribute name="a"/><xs:element name="e"/></xs:attributeGroup>"#).is_err());
    // A sequence inside an attributeGroup is invalid.
    assert!(c(r#"<xs:attributeGroup name="g"><xs:sequence><xs:element name="e"/></xs:sequence></xs:attributeGroup>"#).is_err());
    // Attributes, refs and anyAttribute are valid.
    assert!(c(r#"<xs:attributeGroup name="h"><xs:attribute name="b"/></xs:attributeGroup><xs:attributeGroup name="g"><xs:attribute name="a"/><xs:attributeGroup ref="h"/><xs:anyAttribute/></xs:attributeGroup>"#).is_ok());
}

#[test]
fn attribute_may_not_be_named_xmlns() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!(r"<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // XSTS Attribute_w3c/attKb015 (in an attributeGroup), attKc015 (in a complexType).
    assert!(
        c(r#"<xs:attributeGroup name="g"><xs:attribute name="xmlns"/></xs:attributeGroup>"#)
            .is_err()
    );
    assert!(
        c(r#"<xs:complexType name="t"><xs:attribute name="xmlns"/></xs:complexType>"#).is_err()
    );
    assert!(c(r#"<xs:attribute name="notxmlns"/>"#).is_ok());
}

/// An imported schema that targets the XML Schema Instance namespace may not declare an attribute in
/// it (XSTS Wild/wild041) — the reserved-namespace rule applies to every loaded document.
#[test]
fn imported_schema_may_not_declare_an_xsi_attribute() {
    let xsi = "http://www.w3.org/2001/XMLSchema-instance";
    let inc = format!(
        "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" targetNamespace=\"{xsi}\">\
         <xs:attribute name=\"nonStandard\" type=\"xs:string\"/></xs:schema>"
    );
    let main = format!(
        "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">\
         <xs:import namespace=\"{xsi}\" schemaLocation=\"inc.xsd\"/>\
         <xs:element name=\"e\" type=\"xs:string\"/></xs:schema>"
    );
    assert!(
        crate::support::compile_str(&main, |loc: &str| (loc == "inc.xsd").then(|| inc.clone()))
            .is_err()
    );
    // Positive control: the same import of an ordinary namespace declaring the same attribute is
    // fine — the rule is about the reserved namespace, not about imported attribute declarations.
    let ok_inc = inc.replace(xsi, "urn:ordinary");
    let ok_main = main.replace(xsi, "urn:ordinary");
    assert!(
        crate::support::compile_str(&ok_main, |loc: &str| (loc == "inc.xsd")
            .then(|| ok_inc.clone()))
        .is_ok()
    );
}

/// When the XSD 1.1 default attribute group is applied to a complex type, a name it shares with the
/// type's own attributes is a duplicate-attribute schema error (XSTS
/// `defaultAttributesApply/s3_4_2_4si02`).
#[test]
fn default_attributes_duplicate_is_rejected() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let c11 = |body: &str| {
        crate::support::compile_str_with_options(
            format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:t" targetNamespace="urn:t" defaultAttributes="t:g1">{body}</xs:schema>"#
            ),
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };
    let groups = r#"<xs:attributeGroup name="g1"><xs:attribute name="a" type="xs:boolean"/></xs:attributeGroup><xs:attributeGroup name="g2"><xs:attribute name="a" type="xs:boolean" use="required"/></xs:attributeGroup>"#;
    // The default group g1 and the type's own g2 both declare attribute "a" -> duplicate.
    assert!(c11(&format!(r#"{groups}<xs:complexType name="ct" defaultAttributesApply="true"><xs:attributeGroup ref="t:g2"/></xs:complexType>"#)).is_err());
    // Opting out of default attributes removes the conflict.
    assert!(c11(&format!(r#"{groups}<xs:complexType name="ct" defaultAttributesApply="false"><xs:attributeGroup ref="t:g2"/></xs:complexType>"#)).is_ok());
}

/// `defaultAttributesApply` is an `xs:boolean`, so `0` opts out of the default attribute group just
/// as `false` does, both for the attribute uses and for the duplicate-attribute check.
#[test]
fn default_attributes_apply_accepts_every_boolean_literal() {
    let options = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    let schema = |apply: &str, own: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:t" targetNamespace="urn:t" defaultAttributes="t:g">
              <xs:attributeGroup name="g"><xs:attribute name="x" type="xs:int" use="required"/></xs:attributeGroup>
              <xs:attributeGroup name="own"><xs:attribute name="x" type="xs:string"/></xs:attributeGroup>
              <xs:complexType name="T" defaultAttributesApply="{apply}">{own}</xs:complexType>
              <xs:element name="r" type="t:T"/>
            </xs:schema>"#
        )
    };
    let instance = r#"<t:r xmlns:t="urn:t"/>"#;
    for apply in ["0", "false", " false "] {
        let compiled =
            crate::support::compile_str_with_options(schema(apply, ""), |_| None, &options)
                .unwrap_or_else(|error| panic!("{apply:?}: {error}"));
        assert!(
            compiled
                .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                    instance
                ),))
                .is_ok(),
            "defaultAttributesApply={apply:?} must leave the required x out"
        );
        let own = r#"<xs:attributeGroup ref="t:own"/>"#;
        assert!(
            crate::support::compile_str_with_options(schema(apply, own), |_| None, &options)
                .is_ok(),
            "defaultAttributesApply={apply:?} must not merge the default group's x"
        );
    }
    for apply in ["1", "true"] {
        let compiled =
            crate::support::compile_str_with_options(schema(apply, ""), |_| None, &options)
                .unwrap();
        assert!(
            compiled
                .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                    instance
                ),))
                .is_err(),
            "defaultAttributesApply={apply:?} must require x"
        );
    }
}

/// A use="prohibited" attribute is removed from the attribute uses, so a present one falls through
/// to the attribute wildcard (valid when the wildcard permits it) rather than being rejected
/// outright (XSD; XSTS Additional_w3c/addB034).
#[test]
fn prohibited_attribute_falls_through_to_wildcard() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    // Prohibited attr + a matching anyAttribute -> the attribute is allowed.
    let with_wc = format!(
        r###"<xs:schema {ns}><xs:element name="root"><xs:complexType><xs:attribute name="attr" use="prohibited"/><xs:anyAttribute namespace="##local" processContents="lax"/></xs:complexType></xs:element></xs:schema>"###
    );
    assert!(
        crate::support::compile_and_validate(&with_wc, r#"<root attr="123"/>"#, |_| None).is_ok()
    );
    // Prohibited attr with no wildcard -> the attribute is not allowed.
    let no_wc = format!(
        r#"<xs:schema {ns}><xs:element name="root"><xs:complexType><xs:attribute name="attr" use="prohibited"/></xs:complexType></xs:element></xs:schema>"#
    );
    assert!(
        crate::support::compile_and_validate(&no_wc, r#"<root attr="123"/>"#, |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn attribute_matching_requires_both_namespace_and_local_name() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType>
        <xs:attribute name="a" type="xs:string"/>
        <xs:attribute name="z" type="xs:string"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    let errors = messages(xsd, r#"<root a="ok" bad="x" xmlns:p="urn:p" p:a="wrong"/>"#);
    assert!(
        errors
            .iter()
            .any(|e| e.contains("undeclared attribute 'bad'"))
    );
    assert!(
        errors
            .iter()
            .any(|e| e.contains("attribute 'a' from a foreign namespace is not allowed"))
    );
}

#[test]
fn xsd10_counts_every_declared_id_attribute() {
    let xsd = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:attribute name="first" type="xs:ID"/>
      <xs:attribute name="second" type="xs:ID"/>
      <xs:element name="root"><xs:complexType>
        <xs:anyAttribute namespace="##any" processContents="lax"/>
      </xs:complexType></xs:element>
    </xs:schema>"###;
    let result = crate::support::compile_str_with_options(
        xsd,
        |_| None,
        &SchemaOptions::default().with_version(SchemaVersion::Xsd10),
    )
    .unwrap()
    .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<root first="a" second="b"/>"#,
    )));
    let errors = crate::support::invalid_messages(result.unwrap_err());
    assert!(
        errors
            .iter()
            .any(|e| e.contains("more than one attribute of type xs:ID")),
        "{errors:?}"
    );
}
