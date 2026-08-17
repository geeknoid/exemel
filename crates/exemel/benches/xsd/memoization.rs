use super::{diagnostic_oracle, populations, record};
use std::env;

use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::Schema;
use std::fmt::Write as _;
use std::hint::black_box;

pub(super) fn run() {
    let selected = env::var("EXEMEL_MEMO_SHAPES")
        .unwrap_or_else(|_| "elements,lists,unions,repeated,unused,attributes".into());
    for shape in selected.split(',') {
        assert!(
            matches!(
                shape,
                "elements" | "lists" | "unions" | "repeated" | "unused" | "attributes"
            ),
            "unknown memo shape: {shape}"
        );
        for width in populations("EXEMEL_MEMO_WIDTHS", &[1, 32, 513, 1000]) {
            for records in populations("EXEMEL_MEMO_RECORDS", &[1, 8]) {
                for valid in [true, false] {
                    let (source, input) = fixture(shape, width, records, valid);
                    let doc = Document::parse(StringEventReader::from_str(&input)).unwrap();
                    let case = format!("memo_{shape}_width{width}_records{records}_valid{valid}");
                    for sample in 0..populations("EXEMEL_MEMO_SAMPLES", &[1])[0] {
                        let source_doc =
                            Document::parse(StringEventReader::from_str(&source)).unwrap();
                        let schema = record(&case, "compile", sample, 1, || {
                            Schema::compile(source_doc).unwrap().into_result().unwrap()
                        });
                        let first = record(&case, "first_validation", sample, 1, || {
                            schema.validate(black_box(&doc)).unwrap().into_result()
                        });
                        diagnostic_oracle(&case, "first", &first, valid);
                        let expected = schema.validate(&doc).unwrap().into_result();
                        diagnostic_oracle(&case, "general", &expected, valid);
                        for calls in populations("EXEMEL_MEMO_CALLS", &[1, 16]) {
                            let outcomes =
                                record(&case, "validate_prebuilt", sample, calls, || {
                                    let mut correct = true;
                                    for _ in 0..calls {
                                        correct &= black_box(
                                            schema.validate(black_box(&doc)).unwrap().into_result(),
                                        )
                                        .is_ok()
                                            == valid;
                                    }
                                    correct
                                });
                            assert!(outcomes, "{case}");
                        }
                    }
                }
            }
        }
    }
}

fn fixture(shape: &str, width: usize, records: usize, valid: bool) -> (String, String) {
    assert!(width > 0 && records > 0);
    let mut schema = String::from("<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>");
    if shape == "unused" {
        for i in 0..width {
            write!(
                schema,
                "<xs:simpleType name='unused{i}'><xs:restriction base='xs:int'/></xs:simpleType>"
            )
            .unwrap();
        }
    }
    schema.push_str("<xs:element name='r'><xs:complexType><xs:sequence><xs:element name='row' maxOccurs='unbounded'><xs:complexType>");
    if shape == "attributes" {
        for i in 0..width {
            write!(
                schema,
                "<xs:attribute name='a{i}' type='xs:int' use='required'/>"
            )
            .unwrap();
        }
    } else {
        schema.push_str("<xs:sequence>");
        match shape {
            "repeated" | "unused" => {
                schema.push_str("<xs:element name='v' type='xs:int' maxOccurs='unbounded'/>");
            }
            _ => {
                for i in 0..width {
                    match shape {
                        "elements" => write!(schema, "<xs:element name='v{i}' type='xs:int'/>"),
                        "lists" => write!(schema, "<xs:element name='v{i}'><xs:simpleType><xs:list itemType='xs:int'/></xs:simpleType></xs:element>"),
                        "unions" => write!(schema, "<xs:element name='v{i}'><xs:simpleType><xs:union memberTypes='xs:int xs:date'/></xs:simpleType></xs:element>"),
                        _ => unreachable!(),
                    }.unwrap();
                }
            }
        }
        schema.push_str("</xs:sequence>");
    }
    schema.push_str(
        "</xs:complexType></xs:element></xs:sequence></xs:complexType></xs:element></xs:schema>",
    );
    let values = if shape == "unused" { 1 } else { width };
    let mut input = String::from("<r>");
    for row in 0..records {
        input.push_str("<row");
        if shape != "attributes" {
            input.push('>');
        }
        for i in 0..values {
            let value = if !valid && row + 1 == records && i + 1 == values {
                "invalid"
            } else if shape == "lists" {
                "1 2 3 4"
            } else if shape == "unions" && i % 2 == 1 {
                "2026-01-02"
            } else {
                "7"
            };
            if shape == "attributes" {
                write!(input, " a{i}='{value}'").unwrap();
            } else if matches!(shape, "repeated" | "unused") {
                write!(input, "<v>{value}</v>").unwrap();
            } else {
                write!(input, "<v{i}>{value}</v{i}>").unwrap();
            }
        }
        input.push_str(if shape == "attributes" {
            "/>"
        } else {
            "</row>"
        });
    }
    input.push_str("</r>");
    (schema, input)
}
