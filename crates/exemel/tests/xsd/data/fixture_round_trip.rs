//! Exercise the XSD-generated types as a downstream consumer.

#![expect(
    clippy::unwrap_used,
    reason = "test assertions exercise generated deserializers"
)]

use exemel_xsd_compile_fixture::xsd;
use {exemel::serialization::FromXmlElement, exemel::serialization::ToXmlElement};
use exemel::model::XmlName;

#[test]
fn xsd_generated_type_round_trips_renamed_fields() {
    let value = xsd::MyRecord {
        first_name: "Ada & Bob".to_owned(),
        type_: "person".to_owned(),
        count: 42,
        tag: vec!["one".to_owned(), "two".to_owned()],
    };
    let xml = value
        .to_xml_element_string(XmlName::new("my-record"))
        .unwrap();
    assert!(xml.contains("<first-name>Ada &amp; Bob</first-name>"));
    assert!(xml.contains("<type>person</type>"));
    let parsed = xsd::MyRecord::from_xml(&xml).unwrap();

    assert_eq!(parsed.first_name, value.first_name);
    assert_eq!(parsed.type_, value.type_);
    assert_eq!(parsed.count, value.count);
    assert_eq!(parsed.tag, value.tag);
}
