//! Public-API allocator comparison, also linkable against a preserved baseline rlib.
#![expect(clippy::unwrap_used, clippy::panic, reason = "benchmark oracles")]

use exemel::bench_reader::Corpus;
use std::env;

use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::{AssessmentError, Schema, SchemaForStreaming, ValidationErrors};
use serde_json::json;
use std::fmt::Write as _;
use std::hint::black_box;
use std::time::Instant;

#[path = "../support/alloc.rs"]
mod alloc;
#[path = "support/schemas.rs"]
mod fixtures;
#[path = "../core/processors.rs"]
mod processor;

#[global_allocator]
static ALLOC: alloc::Tracking = alloc::Tracking;

fn record<T>(
    case: &str,
    phase: &str,
    sample: usize,
    calls: usize,
    operation: impl FnOnce() -> T,
) -> T {
    let start = Instant::now();
    let (result, stats) = alloc::measure(operation);
    let elapsed = start.elapsed().as_nanos();
    println!(
        "{}",
        json!({
            "case": case, "phase": phase, "sample": sample, "calls": calls,
            "elapsed_ns": elapsed, "allocations": stats.allocations,
            "allocated_bytes": stats.total, "peak_bytes": stats.peak, "retained_bytes": stats.live,
        })
    );
    result
}

fn diagnostic_oracle(
    case: &str,
    backend: &str,
    result: &Result<(), ValidationErrors>,
    valid: bool,
) {
    assert_eq!(result.is_ok(), valid, "{case}");
    let diagnostics: Vec<_> = result.as_ref().err().into_iter().flat_map(|errors| errors.iter())
        .map(|error| json!({
            "path": error.path(), "message": error.message(),
            "kind": format!("{:?}", error.kind()), "category": format!("{:?}", error.category()),
        })).collect();
    println!(
        "{}",
        json!({"case": case, "phase": "oracle", "backend": backend, "valid": valid, "diagnostics": diagnostics})
    );
}

fn run_case(case: &str, source: &str, input: &str, valid: bool, sample: usize) {
    let document = Document::parse(StringEventReader::from_str(input)).unwrap();
    let schema = record(case, "parse_and_compile", sample, 1, || {
        Schema::compile(Document::parse(StringEventReader::from_str(source)).unwrap())
            .unwrap()
            .into_result()
            .unwrap()
    });
    let first = record(case, "first_prebuilt_validation", sample, 1, || {
        schema
            .validate(&document)
            .expect("assessment completed")
            .into_result()
    });
    diagnostic_oracle(case, "general", &first, valid);
    drop(first);
    let calls: &[usize] = if case.starts_with("width") {
        &[1, 10]
    } else {
        &[1, 10, 100, 1000]
    };
    for &calls in calls {
        let matches = record(case, "warm_prebuilt_validation", sample, calls, || {
            let mut matches = true;
            for _ in 0..calls {
                matches &= black_box(
                    schema
                        .validate(black_box(&document))
                        .expect("assessment completed")
                        .into_result(),
                )
                .is_ok()
                    == valid;
            }
            matches
        });
        assert!(matches, "{case}");
    }
    let psvi = record(case, "prebuilt_psvi", sample, 1, || {
        schema
            .validate_psvi(&document)
            .expect("assessment completed")
            .into_result()
    });
    assert_eq!(psvi.is_ok(), valid, "{case}");
    if let Ok(psvi) = psvi {
        assert!(
            psvi.element_type(document.document_element_handle().unwrap())
                .is_some(),
            "{case}"
        );
    }
    assert_eq!(
        schema
            .validate(&document)
            .expect("assessment completed")
            .into_result()
            .is_ok(),
        valid,
        "{case}"
    );
    if case.starts_with("width") {
        let events = events(input);
        let checked = record(case, "parse_and_checked_compile", sample, 1, || {
            SchemaForStreaming::compile(
                Document::parse(StringEventReader::from_str(source)).unwrap(),
            )
            .unwrap()
            .into_result()
            .unwrap()
        });
        let result = record(case, "preparsed_events", sample, 1, || {
            let mut session = checked.validate_events();
            for event in events.iter() {
                session.push(&event)?;
            }
            session
                .finish()?
                .into_result()
                .map_err(AssessmentError::Processing)
        });
        streaming_oracle(case, "events", result, valid);
        #[cfg(feature = "std")]
        {
            let result = record(case, "whole_input_bytes", sample, 1, || {
                let mut session = checked.byte_validator();
                session.push(input.as_bytes())?;
                session
                    .finish()?
                    .into_result()
                    .map_err(AssessmentError::Processing)
            });
            streaming_oracle(case, "bytes", result, valid);
        }
    }
}

fn streaming_oracle(case: &str, backend: &str, result: Result<(), AssessmentError>, valid: bool) {
    let result = match result {
        Ok(()) => Ok(()),
        Err(AssessmentError::Processing(errors)) => Err(errors),
        Err(AssessmentError::Parse(error)) => {
            panic!("well-formed benchmark fixture failed parsing: {error}")
        }
        Err(other) => panic!("unexpected assessment error: {other}"),
    };
    diagnostic_oracle(case, backend, &result, valid);
}

fn events(xml: &str) -> Corpus<'_> {
    Corpus::parse(xml).unwrap()
}

fn main() {
    let group = env::var("EXEMEL_XSD_MEMORY_GROUP").unwrap_or_else(|_| "all".into());
    if group == "processor" {
        processor::run();
        return;
    }
    assert!(["all", "preparation", "attributes"].contains(&group.as_str()));
    for sample in 0..3 {
        if group != "attributes" {
            for types in [10, 100, 1000] {
                let schema = fixtures::prepared_schema(types);
                run_case(
                    &format!("types{types}"),
                    &schema,
                    "<r0><v>1</v></r0>",
                    true,
                    sample,
                );
            }
            for (name, declaration, input) in [
                (
                    "scalar_int",
                    r#"<xs:element name="n" type="xs:int"/>"#,
                    "<n>7</n>",
                ),
                (
                    "regex_pattern",
                    r#"<xs:element name="n"><xs:simpleType><xs:restriction base="xs:string"><xs:pattern value="[a-z]{3}[0-9]{2}"/></xs:restriction></xs:simpleType></xs:element>"#,
                    "<n>abc12</n>",
                ),
                (
                    "matcher_sequence",
                    r#"<xs:element name="r"><xs:complexType><xs:sequence><xs:element name="a" type="xs:int"/><xs:element name="b" type="xs:string"/></xs:sequence></xs:complexType></xs:element>"#,
                    "<r><a>1</a><b>x</b></r>",
                ),
            ] {
                let schema = format!(
                    r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{declaration}</xs:schema>"#
                );
                run_case(name, &schema, input, true, sample);
            }
            for compositor in ["sequence", "all"] {
                for width in [8, 128] {
                    let mut schema = format!(
                        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType><xs:{compositor}>"#,
                    );
                    let mut input = String::from("<r>");
                    for index in 0..width {
                        write!(schema, r#"<xs:element name="e{index}" type="xs:int"/>"#).unwrap();
                        let child = if compositor == "all" {
                            width - index - 1
                        } else {
                            index
                        };
                        write!(input, "<e{child}>1</e{child}>").unwrap();
                    }
                    write!(
                        schema,
                        "</xs:{compositor}></xs:complexType></xs:element></xs:schema>"
                    )
                    .unwrap();
                    input.push_str("</r>");
                    run_case(
                        &format!("{compositor}{width}"),
                        &schema,
                        &input,
                        true,
                        sample,
                    );
                }
            }
        }
        if group != "preparation" {
            for width in [4, 16, 64, 128, 129, 512] {
                for records in [1, 16] {
                    for verdict in ["all", "early", "late", "required_miss", "foreign"] {
                        let (schema, document, valid) =
                            fixtures::width_fixture(width, records, verdict);
                        run_case(
                            &format!("width{width}/records{records}/{verdict}"),
                            &schema,
                            &document,
                            valid,
                            sample,
                        );
                    }
                }
            }
        }
    }
}
