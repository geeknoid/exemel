use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::{Schema, ValidationWorkspace};
use std::fmt::Write as _;
use std::hint::black_box;

/// The documents one workload validates.
const DOCUMENTS: usize = 1_000;

/// One prepared schema with `patterns` distinct non-linear `xs:pattern` types, and many one-record
/// documents validated through one workspace. Each record repeats a sequence that holds one value
/// of every pattern type, so the values rotate through the patterns.
pub(crate) struct PatternDocumentInputs {
    schema: Schema,
    documents: Vec<Document>,
}

impl PatternDocumentInputs {
    /// `patterns` distinct patterns, half bounded repeats and half alternations, with `values`
    /// values of each pattern in every document.
    pub(crate) fn new(patterns: usize, values: usize) -> Self {
        assert!((1..=16).contains(&patterns) && values >= 1);
        let mut schema = String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
        for index in 0..patterns {
            write!(
                schema,
                r#"<xs:simpleType name="P{index}"><xs:restriction base="xs:string"><xs:pattern value="{}"/></xs:restriction></xs:simpleType>"#,
                pattern(index)
            )
            .unwrap();
        }
        schema.push_str(
            r#"<xs:element name="r"><xs:complexType><xs:sequence maxOccurs="unbounded">"#,
        );
        for index in 0..patterns {
            write!(schema, r#"<xs:element name="p{index}" type="P{index}"/>"#).unwrap();
        }
        schema.push_str("</xs:sequence></xs:complexType></xs:element></xs:schema>");
        let documents = (0..DOCUMENTS)
            .map(|document| {
                let mut xml = String::from("<r>");
                for round in 0..values {
                    for index in 0..patterns {
                        write!(
                            xml,
                            "<p{index}>{}</p{index}>",
                            value(index, document + round)
                        )
                        .unwrap();
                    }
                }
                xml.push_str("</r>");
                Document::parse(StringEventReader::from_str(&xml)).unwrap()
            })
            .collect();
        let input = Self {
            schema: Schema::compile(Document::parse(StringEventReader::from_str(&schema)).unwrap())
                .unwrap()
                .into_result()
                .unwrap(),
            documents,
        };
        assert_eq!(
            input.run(),
            DOCUMENTS,
            "every pattern document must be valid"
        );
        input
    }

    /// Validate every document through one workspace and return how many were valid.
    pub(crate) fn run(&self) -> usize {
        let mut workspace = ValidationWorkspace::default();
        self.documents
            .iter()
            .filter(|document| {
                self.schema
                    .validate_with_workspace(black_box(*document), &mut workspace)
                    .unwrap()
                    .is_valid()
            })
            .count()
    }
}

/// A bounded repeat for even indexes and an alternation for odd ones, distinct for every index.
fn pattern(index: usize) -> String {
    let variant = index / 2;
    if index.is_multiple_of(2) {
        format!("[A-Z]{{2}}[0-9]{{3,{}}}", 4 + variant)
    } else {
        format!("(a|b{{{}}})+", 2 + variant)
    }
}

/// A value that the pattern of `index` accepts, varied by `seed`.
fn value(index: usize, seed: usize) -> String {
    let variant = index / 2;
    if index.is_multiple_of(2) {
        let digits = 3 + seed % (variant + 2);
        format!("AB{}", "7".repeat(digits))
    } else {
        let mut value = String::from("a");
        value.push_str(&"b".repeat(2 + variant));
        if seed.is_multiple_of(2) {
            value.push('a');
        }
        value
    }
}
