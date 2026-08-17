//! Robustness regression suite for `exemel::xsd`: pins schema-compile and validation behavior
//! against pathological, adversarial, and boundary-condition inputs (deeply nested patterns,
//! cyclic and exponential-looking schema graphs, datatype value-space edge cases, and
//! resource-exhaustion attempts).
//!
//! These tests check validation results and resource limits without measuring elapsed time.
#![expect(
    clippy::assertions_on_result_states,
    clippy::items_after_statements,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::support::{
    compile_and_validate, compile_str, schema_with_pattern, schema_with_type, wrap_in_schema,
};
use std::thread::Builder;

use core::fmt::Write as _;
use exemel::ErrorCategory;
use exemel::dom::SourceDocument;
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
#[cfg(feature = "std")]
use exemel::xsd::infer;
use exemel::xsd::{SchemaOptions, SchemaVersion};
#[cfg(feature = "std")]
use std::env;
#[cfg(feature = "std")]
use std::process;

// ---------------------------------------------------------------------------
// Character-class subtraction recursion (stack exhaustion)
// ---------------------------------------------------------------------------

#[test]
fn class_subtraction_nesting_is_depth_capped() {
    // `[a-[a-[a-[...]]]]` is a recursive production also bounded by `MAX_REGEX_DEPTH`; without
    // this cap it would exhaust the native stack, so merely returning proves the cap applies.
    let depth = 20_000;
    let mut pat = String::new();
    for _ in 0..depth {
        pat.push_str("a-[");
    }
    pat.push('z');
    for _ in 0..depth {
        pat.push(']');
    }
    let pat = format!("[{pat}]");
    let schema = schema_with_pattern(&pat);
    // An over-nested pattern is a malformed pattern facet => schema error, never a crash.
    let result = crate::support::compile_and_validate(&schema, "<v>a</v>", |_| None);
    assert!(
        result.is_err(),
        "over-nested class subtraction must be rejected as a malformed pattern"
    );

    // A modestly nested subtraction still works and still subtracts.
    let ok = schema_with_pattern("[a-z-[b-[c]]]+");
    assert!(crate::support::compile_and_validate(&ok, "<v>ac</v>", |_| None).is_ok());
    assert!(
        crate::support::compile_and_validate(&ok, "<v>b</v>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn deep_subtraction_within_cap_matches_and_drops_safely() {
    // Just under the cap: compiles, matches, and the resulting `Class` chain must be clonable,
    // matchable and droppable without native recursion.
    let depth = 60;
    let mut pat = String::from("[a-z");
    for _ in 0..depth {
        pat.push_str("-[b");
    }
    for _ in 0..depth {
        pat.push(']');
    }
    pat.push(']');
    let schema = schema_with_pattern(&format!("{pat}+"));
    let result = crate::support::compile_and_validate(&schema, "<v>ac</v>", |_| None);
    assert!(result.is_ok(), "unexpected: {result:?}");
}

// ---------------------------------------------------------------------------
// Program memory, not just instruction count
// ---------------------------------------------------------------------------

#[test]
fn unrolled_nested_class_keeps_its_compact_repetition_count() {
    let mut cls = String::from("[a-z");
    for _ in 0..40 {
        cls.push_str("-[b");
    }
    for _ in 0..40 {
        cls.push(']');
    }
    cls.push(']');
    let schema = schema_with_pattern(&format!("{cls}{{128}}"));
    let schema = compile_str(schema, |_| None).unwrap();
    for (count, valid) in [(1, false), (127, false), (128, true)] {
        let xml = format!("<v>{}</v>", "a".repeat(count));
        let instance = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        assert_eq!(schema.validate(&instance).unwrap().is_valid(), valid);
    }
}

// ---------------------------------------------------------------------------
// Match work budget (program_len x input_len)
// ---------------------------------------------------------------------------

#[test]
fn pattern_product_draws_on_a_configured_work_allowance() {
    let schema = compile_str(schema_with_pattern(&"a*".repeat(16)), |_| None).unwrap();
    let xml = format!("<v>{}</v>", "a".repeat(32));
    let instance = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    assert!(schema.validate(&instance).unwrap().is_valid());
    assert_pattern_resource_limit(
        schema
            .with_max_validation_work(128)
            .validate(&instance)
            .expect_err("the pattern product exceeds the configured allowance"),
    );
}

#[test]
fn ordinary_patterns_keep_value_checks_under_a_work_allowance() {
    let schema = compile_str(schema_with_pattern("[a-zA-Z0-9]*"), |_| None)
        .unwrap()
        .with_max_validation_work(10_000);
    for (value, valid) in [
        ("a".repeat(64), true),
        (format!("{}!", "a".repeat(64)), false),
    ] {
        let xml = format!("<v>{value}</v>");
        let instance = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        assert_eq!(schema.validate(&instance).unwrap().is_valid(), valid);
    }
}

// ---------------------------------------------------------------------------
// An over-large quantifier is a schema error, not a silent "matches nothing"
// ---------------------------------------------------------------------------

#[test]
fn oversized_quantifier_is_a_schema_error() {
    // `a{100001}` exceeds the maximum quantifier bound, so it is a malformed pattern facet —
    // consistent with `(a{1000}){1000}`, which also errors. The diagnostic must name the
    // *pattern facet*, not merely report that some value failed to match it.
    let schema = schema_with_pattern("a{100001}");
    let result = crate::support::compile_and_validate(&schema, "<v>aaa</v>", |_| None);
    assert!(result.is_err());
    let msg = format!("{:?}", result.unwrap_err());
    assert!(
        msg.contains("invalid 'pattern' facet value"),
        "expected a malformed-pattern schema error, got {msg}"
    );
}

// ---------------------------------------------------------------------------
// Datatype value-space arithmetic and XML whitespace
// ---------------------------------------------------------------------------

#[test]
fn absurd_year_is_rejected_not_overflowed() {
    // `days_from_civil` computes over an unbounded lexical year in `i64`; an absurdly large year
    // must be rejected as invalid rather than silently wrapping and satisfying an ordering facet
    // it should not.
    let schema = schema_with_type("xs:date", r#"<xs:maxInclusive value="2000-01-01"/>"#);
    assert!(crate::support::compile_and_validate(&schema, "<v>1999-01-01</v>", |_| None).is_ok());
    assert!(
        crate::support::compile_and_validate(&schema, "<v>2001-01-01</v>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
    assert!(
        crate::support::compile_and_validate(&schema, "<v>99999999999999999-01-01</v>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
    assert!(
        crate::support::compile_and_validate(&schema, "<v>-99999999999999999-01-01</v>", |_| None)
            .is_ok()
    );
}

#[test]
fn absurd_duration_is_rejected_not_overflowed() {
    // Same arithmetic path through `instant_after_adding`, reachable from a duration ordering
    // facet: an absurdly large duration must be rejected, not wrapped.
    let schema = schema_with_type("xs:duration", r#"<xs:maxInclusive value="P1D"/>"#);
    assert!(crate::support::compile_and_validate(&schema, "<v>PT1H</v>", |_| None).is_ok());
    assert!(
        crate::support::compile_and_validate(&schema, "<v>P2D</v>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
    assert!(
        crate::support::compile_and_validate(&schema, "<v>P700000000000000000Y</v>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

// ---------------------------------------------------------------------------
// MAX_COMPILE_DEPTH exhaustion fails closed
// ---------------------------------------------------------------------------

/// A chain of `n` named simple types, `t0` restricting `xs:int` and each `t{i}` restricting
/// `t{i-1}`, with element `v` typed by the last link.
fn simple_type_chain(n: usize) -> String {
    let mut s = String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
    s.push_str(r#"<xs:simpleType name="t0"><xs:restriction base="xs:int"/></xs:simpleType>"#);
    for i in 1..n {
        let _ = write!(
            s,
            r#"<xs:simpleType name="t{i}"><xs:restriction base="t{}"/></xs:simpleType>"#,
            i - 1
        );
    }
    let _ = write!(s, r#"<xs:element name="v" type="t{}"/></xs:schema>"#, n - 1);
    s
}

/// A chain of `n` named complex types, each extending the previous, with element `v` typed by the
/// last link. `t0` has a single `xs:int` child element `a`.
fn complex_type_chain(n: usize) -> String {
    let mut s = String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
    s.push_str(
        r#"<xs:complexType name="t0"><xs:sequence><xs:element name="a" type="xs:int"/></xs:sequence></xs:complexType>"#,
    );
    for i in 1..n {
        let _ = write!(
            s,
            r#"<xs:complexType name="t{i}"><xs:complexContent><xs:extension base="t{}"/></xs:complexContent></xs:complexType>"#,
            i - 1
        );
    }
    let _ = write!(s, r#"<xs:element name="v" type="t{}"/></xs:schema>"#, n - 1);
    s
}

#[test]
fn simple_type_chain_within_the_budget_keeps_its_facets() {
    // The control: a chain the compiler can actually resolve must still validate normally, so the
    // fail-closed change below cannot be mistaken for "reject everything deep".
    let schema = simple_type_chain(150);
    assert!(crate::support::compile_and_validate(&schema, "<v>12</v>", |_| None).is_ok());
    assert!(
        crate::support::compile_and_validate(&schema, "<v>abc</v>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn complex_type_chain_within_the_budget_validates_content() {
    let schema = complex_type_chain(60);
    assert!(crate::support::compile_and_validate(&schema, "<v><a>1</a></v>", |_| None).is_ok());
    assert!(
        crate::support::compile_and_validate(&schema, "<v><bogus/></v>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn simple_type_chain_beyond_the_budget_is_a_resource_error() {
    // Beyond the compile-depth budget, resolution must fail closed with a resource error rather
    // than substituting a placeholder type: a 400-link chain ending in `xs:int` must never accept
    // `abc` because the compile itself is rejected before any placeholder type is used.
    let schema = simple_type_chain(400);
    let err = crate::support::compile_str(&schema, |_| None).unwrap_err();
    assert!(matches!(
        err,
        CompilationError::ResourceLimit {
            resource: CompilationResource::TypeDerivationDepth,
            limit: 200,
            ..
        }
    ));
    assert!(matches!(
        crate::support::compile_and_validate(&schema, "<v>abc</v>", |_| None),
        Err(crate::support::TestXsdError::Schema(
            CompilationError::ResourceLimit { .. }
        ))
    ));
}

#[test]
fn unreferenced_definition_chains_detect_cycles() {
    fn chain(kind: &str, links: usize, cyclic: bool) -> String {
        let mut source = String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
        for i in 0..=links {
            let next = if i == links { 0 } else { i + 1 };
            let closed = i < links || cyclic;
            let _ = match (kind, closed) {
                ("group", true) => write!(
                    source,
                    r#"<xs:group name="g{i}"><xs:sequence><xs:group ref="g{next}"/></xs:sequence></xs:group>"#
                ),
                ("group", false) => {
                    write!(source, r#"<xs:group name="g{i}"><xs:sequence/></xs:group>"#)
                }
                (_, true) => write!(
                    source,
                    r#"<xs:element name="e{i}" type="xs:string" substitutionGroup="e{next}"/>"#
                ),
                (_, false) => write!(source, r#"<xs:element name="e{i}" type="xs:string"/>"#),
            };
        }
        source.push_str("</xs:schema>");
        source
    }

    let xsd10 = SchemaOptions::default().with_version(SchemaVersion::Xsd10);
    let compile = |source: &str| crate::support::compile_str_with_options(source, |_| None, &xsd10);
    for kind in ["group", "substitutionGroup"] {
        let large = chain(kind, 1_000, false);
        let compiled = compile(&large);
        assert!(compiled.is_ok(), "{kind}: {compiled:?}");
        let cyclic = compile(&chain(kind, 1_000, true)).expect_err("a closed chain is a cycle");
        assert!(
            cyclic.to_string().contains("cycl") || cyclic.to_string().contains("circular"),
            "{kind}: {cyclic}"
        );
    }
}

/// The `xs:redefine` checks of each redefined attribute group compare the attributes its
/// redefinition and its original reach.
#[test]
fn redefined_attribute_group_chains_detect_defects() {
    fn original(links: usize) -> String {
        let mut source = String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
        for i in 0..links {
            let _ = write!(
                source,
                r#"<xs:attributeGroup name="g{i}"><xs:attribute name="a{i}"/><xs:attributeGroup ref="g{}"/></xs:attributeGroup>"#,
                i + 1
            );
        }
        let _ = write!(
            source,
            r#"<xs:attributeGroup name="g{links}"><xs:attribute name="a{links}"/></xs:attributeGroup></xs:schema>"#
        );
        source
    }
    // A restriction restates each link; an extension refers to the original and adds `b{i}`.
    fn redefining(links: usize, extend: bool, defect: bool) -> String {
        let mut source = String::from(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:redefine schemaLocation="a.xsd">"#,
        );
        for i in 0..=links {
            let added = if defect && i == links { 0 } else { i };
            let _ = if extend {
                write!(
                    source,
                    r#"<xs:attributeGroup name="g{i}"><xs:attributeGroup ref="g{i}"/><xs:attribute name="b{added}"/></xs:attributeGroup>"#
                )
            } else if i < links {
                write!(
                    source,
                    r#"<xs:attributeGroup name="g{i}"><xs:attribute name="a{i}"/><xs:attributeGroup ref="g{}"/></xs:attributeGroup>"#,
                    i + 1
                )
            } else if defect {
                write!(
                    source,
                    r#"<xs:attributeGroup name="g{i}"><xs:attribute name="c{i}"/></xs:attributeGroup>"#
                )
            } else {
                write!(
                    source,
                    r#"<xs:attributeGroup name="g{i}"><xs:attribute name="a{i}"/></xs:attributeGroup>"#
                )
            };
        }
        source.push_str("</xs:redefine></xs:schema>");
        source
    }

    let xsd10 = SchemaOptions::default().with_version(SchemaVersion::Xsd10);
    for extend in [false, true] {
        let compile = |links: usize, defect: bool| {
            let original = original(links);
            crate::support::compile_str_with_options(
                redefining(links, extend, defect),
                move |location: &str| (location == "a.xsd").then(|| original.clone()),
                &xsd10,
            )
        };
        let compiled = compile(400, false);
        assert!(compiled.is_ok(), "extend {extend}: {compiled:?}");
        let defect = compile(400, true).expect_err("the last redefinition is defective");
        let expected = if extend {
            r#"redefined attributeGroup "g0" declares attribute "b0" more than once"#
        } else {
            r#"redefined attributeGroup "g400" introduces attribute "c400" absent from the original"#
        };
        assert!(defect.to_string().contains(expected), "{defect}");
    }
}

/// Duplicate names and IDs must be checked even in an unreferenced attribute-group chain.
#[test]
fn unreferenced_attribute_group_chains_detect_duplicates() {
    fn chain(links: usize, duplicate: bool) -> String {
        let mut source = String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
        for i in 0..links {
            let _ = write!(
                source,
                r#"<xs:attributeGroup name="g{i}"><xs:attribute name="a{i}" type="xs:ID"/><xs:attributeGroup ref="g{}"/></xs:attributeGroup>"#,
                i + 1
            );
        }
        let last = if duplicate { 0 } else { links };
        let _ = write!(
            source,
            r#"<xs:attributeGroup name="g{links}"><xs:attribute name="a{last}"/></xs:attributeGroup></xs:schema>"#
        );
        source
    }

    let xsd11 = SchemaOptions::default();
    let compile = |source: &str| crate::support::compile_str_with_options(source, |_| None, &xsd11);
    let large = chain(1_000, false);
    let compiled = compile(&large);
    assert!(compiled.is_ok(), "{compiled:?}");
    let duplicate = compile(&chain(1_000, true)).expect_err("g0 reaches two `a0` declarations");
    assert!(
        duplicate.to_string().contains("duplicate attribute"),
        "{duplicate}"
    );
    let xsd10 = SchemaOptions::default().with_version(SchemaVersion::Xsd10);
    let two_ids = crate::support::compile_str_with_options(chain(3, false), |_| None, &xsd10)
        .expect_err("g0 reaches several xs:ID attributes");
    assert!(two_ids.to_string().contains("xs:ID"), "{two_ids}");
}

#[test]
fn attribute_group_chain_shares_the_compile_depth_budget() {
    for count in [8, 205] {
        let mut source = String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
        for i in 0..count {
            let _ = write!(
                source,
                r#"<xs:attributeGroup name="g{i}"><xs:attributeGroup ref="g{}"/></xs:attributeGroup>"#,
                i + 1
            );
        }
        let _ = write!(
            source,
            r#"<xs:attributeGroup name="g{count}"><xs:attribute name="n" type="xs:int" use="required"/></xs:attributeGroup><xs:element name="v"><xs:complexType><xs:attributeGroup ref="g0"/></xs:complexType></xs:element></xs:schema>"#
        );
        if count == 8 {
            assert!(
                crate::support::compile_and_validate(&source, r#"<v n="12"/>"#, |_| None).is_ok()
            );
            assert!(
                crate::support::compile_and_validate(&source, r#"<v n="bad"/>"#, |_| None)
                    .is_err_and(crate::support::is_invalid_instance)
            );
            assert!(
                crate::support::compile_and_validate(&source, "<v/>", |_| None)
                    .is_err_and(crate::support::is_invalid_instance)
            );
        } else {
            assert!(matches!(
                crate::support::compile_str(&source, |_| None),
                Err(CompilationError::ResourceLimit {
                    resource: CompilationResource::TypeDerivationDepth,
                    limit: 200,
                    ..
                })
            ));
        }
    }
}

#[test]
fn restriction_attribute_and_assertion_chains_keep_inherited_constraints() {
    let mut source = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:complexType name="t000"><xs:attribute name="n" type="xs:int" use="required"/>
        <xs:assert test="@n &gt; 0"/></xs:complexType>"#,
    );
    for i in 1..16 {
        let _ = write!(
            source,
            r#"<xs:complexType name="t{i:03}"><xs:complexContent><xs:restriction base="t{:03}"/></xs:complexContent></xs:complexType>"#,
            i - 1
        );
    }
    source.push_str(r#"<xs:element name="v" type="t015"/></xs:schema>"#);
    assert!(crate::support::compile_and_validate(&source, r#"<v n="2"/>"#, |_| None).is_ok());
    for value in [r#"<v n="bad"/>"#, r#"<v n="-1"/>"#, "<v/>"] {
        assert!(
            crate::support::compile_and_validate(&source, value, |_| None)
                .is_err_and(crate::support::is_invalid_instance)
        );
    }
    let error = crate::support::compile_str_with_options(
        &source,
        |_| None,
        &SchemaOptions::default().with_max_component_expansions(32),
    )
    .unwrap_err();
    assert!(matches!(
        error,
        CompilationError::ResourceLimit {
            resource: CompilationResource::ComponentExpansions,
            limit: 32,
            ..
        }
    ));
}

#[test]
fn attribute_group_cycle_rules_survive_the_compile_guards() {
    let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:attributeGroup name="A"><xs:attribute name="n" type="xs:int" use="required"/>
        <xs:attributeGroup ref="B"/></xs:attributeGroup>
      <xs:attributeGroup name="B"><xs:attributeGroup ref="A"/></xs:attributeGroup>
      <xs:element name="v"><xs:complexType><xs:attributeGroup ref="A"/></xs:complexType></xs:element>
      </xs:schema>"#;
    assert!(crate::support::compile_and_validate(source, r#"<v n="12"/>"#, |_| None).is_ok());
    assert!(
        crate::support::compile_and_validate(source, r#"<v n="bad"/>"#, |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
    let error = crate::support::compile_str_with_options(
        source,
        |_| None,
        &SchemaOptions::default().with_version(SchemaVersion::Xsd10),
    )
    .unwrap_err();
    assert!(matches!(error, CompilationError::Schema(_)));
    assert!(error.to_string().contains("circular xs:attributeGroup"));
}

#[test]
fn list_and_substitution_ancestry_share_the_type_depth_limit() {
    for (count, deep) in [(8, false), (240, true)] {
        let declarations = simple_type_chain(count);
        let prefix = declarations.strip_suffix("</xs:schema>").unwrap();
        for tail in [
            format!(
                r#"<xs:simpleType name="L"><xs:list itemType="t{}"/></xs:simpleType><xs:element name="list" type="L"/></xs:schema>"#,
                count - 1
            ),
            format!(
                r#"<xs:element name="head" type="xs:int" final="restriction"/><xs:element name="member" type="t{}" substitutionGroup="head"/></xs:schema>"#,
                count - 1
            ),
        ] {
            let result = compile_str(format!("{prefix}{tail}"), |_| None);
            if deep {
                assert!(matches!(
                    result,
                    Err(CompilationError::ResourceLimit {
                        resource: CompilationResource::TypeDerivationDepth,
                        limit: 200,
                        ..
                    })
                ));
            } else if tail.contains("substitutionGroup") {
                assert!(
                    result.unwrap_err().to_string().contains("blocked"),
                    "ordinary ancestry must still enforce the head's restriction"
                );
            } else {
                result.unwrap();
            }
        }
    }
    for tail in [
        r#"<xs:simpleType name="L"><xs:list itemType="A"/></xs:simpleType>"#,
        r#"<xs:element name="head" type="xs:int" final="restriction"/><xs:element name="member" type="A" substitutionGroup="head"/>"#,
    ] {
        let schema = wrap_in_schema(&format!(
            r#"<xs:simpleType name="A"><xs:restriction base="B"/></xs:simpleType><xs:simpleType name="B"><xs:restriction base="A"/></xs:simpleType>{tail}"#
        ));
        let error = compile_str(schema, |_| None).unwrap_err();
        assert!(matches!(error, CompilationError::Schema(_)));
        let message = error.to_string();
        assert!(
            message.contains("circular") || message.contains("itself"),
            "{message}"
        );
    }
}

#[test]
fn deep_acyclic_complex_type_chain_compiles_and_checks_content() {
    // Long acyclic derivation chains compile exactly without correspondingly deep recursion.
    //
    // This does not weaken the fail-closed guarantee. The depth cap still bounds any single descent
    // (so the native stack is still protected), derivation *cycles* are still detected, and the
    // chain below is resolved for real: the inherited content model is enforced, so a placeholder
    // type can be ruled out by the fact that unexpected content is still rejected.
    let schema = complex_type_chain(210);
    let compiled = crate::support::compile_str(&schema, |_| None);
    assert!(compiled.is_ok(), "{compiled:?}");
    assert!(crate::support::compile_and_validate(&schema, "<v><a>1</a></v>", |_| None).is_ok());
    assert!(
        crate::support::compile_and_validate(&schema, "<v><bogus/></v>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
    // The leaf element's type is inherited through all 210 levels, so it is still type-checked.
    assert!(
        crate::support::compile_and_validate(&schema, "<v><a>notanint</a></v>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn xsi_type_derivation_walks_cover_chains_longer_than_64_steps() {
    let chain = complex_type_chain(71);
    let instance =
        r#"<v xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="t70"><a>1</a></v>"#;
    for (declaration, valid) in [
        (r#"<xs:element name="v" type="t0"/>"#, true),
        (
            r#"<xs:element name="v" type="t0" block="extension"/>"#,
            false,
        ),
        (r#"<xs:element name="v" block="restriction"/>"#, false),
    ] {
        let schema = chain.replace(r#"<xs:element name="v" type="t70"/>"#, declaration);
        let result = crate::support::compile_and_validate(&schema, instance, |_| None);
        assert_eq!(result.is_ok(), valid, "{declaration}: {result:?}");
        if !valid {
            let messages = crate::support::invalid_messages(result.unwrap_err());
            assert!(
                messages.iter().any(|m| m.contains("is blocked")),
                "{declaration}: {messages:?}"
            );
        }
    }
}

#[test]
fn deep_derivation_chains_with_many_particles_compile() {
    let large = complex_type_chain_typed(200);
    assert!(crate::support::compile_str(&large, |_| None).is_ok());
}

/// A derivation chain of `n` `xs:extension` levels, each level adding one required element, so the
/// effective content model of level `i` has `i` elements.
fn complex_type_chain_typed(n: usize) -> String {
    let mut s = String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
    s.push_str(
        r#"<xs:complexType name="t0"><xs:sequence><xs:element name="f0" type="xs:string"/></xs:sequence></xs:complexType>"#,
    );
    for i in 1..n {
        let _ = write!(
            s,
            r#"<xs:complexType name="t{i}"><xs:complexContent><xs:extension base="t{prev}"><xs:sequence><xs:element name="f{i}" type="xs:string"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType>"#,
            prev = i - 1
        );
    }
    let _ = write!(s, r#"<xs:element name="v" type="t{}"/></xs:schema>"#, n - 1);
    s
}

// ---------------------------------------------------------------------------
// complexType derivation cycle detection
// ---------------------------------------------------------------------------

#[test]
fn import_does_not_disable_complex_type_cycle_detection() {
    // An unrelated `xs:import` must not disable complexType cycle detection: cycle detection is
    // per-type, not gated by a global "imports present" flag.
    let cyclic = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:import namespace="urn:unrelated"/>
  <xs:complexType name="A"><xs:complexContent><xs:extension base="B"/></xs:complexContent></xs:complexType>
  <xs:complexType name="B"><xs:complexContent><xs:extension base="A"/></xs:complexContent></xs:complexType>
  <xs:element name="v" type="A"/>
</xs:schema>"#;
    assert!(crate::support::compile_str(cyclic, |_| None).is_err());
    assert!(
        crate::support::compile_and_validate(cyclic, "<v><anything/></v>", |_| None)
            .is_err_and(crate::support::is_schema_error)
    );
    // Without the import it is rejected too — the A/B control confirming the cycle itself is
    // the cause of rejection, not the import.
    let without = cyclic.replace(r#"<xs:import namespace="urn:unrelated"/>"#, "");
    assert!(crate::support::compile_str(&without, |_| None).is_err());
    // Positive control: the same unrelated import does not invalidate an acyclic extension chain.
    let acyclic = cyclic.replace(
        r#"<xs:complexType name="B"><xs:complexContent><xs:extension base="A"/></xs:complexContent></xs:complexType>"#,
        r#"<xs:complexType name="B"><xs:sequence/></xs:complexType>"#,
    );
    assert!(crate::support::compile_str(&acyclic, |_| None).is_ok());
}

#[test]
fn import_does_not_disable_simple_type_cycle_detection() {
    let cyclic = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:import namespace="urn:unrelated"/>
  <xs:simpleType name="A"><xs:restriction base="B"/></xs:simpleType>
  <xs:simpleType name="B"><xs:restriction base="A"/></xs:simpleType>
  <xs:element name="v" type="A"/>
</xs:schema>"#;
    assert!(crate::support::compile_str(cyclic, |_| None).is_err());
    // Positive control: breaking the cycle leaves a legal A -> B -> xs:string restriction chain.
    let acyclic = cyclic.replace(
        r#"<xs:simpleType name="B"><xs:restriction base="A"/></xs:simpleType>"#,
        r#"<xs:simpleType name="B"><xs:restriction base="xs:string"/></xs:simpleType>"#,
    );
    assert!(crate::support::compile_str(&acyclic, |_| None).is_ok());
}

#[test]
fn long_union_member_chain_cycle_check_is_linear() {
    const LINKS: usize = 2_000;
    let chain = |last: &str| {
        let mut source = String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
        for i in 0..LINKS {
            let next = if i + 1 < LINKS {
                format!("u{}", i + 1)
            } else {
                last.to_owned()
            };
            let _ = write!(
                source,
                r#"<xs:simpleType name="u{i}"><xs:union memberTypes="{next}"/></xs:simpleType>"#
            );
        }
        source.push_str("</xs:schema>");
        source
    };
    // A walk restarted from every member would charge about LINKS * LINKS / 2 expansions.
    let options = SchemaOptions::default().with_max_component_expansions(10 * LINKS);
    let acyclic = crate::support::compile_str_with_options(chain("xs:string"), |_| None, &options);
    assert!(acyclic.is_ok(), "{acyclic:?}");
    let error =
        crate::support::compile_str_with_options(chain("u0"), |_| None, &options).unwrap_err();
    assert!(
        error.to_string().contains("is defined in terms of itself"),
        "{error:?}"
    );
}

#[test]
fn long_complex_type_cycle_is_detected() {
    // Cycle detection uses a visited set, not a bounded loop, so a 260-long cycle is still
    // caught regardless of chain length.
    const N: usize = 260;
    let mut s = String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
    for i in 0..N {
        let _ = write!(
            s,
            r#"<xs:complexType name="t{i}"><xs:complexContent><xs:extension base="t{}"/></xs:complexContent></xs:complexType>"#,
            (i + 1) % N
        );
    }
    s.push_str(r#"<xs:element name="v" type="t0"/></xs:schema>"#);
    assert!(crate::support::compile_str(&s, |_| None).is_err());
    assert!(matches!(
        crate::support::compile_and_validate(&s, "<v><anything/></v>", |_| None),
        Err(crate::support::TestXsdError::Schema(
            CompilationError::ResourceLimit { .. }
        ))
    ));
}

// ---------------------------------------------------------------------------
// Schema-compile searches are bounded, not exponential
// ---------------------------------------------------------------------------

#[test]
fn invalid_particle_restriction_with_many_candidates_is_rejected() {
    let result = crate::support::compile_str(particle_restriction_schema(48), |_| None);
    assert!(result.is_err(), "the restriction is not a valid one");
}

fn particle_restriction_schema(n: usize) -> String {
    let mut s = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="B"><xs:sequence>"#,
    );
    for _ in 0..n {
        s.push_str(r#"<xs:any minOccurs="0" processContents="lax"/>"#);
    }
    s.push_str(r#"<xs:element name="zz" type="xs:string"/></xs:sequence></xs:complexType>"#);
    s.push_str(
        r#"<xs:complexType name="D"><xs:complexContent><xs:restriction base="B"><xs:sequence>"#,
    );
    for i in 0..n {
        let _ = write!(s, r#"<xs:element name="e{i}" type="xs:string"/>"#);
    }
    s.push_str("</xs:sequence></xs:restriction></xs:complexContent></xs:complexType>");
    s.push_str(r#"<xs:element name="v" type="D"/></xs:schema>"#);
    s
}

#[test]
fn substitution_group_dag_rejects_an_unrelated_head() {
    let result = crate::support::compile_str(substitution_group_dag_schema(88), |_| None);
    assert!(result.is_err(), "`a0` does not substitute for `other`");
}

fn substitution_group_dag_schema(levels: usize) -> String {
    let mut s = String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
    s.push_str(r#"<xs:element name="top" type="xs:string"/>"#);
    let _ = write!(
        s,
        r#"<xs:element name="a{levels}" type="xs:string" substitutionGroup="top"/><xs:element name="b{levels}" type="xs:string" substitutionGroup="top"/>"#
    );
    for i in (0..levels).rev() {
        let _ = write!(
            s,
            r#"<xs:element name="a{i}" type="xs:string" substitutionGroup="a{} b{}"/><xs:element name="b{i}" type="xs:string" substitutionGroup="a{} b{}"/>"#,
            i + 1,
            i + 1,
            i + 1,
            i + 1
        );
    }
    s.push_str(
        r#"<xs:element name="other" type="xs:string"/>
<xs:complexType name="B"><xs:sequence><xs:element ref="other"/></xs:sequence></xs:complexType>
<xs:complexType name="D"><xs:complexContent><xs:restriction base="B"><xs:sequence><xs:element ref="a0"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>
<xs:element name="v" type="D"/></xs:schema>"#,
    );
    s
}

// ---------------------------------------------------------------------------
// Content-model reachability fallback is polynomial
// ---------------------------------------------------------------------------

const NESTED_REPEATABLE_GROUP_SCHEMA: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
<xs:element name="v"><xs:complexType><xs:sequence>
  <xs:sequence maxOccurs="unbounded">
   <xs:sequence maxOccurs="unbounded">
    <xs:sequence maxOccurs="unbounded">
     <xs:element name="a" minOccurs="0" maxOccurs="unbounded"/>
    </xs:sequence>
   </xs:sequence>
  </xs:sequence>
  <xs:element name="zz"/>
</xs:sequence></xs:complexType></xs:element></xs:schema>"#;

#[test]
fn nested_repeatable_group_missing_required_child_is_rejected_quickly() {
    // The count proof rejects the missing `zz` before the reachability matcher is needed, so the
    // instance gets an ordinary finding rather than exhausting the fallback's work budget.
    let mut xml = String::from("<v>");
    for _ in 0..128 {
        xml.push_str("<a/>");
    }
    xml.push_str("</v>");
    let result =
        crate::support::compile_and_validate(NESTED_REPEATABLE_GROUP_SCHEMA, &xml, |_| None);
    let messages =
        crate::support::invalid_messages(result.expect_err("the required `zz` child is missing"));
    assert!(
        messages
            .iter()
            .all(|message| !message.contains("limit exceeded")),
        "the missing child must be found without exhausting a work budget: {messages:?}"
    );
}

#[test]
fn nested_repeatable_group_accepts_a_valid_instance() {
    let mut xml = String::from("<v>");
    for _ in 0..128 {
        xml.push_str("<a/>");
    }
    xml.push_str("<zz/></v>");
    // The reachability fallback runs under a fixed work budget and fails closed with a resource
    // error, so an unbounded search cannot accept this instance.
    let result =
        crate::support::compile_and_validate(NESTED_REPEATABLE_GROUP_SCHEMA, &xml, |_| None);
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn uniform_repeatable_group_accepts_valid_instances_beyond_fallback_limit() {
    const SPLIT_REQUIRED: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
<xs:element name="v"><xs:complexType><xs:sequence minOccurs="2" maxOccurs="unbounded">
  <xs:element name="a" minOccurs="1" maxOccurs="unbounded"/>
</xs:sequence></xs:complexType></xs:element></xs:schema>"#;
    let schema = compile_str(SPLIT_REQUIRED, |_| None).expect("uniform repeat schema");
    for count in [0, 1, 2, 512, 513, 1_024] {
        let xml = format!("<v>{}</v>", "<a/>".repeat(count));
        let document = Document::parse(StringEventReader::from_str(&xml)).expect("instance");
        let report = schema
            .validate(&document)
            .expect("uniform matching stays within its work budget");
        assert_eq!(
            report.is_valid(),
            count >= 2,
            "{count} children: {:?}",
            report.findings()
        );
    }
}

#[test]
fn uniform_repeatable_group_multiplies_the_minimum_of_its_element() {
    // Above 20 occurrences no content automaton is built, so the uniform plan decides alone.
    for min_occurs in [3, 21] {
        let schema_text = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
<xs:element name="v"><xs:complexType><xs:sequence minOccurs="2" maxOccurs="unbounded">
  <xs:element name="a" minOccurs="{min_occurs}" maxOccurs="unbounded"/>
</xs:sequence></xs:complexType></xs:element></xs:schema>"#
        );
        let schema = compile_str(&schema_text, |_| None).expect("uniform repeat schema");
        let minimum = 2 * min_occurs;
        for count in [minimum - 1, minimum, 600] {
            let xml = format!("<v>{}</v>", "<a/>".repeat(count));
            let document = Document::parse(StringEventReader::from_str(&xml)).expect("instance");
            let report = schema
                .validate(&document)
                .expect("uniform matching stays within its work budget");
            assert_eq!(
                report.is_valid(),
                count >= minimum,
                "{count} children with minOccurs {min_occurs}: {:?}",
                report.findings()
            );
        }
    }
}

#[test]
fn nested_repeatable_group_fallback_rejects_a_misordered_instance() {
    const SPLIT_REQUIRED: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
<xs:element name="v"><xs:complexType><xs:sequence minOccurs="2" maxOccurs="unbounded">
  <xs:element name="a" maxOccurs="unbounded"/>
  <xs:element name="b" minOccurs="0"/>
</xs:sequence></xs:complexType></xs:element></xs:schema>"#;
    // The counts fit, greedy matching fails, and only the reachability matcher sees that no
    // occurrence of the sequence can start with `b`.
    let schema = compile_str(SPLIT_REQUIRED, |_| None).expect("nonuniform repeat schema");
    let xml = format!("<v><b/>{}</v>", "<a/>".repeat(511));
    let document = Document::parse(StringEventReader::from_str(&xml)).expect("instance");
    let report = schema
        .validate(&document)
        .expect("a 512-child fallback stays within its work budget");
    let categories: Vec<_> = report
        .findings()
        .iter()
        .map(ValidationError::category)
        .collect();
    assert!(!report.is_valid());
    assert!(
        categories.contains(&ValidationErrorCategory::ContentModel)
            && !categories.contains(&ValidationErrorCategory::ResourceLimit),
        "{:?}",
        report.findings()
    );
}

#[test]
fn content_model_fallbacks_share_a_compact_work_allowance() {
    const SCHEMA: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
<xs:element name="r"><xs:complexType><xs:sequence>
  <xs:element name="v" maxOccurs="unbounded"><xs:complexType>
    <xs:sequence minOccurs="2" maxOccurs="40">
      <xs:element name="a" maxOccurs="unbounded"/>
      <xs:element name="b" minOccurs="0"/>
    </xs:sequence>
  </xs:complexType></xs:element>
</xs:sequence></xs:complexType></xs:element></xs:schema>"#;
    // The occurrence bound still exceeds the automaton threshold and uses the fallback.
    let instance = |count| {
        let xml = format!("<r>{}</r>", "<v><a/><a/><a/><a/></v>".repeat(count));
        Document::parse(StringEventReader::from_str(&xml)).unwrap()
    };
    let one = instance(1);
    let three = instance(3);
    let mut schema = Some(compile_str(SCHEMA, |_| None).unwrap());
    let charge = crate::work_budget::exact_work(10_000, |limit| {
        let limited = schema.take().unwrap().with_max_validation_work(limit);
        let result = limited.validate(&one);
        schema = Some(limited);
        result.is_ok_and(|report| report.is_valid())
    });
    let limited = schema.take().unwrap().with_max_validation_work(charge);
    assert!(limited.validate(&one).unwrap().is_valid());
    assert_pattern_resource_limit(limited.validate(&three).unwrap_err());
    assert_pattern_resource_limit(
        limited
            .with_max_validation_work(charge - 1)
            .validate(&one)
            .unwrap_err(),
    );
    assert!(
        compile_str(SCHEMA, |_| None)
            .unwrap()
            .with_max_validation_work(10_000)
            .validate(&three)
            .unwrap()
            .is_valid()
    );
}

#[test]
fn compiled_content_model_splits_repeats_without_the_fallback_limit() {
    const SPLIT_REQUIRED: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
<xs:element name="v"><xs:complexType><xs:sequence minOccurs="2" maxOccurs="unbounded">
  <xs:element name="a" minOccurs="1" maxOccurs="unbounded"/>
  <xs:element name="b" minOccurs="0"/>
</xs:sequence></xs:complexType></xs:element></xs:schema>"#;
    let schema = compile_str(SPLIT_REQUIRED, |_| None).expect("nonuniform repeat schema");
    for (xml, valid) in [
        (format!("<v>{}</v>", "<a/>".repeat(5_000)), true),
        (format!("<v>{}<b/></v>", "<a/>".repeat(5_000)), true),
        ("<v><a/></v>".to_owned(), false),
        ("<v><a/><b/><b/></v>".to_owned(), false),
    ] {
        let doc = Document::parse(StringEventReader::from_str(&xml)).expect("instance");
        let report = schema
            .validate(&doc)
            .expect("a linear match needs no fallback budget");
        assert_eq!(report.is_valid(), valid, "{:?}", report.findings());
    }
}

#[test]
fn nested_repeatable_group_fallback_has_an_exact_child_limit() {
    const SPLIT_REQUIRED: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
<xs:element name="v"><xs:complexType><xs:sequence minOccurs="2" maxOccurs="40">
  <xs:element name="a" minOccurs="1" maxOccurs="unbounded"/>
  <xs:element name="b" minOccurs="0"/>
</xs:sequence></xs:complexType></xs:element></xs:schema>"#;
    // The optional trailing particle prevents a uniform plan; greedy matching consumes all a's.
    // The bound of 40 is too large to compile to a content automaton, so the fallback runs.
    let schema = compile_str(SPLIT_REQUIRED, |_| None).expect("nonuniform repeat schema");
    let instance = |count: usize| {
        let xml = format!("<v>{}</v>", "<a/>".repeat(count));
        Document::parse(StringEventReader::from_str(&xml)).expect("instance")
    };

    let report = schema
        .validate(&instance(512))
        .expect("the 512-child fallback boundary must remain enabled");
    assert!(report.is_valid(), "{:?}", report.findings());

    let error = schema
        .validate(&instance(513))
        .expect_err("the 513-child case must exceed the defensive fallback budget");
    assert_eq!(error.category(), ErrorCategory::ResourceLimit);
    assert!(
        error
            .to_string()
            .contains("content-model backtracking limit exceeded"),
        "refused for the wrong reason: {error:?}"
    );
}

#[test]
fn content_the_automaton_rejects_is_reported_without_the_fallback_limit() {
    const CHOICE_OF_SEQUENCE: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
<xs:element name="v"><xs:complexType><xs:sequence>
  <xs:choice maxOccurs="unbounded">
    <xs:element name="a"/>
    <xs:sequence><xs:element name="b"/><xs:element name="c"/></xs:sequence>
  </xs:choice>
</xs:sequence></xs:complexType></xs:element></xs:schema>"#;
    let schema = compile_str(CHOICE_OF_SEQUENCE, |_| None).expect("choice-of-sequence schema");
    let xml = format!("<v>{}<c/><b/></v>", "<a/>".repeat(600));
    let document = Document::parse(StringEventReader::from_str(&xml)).expect("instance");
    let report = schema
        .validate(&document)
        .expect("a rejected 602-child sequence needs no fallback budget");
    let categories: Vec<_> = report
        .findings()
        .iter()
        .map(ValidationError::category)
        .collect();
    assert!(
        categories.contains(&ValidationErrorCategory::ContentModel)
            && !categories.contains(&ValidationErrorCategory::ResourceLimit),
        "{:?}",
        report.findings()
    );
}

// ---------------------------------------------------------------------------
// check_upa's size guard bounds nested bounded-occurrence blowup
// ---------------------------------------------------------------------------

#[test]
fn nested_bounded_occurrence_groups_accept_empty_content() {
    let nested = |depth: usize| {
        let mut inner = String::from(r#"<xs:element name="a" type="xs:string"/>"#);
        for _ in 0..depth {
            inner = format!(r#"<xs:sequence minOccurs="0" maxOccurs="20">{inner}</xs:sequence>"#);
        }
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="v"><xs:complexType><xs:sequence>{inner}</xs:sequence></xs:complexType></xs:element></xs:schema>"#
        )
    };
    for depth in [3, 4] {
        let result = crate::support::compile_and_validate(nested(depth), "<v/>", |_| None);
        assert!(result.is_ok(), "depth {depth}: {result:?}");
    }
}

#[test]
fn ordinary_upa_violations_are_detected() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="v"><xs:complexType><xs:sequence>
      <xs:element name="a" minOccurs="0"/><xs:element name="a"/>
    </xs:sequence></xs:complexType></xs:element></xs:schema>"#;
    let result = crate::support::compile_str(xsd, |_| None);
    assert!(result.is_err(), "UPA violation must still be reported");
}

// ---------------------------------------------------------------------------
// Nested-union validation is not exponential
// ---------------------------------------------------------------------------

fn nested_union_schema(levels: usize) -> String {
    let mut xsd = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="u0"><xs:restriction base="xs:int"/></xs:simpleType>"#,
    );
    for i in 1..=levels {
        let _ = write!(
            xsd,
            r#"<xs:simpleType name="u{i}"><xs:union memberTypes="u{} u{}"/></xs:simpleType>"#,
            i - 1,
            i - 1
        );
    }
    let _ = write!(
        xsd,
        r#"<xs:element name="v" type="u{levels}"/></xs:schema>"#
    );
    xsd
}

#[test]
fn nested_union_rejects_nonmember_values() {
    // A union of unions is a DAG; a memo keyed on the (type, value) pair keeps every path through
    // it from being re-validated, so validation stays polynomial in the number of union levels.
    assert_nested_union_result("<v>abc</v>", false);
}

#[test]
fn nested_union_accepts_a_member_value() {
    assert_nested_union_result("<v>42</v>", true);
}

fn assert_nested_union_result(xml: &str, valid: bool) {
    let document = Document::parse(StringEventReader::from_str(xml)).expect("instance");
    let schema = compile_str(nested_union_schema(88), |_| None).expect("88-level union schema");
    let report = schema.validate(&document).expect("assessment completes");
    assert_eq!(report.is_valid(), valid, "{xml}: {:?}", report.findings());
}

// ---------------------------------------------------------------------------
// keyref/identity-constraint resolution is indexed, not a full-schema rescan per reference
// ---------------------------------------------------------------------------

#[test]
fn compact_keyrefs_compile_and_resolve() {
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

    let source = schema_with_keyrefs(8);
    let compiled = compile_str(&source, |_| None).unwrap();
    let xml = |missing| {
        let mut xml = String::from("<root>");
        for i in 0..8 {
            if missing && i == 7 {
                write!(xml, "<e{i}/>").unwrap();
            } else {
                write!(xml, r#"<e{i} a="v{i}"/>"#).unwrap();
            }
        }
        xml.push_str("</root>");
        xml
    };
    for missing in [false, true] {
        let xml = xml(missing);
        let instance = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let report = compiled.validate(&instance).unwrap();
        assert_eq!(report.is_valid(), !missing);
        if missing {
            assert!(report.findings().iter().any(|finding| {
                finding.category() == ValidationErrorCategory::IdentityConstraint
            }));
        }
    }
}

// ---------------------------------------------------------------------------
// keyref matching is not a linear scan of the key table per tuple
// ---------------------------------------------------------------------------

#[test]
fn compact_keyref_indexes_accept_references_and_reject_missing_keys() {
    const N: usize = 16;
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
    let result = crate::support::compile_and_validate(XSD, &xml, |_| None);
    assert!(result.is_ok(), "{result:?}");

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

// ---------------------------------------------------------------------------
// Schema inference is not quadratic in an element's child count
// ---------------------------------------------------------------------------

#[test]
fn inference_preserves_names_in_a_compact_wide_document() {
    const N: usize = 16;
    let mut xml = String::from("<root>");
    for i in 0..N {
        let _ = write!(xml, "<e{i}>t</e{i}>");
    }
    xml.push_str("</root>");
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).expect("wide document");
    let xsd = xsd::infer(&doc).expect("inference should succeed");
    for i in 0..N {
        assert!(xsd.contains(&format!(r#"name="e{i}""#)), "{xsd}");
    }
    assert!(
        compile_str(&xsd, |_| None)
            .unwrap()
            .validate(&doc)
            .unwrap()
            .is_valid()
    );
}

// ---------------------------------------------------------------------------------------------
// Model-group nesting: the boundary itself, in literals.
// ---------------------------------------------------------------------------------------------

/// A schema whose `r` element's content model is `depth` nested `xs:sequence`s wrapping one
/// required element, so an instance omitting that element is invalid exactly as long as the
/// innermost particle survives parsing.
fn nested_group_schema(depth: usize) -> String {
    let mut s = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType>"#,
    );
    for _ in 0..depth {
        s.push_str("<xs:sequence>");
    }
    s.push_str(r#"<xs:element name="deep" type="xs:string"/>"#);
    for _ in 0..depth {
        s.push_str("</xs:sequence>");
    }
    s.push_str("</xs:complexType></xs:element></xs:schema>");
    s
}

/// The last accepted model-group depth must still enforce its innermost particle.
#[test]
fn last_accepted_model_group_nesting_enforces_its_content() {
    assert!(
        crate::support::compile_and_validate(nested_group_schema(101), "<r/>", |_| None)
            .is_err_and(crate::support::is_invalid_instance),
        "the deepest accepted model group lost its particle, so a missing child went unnoticed"
    );
    assert!(
        crate::support::compile_and_validate(
            nested_group_schema(101),
            "<r><deep>x</deep></r>",
            |_| None
        )
        .is_ok()
    );
}

#[test]
fn model_group_nesting_past_the_cap_rejects_compilation() {
    assert!(matches!(
        crate::support::compile_str(nested_group_schema(102), |_| None),
        Err(CompilationError::ResourceLimit {
            resource: CompilationResource::CompositorDepth,
            limit: 100,
            ..
        })
    ));
}

#[test]
fn model_group_reference_chains_enforce_the_depth_limit() {
    for depth in [101, 102] {
        let mut schema = String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
        for index in 0..depth {
            write!(schema, r#"<xs:group name="g{index}"><xs:sequence>"#).unwrap();
            if index + 1 == depth {
                schema.push_str(r#"<xs:element name="deep" type="xs:string"/>"#);
            } else {
                write!(schema, r#"<xs:group ref="g{}"/>"#, index + 1).unwrap();
            }
            schema.push_str("</xs:sequence></xs:group>");
        }
        schema.push_str(r#"<xs:element name="r"><xs:complexType><xs:group ref="g0"/></xs:complexType></xs:element></xs:schema>"#);
        let result = crate::support::compile_str(&schema, |_| None);
        if depth == 102 {
            assert!(matches!(
                result,
                Err(CompilationError::ResourceLimit {
                    resource: CompilationResource::CompositorDepth,
                    limit: 100,
                    ..
                })
            ));
        } else {
            let compiled = result.unwrap();
            for (xml, valid) in [("<r/>", false), ("<r><deep>x</deep></r>", true)] {
                let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
                assert_eq!(
                    compiled.validate(&doc).unwrap().into_result().is_ok(),
                    valid
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The substitution-group walk's derivation depth cap, in literals.
// ---------------------------------------------------------------------------------------------

/// A schema with a `chain`-long `substitutionGroup` affiliation chain `e{chain} → … → e0`, and a
/// complex type `D` restricting `B` by replacing `B`'s `ref="e0"` with `ref="{member}"`.
///
/// Whether `D` is a legal restriction is decided by Particle Valid (Restriction) asking whether
/// `member` substitutes for `e0` — which walks the affiliation chain one recursion level per link.
fn substitution_chain_schema(chain: usize, member: &str) -> String {
    let mut s = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e0" type="xs:string"/>"#,
    );
    for i in 1..=chain {
        let _ = write!(
            s,
            r#"<xs:element name="e{i}" type="xs:string" substitutionGroup="e{}"/>"#,
            i - 1
        );
    }
    s.push_str(r#"<xs:element name="unrelated" type="xs:string"/>"#);
    let _ = write!(
        s,
        r#"<xs:complexType name="B"><xs:sequence><xs:element ref="e0"/></xs:sequence></xs:complexType>
           <xs:complexType name="D"><xs:complexContent><xs:restriction base="B">
             <xs:sequence><xs:element ref="{member}"/></xs:sequence>
           </xs:restriction></xs:complexContent></xs:complexType>
           <xs:element name="r" type="D"/></xs:schema>"#
    );
    s
}

/// A substitution restriction remains valid beyond the former 40-level walk limit.
#[test]
fn deepest_followed_substitution_chain_validates_the_restriction() {
    assert!(
        crate::support::compile_str(substitution_chain_schema(41, "e41"), |_| None).is_ok(),
        "a legal restriction by substitution was refused: the affiliation chain was not walked to \
         the documented depth"
    );

    // An unrelated element proves restriction-by-substitution is not accepted indiscriminately.
    let err = crate::support::compile_str(substitution_chain_schema(41, "unrelated"), |_| None)
        .expect_err("an element outside the substitution group cannot restrict the base");
    assert!(
        format!("{err}").contains("not a valid restriction of the base type"),
        "refused for the wrong reason: {err}"
    );
}

#[test]
fn substitution_chain_beyond_the_former_cutoff_remains_valid() {
    let schema = substitution_chain_schema(65, "e65");
    crate::support::ok(&schema, "<r><e65>text</e65></r>");
    crate::support::bad(&schema, "<r><unrelated>text</unrelated></r>");
}

#[test]
fn restriction_substitution_checks_over_a_long_chain_stay_linear() {
    const CHAIN: usize = 250;
    const DERIVED: usize = 100;
    let mut s = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e0" type="xs:string"/>"#,
    );
    for i in 1..=CHAIN {
        let _ = write!(
            s,
            r#"<xs:element name="e{i}" type="xs:string" substitutionGroup="e{}"/>"#,
            i - 1
        );
    }
    s.push_str(r#"<xs:complexType name="B"><xs:all>"#);
    for i in 0..DERIVED - 1 {
        let _ = write!(
            s,
            r#"<xs:element name="x{i}" type="xs:string" minOccurs="0"/>"#
        );
    }
    s.push_str(
        r#"<xs:element ref="e0" minOccurs="0" maxOccurs="unbounded"/></xs:all></xs:complexType>"#,
    );
    s.push_str(r#"<xs:complexType name="D"><xs:complexContent><xs:restriction base="B"><xs:all>"#);
    for i in CHAIN - DERIVED + 1..=CHAIN {
        let _ = write!(
            s,
            r#"<xs:element name="e{i}" type="xs:string" minOccurs="0"/>"#
        );
    }
    s.push_str("</xs:all></xs:restriction></xs:complexContent></xs:complexType></xs:schema>");
    // Walking the chain afresh for every derived member would charge about
    // DERIVED * (CHAIN - DERIVED / 2) expansions.
    let options = SchemaOptions::default()
        .with_version(SchemaVersion::Xsd11)
        .with_max_component_expansions(12 * CHAIN);
    let result = crate::support::compile_str_with_options(&s, |_| None, &options);
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn xsd11_all_restriction_keeps_name_indexing_and_missing_member_checks() {
    const ELEMENTS: usize = 8;
    let schema = |last: &str| {
        let mut source = String::from(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="B"><xs:all>"#,
        );
        for i in 0..ELEMENTS {
            write!(source, r#"<xs:element name="e{i}" type="xs:string"/>"#).unwrap();
        }
        source.push_str(
            r#"</xs:all></xs:complexType><xs:complexType name="D"><xs:complexContent><xs:restriction base="B"><xs:all>"#,
        );
        // Name indexing has no size threshold; reverse order rules out positional matching.
        for i in (1..ELEMENTS).rev() {
            write!(source, r#"<xs:element name="e{i}" type="xs:string"/>"#).unwrap();
        }
        write!(source, r#"<xs:element name="{last}" type="xs:string"/>"#).unwrap();
        source.push_str(
            "</xs:all></xs:restriction></xs:complexContent></xs:complexType></xs:schema>",
        );
        source
    };
    let valid = schema("e0");
    let charge = compilation_expansion_work(&valid);
    assert!(charge >= ELEMENTS);
    let options = SchemaOptions::default()
        .with_version(SchemaVersion::Xsd11)
        .with_max_component_expansions(charge);
    crate::support::compile_str_with_options(&valid, |_| None, &options).unwrap();
    assert_component_expansion_limit(
        &crate::support::compile_str_with_options(
            &valid,
            |_| None,
            &options.clone().with_max_component_expansions(charge - 1),
        )
        .unwrap_err(),
        charge - 1,
    );
    let error = crate::support::compile_str_with_options(
        schema("extra"),
        |_| None,
        &options.with_max_component_expansions(charge * 2),
    )
    .expect_err("a derived element absent from the base is not a restriction");
    assert!(
        error
            .to_string()
            .contains("not a valid restriction of the base type"),
        "{error}"
    );
}

fn compilation_expansion_work(source: &str) -> usize {
    let work = crate::work_budget::exact_work(20_000, |limit| {
        let limit = usize::try_from(limit).unwrap();
        let result = crate::support::compile_str_with_options(
            source,
            |_| None,
            &SchemaOptions::default()
                .with_version(SchemaVersion::Xsd11)
                .with_max_component_expansions(limit),
        );
        match result {
            Ok(_) => true,
            Err(error) => {
                assert_component_expansion_limit(&error, limit);
                false
            }
        }
    });
    usize::try_from(work).unwrap()
}

fn assert_component_expansion_limit(error: &CompilationError, expected: usize) {
    assert!(
        matches!(
            error,
            CompilationError::ResourceLimit {
                resource: CompilationResource::ComponentExpansions,
                limit,
                ..
            } if *limit == expected
        ),
        "{error:?}"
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
fn substitution_particles_charge_each_closure_to_the_compile_allowance() {
    let work = |members, particles| {
        compilation_expansion_work(&flat_substitution_group_schema(members, particles))
    };
    let (small_one, small_four) = (work(2, 1), work(2, 4));
    let (large_one, large_four) = (work(8, 1), work(8, 4));
    assert!(
        large_four - large_one >= small_four - small_one + (8 - 2) * (4 - 1),
        "each added particle must charge every added substitution member"
    );
    let source = flat_substitution_group_schema(8, 4);
    let options = SchemaOptions::default()
        .with_version(SchemaVersion::Xsd11)
        .with_max_component_expansions(large_four);
    let schema = crate::support::compile_str_with_options(&source, |_| None, &options).unwrap();
    for (xml, valid) in [("<t0><m7>ok</m7><z/></t0>", true), ("<t0><z/></t0>", false)] {
        let instance = Document::parse(StringEventReader::from_str(xml)).unwrap();
        assert_eq!(schema.validate(&instance).unwrap().is_valid(), valid);
    }
    assert_component_expansion_limit(
        &crate::support::compile_str_with_options(
            source,
            |_| None,
            &options.with_max_component_expansions(large_four - 1),
        )
        .unwrap_err(),
        large_four - 1,
    );
}

#[test]
fn content_model_diagnostics_charge_small_substitution_closures_exactly() {
    let instance = Document::parse(StringEventReader::from_str("<t0><z/></t0>")).unwrap();
    let work = |members| {
        let source = flat_substitution_group_schema(members, 1);
        let charge = crate::work_budget::exact_work(10_000, |limit| {
            let schema = compile_str(&source, |_| None)
                .unwrap()
                .with_max_validation_work(limit);
            match schema.validate(&instance) {
                Ok(report) => {
                    assert!(!report.is_valid());
                    assert_ne!(report.findings().len(), 0);
                    assert!(report.findings().iter().all(|finding| {
                        finding.category() == ValidationErrorCategory::ContentModel
                    }));
                    true
                }
                Err(error) => {
                    assert_eq!(error.category(), ErrorCategory::ResourceLimit);
                    assert!(error.to_string().contains("validation work limit exceeded"));
                    false
                }
            }
        });
        let schema = compile_str(&source, |_| None)
            .unwrap()
            .with_max_validation_work(charge - 1);
        let error = schema.validate(&instance).unwrap_err();
        assert_eq!(error.category(), ErrorCategory::ResourceLimit);
        assert!(error.to_string().contains("validation work limit exceeded"));
        charge
    };
    let (small, large) = (work(1), work(8));
    assert!(
        large >= small + 7,
        "the diagnostic must charge the extra closure members"
    );
}

// ---------------------------------------------------------------------------
// Instance depth, character-class size, and reference-walk stack limits
// ---------------------------------------------------------------------------

#[test]
fn deeply_nested_instance_is_rejected_not_stack_overflowed() {
    // Security (SECURITY.md, stack exhaustion): a deeply nested instance must fail gracefully via
    // the reader's `max_depth` guard rather than driving the recursive validator off the native
    // stack. The reader rejects the document during (iterative) parsing, so validation never
    // recurses deeply — this runs safely even on a small test-thread stack.
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="a"><xs:complexType mixed="true"><xs:sequence>
    <xs:element ref="a" minOccurs="0"/></xs:sequence></xs:complexType></xs:element>
</xs:schema>"#;
    let mut xml = String::new();
    for _ in 0..5000 {
        xml.push_str("<a>");
    }
    xml.push('x');
    for _ in 0..5000 {
        xml.push_str("</a>");
    }
    assert!(
        matches!(
            compile_and_validate(schema, &xml, |_| None),
            Err(crate::support::TestXsdError::Parse(_))
        ),
        "a 5000-deep instance must be rejected, not overflow the stack"
    );
}

/// The validator's own depth cap exists for the case the reader cannot guard: a `Document` built
/// programmatically, which never went through `max_depth`. Nothing reached that guard from a
/// public entry point — string-taking validation is stopped by the reader first, as the test
/// above notes — so the cap was pinned only by an internal test that set the depth field to the
/// constant's own symbol and could not observe the constant changing.
///
/// Depths are literals on either side of the boundary. A document 1023 elements deep must
/// validate; one 1025 deep must be refused with the depth message rather than overflowing the
/// stack.
#[test]
fn externally_built_deep_document_meets_the_validator_depth_cap() {
    fn nested(levels: usize) -> SourceDocument<crate::tiny_document::TinyDocument> {
        crate::tiny_document::TinyDocument::chain("a", levels)
    }

    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="a"><xs:complexType><xs:sequence>
    <xs:element ref="a" minOccurs="0"/></xs:sequence></xs:complexType></xs:element>
</xs:schema>"#;

    // Run on a thread with an explicit stack, since the cap is calibrated against a standard
    // main-thread stack and a test thread's default is a quarter of that.
    let handle = Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            let schema = crate::support::compile_str(schema, |_| None).unwrap();
            let shallow = nested(1023);
            assert!(
                schema
                    .validate(&shallow)
                    .expect("assessment completed")
                    .into_result()
                    .is_ok(),
                "a 1023-deep instance is within the validator's cap and must validate"
            );

            let deep = nested(1025);
            let errors = schema.validate(&deep).expect_err(
                "a 1025-deep instance must be refused by the validator's own depth cap",
            );
            assert_eq!(errors.category(), ErrorCategory::ResourceLimit);
            assert!(
                errors.to_string().contains("maximum element nesting depth"),
                "refused for the wrong reason: {errors:?}"
            );
        })
        .expect("spawning the deep-validation thread must succeed");
    handle
        .join()
        .expect("validating a deep document must not abort the process");
}

/// Validate `xml` through an event session, returning the first operational error or the report.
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

/// Assert that `error` is an operational resource failure with no ordinary value finding.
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

#[test]
fn large_late_matching_unicode_character_classes_fail_closed() {
    let pattern = format!("[{}λ]+", "a".repeat(4096));
    let xsd = wrap_in_schema(&format!(
        r#"<xs:element name="r"><xs:simpleType><xs:restriction base="xs:string">
        <xs:pattern value="{pattern}"/></xs:restriction></xs:simpleType></xs:element>"#
    ));
    let compiled = compile_str(&xsd, |_| None).unwrap();
    compiled
        .validate(&ReadOnlyDocument::parse(StringEventReader::from_str("<r>λ</r>")).unwrap())
        .expect("assessment completed")
        .into_result()
        .unwrap();
    let xml = format!("<r>{}</r>", "λ".repeat(5000));
    let instance = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
    assert_pattern_resource_limit(
        compiled
            .validate(&instance)
            .expect_err("an exhausted pattern match is a resource failure"),
    );
    let checked = crate::support::compile_streaming_str(&xsd, |_| None).unwrap();
    assert_pattern_resource_limit(
        validate_events_str(&checked, &xml)
            .expect_err("an exhausted pattern match is a resource failure"),
    );
    // Above the validation allowance, the per-value step cap still fails closed.
    let generous = compile_str(&xsd, |_| None)
        .unwrap()
        .with_max_validation_work(u64::MAX);
    assert_pattern_resource_limit(
        generous
            .validate(&instance)
            .expect_err("the per-value step cap is a resource failure"),
    );
}

#[test]
fn exhausted_union_member_cannot_fall_through_under_a_small_allowance() {
    let pattern = format!("[{}λ]+", "a".repeat(32));
    let xsd = wrap_in_schema(&format!(
        r#"<xs:simpleType name="Costly"><xs:restriction base="xs:string">
          <xs:pattern value="{pattern}"/></xs:restriction></xs:simpleType>
        <xs:element name="r"><xs:simpleType>
          <xs:union memberTypes="Costly xs:string"/></xs:simpleType></xs:element>"#
    ));
    let xml = format!("<r>{}</r>", "λ".repeat(20));
    let instance = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let compiled = compile_str(&xsd, |_| None)
        .unwrap()
        .with_max_validation_work(256);
    assert_pattern_resource_limit(
        compiled
            .validate_psvi(&instance)
            .expect_err("exhaustion must not select xs:string"),
    );
    let small = Document::parse(StringEventReader::from_str("<r>b</r>")).unwrap();
    assert!(compiled.validate(&small).unwrap().is_valid());
    assert!(
        compiled
            .with_max_validation_work(10_000)
            .validate_psvi(&instance)
            .unwrap()
            .is_valid()
    );
}

#[test]
fn pattern_values_and_attributes_share_compact_dom_and_streaming_allowances() {
    let xsd = wrap_in_schema(
        r#"<xs:element name="r"><xs:complexType><xs:sequence>
          <xs:element name="v" maxOccurs="unbounded"><xs:simpleType>
            <xs:restriction base="xs:string"><xs:pattern value="(a?){16}"/></xs:restriction>
          </xs:simpleType></xs:element>
        </xs:sequence><xs:attribute name="k"><xs:simpleType>
          <xs:restriction base="xs:string"><xs:pattern value="(a?){16}"/></xs:restriction>
        </xs:simpleType></xs:attribute></xs:complexType></xs:element>"#,
    );
    let xml = |count| format!("<r k='aaaa'>{}</r>", "<v>aaaa</v>".repeat(count));
    let one_xml = xml(1);
    let three_xml = xml(3);
    let one = Document::parse(StringEventReader::from_str(&one_xml)).unwrap();
    let three = Document::parse(StringEventReader::from_str(&three_xml)).unwrap();
    let dom_charge = crate::work_budget::exact_work(10_000, |limit| {
        compile_str(&xsd, |_| None)
            .unwrap()
            .with_max_validation_work(limit)
            .validate(&one)
            .is_ok_and(|report| report.is_valid())
    });
    assert!(
        dom_charge > 100,
        "pattern steps must be charged beyond the short XML itself"
    );
    let dom = compile_str(&xsd, |_| None)
        .unwrap()
        .with_max_validation_work(dom_charge);
    assert!(dom.validate(&one).unwrap().is_valid());
    assert_pattern_resource_limit(dom.validate(&three).unwrap_err());
    assert_pattern_resource_limit(
        dom.with_max_validation_work(dom_charge - 1)
            .validate(&one)
            .unwrap_err(),
    );
    assert!(
        compile_str(&xsd, |_| None)
            .unwrap()
            .with_max_validation_work(10_000)
            .validate(&three)
            .unwrap()
            .is_valid()
    );

    let streaming_charge = crate::work_budget::exact_work(10_000, |limit| {
        let schema = crate::support::compile_streaming_str(&xsd, |_| None)
            .unwrap()
            .with_max_validation_work(limit);
        validate_events_str(&schema, &one_xml).is_ok_and(|report| report.is_valid())
    });
    assert!(
        streaming_charge > 100,
        "streamed pattern steps must also be charged"
    );
    let streaming = crate::support::compile_streaming_str(&xsd, |_| None)
        .unwrap()
        .with_max_validation_work(streaming_charge);
    assert!(
        validate_events_str(&streaming, &one_xml)
            .unwrap()
            .is_valid()
    );
    assert_pattern_resource_limit(validate_events_str(&streaming, &three_xml).unwrap_err());
    assert_pattern_resource_limit(
        validate_events_str(
            &streaming.with_max_validation_work(streaming_charge - 1),
            &one_xml,
        )
        .unwrap_err(),
    );
    let streaming = crate::support::compile_streaming_str(&xsd, |_| None)
        .unwrap()
        .with_max_validation_work(10_000);
    assert!(
        validate_events_str(&streaming, &three_xml)
            .unwrap()
            .is_valid()
    );
}

#[test]
fn identical_compact_pattern_alternatives_are_charged_once() {
    let xsd = |count| {
        wrap_in_schema(&format!(
            r#"<xs:element name="v"><xs:simpleType><xs:restriction base="xs:string">{}
            </xs:restriction></xs:simpleType></xs:element>"#,
            r#"<xs:pattern value="(a?){16}"/>"#.repeat(count)
        ))
    };
    let instance = Document::parse(StringEventReader::from_str("<v>aaaaaaaab</v>")).unwrap();
    let single = xsd(1);
    let charge = crate::work_budget::exact_work(10_000, |limit| {
        let schema = compile_str(&single, |_| None)
            .unwrap()
            .with_max_validation_work(limit);
        match schema.validate(&instance) {
            Ok(report) => {
                assert!(!report.is_valid());
                assert!(report.findings().iter().any(|finding| {
                    finding.category() == ValidationErrorCategory::Value
                        && finding.message().contains("pattern")
                }));
                true
            }
            Err(error) => {
                assert_pattern_resource_limit(error);
                false
            }
        }
    });
    let repeated = compile_str(xsd(4), |_| None)
        .unwrap()
        .with_max_validation_work(charge);
    assert!(
        charge > 100,
        "even one alternative must charge its matching steps"
    );
    let report = repeated
        .validate(&instance)
        .expect("four copies cost only one match");
    assert!(!report.is_valid());
    assert!(report.findings().iter().any(|finding| {
        finding.category() == ValidationErrorCategory::Value
            && finding.message().contains("pattern")
    }));
    assert_pattern_resource_limit(
        repeated
            .with_max_validation_work(charge - 1)
            .validate(&instance)
            .unwrap_err(),
    );
}

#[test]
fn a_streamed_attribute_pattern_reports_exhausted_work_as_a_resource_limit() {
    let xsd = wrap_in_schema(
        r#"<xs:element name="r"><xs:complexType><xs:attribute name="k"><xs:simpleType>
          <xs:restriction base="xs:string"><xs:pattern value="(a?){49000}"/></xs:restriction>
        </xs:simpleType></xs:attribute></xs:complexType></xs:element>"#,
    );
    let streaming = crate::support::compile_streaming_str(&xsd, |_| None)
        .unwrap()
        .with_max_validation_work(10_000);
    let error = validate_events_str(&streaming, "<r k='aaaa'/>")
        .expect_err("the attribute pattern must exhaust the streaming work");
    let AssessmentError::Processing(findings) = &error else {
        panic!("expected validation-work abort, got {error:?}");
    };
    assert_eq!(findings.len(), 1);
    assert_eq!(
        findings.iter().next().unwrap().message(),
        "XSD validation work limit exceeded"
    );
    assert_pattern_resource_limit(error);
}

#[test]
fn one_streamed_pattern_value_stops_at_its_own_step_cap() {
    // One value gets 20 million steps. About 90 characters against `(a?){49000}` exceed that,
    // even when the validation work allowance has no limit.
    let xsd = wrap_in_schema(
        r#"<xs:element name="v"><xs:simpleType>
          <xs:restriction base="xs:string"><xs:pattern value="(a?){49000}"/></xs:restriction>
        </xs:simpleType></xs:element>"#,
    );
    let streaming = crate::support::compile_streaming_str(&xsd, |_| None)
        .unwrap()
        .with_max_validation_work(u64::MAX);
    let error = validate_events_str(&streaming, &format!("<v>{}</v>", "a".repeat(120)))
        .expect_err("one long value must exhaust its own step cap");
    let AssessmentError::Processing(findings) = &error else {
        panic!("expected an operational validation failure, got {error:?}");
    };
    assert_eq!(findings.len(), 1);
    assert_eq!(
        findings.iter().next().unwrap().message(),
        "XSD pattern matching step limit exceeded"
    );
    assert_pattern_resource_limit(error);
}

#[test]
fn compile_time_value_constraints_share_one_pattern_work_allowance() {
    let schema = |count: usize| {
        let mut elements = String::new();
        for index in 0..count {
            write!(
                elements,
                r#"<xs:element name="e{index}" type="P" default="{}"/>"#,
                "a".repeat(10)
            )
            .unwrap();
        }
        wrap_in_schema(&format!(
            r#"<xs:simpleType name="P"><xs:restriction base="xs:string">
              <xs:pattern value="(a?){{49000}}"/></xs:restriction></xs:simpleType>{elements}"#
        ))
    };
    compile_str(schema(1), |_| None).expect("one default fits the compile-time allowance");
    let error = compile_str(schema(4), |_| None)
        .expect_err("summed default-value pattern steps must exhaust the compile-time allowance");
    assert!(error.to_string().contains("work limit"), "{error}");
}

#[test]
fn large_late_matching_ascii_classes_use_bounded_constant_lookup() {
    let pattern = format!("[{}z]+", "a".repeat(4096));
    let xsd = wrap_in_schema(&format!(
        r#"<xs:element name="r"><xs:simpleType><xs:restriction base="xs:string">
        <xs:pattern value="{pattern}"/></xs:restriction></xs:simpleType></xs:element>"#
    ));
    let xml = format!("<r>{}</r>", "z".repeat(5000));
    let compiled = compile_str(&xsd, |_| None).unwrap();
    compiled
        .validate(&ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap())
        .expect("assessment completes")
        .into_result()
        .expect("ASCII membership no longer scans every class item");
    let checked = crate::support::compile_streaming_str(&xsd, |_| None).unwrap();
    let mut reader = StringEventReader::from_str(&xml);
    let mut session = checked.validate_events();
    while let Some(event) = reader.next_event().transpose().unwrap() {
        session.push(&event).expect("event assessment completes");
    }
    assert!(session.finish().unwrap().is_valid());
}

#[cfg(feature = "std")]
#[test]
fn graph_and_inference_walks_do_not_consume_reference_depth_stack() {
    const CHILD: &str = "EXEMEL_XSD_GRAPH_CHILD";
    if env::var_os(CHILD).is_none() {
        let status = process::Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "robustness::graph_and_inference_walks_do_not_consume_reference_depth_stack",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(
            status.success(),
            "isolated graph regression failed: {status}"
        );
        return;
    }
    Builder::new().stack_size(4 * 1024 * 1024).spawn(|| {
        for cyclic in [false, true] {
            let mut body = String::new();
            for i in 0..600 {
                let next = i + 1;
                let head = if next < 600 { format!("e{next}") } else { "e0".to_owned() };
                let reference = if next < 600 || cyclic { format!(r#" substitutionGroup="{head}""#) } else { String::new() };
                write!(body, r#"<xs:element name="e{i}" type="xs:string"{reference}/>"#).unwrap();
                let reference = if next < 600 || cyclic { format!(r#"<xs:group ref="g{}"/>"#, next % 600) } else { String::new() };
                write!(body, r#"<xs:group name="g{i}"><xs:sequence>{reference}</xs:sequence></xs:group>"#).unwrap();
                let reference = if next < 600 || cyclic { format!(r#"<xs:attributeGroup ref="a{}"/>"#, next % 600) } else { r#"<xs:attribute name="id" type="xs:ID"/>"#.to_owned() };
                write!(body, r#"<xs:attributeGroup name="a{i}">{reference}</xs:attributeGroup>"#).unwrap();
            }
            let options = SchemaOptions::default().with_version(SchemaVersion::Xsd10);
            let result = crate::support::compile_str_with_options(wrap_in_schema(&body), |_| None, &options);
            if cyclic {
                let error = result.unwrap_err().to_string();
                assert!(error.contains("cyclic substitution group"), "{error}");
                assert!(error.contains("circular xs:group"), "{error}");
                assert!(error.contains("circular xs:attributeGroup"), "{error}");
            } else {
                result.unwrap();
            }
            for i in 0..210 {
                let base = if i == 209 { "xs:string".to_owned() } else { format!("t{}", i + 1) };
                write!(body, r#"<xs:simpleType name="t{i}"><xs:restriction base="{base}"/></xs:simpleType>"#).unwrap();
            }
            let error = crate::support::compile_str_with_options(wrap_in_schema(&body), |_| None, &options).unwrap_err();
            assert!(matches!(error, CompilationError::ResourceLimit {
                resource: CompilationResource::TypeDerivationDepth, ..
            }), "{error}");
        }
        let doc = crate::tiny_document::TinyDocument::chain("r", 4096);
        let draft = infer(&doc).unwrap();
        assert!(draft.contains(r#"<xs:element name="r">"#));
        compile_str(draft, |_| None).unwrap();
    }).unwrap().join().unwrap();
}

/// Compiles `main` under every component-expansion budget from zero up, and checks that each
/// budget too small for the schema fails with its own resource limit and that the first large
/// enough one gives the unlimited result.
fn assert_every_expansion_budget_fails_closed(
    main: &str,
    documents: &[(&str, &str)],
    version: SchemaVersion,
) {
    let resolver = |location: &str| {
        documents
            .iter()
            .find(|(known, _)| *known == location)
            .map(|(_, text)| (*text).to_owned())
    };
    let options = SchemaOptions::default().with_version(version);
    let unlimited = crate::support::compile_str_with_options(main, resolver, &options)
        .map(|_| ())
        .map_err(|error| error.to_string());
    for budget in 0..20_000 {
        match crate::support::compile_str_with_options(
            main,
            resolver,
            &options.clone().with_max_component_expansions(budget),
        ) {
            Err(CompilationError::ResourceLimit {
                resource: CompilationResource::ComponentExpansions,
                limit,
                ..
            }) => assert_eq!(limit, budget),
            other => {
                assert_eq!(
                    other.map(|_| ()).map_err(|error| error.to_string()),
                    unlimited,
                    "budget {budget}"
                );
                return;
            }
        }
    }
    panic!("no budget below 20000 admits the schema");
}

#[test]
fn global_attributes_and_simple_types_fail_closed_under_every_expansion_budget() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:attribute name="ga" type="xs:int"/>
      <xs:attribute name="gb" type="xs:string"/>
      <xs:simpleType name="Small"><xs:restriction base="xs:int">
        <xs:minInclusive value="0"/><xs:maxInclusive value="9"/><xs:pattern value="\d"/>
      </xs:restriction></xs:simpleType>
      <xs:simpleType name="Smaller"><xs:restriction base="Small"><xs:maxInclusive value="5"/></xs:restriction></xs:simpleType>
      <xs:simpleType name="Either"><xs:union memberTypes="Smaller xs:boolean"/></xs:simpleType>
      <xs:simpleType name="Many"><xs:list itemType="Smaller"/></xs:simpleType>
      <xs:element name="v" type="Many"/>
    </xs:schema>"#;
    assert_every_expansion_budget_fails_closed(main, &[], SchemaVersion::Xsd11);
}

const EXPANSION_SWEEP_BASE: &str = r#"<xs:complexType name="Base">
        <xs:sequence>
          <xs:element name="x" type="xs:int" minOccurs="0"/>
          <xs:sequence minOccurs="0"><xs:element name="y" type="xs:int"/></xs:sequence>
        </xs:sequence>
        <xs:attribute name="a" type="xs:int"/>
        <xs:attribute name="b" type="xs:string"/>
        <xs:assert test="true()"/>
      </xs:complexType>"#;

#[test]
fn chained_complex_restrictions_fail_closed_under_every_expansion_budget() {
    let main = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="Small"><xs:restriction base="xs:int"><xs:maxInclusive value="9"/></xs:restriction></xs:simpleType>
      <xs:simpleType name="Smaller"><xs:restriction base="Small"><xs:maxInclusive value="5"/></xs:restriction></xs:simpleType>
      {EXPANSION_SWEEP_BASE}
      <xs:complexType name="Narrow"><xs:complexContent><xs:restriction base="Base">
        <xs:sequence><xs:element name="x" type="xs:int" minOccurs="0"/></xs:sequence>
        <xs:attribute name="a" type="Small"/>
      </xs:restriction></xs:complexContent></xs:complexType>
      <xs:complexType name="Narrower"><xs:complexContent><xs:restriction base="Narrow">
        <xs:sequence><xs:element name="x" type="xs:int" minOccurs="0"/></xs:sequence>
        <xs:attribute name="a" type="Smaller"/>
      </xs:restriction></xs:complexContent></xs:complexType>
    </xs:schema>"#
    );
    assert_every_expansion_budget_fails_closed(&main, &[], SchemaVersion::Xsd11);
}

#[test]
fn extended_and_inline_restricted_types_fail_closed_under_every_expansion_budget() {
    let main = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      {EXPANSION_SWEEP_BASE}
      <xs:complexType name="Wide"><xs:complexContent><xs:extension base="Base">
        <xs:attribute name="c" type="xs:int"/>
      </xs:extension></xs:complexContent></xs:complexType>
      <xs:element name="shared">
        <xs:complexType><xs:complexContent><xs:restriction base="Base">
          <xs:sequence><xs:element name="x" type="xs:int" minOccurs="0"/></xs:sequence>
          <xs:attribute name="b" type="xs:token"/>
        </xs:restriction></xs:complexContent></xs:complexType>
      </xs:element>
    </xs:schema>"#
    );
    assert_every_expansion_budget_fails_closed(&main, &[], SchemaVersion::Xsd11);
}

#[test]
fn substitution_group_restrictions_fail_closed_under_every_expansion_budget() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="h1" type="xs:string"/>
      <xs:element name="h2" type="xs:string"/>
      <xs:element name="m" type="xs:string" substitutionGroup="h1 h2"/>
      <xs:complexType name="Base"><xs:sequence>
        <xs:element ref="h1"/><xs:element ref="h2" minOccurs="0"/>
        <xs:element name="x" type="xs:string" minOccurs="0"/>
      </xs:sequence></xs:complexType>
      <xs:complexType name="Derived"><xs:complexContent><xs:restriction base="Base">
        <xs:sequence><xs:element name="m" type="xs:string"/></xs:sequence>
      </xs:restriction></xs:complexContent></xs:complexType>
      <xs:complexType name="Single"><xs:sequence><xs:element ref="h1"/></xs:sequence></xs:complexType>
      <xs:complexType name="SingleDerived"><xs:complexContent><xs:restriction base="Single">
        <xs:sequence><xs:element name="m" type="xs:string"/></xs:sequence>
      </xs:restriction></xs:complexContent></xs:complexType>
      <xs:complexType name="MemberDerived"><xs:complexContent><xs:restriction base="Single">
        <xs:sequence><xs:element ref="m"/></xs:sequence>
      </xs:restriction></xs:complexContent></xs:complexType>
    </xs:schema>"#;
    assert_every_expansion_budget_fails_closed(main, &[], SchemaVersion::Xsd11);
}

#[test]
fn redefinitions_fail_closed_under_every_expansion_budget() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:redefine schemaLocation="orig.xsd">
        <xs:simpleType name="s"><xs:restriction base="s"><xs:maxLength value="3"/></xs:restriction></xs:simpleType>
        <xs:attributeGroup name="g"><xs:attribute name="a" type="L"/></xs:attributeGroup>
      </xs:redefine>
    </xs:schema>"#;
    let original = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:include schemaLocation="types.xsd"/>
      <xs:include schemaLocation="types.xsd"/>
      <xs:attributeGroup name="g"><xs:attribute name="a" type="U"/></xs:attributeGroup>
    </xs:schema>"#;
    let types = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="s"><xs:restriction base="xs:string"/></xs:simpleType>
      <xs:simpleType name="U"><xs:union memberTypes="xs:int xs:boolean"/></xs:simpleType>
      <xs:simpleType name="L"><xs:list itemType="xs:int"/></xs:simpleType>
    </xs:schema>"#;
    assert_every_expansion_budget_fails_closed(
        main,
        &[("orig.xsd", original), ("types.xsd", types)],
        SchemaVersion::Xsd10,
    );
}

#[test]
fn inherited_inline_element_types_fail_closed_under_every_expansion_budget() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="Base"><xs:sequence>
        <xs:element name="inner"><xs:complexType>
          <xs:attribute name="q" type="xs:int"/>
        </xs:complexType></xs:element>
      </xs:sequence></xs:complexType>
      <xs:element name="top"><xs:complexType><xs:complexContent>
        <xs:extension base="Base"/>
      </xs:complexContent></xs:complexType></xs:element>
    </xs:schema>"#;
    assert_every_expansion_budget_fails_closed(main, &[], SchemaVersion::Xsd10);
}
