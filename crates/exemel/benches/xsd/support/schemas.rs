//! Synthetic schema-preparation and attribute-width fixtures.

use std::fmt::Write as _;

pub(crate) fn prepared_schema(types: usize) -> String {
    let mut schema = String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
    for i in 0..types {
        write!(schema,
            r#"<xs:complexType name="t{i}"><xs:sequence><xs:element name="v" type="xs:int"/></xs:sequence></xs:complexType>
            <xs:element name="r{i}" type="t{i}"/>"#
        ).unwrap();
    }
    schema.push_str("</xs:schema>");
    schema
}

pub(crate) fn width_fixture(width: usize, records: usize, case: &str) -> (String, String, bool) {
    let mut schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="r"><xs:complexType><xs:sequence><xs:element name="v" maxOccurs="unbounded"><xs:complexType>"#,
    );
    for i in 0..width {
        let policy = if i == 0 { r#" use="required""# } else { "" };
        write!(
            schema,
            r#"<xs:attribute name="a{i}" type="xs:int"{policy}/>"#
        )
        .unwrap();
    }
    match case {
        "default" => schema.push_str(r#"<xs:attribute name="default" type="xs:int" default="7"/>"#),
        "fixed" => schema.push_str(r#"<xs:attribute name="fixed" type="xs:int" fixed="9"/>"#),
        "prohibited" => schema.push_str(r#"<xs:attribute name="prohibited" use="prohibited"/>"#),
        _ => {}
    }
    if case == "wildcard" {
        schema.push_str(r###"<xs:anyAttribute namespace="##other" processContents="lax"/>"###);
    }
    schema.push_str(
        "</xs:complexType></xs:element></xs:sequence></xs:complexType></xs:element></xs:schema>",
    );
    let mut record = String::from("<v");
    let indices: Vec<_> = match case {
        "early" => vec![0],
        "late" => vec![0, width - 1],
        "required_miss" => (1..width).collect(),
        _ => (0..width).collect(),
    };
    for i in indices {
        write!(record, r#" a{i}="1""#).unwrap();
    }
    match case {
        "foreign" | "wildcard" => record.push_str(r#" xmlns:p="urn:other" p:a0="1""#),
        "prohibited" => record.push_str(r#" prohibited="x""#),
        "fixed" => record.push_str(r#" fixed="8""#),
        _ => {}
    }
    record.push_str("/>");
    (
        schema,
        format!("<r>{}</r>", record.repeat(records)),
        !matches!(case, "required_miss" | "foreign" | "prohibited" | "fixed"),
    )
}
