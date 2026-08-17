//! Property tests for XSD validation, driven by `bolero`.
//!
//! Non-panic is the weakest thing a generated input can establish, so every entry point here
//! also asserts a semantic relation: that a pattern's verdict survives rewrites which cannot
//! change the language it denotes, that a literal pattern accepts exactly its own literal, and
//! that a schema inferred from a navigable document accepts that document.
#![expect(clippy::panic, reason = "test code")]

use crate::support::compile_and_validate;
use crate::xsd_reader::ValidateReader as _;
use bolero::check;
use core::fmt::Write as _;
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd;
use exemel::xsd::AssessmentError;
use exemel::xsd::CompilationError;
use exemel::xsd::ValidationErrorCategory;
use exemel_test_corpus::generate;

/// Whether the XSD `pattern` facet accepted a value, or refused to compile at all.
///
/// The third case has to be distinguished from rejection: an invalid pattern rejects *every*
/// value, which would satisfy any relation phrased over accept/reject alone and quietly turn the
/// generated corpus into a corpus of parse errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Accepted,
    Rejected,
    PatternInvalid,
}

fn pattern_verdict(pattern: &str, value: &str) -> Verdict {
    let schema = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e"><xs:simpleType><xs:restriction base="xs:string"><xs:pattern value="{pattern}"/></xs:restriction></xs:simpleType></xs:element></xs:schema>"#
    );
    let instance = format!("<e>{value}</e>");
    match crate::support::compile_and_validate(&schema, &instance, |_| None) {
        Ok(()) => Verdict::Accepted,
        Err(crate::support::TestXsdError::Schema(error))
            if error.to_string().contains("invalid 'pattern' facet value") =>
        {
            Verdict::PatternInvalid
        }
        Err(_) => Verdict::Rejected,
    }
}

fn generated_pattern(seed: &[u8]) -> String {
    let mut pattern = String::new();
    for byte in seed.iter().take(8) {
        let lower = char::from(b'a' + byte % 26);
        match byte % 4 {
            0 => write!(pattern, "({lower}|{})", lower.to_ascii_uppercase())
                .expect("format into String"),
            1 => write!(pattern, "[{lower}--[{}]]", lower.to_ascii_uppercase())
                .expect("format into String"),
            2 => pattern.push_str(r"\p{Lu}"),
            _ => pattern.push('\u{e9}'),
        }
        let minimum = byte % 3;
        let maximum = minimum + (byte / 4) % 3;
        write!(pattern, "{{{minimum},{maximum}}}").expect("format into String");
    }
    pattern
}

/// Whether `value` can be dropped into element content unchanged.
///
/// A code point that is not an XML 1.0 `Char` cannot be carried by an instance at all: the
/// document holding it does not parse, so every pattern verdict collapses to the same parse
/// failure and says nothing about the regex engine. `char::is_control` already excludes the
/// low ranges; U+FFFE and U+FFFF are the only remaining non-`Char` scalars.
fn usable_as_content(value: &str) -> bool {
    !value.contains(['<', '&'])
        && !value.contains("]]>")
        && !value.chars().any(char::is_control)
        && value.chars().all(is_xml_char)
}

/// Whether `c` is an XML 1.0 `Char` (§2.2). Rust's `char` cannot hold a surrogate, so the only
/// scalars this excludes above the control ranges are U+FFFE and U+FFFF.
fn is_xml_char(c: char) -> bool {
    !matches!(c, '\u{FFFE}' | '\u{FFFF}')
}

/// The XSD `pattern` engine agrees with itself under rewrites that provably preserve the language
/// a regular expression denotes.
///
/// This is the metamorphic half of the pattern property, and it needs no independent regex
/// implementation to act as an oracle — only the observation that `p`, `(p)` and `p|p` accept
/// exactly the same strings, for every `p` that compiles at all. A rewrite that changes any
/// verdict is a bug in grouping, alternation, or XSD pattern anchoring.
#[test]
fn pattern_survives_rewrites_that_preserve_its_language() {
    check!()
        .with_type::<(Vec<u8>, Vec<u8>)>()
        .for_each(|(pattern, value): &(Vec<u8>, Vec<u8>)| {
            const TEXT: [char; 8] = ['a', 'b', 'A', '1', '\u{e9}', '\u{3bb}', '\u{4e2d}', '-'];
            let pattern = generated_pattern(pattern);
            let value: String = value.iter().take(16).map(|byte| TEXT[usize::from(*byte) % TEXT.len()]).collect();
            let base = pattern_verdict(&pattern, &value);
            assert_ne!(base, Verdict::PatternInvalid, "{pattern}");

            for rewritten in [format!("({pattern})"), format!("{pattern}|{pattern}")] {
                assert_eq!(
                    pattern_verdict(&rewritten, &value),
                    base,
                    "pattern {pattern:?} and its rewrite {rewritten:?} disagree on value {value:?}"
                );
            }

            // Alternation only ever widens a language, so an accepted value stays accepted no
            // matter what is offered alongside it.
            if base == Verdict::Accepted {
                assert_eq!(
                    pattern_verdict(&format!("{pattern}|zqx"), &value),
                    Verdict::Accepted,
                    "pattern {pattern:?} accepted {value:?} but lost it once an alternative was added"
                );
            }
        });
}

/// A pattern that is a bare literal accepts that literal and rejects every other string.
///
/// This external oracle complements the self-comparison rewrite property. Values exclude regex
/// metacharacters so the test measures matching rather than escaping.
#[test]
fn literal_pattern_accepts_its_own_literal_and_nothing_else() {
    check!().with_type::<Vec<u8>>().for_each(|raw: &Vec<u8>| {
        let literal: String = raw
            .iter()
            .take(24)
            .map(|byte| char::from(b'a' + byte % 26))
            .collect();
        if literal.is_empty() {
            return;
        }

        assert_eq!(
            pattern_verdict(&literal, &literal),
            Verdict::Accepted,
            "literal pattern {literal:?} rejected itself"
        );

        // XSD patterns are anchored: a proper extension of the literal must not match, which is
        // also what distinguishes a whole-value match from a search.
        for near_miss in [format!("{literal}z"), format!("z{literal}"), String::new()] {
            assert_eq!(
                pattern_verdict(&literal, &near_miss),
                Verdict::Rejected,
                "literal pattern {literal:?} accepted {near_miss:?}"
            );
        }
    });
}

/// A character class and its complement partition the single characters between them.
///
/// Cheap, and independent of the two properties above: it fails both if the engine accepts
/// everything and if it accepts nothing, and it exercises the negated-class path that neither
/// the literal nor the rewrite property reaches.
#[test]
fn character_class_and_its_complement_partition_single_characters() {
    check!().with_type::<char>().for_each(|c: &char| {
        let value = c.to_string();
        if !usable_as_content(&value) {
            return;
        }
        let inside = pattern_verdict("[abc]", &value);
        let outside = pattern_verdict("[^abc]", &value);
        assert_ne!(
            inside, outside,
            "[abc] and [^abc] agreed on {value:?}: both said {inside:?}"
        );
    });
}

/// `compile_and_validate(infer(&doc), xml, |_| None)` must succeed for **every** document: a schema inferred from an
/// instance has to accept that instance. The relation needs no expected output, so it composes
/// directly with a document generator — and spending it on a handful of hand-written literals (as
/// `inferred_schema_validates_its_source_instance` does) leaves most of its value unclaimed. Those
/// literals all have children appearing at most once in a single fixed order, so neither a fixed
/// `maxOccurs="1"` nor a `sequence`-for-`choice` confusion changes any of their outcomes.
/// Build a document whose *shape* varies with the seed: repeated siblings, reordered siblings,
/// attributes present on some occurrences and absent on others, and elements that sometimes have
/// children and sometimes text. The `exemel_test_corpus` generator varies content but keeps the
/// child structure regular, which leaves the occurrence and ordering half of inference — the part
/// `maxOccurs` and `sequence`-vs-`choice` are decided by — effectively fixed.
fn shape_varying_document(seed: &[u8]) -> String {
    const NAMES: [&str; 3] = ["a", "b", "c"];
    let mut xml = String::from("<r>");
    for (i, byte) in seed.iter().take(16).enumerate() {
        let b = usize::from(*byte);
        let name = NAMES[b % NAMES.len()];
        let attr = if b & 0x04 == 0 {
            String::new()
        } else {
            format!(r#" k="{}""#, b % 7)
        };
        let body = match (b >> 3) % 4 {
            0 => String::new(),
            1 => format!("{}", b % 100),
            2 => "text".to_owned(),
            // A nested child, so the same name is sometimes a leaf and sometimes a parent.
            _ => format!("<{}/>", NAMES[(b + i) % NAMES.len()]),
        };
        let _ = write!(xml, "<{name}{attr}>{body}</{name}>");
    }
    xml.push_str("</r>");
    xml
}

#[test]
fn inferred_schema_validates_the_document_it_was_inferred_from() {
    check!().with_type::<Vec<u8>>().for_each(|seed: &Vec<u8>| {
        for xml in [
            exemel_test_corpus::generate::xml_document(seed),
            shape_varying_document(seed),
        ] {
            check_inference_round_trip(&xml);
        }
    });
}

fn check_inference_round_trip(xml: &str) {
    {
        let Ok(doc) = ReadOnlyDocument::parse(StringEventReader::from_str(xml)) else {
            // Inference declining a document is a separate property; this one is about the
            // schemas it does produce.
            return;
        };
        let Ok(xsd) = xsd::infer(&doc) else {
            return;
        };
        if let Err(errors) = crate::support::compile_and_validate(&xsd, xml, |_| None) {
            panic!(
                "inferred schema rejected its own source\n--- xsd ---\n{xsd}\n--- xml ---\n{xml}\n--- errors ---\n{errors:?}"
            );
        }
    }
}

#[test]
fn arbitrary_schemas_and_instances_do_not_panic() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r" type="xs:string"/></xs:schema>"#;
    crate::support::compile_and_validate(schema, "<r>text</r>", |_| None)
        .expect("valid instance must validate");
    check!()
        .with_type::<(String, String)>()
        .for_each(|(schema, instance): &(String, String)| {
            let _ = crate::support::compile_and_validate(schema, instance, |_| None);
            check_inference_round_trip(instance);
        });
}

fn schema_for(ty: &str) -> String {
    format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="doc" type="xs:{ty}"/>
</xs:schema>"#
    )
}

fn instance(value: &str) -> String {
    format!("<doc>{value}</doc>")
}

fn assert_valid_as(ty: &str, value: &str) {
    let schema = schema_for(ty);
    let xml = instance(value);
    let first = compile_and_validate(&schema, &xml, |_| None);
    let second = compile_and_validate(&schema, &xml, |_| None);
    assert!(
        first.is_ok(),
        "expected xs:{ty} value {value:?} to validate: {first:?}"
    );
    assert!(
        second.is_ok(),
        "validation should be deterministic for xs:{ty} value {value:?}: {second:?}"
    );
}

#[test]
fn generated_schema_and_instance_validate() {
    check!().with_type::<Vec<u8>>().for_each(|seed: &Vec<u8>| {
        let seed = &seed[..seed.len().min(64)];
        let (schema, instance) = generate::schema_and_valid_instance(seed);
        compile_and_validate(&schema, &instance, |_| None)
            .expect("generated schema and instance must validate");
        let mut invalid = instance.clone();
        let content = invalid.find('>').expect("generated root start tag") + 1;
        invalid.insert_str(content, "<unexpected/>");
        assert!(
            matches!(
                compile_and_validate(&schema, &invalid, |_| None),
                Err(crate::support::TestXsdError::Invalid(_))
            ),
            "unexpected children must fail validation, not compilation: {schema}\n{invalid}"
        );
        let streaming = match crate::support::compile_streaming_str(&schema, |_| None) {
            Ok(streaming) => streaming,
            Err(CompilationError::Streaming(errors)) => {
                assert!(
                    errors.iter().next().is_some(),
                    "support rejection needs a reason"
                );
                for error in &errors {
                    assert_eq!(
                        error.category(),
                        ValidationErrorCategory::UnsupportedFeature
                    );
                    assert!(["date", "double", "anyURI"].iter().any(|ty| {
                        schema.contains(&format!("type=\"xs:{ty}\""))
                            && error.message() == format!(
                                "streaming XSD validation does not support built-in type {ty}"
                            )
                    }), "unexpected streaming rejection: {error}");
                }
                return;
            }
            Err(error) => panic!("generated schema did not compile for streaming: {error}"),
        };
        streaming
            .collect_reader(&mut StringEventReader::from_str(&instance))
            .expect("generated valid instance must stream");
        assert!(
            matches!(
                streaming.collect_reader(&mut StringEventReader::from_str(&invalid)),
                Err(AssessmentError::Processing(_))
            ),
            "unexpected streamed children must fail validation: {schema}\n{invalid}"
        );
    });
}

#[test]
fn canonical_forms_validate() {
    let bool_cases = [(" 1 ", "true"), ("0", "false"), (" true ", "true")];
    for (lexical, canonical) in bool_cases {
        assert_valid_as("boolean", lexical);
        assert_valid_as("boolean", canonical);
    }

    let signed_cases = [(" +00042 ", "42"), ("-0007", "-7"), ("0", "0")];
    for (lexical, canonical) in signed_cases {
        assert_valid_as("integer", lexical);
        assert_valid_as("integer", canonical);
    }

    let unsigned_cases = [("0007", "7"), ("255", "255")];
    for (lexical, canonical) in unsigned_cases {
        assert_valid_as("unsignedLong", lexical);
        assert_valid_as("unsignedLong", canonical);
    }

    let double_cases = [
        (" +INF ", "INF"),
        ("-INF", "-INF"),
        ("NaN", "NaN"),
        ("1.5E3", "1500"),
    ];
    for (lexical, canonical) in double_cases {
        assert_valid_as("double", lexical);
        assert_valid_as("double", canonical);
    }

    let float_cases = [("+INF", "INF"), ("1.25e2", "125")];
    for (lexical, canonical) in float_cases {
        assert_valid_as("float", lexical);
        assert_valid_as("float", canonical);
    }
}

#[test]
fn canonical_lexical_values_remain_valid_for_temporal_and_other_builtins() {
    let cases = [
        ("decimal", "003.1400", "3.14"),
        ("date", "2020-02-29+00:00", "2020-02-29Z"),
        ("time", "24:00:00", "00:00:00"),
        (
            "dateTime",
            "2020-02-29T12:34:56+00:00",
            "2020-02-29T12:34:56Z",
        ),
        ("duration", "P0001Y02M03DT04H05M06S", "P1Y2M3DT4H5M6S"),
        ("gYear", "2026", "2026"),
        ("gYearMonth", "2026-07", "2026-07"),
        ("gMonth", "--07", "--07"),
        ("gDay", "---30", "---30"),
        ("gMonthDay", "--07-30", "--07-30"),
        ("anyURI", "urn:x", "urn:x"),
        ("string", "hello", "hello"),
    ];

    for (ty, lexical, canonical) in cases {
        assert_valid_as(ty, lexical);
        assert_valid_as(ty, canonical);
    }
}
