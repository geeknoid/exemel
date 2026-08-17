#![expect(clippy::unwrap_used, reason = "test code")]
//! XSD instance validation is generic over the instance `Navigator`, so validating a `Document`
//! and its `ReadOnlyDocument` copy gives the same verdict.

#[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
use exemel::dom::ReadOnlyDocument;
#[cfg(not(feature = "readwrite-dom"))]
use exemel::dom::ReadOnlyDocument as Document;
use exemel::stream::adapters::StringEventReader;

const XSD: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="order">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="id" type="xs:positiveInteger"/>
        <xs:element name="line" type="xs:string" maxOccurs="unbounded"/>
      </xs:sequence>
      <xs:attribute name="ref" type="xs:string" use="required"/>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

fn both(xml: &str) -> (bool, bool) {
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let ro = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
    let schema = super::support::compile_str(XSD, |_| None).unwrap();
    let doc_ok = schema
        .validate(&doc)
        .expect("assessment completed")
        .into_result()
        .is_ok();
    let ro_ok = schema
        .validate(&ro)
        .expect("assessment completed")
        .into_result()
        .is_ok();
    assert_eq!(doc_ok, ro_ok, "verdict diverged for {xml}");
    (doc_ok, ro_ok)
}

#[test]
fn valid_instance_passes_on_both_sources() {
    let (ok, _) = both(r#"<order ref="r1"><id>7</id><line>a</line><line>b</line></order>"#);
    assert!(ok);
}

#[test]
fn invalid_instances_fail_on_both_sources() {
    // missing required attribute
    assert!(!both("<order><id>7</id><line>a</line></order>").0);
    // id not a positiveInteger
    assert!(!both(r#"<order ref="r1"><id>0</id><line>a</line></order>"#).0);
    // missing required child
    assert!(!both(r#"<order ref="r1"><id>7</id></order>"#).0);
}
