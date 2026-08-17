#[cfg(not(feature = "internal-bench"))]
use crate::reader::bench_corpus::Corpus;
#[cfg(feature = "internal-bench")]
use exemel::bench_reader::Corpus;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
#[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
use exemel::dom::ReadOnlyDocument as Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::AssessmentError;
use exemel::xsd::ValidationErrorCategory;
use exemel::xsd::ValidationReport;
use exemel::xsd::{SchemaForStreaming, ValidationError, ValidationWorkspace};
use std::hint::black_box;

pub(crate) const KINDS: [&str; 10] = [
    "repeat",
    "alternate",
    "invalid",
    "cancel",
    "malformed",
    "plain",
    "key",
    "cold",
    "clear",
    "fresh",
];

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Report(Vec<ValidationError>),
    Error(String),
    Canceled,
}

struct Input {
    xml: String,
    events: Corpus<'static>,
    small: bool,
    cancel: bool,
    expected: Outcome,
}

pub(crate) struct Fixture {
    small: SchemaForStreaming,
    large: SchemaForStreaming,
    inputs: Vec<Input>,
    bytes: bool,
    kind: String,
    records: usize,
}

fn schema(width: usize, plain: bool, key: bool) -> SchemaForStreaming {
    let pattern = if plain {
        String::new()
    } else {
        format!("<xs:pattern value='[A-Z]{{{width}}}'/>")
    };
    let identity = if key {
        "<xs:key name='k'><xs:selector xpath='row'/><xs:field xpath='@code'/></xs:key>"
    } else {
        ""
    };
    let source = format!(
        "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
        <xs:element name='r'><xs:complexType><xs:sequence>\
        <xs:element name='row' minOccurs='0' maxOccurs='unbounded'><xs:complexType>\
        <xs:attribute name='code' use='required'><xs:simpleType><xs:restriction base='xs:string'>\
        {pattern}</xs:restriction></xs:simpleType></xs:attribute>\
        </xs:complexType></xs:element></xs:sequence></xs:complexType>{identity}</xs:element></xs:schema>"
    );
    SchemaForStreaming::compile(Document::parse(StringEventReader::from_str(&source)).unwrap())
        .unwrap()
        .into_result()
        .unwrap()
}

fn result(value: Result<ValidationReport, AssessmentError>) -> Outcome {
    match value {
        Ok(report) => {
            assert_eq!(report.is_valid(), report.findings().is_empty());
            Outcome::Report(report.findings().to_vec())
        }
        Err(error) => Outcome::Error(error.to_string()),
    }
}

fn evaluate(
    schema: &SchemaForStreaming,
    input: &Input,
    bytes: bool,
    workspace: Option<&mut ValidationWorkspace>,
) -> Outcome {
    if bytes {
        let mut validator = match workspace {
            Some(workspace) => schema.byte_validator_with_workspace(workspace),
            None => schema.byte_validator(),
        };
        for chunk in input.xml.as_bytes().chunks(31) {
            if let Err(error) = validator.push(black_box(chunk)) {
                assert_eq!(
                    validator.push(b"ignored").unwrap_err().to_string(),
                    error.to_string()
                );
                return Outcome::Error(error.to_string());
            }
        }
        if input.cancel {
            drop(validator);
            Outcome::Canceled
        } else {
            result(validator.finish())
        }
    } else {
        let mut validator = match workspace {
            Some(workspace) => schema.validate_events_with_workspace(workspace),
            None => schema.validate_events(),
        };
        for event in input.events.iter() {
            if let Err(error) = validator.push(black_box(&event)) {
                assert_eq!(
                    validator.push(&event).unwrap_err().to_string(),
                    error.to_string()
                );
                return Outcome::Error(error.to_string());
            }
        }
        if input.cancel {
            drop(validator);
            Outcome::Canceled
        } else {
            result(validator.finish())
        }
    }
}

impl Fixture {
    pub(crate) fn new(case: &str, width: usize, records: usize) -> Self {
        let kind = case.rsplit('-').next().unwrap();
        assert!(KINDS.contains(&kind) && width > 0 && records > 0);
        let bytes = case.starts_with("p23-byte-");
        let small = schema(1, kind == "plain", kind == "key");
        let large = schema(width, kind == "plain", kind == "key");
        let steps: &[(bool, bool, bool)] = match kind {
            "alternate" => &[
                (false, false, false),
                (true, false, false),
                (false, true, false),
                (true, false, false),
            ],
            "invalid" | "malformed" => &[(false, true, false), (false, false, false)],
            "cancel" | "key" => &[
                (false, false, true),
                (true, false, false),
                (false, false, false),
            ],
            _ => &[(false, false, false)],
        };
        let mut inputs = Vec::new();
        for &(is_small, invalid, cancel) in steps {
            let length = if is_small { 1 } else { width };
            let text = if invalid && kind != "malformed" {
                "!".into()
            } else {
                "A".repeat(length)
            };
            let tail = if cancel || (invalid && kind == "malformed") {
                ""
            } else {
                "</r>"
            };
            let xml = format!("<r><row code='{text}'/>{tail}");
            let full = format!("<r><row code='{text}'/></r>");
            let mut events = Corpus::parse_owned(&full).unwrap();
            if tail.is_empty() {
                events.truncate(events.len() - 2);
            }
            let mut input = Input {
                xml,
                events,
                small: is_small,
                cancel,
                expected: Outcome::Canceled,
            };
            let expected = evaluate(if is_small { &small } else { &large }, &input, bytes, None);
            if cancel {
                assert_eq!(expected, Outcome::Canceled);
            } else if invalid && kind == "malformed" {
                assert!(matches!(expected, Outcome::Error(_)));
            } else if invalid {
                let Outcome::Report(findings) = &expected else {
                    panic!("expected invalid report");
                };
                assert_eq!(findings.len(), 1);
                assert_eq!(findings[0].path(), Some("/r/row"));
                assert_eq!(findings[0].category(), ValidationErrorCategory::Attribute);
                assert!(findings[0].message().contains("pattern"));
            } else {
                assert_eq!(expected, Outcome::Report(Vec::new()));
            }
            input.expected = expected;
            inputs.push(input);
        }
        Self {
            small,
            large,
            inputs,
            bytes,
            kind: kind.into(),
            records,
        }
    }

    pub(crate) fn run(&self, workspace: &mut ValidationWorkspace) {
        if self.kind == "cold" {
            self.execute(&mut ValidationWorkspace::default());
        } else {
            self.execute(workspace);
        }
    }

    fn execute(&self, workspace: &mut ValidationWorkspace) {
        for _ in 0..self.records {
            for input in &self.inputs {
                let schema = if input.small {
                    &self.small
                } else {
                    &self.large
                };
                let actual = evaluate(
                    schema,
                    input,
                    self.bytes,
                    if self.kind == "fresh" {
                        None
                    } else {
                        Some(&mut *workspace)
                    },
                );
                assert_eq!(black_box(actual), input.expected);
                if self.kind == "clear" {
                    workspace.clear();
                }
            }
        }
    }
}
