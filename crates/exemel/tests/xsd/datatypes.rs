//! Built-in datatypes: lexical spaces, value spaces, whitespace handling, and value comparison.
#![expect(
    clippy::assertions_on_result_states,
    clippy::doc_markdown,
    clippy::needless_borrows_for_generic_args,
    clippy::needless_raw_string_hashes,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::support::{
    bad, bad_instance, compile_and_validate, compile_and_validate_configured, identity_schema, ok,
    order_errors, wrap_in_schema,
};
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::{SchemaOptions, SchemaVersion};

#[test]
fn wrong_scalar_type_is_reported() {
    // id is positiveInteger; "0" and "abc" are invalid.
    let e = order_errors(
        r#"<order><id>abc</id><item priority="p"><sku>x</sku><qty>1</qty></item></order>"#,
    );
    assert!(e.iter().any(|m| m.contains("PositiveInteger")), "{e:?}");
    let e = order_errors(
        r#"<order><id>0</id><item priority="p"><sku>x</sku><qty>1</qty></item></order>"#,
    );
    assert!(e.iter().any(|m| m.contains("PositiveInteger")), "{e:?}");
}

const INT_SCHEMA: &str = r#"<?xml version="1.0"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="v">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="b" type="xs:byte"/>
        <xs:element name="i" type="xs:int"/>
        <xs:element name="u" type="xs:unsignedByte"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

#[test]
fn integer_type_ranges_are_enforced() {
    assert!(
        compile_and_validate(INT_SCHEMA, "<v><b>127</b><i>100</i><u>255</u></v>", |_| {
            None
        })
        .is_ok()
    );
    // byte out of range
    assert!(
        compile_and_validate(INT_SCHEMA, "<v><b>200</b><i>1</i><u>1</u></v>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
    // int out of range
    assert!(
        compile_and_validate(
            INT_SCHEMA,
            "<v><b>1</b><i>2147483648</i><u>1</u></v>",
            |_| None
        )
        .is_err_and(crate::support::is_invalid_instance)
    );
    // unsignedByte negative / over 255
    assert!(
        compile_and_validate(INT_SCHEMA, "<v><b>1</b><i>1</i><u>256</u></v>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
    assert!(
        compile_and_validate(INT_SCHEMA, "<v><b>1</b><i>1</i><u>-1</u></v>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

const DT_SCHEMA: &str = r#"<?xml version="1.0"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="v">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="d" type="xs:date"/>
        <xs:element name="t" type="xs:time"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

#[test]
fn date_time_calendar_ranges_are_enforced() {
    assert!(
        compile_and_validate(DT_SCHEMA, "<v><d>2024-02-29</d><t>23:59:59</t></v>", |_| {
            None
        })
        .is_ok()
    );
    // Feb 29 in a non-leap year
    assert!(
        compile_and_validate(DT_SCHEMA, "<v><d>2023-02-29</d><t>00:00:00</t></v>", |_| {
            None
        })
        .is_err_and(crate::support::is_invalid_instance)
    );
    // Month 13 / day 99
    assert!(
        compile_and_validate(DT_SCHEMA, "<v><d>2024-13-01</d><t>00:00:00</t></v>", |_| {
            None
        })
        .is_err_and(crate::support::is_invalid_instance)
    );
    assert!(
        compile_and_validate(DT_SCHEMA, "<v><d>2024-01-99</d><t>00:00:00</t></v>", |_| {
            None
        })
        .is_err_and(crate::support::is_invalid_instance)
    );
    // Impossible time
    assert!(
        compile_and_validate(DT_SCHEMA, "<v><d>2024-01-01</d><t>25:61:61</t></v>", |_| {
            None
        })
        .is_err_and(crate::support::is_invalid_instance)
    );
}

const NOTATION: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:notation name="png" public="image/png"/>
  <xs:simpleType name="imgType">
    <xs:restriction base="xs:NOTATION"><xs:enumeration value="png"/></xs:restriction>
  </xs:simpleType>
  <xs:element name="img">
    <xs:complexType><xs:attribute name="kind" type="imgType"/></xs:complexType>
  </xs:element>
</xs:schema>"#;

#[test]
fn notation_values_must_be_declared() {
    ok(NOTATION, r#"<img kind="png"/>"#);
    bad(NOTATION, r#"<img kind="jpeg"/>"#);
}

#[test]
fn xsd11_timestamp_duration_and_error_types_enforce_their_value_spaces() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="v"><xs:complexType><xs:sequence>
        <xs:element name="stamp" type="xs:dateTimeStamp"/>
        <xs:element name="ym" type="xs:yearMonthDuration"/>
        <xs:element name="dt" type="xs:dayTimeDuration"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    ok(
        schema,
        "<v><stamp>2026-07-15T12:00:00Z</stamp><ym>P1Y2M</ym><dt>P3DT4H5M6S</dt></v>",
    );
    bad(
        schema,
        "<v><stamp>2026-07-15T12:00:00</stamp><ym>P1Y</ym><dt>P1D</dt></v>",
    );
    bad(
        schema,
        "<v><stamp>2026-07-15T12:00:00Z</stamp><ym>P1Y2D</ym><dt>P1D</dt></v>",
    );
    bad(
        schema,
        "<v><stamp>2026-07-15T12:00:00Z</stamp><ym>P1Y</ym><dt>P1M</dt></v>",
    );

    let error_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="e" type="xs:error"/>
    </xs:schema>"#;
    bad(error_schema, "<e>anything</e>");
}

#[test]
fn common_builtin_datatypes_are_not_strings() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="v"><xs:complexType><xs:sequence>
        <xs:element name="h" type="xs:hexBinary"/>
        <xs:element name="b" type="xs:base64Binary"/>
        <xs:element name="d" type="xs:duration"/>
        <xs:element name="y" type="xs:gYear"/>
        <xs:element name="m" type="xs:gMonth"/>
        <xs:element name="day" type="xs:gDay"/>
        <xs:element name="ym" type="xs:gYearMonth"/>
        <xs:element name="md" type="xs:gMonthDay"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    ok(
        schema,
        "<v><h>0A0b</h><b>AQI=</b><d>P1Y2M3DT4H5M6S</d><y>2026</y><m>--07</m><day>---15</day><ym>2026-07</ym><md>--07-15</md></v>",
    );
    bad(
        schema,
        "<v><h>xyz</h><b>AQI=</b><d>P1D</d><y>2026</y><m>--07</m><day>---15</day><ym>2026-07</ym><md>--07-15</md></v>",
    );
    bad(
        schema,
        "<v><h>0A</h><b>not base64</b><d>P1D</d><y>2026</y><m>--07</m><day>---15</day><ym>2026-07</ym><md>--07-15</md></v>",
    );
}

#[test]
fn qname_is_distinct_from_notation_and_checks_prefixes() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="q" type="xs:QName"/>
    </xs:schema>"#;
    ok(schema, r#"<q xmlns:p="urn:p">p:name</q>"#);
    ok(schema, "<q>local</q>");
    bad(schema, "<q>p:name</q>");
}

#[test]
fn float_and_double_use_xsd_lexical_space() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="d" type="xs:double"/>
    </xs:schema>"#;
    ok(schema, "<d>INF</d>");
    ok(schema, "<d>-INF</d>");
    ok(schema, "<d>1.25e+2</d>");
    // XSD 1.1 added "+INF" to the float/double lexical space; exemel accepts it (applied uniformly).
    ok(schema, "<d>+INF</d>");
    bad(schema, "<d>inf</d>");
    bad(schema, "<d>nan</d>");
}

#[test]
fn float_and_double_exponents_must_be_all_digits() {
    for ty in ["xs:double", "xs:float"] {
        let schema = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="d" type="{ty}"/></xs:schema>"#
        );
        ok(&schema, "<d>1e10</d>");
        bad(&schema, "<d>1e1x</d>");
        bad(&schema, "<d>1E+1x</d>");
    }
}

#[test]
fn timezone_offsets_are_range_checked() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="t" type="xs:dateTime"/>
    </xs:schema>"#;
    ok(schema, "<t>2026-07-15T12:00:00+14:00</t>");
    bad(schema, "<t>2026-07-15T12:00:00+14:01</t>");
    bad(schema, "<t>2026-07-15T12:00:00+99:99</t>");
}

#[test]
fn notation_may_not_be_used_directly() {
    use crate::support::bad_schema as bad;
    // xs:NOTATION may only be used via a restriction that supplies an enumeration; direct use as an
    // element/attribute type, a list itemType, or a restriction base without an enumeration is a
    // schema error (XSTS Simple/simple090, simple091, simple092, simple094).
    let s = |body: &str| {
        format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#)
    };
    bad(
        &s(r#"<xs:element name="e" type="xs:NOTATION"/>"#),
        "NOTATION",
    );
    bad(
        &s(
            r#"<xs:element name="e"><xs:complexType><xs:attribute name="a" type="xs:NOTATION"/></xs:complexType></xs:element>"#,
        ),
        "NOTATION",
    );
    bad(
        &s(
            r#"<xs:simpleType name="l"><xs:list itemType="xs:NOTATION"/></xs:simpleType><xs:element name="e" type="l"/>"#,
        ),
        "NOTATION",
    );
    bad(
        &s(
            r#"<xs:notation name="n" system="v"/><xs:simpleType name="t"><xs:restriction base="xs:NOTATION"><xs:pattern value=".*"/></xs:restriction></xs:simpleType><xs:element name="e" type="t"/>"#,
        ),
        "NOTATION",
    );
    // A restriction of NOTATION *with* an enumeration is valid.
    ok(
        &s(
            r#"<xs:notation name="n" system="v"/><xs:simpleType name="t"><xs:restriction base="xs:NOTATION"><xs:enumeration value="n"/></xs:restriction></xs:simpleType><xs:element name="e" type="t"/>"#,
        ),
        "<e>n</e>",
    );
}

#[test]
fn any_atomic_type_may_not_be_used_directly() {
    use crate::support::bad_schema as bad;
    // xs:anyAtomicType is abstract: it cannot be a restriction base, list itemType, or union member
    // (XSTS Simple/simple051, simple052, simple053).
    bad(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e"><xs:simpleType><xs:restriction base="xs:anyAtomicType"/></xs:simpleType></xs:element></xs:schema>"#,
        "anyAtomicType",
    );
    bad(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="l"><xs:list itemType="xs:anyAtomicType"/></xs:simpleType><xs:element name="e" type="l"/></xs:schema>"#,
        "anyAtomicType",
    );
    bad(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="u"><xs:union memberTypes="xs:string xs:anyAtomicType"/></xs:simpleType><xs:element name="e" type="u"/></xs:schema>"#,
        "abstract ur-type",
    );
}

#[test]
fn nmtoken_allows_digit_start_and_nmtokens_lists() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="v"><xs:complexType><xs:sequence>
        <xs:element name="one" type="xs:NMTOKEN"/>
        <xs:element name="many" type="xs:NMTOKENS"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    ok(schema, "<v><one>123</one><many>1 a:b c-d</many></v>");
    bad(schema, "<v><one>has space</one><many>ok</many></v>");
}

#[test]
fn integer_derived_types_allow_arbitrary_precision() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="p" type="xs:positiveInteger"/>
    </xs:schema>"#;
    ok(schema, "<p>1234567890123456789012345678901234567890</p>");
    bad(schema, "<p>0</p>");
}

#[test]
fn notation_values_are_qnames_with_bound_prefixes() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:notation name="png" public="image/png"/>
      <xs:simpleType name="imgKind">
        <xs:restriction base="xs:NOTATION"><xs:enumeration value="png"/></xs:restriction>
      </xs:simpleType>
      <xs:element name="img">
        <xs:complexType><xs:attribute name="kind" type="imgKind"/></xs:complexType>
      </xs:element>
    </xs:schema>"#;
    ok(schema, r#"<img kind="png"/>"#);
    bad(schema, r#"<img kind="p:png"/>"#);
    bad(schema, r#"<img kind="a:b:c"/>"#);
}

#[test]
fn g_year_month_value_equality_year_zero() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // XSD 1.1 allows year zero in xs:gYearMonth, writable as 0000 or -0000; enumeration matches by
    // value, so -0000-02 equals 0000-02 (XSTS saxonData Zone/zone202). A malformed 5-digit year is
    // still rejected.
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="doc"><xs:simpleType>
        <xs:restriction base="xs:gYearMonth">
          <xs:enumeration value="0000-02"/>
        </xs:restriction>
      </xs:simpleType></xs:element>
    </xs:schema>"#;
    let v = |x: &str| {
        compile_and_validate_configured(
            schema,
            x,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };
    assert!(v("<doc>0000-02</doc>").is_ok());
    assert!(
        v("<doc>-0000-02</doc>").is_ok(),
        "year zero minus form equals plus form"
    );
    assert!(
        v("<doc>00000-02</doc>").is_err(),
        "5-digit leading-zero year is lexically invalid"
    );
    assert!(
        v("<doc>0000-03</doc>").is_err(),
        "different month not enumerated"
    );
}

#[test]
fn time_value_equality_midnight_and_timezone() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // xs:time value equality for identity constraints: 24:00:00 == 00:00:00 (midnight), and a
    // timezone offset normalizes to the same instant (XSTS saxonData Zone/zone206).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="doc"><xs:complexType><xs:sequence>
        <xs:element name="target" type="xs:time"/>
        <xs:element name="equiv" type="xs:time" maxOccurs="unbounded"/>
      </xs:sequence></xs:complexType>
        <xs:key name="t"><xs:selector xpath="target"/><xs:field xpath="."/></xs:key>
        <xs:keyref name="r" refer="t"><xs:selector xpath="equiv"/><xs:field xpath="."/></xs:keyref>
      </xs:element>
    </xs:schema>"#;
    let v = |x: &str| {
        compile_and_validate_configured(
            schema,
            x,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };
    assert!(v("<doc><target>00:00:00Z</target><equiv>05:00:00+05:00</equiv><equiv>24:00:00Z</equiv></doc>").is_ok());
    // A time that is a different instant does not match the key.
    assert!(v("<doc><target>00:00:00Z</target><equiv>01:00:00Z</equiv></doc>").is_err());
}

#[test]
fn xs_id_value_must_be_unique_across_distinct_elements() {
    // XSD 1.1 relaxed the "at most one ID attribute per element" schema rule, and it lets a single
    // element carry the *same* ID value on more than one of its ID attributes/children. But the
    // value-space uniqueness of the ID/IDREF binding is unchanged: the same ID value on two
    // *different* elements is a duplicate-ID error (saxon Id id001: "two IDs on the same element can
    // have the same value" vs "same ID on two different elements"; XSD 1.1 cvc-id.2).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="doc"><xs:complexType><xs:sequence>
        <xs:element name="para" maxOccurs="unbounded"><xs:complexType>
          <xs:attribute name="a" type="xs:ID"/>
          <xs:attribute name="b" type="xs:ID"/>
        </xs:complexType></xs:element>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    // Two ID attributes on the SAME element may share a value.
    ok(
        schema,
        r#"<doc><para a="x" b="x"/><para a="y" b="z"/></doc>"#,
    );
    // The SAME value on two DIFFERENT elements is a duplicate ID.
    bad(schema, r#"<doc><para a="x"/><para b="x"/></doc>"#);
}

#[test]
fn float_double_plus_inf_and_year_zero_are_xsd11_only() {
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
    // `+INF` entered the float/double lexical space only in XSD 1.1 (XSTS DataTypes_w3c/float018,
    // double018); `INF`/`-INF` are valid in both.
    let fl = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="v" type="xs:float"/></xs:schema>"#;
    assert!(v11(fl, "<v>+INF</v>").is_ok());
    assert!(v10(fl, "<v>+INF</v>").is_err());
    assert!(v10(fl, "<v>INF</v>").is_ok() && v10(fl, "<v>-INF</v>").is_ok());
    // Year 0000 (1 BCE) is admitted to the date/time lexical space only in XSD 1.1 (dateTime011).
    let dt = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="v" type="xs:dateTime"/></xs:schema>"#;
    assert!(v11(dt, "<v>0000-01-01T00:00:00</v>").is_ok());
    assert!(v10(dt, "<v>0000-01-01T00:00:00</v>").is_err());
    // A negative (BCE) year that is not zero stays valid in both.
    assert!(v10(dt, "<v>-0001-01-01T00:00:00</v>").is_ok());
    let gy = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="v" type="xs:gYear"/></xs:schema>"#;
    assert!(v11(gy, "<v>0000</v>").is_ok() && v10(gy, "<v>0000</v>").is_err());
    assert!(v10(gy, "<v>2024</v>").is_ok());
}

#[test]
fn list_of_union_id_idref_classifies_tokens_per_member_type() {
    // A list whose item type unions xs:ID/xs:IDREF with xs:integer records only the ID/IDREF-valued
    // tokens; a dangling IDREF token is still caught (XSTS saxon Id/id006, id007).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="doc"><xs:complexType><xs:sequence>
        <xs:element name="n" maxOccurs="unbounded"><xs:complexType>
          <xs:attribute name="id" type="idList"/>
          <xs:attribute name="ref" type="refList"/>
        </xs:complexType></xs:element>
      </xs:sequence></xs:complexType></xs:element>
      <xs:simpleType name="idOrInt"><xs:union memberTypes="xs:ID xs:integer"/></xs:simpleType>
      <xs:simpleType name="refOrInt"><xs:union memberTypes="xs:IDREF xs:integer"/></xs:simpleType>
      <xs:simpleType name="idList"><xs:list itemType="idOrInt"/></xs:simpleType>
      <xs:simpleType name="refList"><xs:list itemType="refOrInt"/></xs:simpleType>
    </xs:schema>"#;
    // "aaa" and "bbb" are IDs, 23/29 are integers; refs resolve.
    assert!(
        compile_and_validate(
            schema,
            r#"<doc><n id="aaa 23 bbb"/><n ref="bbb 29 aaa"/></doc>"#,
            |_| None
        )
        .is_ok()
    );
    // A dangling IDREF token ("zzz") is rejected.
    assert!(
        compile_and_validate(
            schema,
            r#"<doc><n id="aaa 23"/><n ref="zzz 5"/></doc>"#,
            |_| None
        )
        .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn xs_entity_value_must_be_a_declared_unparsed_entity() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="doc"><xs:complexType><xs:sequence>
        <xs:element name="p" maxOccurs="unbounded"><xs:complexType>
          <xs:attribute name="e" type="xs:ENTITY"/>
        </xs:complexType></xs:element>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let inst = |body: &str| {
        format!(
            "<!DOCTYPE doc [\n<!ENTITY img1 SYSTEM \"a.gif\" NDATA gif>\n<!NOTATION gif SYSTEM \"g\">\n]>\n<doc>{body}</doc>"
        )
    };
    // A declared unparsed entity is valid.
    assert!(compile_and_validate(schema, inst(r#"<p e="img1"/>"#), |_| None).is_ok());
    // An undeclared entity name is invalid.
    assert!(
        compile_and_validate(schema, inst(r#"<p e="img2"/>"#), |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn any_atomic_type_accepts_arbitrary_atomic_content() {
    // xs:anyAtomicType is the atomic ur-type; used directly as an element/attribute type it accepts
    // any lexical value (like xs:anySimpleType) rather than being rejected as unsupported
    // (XSTS Simple/simple050).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="e" type="xs:anyAtomicType"/>
    </xs:schema>"#;
    ok(schema, r#"<e>paiouwref'[aoiwn</e>"#);
    ok(schema, "<e>42</e>");
}

#[test]
fn nmtoken_and_name_use_exact_xml_name_char_tables() {
    // xs:NMTOKEN / xs:Name reject code points that are not XML NameChars (e.g. U+0085, U+2028),
    // rather than accepting any non-ASCII character (XSTS XmlVersions/xv009).
    let nmtokens = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="e" type="xs:NMTOKEN"/>
    </xs:schema>"#;
    bad(nmtokens, "<e>AB\u{85}CD</e>");
    bad(nmtokens, "<e>AB\u{2028}CD</e>");
    ok(nmtokens, "<e>AB-CD.1:x</e>");
    ok(nmtokens, "<e>\u{e9}clair</e>");
    // A combining mark may not start a Name, but may follow.
    let names = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="e" type="xs:Name"/>
    </xs:schema>"#;
    bad(names, "<e>\u{300}x</e>");
    ok(names, "<e>x\u{300}</e>");
}

/// A user type that reuses a built-in local name in its own namespace is that user type, not the
/// built-in, in value constraints, facet values and the attribute type check.
#[test]
fn user_types_named_like_builtins_are_not_checked_as_builtins() {
    let schema = |body: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:t" targetNamespace="urn:t">
              <xs:simpleType name="date"><xs:restriction base="xs:string"/></xs:simpleType>
              <xs:simpleType name="NMTOKENS"><xs:restriction base="xs:string"/></xs:simpleType>
              <xs:complexType name="string"><xs:sequence/></xs:complexType>
              {body}
            </xs:schema>"#
        )
    };
    let compiles = |body: &str| crate::support::compile_str(schema(body), |_| None);
    let default = compiles(r#"<xs:element name="e" type="t:date" default="TBD"/>"#);
    assert!(default.is_ok(), "{default:?}");
    let fixed = compiles(r#"<xs:element name="e" type="t:date" fixed="TBD"/>"#);
    assert!(fixed.is_ok(), "{fixed:?}");
    let facet = compiles(
        r#"<xs:simpleType name="d2"><xs:restriction base="t:date"><xs:enumeration value="TBD"/></xs:restriction></xs:simpleType>"#,
    );
    assert!(facet.is_ok(), "{facet:?}");
    assert!(compiles(r#"<xs:element name="e" type="xs:date" default="TBD"/>"#).is_err());
    assert!(
        compiles(
            r#"<xs:simpleType name="d2"><xs:restriction base="xs:date"><xs:enumeration value="TBD"/></xs:restriction></xs:simpleType>"#,
        )
        .is_err()
    );

    let error = compiles(r#"<xs:attribute name="a" type="t:string"/>"#).unwrap_err();
    assert!(
        error.to_string().contains("must be a simple type"),
        "{error}"
    );
    assert!(compiles(r#"<xs:attribute name="a" type="xs:string"/>"#).is_ok());

    let lengths = r#"<xs:length value="2"/><xs:minLength value="1"/>"#;
    assert!(
        compiles(&format!(
            r#"<xs:simpleType name="n"><xs:restriction base="t:NMTOKENS">{lengths}</xs:restriction></xs:simpleType>"#
        ))
        .is_err()
    );
    assert!(
        compiles(&format!(
            r#"<xs:simpleType name="n"><xs:restriction base="xs:NMTOKENS">{lengths}</xs:restriction></xs:simpleType>"#
        ))
        .is_ok()
    );
}

#[test]
fn builtin_local_name_in_non_xsd_namespace_is_undefined() {
    // A built-in local name carried by a non-XSD prefix (e.g. the obsolete XMLSchema-datatypes
    // namespace) is not the built-in and is an undefined reference (XSTS unitsLength/d3_1si01).
    let bad = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dt="http://www.w3.org/2001/XMLSchema-datatypes"
        targetNamespace="urn:t" xmlns:tns="urn:t">
      <xs:element name="root" type="dt:gYear"/>
    </xs:schema>"#;
    assert!(crate::support::compile_str(bad, |_| None).is_err());
    // The genuine built-in (XSD-namespace prefix) is fine.
    let ok = bad.replace(r#"type="dt:gYear""#, r#"type="xs:gYear""#);
    assert!(crate::support::compile_str(&ok, |_| None).is_ok());
}

#[test]
fn datetime_comparison_uses_fractional_seconds() {
    // minExclusive/maxExclusive on dateTime must compare fractional seconds precisely; truncating
    // them made `…00.123` and `…00.124` compare equal (XSTS dateTimeStamp/d3_4_28v01).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        targetNamespace="t" xmlns:t="t" elementFormDefault="qualified">
      <xs:simpleType name="dt">
        <xs:restriction base="xs:dateTime">
          <xs:minExclusive value="1998-01-01T12:00:00.123+09:00"/>
          <xs:maxExclusive value="1999-01-01T12:00:00.123+09:00"/>
        </xs:restriction>
      </xs:simpleType>
      <xs:element name="v" type="t:dt"/>
    </xs:schema>"#;
    // .124 > .123 lower bound and .122 < .123 upper bound: both inside the open interval.
    assert!(
        crate::support::compile_and_validate(
            schema,
            r#"<v xmlns="t">1998-01-01T12:00:00.124+09:00</v>"#,
            |_| None
        )
        .is_ok()
    );
    assert!(
        crate::support::compile_and_validate(
            schema,
            r#"<v xmlns="t">1999-01-01T12:00:00.122+09:00</v>"#,
            |_| None
        )
        .is_ok()
    );
    // Exactly on the exclusive bound is invalid (fractions equal).
    assert!(
        crate::support::compile_and_validate(
            schema,
            r#"<v xmlns="t">1998-01-01T12:00:00.123+09:00</v>"#,
            |_| None
        )
        .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn gregorian_ordering_normalizes_explicit_timezones() {
    // gDay (and the other gregorian recurring types) compare on a common timeline when both operands
    // carry an explicit timezone: ---15 at -13:00 normalizes *later* than ---16 at +13:00, so it
    // satisfies a minInclusive of ---16+13:00 despite the smaller day number (XSTS D3_3_14/d3_3_14v01).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" elementFormDefault="qualified">
      <xs:simpleType name="gMin">
        <xs:restriction base="xs:gDay"><xs:minInclusive value="---16+13:00"/></xs:restriction>
      </xs:simpleType>
      <xs:element name="d" type="gMin"/>
    </xs:schema>"#;
    assert!(
        crate::support::compile_and_validate(schema, r#"<d xmlns="">---15-13:00</d>"#, |_| None)
            .is_ok()
    );
    // ---15+13:00 (same timezone) is genuinely below ---16+13:00 and is rejected.
    assert!(
        crate::support::compile_and_validate(schema, r#"<d xmlns="">---15+13:00</d>"#, |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn duration_seconds_require_an_integer_part_before_the_decimal() {
    // xs:duration seconds are `\d+(\.\d+)?`: a fractional part needs an integer part, so `.5S` is
    // invalid while `12.5S` and `12S` are valid (XSTS saxonData/Simple/simple086).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="e" type="xs:duration"/>
    </xs:schema>"#;
    assert!(crate::support::compile_and_validate(schema, "<e>PT12H30M12.5S</e>", |_| None).is_ok());
    assert!(crate::support::compile_and_validate(schema, "<e>PT12H30M12S</e>", |_| None).is_ok());
    assert!(
        crate::support::compile_and_validate(schema, "<e>PT12H30M.5S</e>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
    assert!(
        crate::support::compile_and_validate(schema, "<e>PT12H30M12.S</e>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn notation_value_matches_by_expanded_name_not_just_local() {
    // A NOTATION value is a QName that must denote a declared notation by expanded name; a value in
    // a different namespace (e.g. the reserved xml: namespace) does not match a same-local-name
    // notation declared in the schema's namespace (XSTS Override/over015).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:notation name="bar" public="pubbar"/>
      <xs:simpleType name="nt"><xs:restriction base="xs:NOTATION">
        <xs:enumeration value="bar"/>
      </xs:restriction></xs:simpleType>
      <xs:element name="e"><xs:complexType>
        <xs:attribute name="nota" type="nt"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    // nota="bar" (no prefix -> absent namespace, same as the declared notation) is valid.
    let ok = r#"<e nota="bar"/>"#;
    assert!(crate::support::compile_and_validate(schema, ok, |_| None).is_ok());
    // nota="xml:bar" resolves to the XML namespace, where no notation is declared -> invalid.
    let bad = r#"<e xmlns:xml="http://www.w3.org/XML/1998/namespace" nota="xml:bar"/>"#;
    assert!(
        crate::support::compile_and_validate(schema, bad, |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
    let undeclared = schema.replace(
        r#"<xs:enumeration value="bar"/>"#,
        r#"<xs:enumeration value="xml:bar"/>"#,
    );
    assert!(crate::support::compile_str(undeclared, |_| None).is_err());
}

#[test]
fn anyuri_rejects_clear_rfc_violations_under_xsd_1_0() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // XSD 1.0's anyURI follows RFC 2396; XSD 1.1 relaxed it. An enumeration value that is an
    // unambiguous RFC violation (backslash, malformed %-escape, empty/digit scheme) is invalid
    // under 1.0 but accepted under 1.1 (XSTS DataTypes_w3c/anyURI_a003,b004,b006).
    let mk = |val: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
             <xs:simpleType name="u"><xs:restriction base="xs:anyURI">
               <xs:enumeration value="{val}"/></xs:restriction></xs:simpleType></xs:schema>"#
        )
    };
    let v10 = SchemaOptions::default().with_version(SchemaVersion::Xsd10);
    let v11 = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    for bad in [r"a\b", "%zz", ":a", "9http://x"] {
        assert!(
            crate::support::compile_str_with_options(mk(bad), |_| None, &v10).is_err(),
            "1.0 rejects {bad:?}"
        );
        assert!(
            crate::support::compile_str_with_options(mk(bad), |_| None, &v11).is_ok(),
            "1.1 accepts {bad:?}"
        );
    }
    // Valid URIs stay valid in both versions.
    for ok in ["http://example.com/a%20b", "mailto:x@y", "../rel/path", "2"] {
        assert!(
            crate::support::compile_str_with_options(mk(ok), |_| None, &v10).is_ok(),
            "1.0 accepts {ok:?}"
        );
    }
}

/// XSD 1.1 added "+INF" to the float/double lexical space; exemel accepts it (applying the 1.1
/// lexical space uniformly, as it does the year 0000) (XSTS DataTypes_w3c/float018, double018).
#[test]
fn float_double_plus_inf_accepted() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let f = |ty: &str, v: &str| {
        let s = format!("<xs:schema {ns}><xs:element name=\"e\" type=\"xs:{ty}\"/></xs:schema>");
        crate::support::compile_and_validate(&s, &format!("<e>{v}</e>"), |_| None).is_ok()
    };
    assert!(f("float", "+INF"));
    assert!(f("double", "+INF"));
    assert!(f("float", "INF"));
    assert!(f("float", "-INF"));
    assert!(f("float", "NaN"));
    // A garbage value is still rejected.
    assert!(!f("float", "++INF"));
}

/// Document-wide IDREF/IDREFS referential integrity: every reference must match some xs:ID value
/// (including IDs from list-of-ID types, union members, and defaulted attributes). ID *uniqueness*
/// is not enforced (XSD 1.1 relaxed it) (XSTS idIDREF s3_3_4*, IdentityConstraint_w3c/idZ012).
#[test]
fn idref_referential_integrity() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" elementFormDefault="qualified">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="a" maxOccurs="unbounded"><xs:complexType>
          <xs:attribute name="id" type="xs:ID"/>
        </xs:complexType></xs:element>
        <xs:element name="r" type="xs:IDREF" minOccurs="0"/>
        <xs:element name="rs" type="xs:IDREFS" minOccurs="0"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    // A reference that matches a declared ID is valid.
    assert!(
        crate::support::compile_and_validate(
            schema,
            r#"<root><a id="x"/><a id="y"/><r>x</r></root>"#,
            |_| None
        )
        .is_ok()
    );
    // A dangling IDREF is rejected.
    assert!(
        crate::support::compile_and_validate(
            schema,
            r#"<root><a id="x"/><r>zzz</r></root>"#,
            |_| None
        )
        .is_err_and(crate::support::is_invalid_instance)
    );
    // IDREFS: every token must resolve.
    assert!(
        crate::support::compile_and_validate(
            schema,
            r#"<root><a id="x"/><a id="y"/><rs>x y</rs></root>"#,
            |_| None
        )
        .is_ok()
    );
    assert!(
        crate::support::compile_and_validate(
            schema,
            r#"<root><a id="x"/><rs>x q</rs></root>"#,
            |_| None
        )
        .is_err_and(crate::support::is_invalid_instance)
    );
    // The same ID value on two DIFFERENT elements is a duplicate-ID error (XSD 1.1 cvc-id.2 keeps
    // ID value-space uniqueness; only the "one ID attribute per element" schema limit was relaxed).
    assert!(
        crate::support::compile_and_validate(
            schema,
            r#"<root><a id="x"/><a id="x"/><r>x</r></root>"#,
            |_| None
        )
        .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn qname_simple_content_uses_the_instance_namespace_context() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="QNameContent"><xs:simpleContent>
        <xs:extension base="xs:QName"/>
      </xs:simpleContent></xs:complexType>
      <xs:element name="value" type="QNameContent"/>
    </xs:schema>"#;
    assert!(
        compile_and_validate(xsd, r#"<value xmlns:p="urn:p">p:item</value>"#, |_| None).is_ok()
    );
}

#[test]
fn fractional_calendar_fixed_enumeration_order_and_identity_agree() {
    let a = "2000-01-01T00:00:00.000000000000000000001Z";
    let b = "2000-01-01T00:00:00.000000000000000000002Z";
    let equivalent = "2000-01-01T01:00:00.0000000000000000000010+01:00";
    for base in ["dateTime", "dateTimeStamp"] {
        let fixed = wrap_in_schema(&format!(
            r#"<xs:element name="r" type="xs:{base}" fixed="{a}"/>"#
        ));
        ok(&fixed, &format!("<r>{equivalent}</r>"));
        bad_instance(&fixed, &format!("<r>{b}</r>"));
        for facet in ["enumeration", "maxInclusive"] {
            let constrained = wrap_in_schema(&format!(
                r#"<xs:element name="r"><xs:simpleType><xs:restriction base="xs:{base}">
                <xs:{facet} value="{a}"/></xs:restriction></xs:simpleType></xs:element>"#
            ));
            ok(&constrained, &format!("<r>{equivalent}</r>"));
            bad_instance(&constrained, &format!("<r>{b}</r>"));
        }
        let unique = identity_schema(base, false);
        ok(&unique, &format!("<r><v>{a}</v><v>{b}</v></r>"));
        bad_instance(&unique, &format!("<r><v>{a}</v><v>{equivalent}</v></r>"));
    }
}

#[test]
fn midnight_zero_fractions_share_fixed_enumeration_and_identity_values() {
    for suffix in ["", ".0", ".000000000000000000000000"] {
        let actual = format!("24:00:00{suffix}Z");
        let fixed = wrap_in_schema(r#"<xs:element name="r" type="xs:time" fixed="00:00:00Z"/>"#);
        ok(&fixed, &format!("<r>{actual}</r>"));
        let enumeration = wrap_in_schema(
            r#"<xs:element name="r"><xs:simpleType><xs:restriction base="xs:time">
            <xs:enumeration value="00:00:00Z"/></xs:restriction></xs:simpleType></xs:element>"#,
        );
        ok(&enumeration, &format!("<r>{actual}</r>"));
        bad_instance(
            &identity_schema("time", false),
            &format!("<r><v>00:00:00Z</v><v>{actual}</v></r>"),
        );
    }

    let datetime =
        wrap_in_schema(r#"<xs:element name="r" type="xs:dateTime" fixed="2000-01-02T00:00:00Z"/>"#);
    ok(&datetime, "<r>2000-01-01T24:00:00.000Z</r>");
    bad_instance(&datetime, "<r>2000-01-01T00:00:00Z</r>");
}

#[test]
fn uri_escape_policy_covers_every_segment_and_preserves_xsd11() {
    let xsd = wrap_in_schema(r#"<xs:element name="r" type="xs:anyURI"/>"#);
    let options = SchemaOptions::default().with_version(SchemaVersion::Xsd10);
    let xsd10 = crate::support::compile_str_with_options(&xsd, |_| None, &options).unwrap();
    for uri in [
        "http://example/%GG",
        "a/%GG",
        "a?%GG",
        "a#%GG",
        "a:b\\c",
        "a/b\\c",
        "a?b\\c",
        "a#b\\c",
        "%",
        "1:a",
    ] {
        let xml = format!("<r>{uri}</r>");
        let error = xsd10
            .validate(&ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap())
            .expect("assessment completed")
            .into_result()
            .unwrap_err();
        assert!(
            error.iter().any(|error| error.message().contains("anyURI")),
            "{error}"
        );
        let options = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
        let schema = crate::support::compile_str_with_options(&xsd, |_| None, &options).unwrap();
        schema
            .validate(&ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap())
            .expect("assessment completed")
            .into_result()
            .unwrap();
    }
    for uri in [
        "http://example/%20",
        "a/%2F",
        "a?%23",
        "a#%25",
        "../a:b",
        "//host/a:b",
        "urn:a:b",
        "",
    ] {
        xsd10
            .validate(
                &ReadOnlyDocument::parse(StringEventReader::from_str(&(format!("<r>{uri}</r>"))))
                    .unwrap(),
            )
            .expect("assessment completed")
            .into_result()
            .unwrap();
    }
}

#[test]
fn malformed_date_lexicals_are_rejected() {
    for (ty, bad) in [
        ("xs:date", "--2000-01-01"),
        ("xs:date", "2000-01-01+05:00extra"),
        ("xs:dateTime", "2000-01-01+05:00T12:00:00"),
        ("xs:dateTime", "2000-01-01T12:00:00+05:00Z"),
        ("xs:gYear", "--2000"),
        ("xs:time", "12:00:00+05:00T"),
    ] {
        let xsd = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="v" type="{ty}"/></xs:schema>"#
        );
        let result = crate::support::compile_and_validate(&xsd, format!("<v>{bad}</v>"), |_| None);
        assert!(result.is_err(), "{ty} must reject {bad:?}");
    }
}

#[test]
fn well_formed_date_lexicals_are_accepted() {
    for (ty, good) in [
        ("xs:date", "2000-01-01"),
        ("xs:date", "-2000-01-01"),
        ("xs:date", "2000-01-01+05:00"),
        ("xs:date", "2000-01-01Z"),
        ("xs:dateTime", "2000-01-01T12:00:00+05:00"),
        ("xs:dateTime", "-0044-03-15T12:00:00Z"),
        ("xs:gYear", "2000"),
        ("xs:gYear", "-2000"),
        ("xs:time", "12:00:00+05:00"),
    ] {
        let xsd = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="v" type="{ty}"/></xs:schema>"#
        );
        let result = crate::support::compile_and_validate(&xsd, format!("<v>{good}</v>"), |_| None);
        assert!(result.is_ok(), "{ty} / {good}: {result:?}");
    }
}

#[test]
fn leap_year_is_evaluated_on_the_real_year() {
    // 1900 is not a leap year; 2000 is. A lexical year too large to fit a u32 must be rejected
    // outright rather than falling back to 0, which is divisible by 400 and would wrongly admit
    // 29 February.
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="v" type="xs:date"/></xs:schema>"#;
    assert!(crate::support::compile_and_validate(xsd, "<v>2000-02-29</v>", |_| None).is_ok());
    assert!(
        crate::support::compile_and_validate(xsd, "<v>1900-02-29</v>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
    assert!(
        crate::support::compile_and_validate(xsd, "<v>99999999999999999999-02-29</v>", |_| None)
            .is_err_and(crate::support::is_invalid_instance),
        "a year that overflows must not be silently treated as year 0"
    );
}
