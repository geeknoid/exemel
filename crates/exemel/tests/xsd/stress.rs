//! Large fixtures kept separate from the compact charging and correctness tests.
#![expect(
    clippy::assertions_on_result_states,
    clippy::items_after_statements,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::support::{compile_str, schema_with_pattern, wrap_in_schema};
use core::fmt::Write as _;
use exemel::ErrorCategory;
use exemel::dom::{ReadOnlyDocument, ReadOnlyDocument as Document};
use exemel::stream::adapters::StringEventReader;
use exemel::xsd;
use exemel::xsd::AssessmentError;
use exemel::xsd::CompilationError;
use exemel::xsd::CompilationResource;
use exemel::xsd::SchemaForStreaming;
use exemel::xsd::ValidationError;
use exemel::xsd::ValidationErrorCategory;
use exemel::xsd::ValidationReport;
use exemel::xsd::{SchemaOptions, SchemaVersion};

fn validate_events_str(
    schema: &SchemaForStreaming,
    xml: &str,
) -> Result<ValidationReport, AssessmentError> {
    let mut reader = StringEventReader::from_str(xml);
    let mut session = schema.validate_events();
    loop {
        let Some(event) = reader.next_event().transpose().unwrap() else {
            return session.finish();
        };
        session.push(&event)?;
    }
}

fn assert_pattern_resource_limit(error: AssessmentError) {
    assert_eq!(error.category(), ErrorCategory::ResourceLimit);
    let AssessmentError::Processing(findings) = error else {
        panic!("expected an operational validation failure, got {error:?}");
    };
    let categories: Vec<_> = findings.iter().map(ValidationError::category).collect();
    assert_eq!(
        categories,
        [ValidationErrorCategory::ResourceLimit],
        "{findings:?}"
    );
    assert!(
        findings
            .iter()
            .all(|finding| !finding.message().contains("does not match")),
        "{findings:?}"
    );
}

fn flat_substitution_group_schema(members: usize, particles: usize) -> String {
    let mut s = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="h" type="xs:string"/>"#,
    );
    for i in 0..members {
        let _ = write!(
            s,
            r#"<xs:element name="m{i}" type="xs:string" substitutionGroup="h"/>"#
        );
    }
    for i in 0..particles {
        let _ = write!(
            s,
            r#"<xs:element name="t{i}"><xs:complexType><xs:sequence><xs:element ref="h"/><xs:element name="z" type="xs:string"/></xs:sequence></xs:complexType></xs:element>"#
        );
    }
    s.push_str("</xs:schema>");
    s
}

#[test]
fn pattern_and_input_axes_are_both_bounded() {
    // Matching costs `O(program_len x value_len)`. The validation work budget charges every
    // matching step, so each axis charges linearly, and a large product fails closed at the
    // budget instead of running in proportion to the product.
    let ordinary = |repeats: usize| "a*".repeat(repeats);
    assert_pattern_work_is_linear(&ordinary(100), 1_000);
    let (small, large) = (
        rejected_value_work(&ordinary(100), 1_000),
        rejected_value_work(&ordinary(400), 1_000),
    );
    assert!(
        large < 8 * small,
        "a 4x longer pattern charged {large} work against {small}"
    );

    for pattern_repeats in [100usize, 1_000, 10_000, 49_000] {
        let schema =
            crate::support::compile_str(schema_with_pattern(&ordinary(pattern_repeats)), |_| None)
                .expect("pattern under the program-length cap");
        for value_len in [1_000usize, 100_000] {
            let parse =
                |xml: &str| ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
            let good = parse(&format!("<v>{}</v>", "a".repeat(value_len)));
            // Either the value matches or the budget refuses it: never a silent accept-everything.
            match schema.validate(&good) {
                Ok(report) => {
                    assert!(
                        report.is_valid(),
                        "x{pattern_repeats}: {:?}",
                        report.findings()
                    );
                    let bad = parse(&format!("<v>{}!</v>", "a".repeat(value_len)));
                    assert!(
                        !schema.validate(&bad).is_ok_and(|report| report.is_valid()),
                        "pattern x{pattern_repeats} accepted a non-matching value",
                    );
                }
                Err(error) => assert!(
                    error
                        .to_string()
                        .contains("XSD validation work limit exceeded"),
                    "pattern x{pattern_repeats} over {value_len} characters refused for the \
                     wrong reason: {error}"
                ),
            }
        }
    }
    assert!(
        crate::support::compile_and_validate(
            schema_with_pattern(&ordinary(100)),
            format!("<v>{}</v>", "a".repeat(1_000)),
            |_| None
        )
        .is_ok(),
        "the smallest product must fit in the default budget"
    );

    let heaviest_schema =
        crate::support::compile_str(schema_with_pattern(&ordinary(49_000)), |_| None).unwrap();
    let xml = format!("<v>{}</v>", "a".repeat(100_000));
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
    let error = heaviest_schema.validate(&doc).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("XSD validation work limit exceeded"),
        "{error}"
    );
}

#[test]
fn large_program_against_large_value_is_bounded() {
    // 8000 `a*` terms against a 20 KB value would be ~160M NFA steps without a bound. The
    // validation work budget, which charges every pattern-matching step, makes it fail closed
    // promptly instead.
    let pat = "a*".repeat(8_000);
    let schema = schema_with_pattern(&pat);
    let doc = format!("<v>{}</v>", "a".repeat(20_000));
    let result = crate::support::compile_and_validate(&schema, &doc, |_| None);
    // Fail closed: exceeding the budget must not report the value as valid.
    let error =
        result.expect_err("a value that exhausts the regex work budget must not be accepted");
    let message = error.to_string();
    assert!(
        message.contains("XSD validation work limit exceeded"),
        "refused for the wrong reason: {message}"
    );
}

#[test]
fn ordinary_patterns_are_unaffected_by_the_work_budget() {
    // The budget must be far above anything a real schema needs.
    let schema = schema_with_pattern("[a-zA-Z0-9]*");
    let doc = format!("<v>{}</v>", "a".repeat(50_000));
    assert!(crate::support::compile_and_validate(&schema, &doc, |_| None).is_ok());
}

#[test]
fn content_model_fallback_work_is_shared_across_the_validation() {
    const SCHEMA: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
<xs:element name="r"><xs:complexType><xs:sequence>
  <xs:element name="v" maxOccurs="unbounded"><xs:complexType>
    <xs:sequence minOccurs="2" maxOccurs="40">
      <xs:element name="a" maxOccurs="unbounded"/>
      <xs:element name="b" minOccurs="0"/>
    </xs:sequence>
  </xs:complexType></xs:element>
</xs:sequence></xs:complexType></xs:element></xs:schema>"#;
    // The bound of 40 is too large to compile to a content automaton, so `v` keeps the fallback.
    let schema = compile_str(SCHEMA, |_| None).expect("nonuniform repeat schema");
    let instance = |elements: usize| {
        let element = format!("<v>{}</v>", "<a/>".repeat(100));
        let xml = format!("<r>{}</r>", element.repeat(elements));
        Document::parse(StringEventReader::from_str(&xml)).expect("instance")
    };

    let report = schema
        .validate(&instance(20))
        .expect("a few fallback elements fit the validation work");
    assert!(report.is_valid(), "{:?}", report.findings());

    let error = schema
        .validate(&instance(2_000))
        .expect_err("every fallback element must draw on one validation allowance");
    assert_eq!(error.category(), ErrorCategory::ResourceLimit);
    assert!(
        error.to_string().contains("validation work limit exceeded"),
        "refused for the wrong reason: {error:?}"
    );
}

#[test]
fn xsd11_all_restriction_of_a_large_group_fits_a_configured_upa_budget() {
    const ELEMENTS: usize = 2_000;
    let schema = |last: &str| {
        let mut s = String::from(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="B"><xs:all>"#,
        );
        for i in 0..ELEMENTS {
            let _ = write!(s, r#"<xs:element name="e{i}" type="xs:string"/>"#);
        }
        s.push_str(
            r#"</xs:all></xs:complexType><xs:complexType name="D"><xs:complexContent><xs:restriction base="B"><xs:all>"#,
        );
        // The derived particles come in reverse order, so neither side lines up by position.
        for i in (1..ELEMENTS).rev() {
            let _ = write!(s, r#"<xs:element name="e{i}" type="xs:string"/>"#);
        }
        let _ = write!(s, r#"<xs:element name="{last}" type="xs:string"/>"#);
        s.push_str("</xs:all></xs:restriction></xs:complexContent></xs:complexType></xs:schema>");
        s
    };
    let options = SchemaOptions::default()
        .with_version(SchemaVersion::Xsd11)
        .with_max_upa_work(100_000_000);
    let result = crate::support::compile_str_with_options(schema("e0"), |_| None, &options);
    assert!(result.is_ok(), "{result:?}");

    let err = crate::support::compile_str_with_options(schema("extra"), |_| None, &options)
        .expect_err("a derived element that the base lacks is not a restriction");
    assert!(
        format!("{err}").contains("not a valid restriction of the base type"),
        "refused for the wrong reason: {err}"
    );
}

#[test]
fn particles_over_a_large_substitution_group_draw_on_the_compile_budget() {
    let error = compile_str(flat_substitution_group_schema(20_000, 500), |_| None)
        .expect_err("500 particles over a 20,000-member group exceed the default budget");
    assert!(
        matches!(
            error,
            CompilationError::ResourceLimit {
                resource: CompilationResource::ComponentExpansions,
                ..
            }
        ),
        "{error:?}"
    );
}

#[test]
fn content_model_diagnostics_charge_substitution_closures_to_the_validation_allowance() {
    let instance = Document::parse(StringEventReader::from_str("<t0><z/></t0>")).unwrap();
    for (members, limited) in [(1, false), (5_000, true)] {
        let schema = compile_str(flat_substitution_group_schema(members, 1), |_| None)
            .unwrap()
            .with_max_validation_work(2_000);
        let result = schema.validate(&instance);
        if limited {
            let error = result.expect_err("the closure walk exceeds the allowance");
            assert_eq!(error.category(), ErrorCategory::ResourceLimit);
            assert!(
                error.to_string().contains("validation work limit exceeded"),
                "{error:?}"
            );
        } else {
            let report = result.unwrap();
            assert!(!report.is_valid());
            assert!(
                report
                    .findings()
                    .iter()
                    .all(|finding| finding.category() == ValidationErrorCategory::ContentModel),
                "{:?}",
                report.findings()
            );
        }
    }
}

#[test]
fn exhausted_union_member_pattern_is_a_resource_limit_not_a_later_member() {
    let pattern = format!("[{}λ]+", "a".repeat(4096));
    let xsd = wrap_in_schema(&format!(
        r#"<xs:simpleType name="Costly"><xs:restriction base="xs:string">
          <xs:pattern value="{pattern}"/></xs:restriction></xs:simpleType>
        <xs:element name="r"><xs:simpleType>
          <xs:union memberTypes="Costly xs:string"/></xs:simpleType></xs:element>"#
    ));
    let compiled = compile_str(&xsd, |_| None).unwrap();
    let xml = format!("<r>{}</r>", "λ".repeat(5000));
    let instance = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
    assert_pattern_resource_limit(
        compiled
            .validate_psvi(&instance)
            .expect_err("an exhausted member must not fall through to xs:string"),
    );
    let small = ReadOnlyDocument::parse(StringEventReader::from_str("<r>b</r>")).unwrap();
    assert!(compiled.validate(&small).unwrap().is_valid());
}

#[test]
fn pattern_steps_across_many_values_share_the_validation_work() {
    // One 20-character value costs about 4.5 million steps against `(a?){49000}`, so two values
    // fit the default ten-million-unit allowance and four do not.
    let xsd = wrap_in_schema(
        r#"<xs:element name="r"><xs:complexType><xs:sequence>
          <xs:element name="v" maxOccurs="unbounded"><xs:simpleType>
            <xs:restriction base="xs:string"><xs:pattern value="(a?){49000}"/></xs:restriction>
          </xs:simpleType></xs:element>
        </xs:sequence><xs:attribute name="k"><xs:simpleType>
          <xs:restriction base="xs:string"><xs:pattern value="(a?){49000}"/></xs:restriction>
        </xs:simpleType></xs:attribute></xs:complexType></xs:element>"#,
    );
    let value = "a".repeat(20);
    let xml = |count: usize| {
        format!(
            "<r k='{value}'>{}</r>",
            format!("<v>{value}</v>").repeat(count)
        )
    };
    let document =
        |count: usize| ReadOnlyDocument::parse(StringEventReader::from_str(&xml(count))).unwrap();
    let compiled = compile_str(&xsd, |_| None).unwrap();
    assert!(compiled.validate(&document(1)).unwrap().is_valid());
    assert_pattern_resource_limit(
        compiled
            .validate(&document(3))
            .expect_err("summed pattern steps must exhaust the validation work"),
    );
    let raised = compile_str(&xsd, |_| None)
        .unwrap()
        .with_max_validation_work(u64::MAX);
    assert!(raised.validate(&document(3)).unwrap().is_valid());

    let streaming = crate::support::compile_streaming_str(&xsd, |_| None).unwrap();
    assert!(validate_events_str(&streaming, &xml(1)).unwrap().is_valid());
    assert_pattern_resource_limit(
        validate_events_str(&streaming, &xml(3))
            .expect_err("summed pattern steps must exhaust the streaming work"),
    );
}

#[test]
fn identical_pattern_alternatives_are_matched_once() {
    // A failing 21-character value costs about 5 million steps per alternative. Four identical
    // alternatives fit a six-million-unit allowance only when they are matched once.
    let xsd = wrap_in_schema(&format!(
        r#"<xs:element name="v"><xs:simpleType><xs:restriction base="xs:string">{}
        </xs:restriction></xs:simpleType></xs:element>"#,
        r#"<xs:pattern value="(a?){49000}"/>"#.repeat(4)
    ));
    let compiled = compile_str(&xsd, |_| None)
        .unwrap()
        .with_max_validation_work(6_000_000);
    let xml = format!("<v>{}b</v>", "a".repeat(20));
    let instance = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
    let report = compiled
        .validate(&instance)
        .expect("one alternative fits the allowance");
    assert!(
        report
            .findings()
            .iter()
            .any(|finding| finding.message().contains("pattern")),
        "{:?}",
        report.findings()
    );
}

#[test]
fn many_keyrefs_compile_and_resolve() {
    fn schema_with_keyrefs(n: usize) -> String {
        let mut xsd = String::from(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="root"><xs:complexType><xs:sequence>"#,
        );
        for i in 0..n {
            let _ = write!(
                xsd,
                r#"<xs:element name="e{i}" maxOccurs="unbounded"><xs:complexType><xs:attribute name="a" type="xs:string"/></xs:complexType></xs:element>"#
            );
        }
        xsd.push_str("</xs:sequence></xs:complexType>");
        for i in 0..n {
            let _ = write!(
                xsd,
                r#"<xs:key name="k{i}"><xs:selector xpath="e{i}"/><xs:field xpath="@a"/></xs:key><xs:keyref name="r{i}" refer="k{i}"><xs:selector xpath="e{i}"/><xs:field xpath="@a"/></xs:keyref>"#
            );
        }
        xsd.push_str("</xs:element></xs:schema>");
        xsd
    }

    let large = schema_with_keyrefs(800);
    let compiled = crate::support::compile_str(&large, |_| None);
    assert!(compiled.is_ok(), "{compiled:?}");
}

#[test]
fn keyref_matching_accepts_many_valid_references_and_rejects_missing_keys() {
    // `check_pending_keyrefs` matches each keyref tuple against a `BTreeSet` of key values rather
    // than scanning a `Vec` linearly, so matching stays roughly linear in the number of keys.
    const N: usize = 16_000;
    const XSD: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="root">
      <xs:complexType><xs:sequence>
        <xs:element name="e" maxOccurs="unbounded"><xs:complexType><xs:attribute name="a" type="xs:string"/></xs:complexType></xs:element>
      </xs:sequence></xs:complexType>
      <xs:key name="k"><xs:selector xpath="e"/><xs:field xpath="@a"/></xs:key>
      <xs:keyref name="r" refer="k"><xs:selector xpath="e"/><xs:field xpath="@a"/></xs:keyref>
    </xs:element></xs:schema>"#;
    let mut xml = String::from("<root>");
    for i in 0..N {
        let _ = write!(xml, r#"<e a="v{i}"/>"#);
    }
    xml.push_str("</root>");
    // This trusted size fixture tests matching, not the production resource ceilings.
    let schema = compile_str(XSD, |_| None)
        .unwrap()
        .with_max_validation_work(100_000_000)
        .with_max_identity_tuple_bytes(128 * 1024 * 1024)
        .with_max_identity_tuple_entries(1_000_000);
    let instance = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let result = schema.validate(&instance).expect("assessment completed");
    assert!(result.is_valid(), "{:?}", result.findings());

    // The check must not be weakened: a keyref value with no matching key is still reported.
    const PAIRED: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="root">
      <xs:complexType><xs:sequence>
        <xs:element name="e" maxOccurs="unbounded"><xs:complexType><xs:attribute name="a" type="xs:string"/></xs:complexType></xs:element>
        <xs:element name="r" maxOccurs="unbounded"><xs:complexType><xs:attribute name="b" type="xs:string"/></xs:complexType></xs:element>
      </xs:sequence></xs:complexType>
      <xs:key name="k"><xs:selector xpath="e"/><xs:field xpath="@a"/></xs:key>
      <xs:keyref name="kr" refer="k"><xs:selector xpath="r"/><xs:field xpath="@b"/></xs:keyref>
    </xs:element></xs:schema>"#;
    let result = crate::support::compile_and_validate(
        PAIRED,
        r#"<root><e a="x"/><r b="x"/></root>"#,
        |_| None,
    );
    assert!(result.is_ok(), "{result:?}");
    let result = crate::support::compile_and_validate(
        PAIRED,
        r#"<root><e a="x"/><r b="nope"/></root>"#,
        |_| None,
    );
    assert!(result.is_err(), "a keyref with no matching key must fail");
}

#[test]
fn inference_preserves_names_in_a_wide_document() {
    // `has_duplicate`/`ordered_union` use a `BTreeSet` rather than comparing each child name
    // against every earlier one, so inference stays roughly linear even when a root has many
    // distinct children.
    const N: usize = 16_000;
    let mut xml = String::from("<root>");
    for i in 0..N {
        let _ = write!(xml, "<e{i}>t</e{i}>");
    }
    xml.push_str("</root>");
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).expect("large document");
    let xsd = xsd::infer(&doc).expect("inference should succeed");
    // The result must still be a usable schema, not a degenerate one.
    assert!(xsd.contains(r#"name="e0""#), "{xsd}");
    assert!(xsd.contains(&format!(r#"name="e{}""#, N - 1)), "{xsd}");
}

#[test]
fn unrolled_nested_class_requires_the_full_repetition() {
    let mut cls = String::from("[a-z");
    for _ in 0..40 {
        cls.push_str("-[b");
    }
    for _ in 0..40 {
        cls.push(']');
    }
    cls.push(']');
    let schema = schema_with_pattern(&format!("{cls}{{20000}}"));
    let result = crate::support::compile_and_validate(schema, "<v>a</v>", |_| None);
    assert!(
        matches!(result, Err(crate::support::TestXsdError::Invalid(_))),
        "{result:?}"
    );
}

#[cfg(feature = "std")]
const SCHEMA: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="data"><xs:complexType>
    <xs:sequence>
      <xs:element name="code" minOccurs="1" maxOccurs="unbounded">
        <xs:simpleType><xs:restriction base="xs:string">
          <xs:pattern value="[A-Z]{2}-[0-9]{2}"/>
          <xs:length value="5"/>
        </xs:restriction></xs:simpleType>
      </xs:element>
      <xs:element name="end" minOccurs="0" type="xs:int"/>
    </xs:sequence>
    <xs:attribute name="batch" type="xs:integer" use="required"/>
  </xs:complexType></xs:element>
</xs:schema>"#;

#[test]
#[cfg(feature = "std")]
fn caller_fed_validation_accepts_large_single_pushes() {
    let schema = crate::support::compile_streaming_str(SCHEMA, |_| None).unwrap();
    let xml = format!(
        "<data batch='1'>{}</data>",
        "<code>AB-12</code>".repeat(20_000)
    );
    let mut utf16 = vec![0xff, 0xfe];
    utf16.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
    for input in [xml.as_bytes(), utf16.as_slice()] {
        assert!(input.len() > 128 * 1024);
        for chunk_size in [input.len(), 8191] {
            let mut validator = schema.byte_validator();
            for chunk in input.chunks(chunk_size) {
                validator.push(chunk).unwrap();
            }
            assert!(validator.finish().unwrap().is_valid());
        }
    }
}

fn rejected_value_work(pattern: &str, len: usize) -> u64 {
    let mut schema = Some(
        crate::support::compile_str(schema_with_pattern(pattern), |_| None)
            .unwrap_or_else(|error| panic!("pattern {pattern:?} must compile: {error:?}")),
    );
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(&format!(
        "<v>{}!</v>",
        "a".repeat(len)
    )))
    .unwrap();
    let mut admits = |limit| {
        let limited = schema.take().unwrap().with_max_validation_work(limit);
        let outcome = limited.validate(&doc);
        schema = Some(limited);
        outcome.map(|report| {
            assert!(
                !report.is_valid(),
                "pattern {pattern:?} must reject the value"
            );
        })
    };
    let work = crate::work_budget::exact_work(10_000_000, |limit| admits(limit).is_ok());
    let error = admits(work - 1).expect_err("one unit less than the exact work must fail");
    assert!(
        error
            .to_string()
            .contains("XSD validation work limit exceeded"),
        "pattern {pattern:?} refused for the wrong reason: {error}"
    );
    work
}

fn assert_pattern_work_is_linear(pattern: &str, len: usize) {
    let small = rejected_value_work(pattern, len);
    let large = rejected_value_work(pattern, 4 * len);
    assert!(
        large < 8 * small,
        "pattern {pattern:?} charged {large} work for {} characters against {small} for {len}          — possible ReDoS regression (backtracking engine?)",
        4 * len
    );
}
