use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::{SchemaForStreaming, ValidationErrorCategory};
use std::fmt::Write as _;
use std::hint::black_box;

const DOCUMENTS: usize = 10;
const RECORDS_PER_DOCUMENT: usize = 100;

/// Streaming byte validation of 1,000 records whose `code` attribute and `v` element share one
/// enumerated type, split over ten documents. Streaming assessment stops at the first invalid value,
/// so each document ends with the one record whose element value is not a member.
pub(crate) struct StreamingEnumerationInputs {
    schema: SchemaForStreaming,
    documents: Vec<String>,
}

impl StreamingEnumerationInputs {
    /// An `xs:token` or `xs:decimal` enumeration of `members` values.
    pub(crate) fn new(base: &str, members: usize) -> Self {
        assert!(matches!(base, "token" | "decimal") && members >= 2);
        let mut schema = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="E"><xs:restriction base="xs:{base}">"#
        );
        for member in 0..members {
            write!(
                schema,
                r#"<xs:enumeration value="{}"/>"#,
                lexical(base, member, false)
            )
            .unwrap();
        }
        schema.push_str(
            r#"</xs:restriction></xs:simpleType>
            <xs:element name="r"><xs:complexType><xs:sequence>
              <xs:element name="rec" minOccurs="0" maxOccurs="unbounded"><xs:complexType>
                <xs:sequence><xs:element name="v" type="E"/></xs:sequence>
                <xs:attribute name="code" type="E" use="required"/>
              </xs:complexType></xs:element>
            </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
        );
        let invalid = if base == "token" { "unknown" } else { "-1.5" };
        let documents = (0..DOCUMENTS)
            .map(|document| {
                let mut xml = String::from("<r>");
                for offset in 0..RECORDS_PER_DOCUMENT {
                    let record = document * RECORDS_PER_DOCUMENT + offset;
                    let code = lexical(base, record % members, record.is_multiple_of(4));
                    let value = if offset + 1 == RECORDS_PER_DOCUMENT {
                        invalid.to_string()
                    } else {
                        lexical(base, (record * 7 + 3) % members, record.is_multiple_of(3))
                    };
                    write!(xml, "<rec code='{code}'><v>{value}</v></rec>").unwrap();
                }
                xml.push_str("</r>");
                xml
            })
            .collect();
        let input = Self {
            schema: SchemaForStreaming::compile(
                Document::parse(StringEventReader::from_str(&schema)).unwrap(),
            )
            .unwrap()
            .into_result()
            .unwrap(),
            documents,
        };
        assert_eq!(
            input.run(),
            DOCUMENTS,
            "each document has one invalid value"
        );
        input
    }

    /// Validate every document and return the number of findings.
    pub(crate) fn run(&self) -> usize {
        self.documents
            .iter()
            .map(|xml| {
                let mut session = self.schema.byte_validator();
                session.push(black_box(xml.as_bytes())).unwrap();
                let report = session.finish().expect("assessment completed");
                for finding in report.findings() {
                    assert_eq!(finding.category(), ValidationErrorCategory::Value);
                    assert!(finding.message().contains("enumerated"));
                }
                report.findings().len()
            })
            .sum()
    }
}

/// The lexical form of `member`. A variant form writes the same token with surrounding whitespace,
/// or the same decimal with a sign, a leading zero, and a trailing zero.
fn lexical(base: &str, member: usize, variant: bool) -> String {
    match (base, variant) {
        ("token", false) => format!("code-{member:03}"),
        ("token", true) => format!(" code-{member:03} "),
        (_, false) => format!("{}.25", member * 3),
        (_, true) => format!("+0{}.250", member * 3),
    }
}
