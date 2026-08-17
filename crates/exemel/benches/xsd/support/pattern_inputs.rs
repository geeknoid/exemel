use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::{Schema, ValidationErrorCategory};
use std::fmt::Write as _;

pub(crate) const KINDS: [&str; 6] = [
    "ascii-class",
    "bounded",
    "digit",
    "word",
    "category",
    "alternation",
];
pub(crate) const LENGTHS: [usize; 3] = [8, 128, 1024];
pub(crate) const MODES: [&str; 2] = ["ascii", "unicode"];

pub(crate) struct PatternInputs {
    schema: Schema,
    input: Document,
    expected_valid: bool,
    values: usize,
}

impl PatternInputs {
    pub(crate) fn new(kind: &str, length: usize, mode: &str) -> Self {
        assert!(LENGTHS.contains(&length));
        Self::with_values(kind, length, mode, 1000)
    }

    /// The `kind` pattern over `values` copies of one `length`-character value.
    pub(crate) fn with_values(kind: &str, length: usize, mode: &str, values: usize) -> Self {
        assert!(KINDS.contains(&kind) && MODES.contains(&mode) && length >= 2);
        let pattern = match kind {
            "ascii-class" => "[a-z0-9]+",
            "bounded" => "[A-Z]{2}[0-9]{3,5}",
            "digit" => r"\d+",
            "word" => r"\w+",
            "category" => r"\p{L}+",
            "alternation" => "(a|λ)+",
            _ => unreachable!("checked pattern kind"),
        };
        let character = match (kind, mode) {
            ("digit", "unicode") => '٣',
            ("digit", "ascii") => '1',
            (_, "unicode") => 'λ',
            _ => 'a',
        };
        let value = if kind == "bounded" && mode == "ascii" {
            format!("AB{}", "0".repeat(length - 2))
        } else {
            character.to_string().repeat(length)
        };
        let expected_valid = if kind == "bounded" {
            mode == "ascii" && (5..=7).contains(&length)
        } else {
            !(kind == "ascii-class" && mode == "unicode")
        };
        let schema = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:simpleType name="Pattern"><xs:restriction base="xs:string">
                <xs:pattern value="{pattern}"/>
              </xs:restriction></xs:simpleType>
              <xs:element name="r"><xs:complexType><xs:sequence>
                <xs:element name="n" type="Pattern" minOccurs="0" maxOccurs="unbounded"/>
              </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#
        );
        let mut input = String::with_capacity(values * (value.len() + 7) + 7);
        input.push_str("<r>");
        for _ in 0..values {
            write!(input, "<n>{value}</n>").unwrap();
        }
        input.push_str("</r>");
        Self {
            schema: Schema::compile(Document::parse(StringEventReader::from_str(&schema)).unwrap())
                .unwrap()
                .into_result()
                .unwrap(),
            input: Document::parse(StringEventReader::from_str(&input)).unwrap(),
            expected_valid,
            values,
        }
    }

    pub(crate) fn run(&self) -> usize {
        let report = self.schema.validate(&self.input).unwrap();
        assert_eq!(report.is_valid(), self.expected_valid);
        assert_eq!(
            report.findings().len(),
            if self.expected_valid { 0 } else { self.values }
        );
        for finding in report.findings() {
            assert_eq!(finding.category(), ValidationErrorCategory::Value);
            assert_eq!(finding.path(), Some("/r/n"));
            assert!(finding.message().contains("pattern"));
        }
        report.findings().len()
    }
}
