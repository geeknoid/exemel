//! The XSD regular-expression language used by the `pattern` facet.
#![expect(
    clippy::assertions_on_result_states,
    clippy::doc_markdown,
    clippy::needless_borrows_for_generic_args,
    clippy::needless_raw_string_hashes,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::support::{
    ValidateLoadedDocument as _, bad, compile_and_validate, compile_and_validate_configured, ok,
    schema_with_pattern,
};
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::{SchemaOptions, SchemaVersion, UnknownBlockPolicy};

const PATTERN: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="v">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="code">
          <xs:simpleType>
            <xs:restriction base="xs:string">
              <xs:pattern value="[A-Z]{2}-\d{3}"/>
            </xs:restriction>
          </xs:simpleType>
        </xs:element>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

#[test]
fn compiled_regex_budget_admits_exact_program_sizes() {
    use exemel::xsd::{CompilationError, CompilationResource};

    for (pattern, instructions) in [
        ("", 2),
        ("a", 2),
        ("ab", 3),
        ("a|b", 4),
        ("a?", 3),
        ("a*", 3),
        ("(ab){2,3}", 8),
        ("(a{3}){4}", 13),
        ("(){3}", 4),
        ("a{0}", 2),
        ("(a{999999}){0}", 2),
        ("[a-z-[aeiou]]{2}", 3),
    ] {
        let source = schema_with_pattern(pattern);
        crate::support::compile_str_with_options(
            &source,
            |_| None,
            &SchemaOptions::default().with_max_regex_instructions(instructions),
        )
        .unwrap();
        let error = crate::support::compile_str_with_options(
            &source,
            |_| None,
            &SchemaOptions::default().with_max_regex_instructions(instructions - 1),
        )
        .unwrap_err();
        assert!(
            matches!(
                error,
                CompilationError::ResourceLimit {
                    resource: CompilationResource::RegexInstructions,
                    limit,
                    ..
                } if limit == instructions - 1
            ),
            "{pattern:?}: {error}"
        );
    }
}

#[test]
fn compiled_regex_budget_counts_distinct_facets_before_expansion() {
    use exemel::xsd::{CompilationError, CompilationResource};

    let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="v"><xs:simpleType><xs:restriction base="xs:string">
        <xs:pattern value="a{3}"/><xs:pattern value="b{3}"/>
      </xs:restriction></xs:simpleType></xs:element></xs:schema>"#;
    let options = SchemaOptions::default().with_max_regex_instructions(8);
    for value in ["<v>aaa</v>", "<v>bbb</v>"] {
        assert!(compile_and_validate_configured(source, value, |_| None, &options).is_ok());
    }
    assert!(
        compile_and_validate_configured(source, "<v>ccc</v>", |_| None, &options)
            .is_err_and(crate::support::is_invalid_instance)
    );
    for (source, limit) in [
        (source.to_string(), 7),
        (schema_with_pattern("(a{316}){316}"), 8),
    ] {
        let error = crate::support::compile_str_with_options(
            source,
            |_| None,
            &SchemaOptions::default().with_max_regex_instructions(limit),
        )
        .unwrap_err();
        assert!(matches!(
            error,
            CompilationError::ResourceLimit {
                resource: CompilationResource::RegexInstructions,
                limit: actual,
                ..
            } if actual == limit
        ));
    }
}

#[test]
fn repeated_and_inherited_patterns_share_the_compiled_program_budget() {
    let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="Base"><xs:restriction base="xs:string">
        <xs:pattern value="a{3}"/><xs:pattern value="a{3}"/>
      </xs:restriction></xs:simpleType>
      <xs:simpleType name="Derived"><xs:restriction base="Base">
        <xs:pattern value="a{3}"/>
      </xs:restriction></xs:simpleType>
      <xs:element name="v" type="Derived"/></xs:schema>"#;
    let options = SchemaOptions::default().with_max_regex_instructions(4);
    assert!(compile_and_validate_configured(source, "<v>aaa</v>", |_| None, &options).is_ok());
    assert!(
        compile_and_validate_configured(source, "<v>bbb</v>", |_| None, &options)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn compiled_regex_budget_is_shared_by_supplied_schema_documents() {
    use exemel::xsd::{CompilationError, CompilationResource};

    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:include schemaLocation="child.xsd"/>
      <xs:simpleType name="Main"><xs:restriction base="xs:string">
        <xs:pattern value="a{3}"/>
      </xs:restriction></xs:simpleType></xs:schema>"#;
    let child = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="Child"><xs:restriction base="xs:string">
        <xs:pattern value="b{3}"/>
      </xs:restriction></xs:simpleType></xs:schema>"#;
    crate::support::compile_str_with_options(
        main,
        |_| Some(child.to_string()),
        &SchemaOptions::default().with_max_regex_instructions(8),
    )
    .unwrap();
    let error = crate::support::compile_str_with_options(
        main,
        |_| Some(child.to_string()),
        &SchemaOptions::default().with_max_regex_instructions(7),
    )
    .unwrap_err();
    assert!(matches!(
        error,
        CompilationError::ResourceLimit {
            resource: CompilationResource::RegexInstructions,
            limit: 7,
            ..
        }
    ));
}

#[test]
fn pattern_facet_is_anchored_and_case_sensitive() {
    ok(PATTERN, "<v><code>AB-123</code></v>");
    bad(PATTERN, "<v><code>ab-123</code></v>"); // lowercase
    bad(PATTERN, "<v><code>AB-12</code></v>"); // too few digits
    bad(PATTERN, "<v><code>AB-123X</code></v>"); // trailing junk (anchored)
}

const UNICODE_PATTERN: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="w">
    <xs:simpleType>
      <xs:restriction base="xs:string">
        <xs:pattern value="\p{Lu}\p{Ll}+"/>
      </xs:restriction>
    </xs:simpleType>
  </xs:element>
</xs:schema>"#;

#[test]
fn unicode_category_pattern() {
    ok(UNICODE_PATTERN, "<w>Hello</w>");
    ok(UNICODE_PATTERN, "<w>\u{00C9}cole</w>"); // É (uppercase) + lowercase
    bad(UNICODE_PATTERN, "<w>hello</w>"); // starts lowercase
    bad(UNICODE_PATTERN, "<w>HELLO</w>"); // second char not lowercase
}

#[test]
fn class_subtraction_and_name_escapes_are_supported() {
    let subtraction = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="c"><xs:simpleType><xs:restriction base="xs:string"><xs:pattern value="[a-z-[aeiou]]"/></xs:restriction></xs:simpleType></xs:element>
    </xs:schema>"#;
    ok(subtraction, "<c>b</c>");
    bad(subtraction, "<c>a</c>");
    let names = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="n"><xs:simpleType><xs:restriction base="xs:string"><xs:pattern value="\i\c*"/></xs:restriction></xs:simpleType></xs:element>
    </xs:schema>"#;
    ok(names, "<n>abc-1</n>");
    bad(names, "<n>1abc</n>");
}

#[test]
fn unknown_unicode_block_matches_everything_in_xsd11() {
    use exemel::xsd::{SchemaOptions, SchemaVersion, UnknownBlockPolicy};
    // An unrecognized `\p{Is<Block>}` block name is a schema error in XSD 1.0 but valid in 1.1,
    // where the spec sanctions treating it as matching every character (W3C bug 13670; XSTS
    // Regex_w3c/reK88). That permissive reading is opt-in — the default denotes the empty set so
    // a mistyped block name cannot silently turn a pattern facet into "accept anything".
    let schema = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="e"><xs:complexType>
        <xs:attribute name="a"><xs:simpleType>
          <xs:restriction base="xs:string"><xs:pattern value="\p{IsaA0-a9}"/></xs:restriction>
        </xs:simpleType></xs:attribute>
      </xs:complexType></xs:element>
    </xs:schema>"###;
    let v11 = SchemaOptions::default()
        .with_version(SchemaVersion::Xsd11)
        .with_unknown_block_policy(UnknownBlockPolicy::MatchAll);
    // 1.1 with the permissive policy: the unknown block matches any single character.
    assert!(compile_and_validate_configured(schema, r#"<e a="a"/>"#, |_| None, &v11).is_ok());
    assert!(
        compile_and_validate_configured(schema, r#"<e a="&#x10000;"/>"#, |_| None, &v11).is_ok()
    );
    // 1.1 with the default policy: the unknown block denotes the empty set, so nothing matches.
    let closed = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    assert!(
        compile_and_validate_configured(schema, r#"<e a="a"/>"#, |_| None, &closed)
            .is_err_and(crate::support::is_invalid_instance)
    );
    // 1.0: the lowercase-starting block name is a schema error.
    assert!(
        crate::support::compile_str_with_options(
            schema,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd10)
        )
        .is_err()
    );
}

/// `\p{...}` must match every two-letter Unicode subcategory, e.g. `\p{Pd}` matches
/// U+FF0D (FULLWIDTH HYPHEN-MINUS, Dash-Punctuation). (XSTS Regex_w3c.)
#[test]
fn two_letter_unicode_subcategories_match() {
    let pat = |p: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e">
               <xs:simpleType><xs:restriction base="xs:string">
               <xs:pattern value="{p}"/></xs:restriction></xs:simpleType></xs:element></xs:schema>"#
        )
    };
    assert!(compile_and_validate(&pat(r"\p{Pd}+"), "<e>\u{FF0D}\u{2010}</e>", |_| None).is_ok());
    assert!(compile_and_validate(&pat(r"\p{Sc}+"), "<e>$\u{00A3}\u{00A5}</e>", |_| None).is_ok());
    assert!(compile_and_validate(&pat(r"\p{Ps}+"), "<e>([{</e>", |_| None).is_ok());
    // A char outside the class must not match.
    assert!(
        compile_and_validate(&pat(r"\p{Pd}+"), "<e>a</e>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

/// A malformed xs:pattern facet is a schema-validity error: unbalanced groups, trailing escapes,
/// unterminated classes, reversed ranges, and unknown `\p{}` categories (XSTS
/// Regex_w3c/reD9,reE2,reH1,reG34,reK82) must all be rejected, not silently accepted.
#[test]
fn invalid_pattern_facet_is_rejected() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let st = |pat: &str| {
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns}><xs:simpleType name="t"><xs:restriction base="xs:string"><xs:pattern value="{pat}"/></xs:restriction></xs:simpleType></xs:schema>"#
            ),
            |_| None,
        )
    };
    assert!(st("((a)").is_err()); // unbalanced group
    assert!(st(r"\").is_err()); // trailing escape
    assert!(st(r"[\]").is_err()); // unterminated class
    assert!(st(r"[a-\\]").is_err()); // reversed range (a > backslash)
    assert!(st(r"[z-a]").is_err()); // reversed range
    assert!(st(r"\p{Bogus}").is_err()); // unknown general category
    // Well-formed patterns, including class subtraction and valid ranges, still compile.
    assert!(st("[a-z]+").is_ok());
    assert!(st(r"\d{3}-\d{4}").is_ok());
    assert!(st(r"[a-z-[aeiou]]+").is_ok());
    assert!(st(r"\p{Lu}\p{IsBasicLatin}").is_ok());
}

/// A `\p{Is<Block>}` regex block escape with a malformed (non-title-cased) block name is invalid in
/// XSD 1.0 but valid in XSD 1.1 (which accepts any block name — an unknown block matches nothing)
/// (XSTS Regex_w3c/reK88).
#[test]
fn block_name_syntax_is_version_gated() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="t"><xs:restriction base="xs:string"><xs:pattern value="\p{IsaA0-a9}"/></xs:restriction></xs:simpleType><xs:element name="e" type="t"/></xs:schema>"#;
    // XSD 1.0: the lowercase/malformed block name is a schema error.
    assert!(
        crate::support::compile_str_with_options(
            schema,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd10)
        )
        .is_err()
    );
    // XSD 1.1: accepted (unknown block matches nothing, so the empty value is invalid against the
    // pattern, but the schema itself is well-formed) — the schema compiles.
    assert!(
        crate::support::compile_str_with_options(
            schema,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11)
        )
        .is_ok()
    );
    // A valid title-cased block name compiles under both versions.
    let ok = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="t"><xs:restriction base="xs:string"><xs:pattern value="\p{IsBasicLatin}"/></xs:restriction></xs:simpleType><xs:element name="e" type="t"/></xs:schema>"#;
    assert!(
        crate::support::compile_str_with_options(
            ok,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd10)
        )
        .is_ok_and(|schema| schema
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                "<e>A</e>"
            )))
            .is_ok())
    );
}

/// A `xs:pattern` `\p{Is<Block>}` block escape resolves against the full Unicode block table, so a
/// value in a named block matches (XSTS Regex_w3c/reL*).
#[test]
fn pattern_unicode_block_escapes_resolve() {
    let with_pattern = |pat: &str, value: &str| {
        let schema = format!(
            "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">\
             <xs:element name=\"d\"><xs:simpleType><xs:restriction base=\"xs:string\">\
             <xs:pattern value=\"{pat}\"/></xs:restriction></xs:simpleType></xs:element></xs:schema>"
        );
        crate::support::compile_and_validate(&schema, &format!("<d>{value}</d>"), |_| None)
    };
    // U+0250, U+02AF are in the IPA Extensions block.
    assert!(with_pattern(r"\p{IsIPAExtensions}+", "\u{0250}\u{02AF}").is_ok());
    // A Greek Extended block char.
    assert!(with_pattern(r"\p{IsGreekExtended}", "\u{1F00}").is_ok());
    // A char outside the named block does not match.
    assert!(with_pattern(r"\p{IsIPAExtensions}", "A").is_err());
}

/// A `pattern` facet naming a Unicode block that does not exist is reported as a schema-validity
/// error under [`UnknownBlockPolicy::Error`], naming the offending block.
#[test]
fn unknown_unicode_block_in_a_pattern_facet_is_reported_under_the_error_policy() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="S"><xs:restriction base="xs:string">
        <xs:pattern value="\p{IsNoSuchBlock}"/>
      </xs:restriction></xs:simpleType>
    </xs:schema>"#;

    let strict = SchemaOptions::default().with_unknown_block_policy(UnknownBlockPolicy::Error);
    let err = crate::support::compile_str_with_options(schema, |_| None, &strict)
        .expect_err("an unrecognized block name is an error under this policy");
    let context = err.to_string();
    assert!(
        context.contains("unrecognized Unicode block name") && context.contains("NoSuchBlock"),
        "{context}"
    );

    // The default policy instead treats the escape as the empty set, so the schema compiles.
    crate::support::compile_str(schema, |_| None).expect("the default policy accepts the pattern");
}

#[test]
fn unknown_block_escape_is_not_universal() {
    // An unrecognized `\p{Is...}` block name must denote the empty set, never "matches anything",
    // or hostile ASCII text like this would slip through.
    let hostile = "<v>'; DROP TABLE users;--&lt;script&gt;</v>";
    for pat in [
        r"\p{IsCoptic}+",
        r"\p{IsVai}+",
        r"\p{IsNKo}+",
        r"\p{IsCherokee}+",
    ] {
        let schema = schema_with_pattern(pat);
        let result = crate::support::compile_and_validate(&schema, hostile, |_| None);
        assert!(
            result.is_err(),
            "pattern {pat} wrongly accepted hostile ASCII text"
        );
    }
    // Control: an in-table block still behaves.
    let greek = schema_with_pattern(r"\p{IsGreek}+");
    assert!(
        crate::support::compile_and_validate(&greek, hostile, |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
    assert!(
        crate::support::compile_and_validate(&greek, "<v>\u{3b1}\u{3b2}</v>", |_| None).is_ok()
    );
}

#[test]
fn modern_blocks_are_recognized_and_bounded() {
    // Blocks added after Unicode 3.1 must resolve to their real range, not "everything".
    let cases: &[(&str, char, char)] = &[
        (r"\p{IsCoptic}", '\u{2C81}', 'a'),
        (r"\p{IsVai}", '\u{A50A}', 'a'),
        (r"\p{IsNKo}", '\u{07CA}', 'a'),
        (r"\p{IsGlagolitic}", '\u{2C00}', 'a'),
        (r"\p{IsTifinagh}", '\u{2D30}', 'a'),
        (r"\p{IsBalinese}", '\u{1B05}', 'a'),
        (r"\p{IsCham}", '\u{AA00}', 'a'),
        (r"\p{IsEmoticons}", '\u{1F600}', 'a'),
    ];
    for &(pat, inside, outside) in cases {
        let schema = schema_with_pattern(&format!("{pat}+"));
        assert!(
            crate::support::compile_and_validate(&schema, format!("<v>{inside}</v>"), |_| None)
                .is_ok(),
            "{pat} rejected an in-block character"
        );
        assert!(
            crate::support::compile_and_validate(&schema, format!("<v>{outside}</v>"), |_| None)
                .is_err_and(crate::support::is_invalid_instance),
            "{pat} accepted an out-of-block character"
        );
    }
}

#[test]
fn malformed_block_names_are_schema_errors() {
    // `IsBlock ::= 'Is' [a-zA-Z0-9-]+`: a space or underscore is not a block name at all, so the
    // pattern is malformed — not "matches everything".
    let hostile = "<v>'; DROP TABLE users;--&lt;script&gt;</v>";
    for pat in [r"\p{IsBasic Latin}+", r"\p{Is_Foo}+", r"\p{Is!!!}+"] {
        let schema = schema_with_pattern(pat);
        let result = crate::support::compile_and_validate(&schema, hostile, |_| None);
        assert!(result.is_err(), "malformed block name {pat} was accepted");
    }
}

#[test]
fn negated_unknown_block_denotes_all_characters() {
    // `\p{IsSomethingUnknown}` is the empty set, so its negation is every character.
    let schema = schema_with_pattern(r"\P{IsNoSuchBlockName}+");
    let result = crate::support::compile_and_validate(&schema, "<v>anything at all</v>", |_| None);
    assert!(result.is_ok(), "unexpected: {result:?}");
}

#[test]
fn dot_does_not_match_carriage_return() {
    let schema = schema_with_pattern(".*");
    // A literal CR reaches the value as `&#xD;`.
    let result = crate::support::compile_and_validate(&schema, "<v>a&#xD;b</v>", |_| None);
    assert!(result.is_err(), "`.` wrongly matched #xD");
    // And still matches ordinary text.
    assert!(crate::support::compile_and_validate(&schema, "<v>ab</v>", |_| None).is_ok());
}

#[test]
fn name_char_escapes_use_the_fifth_edition_tables_in_both_versions() {
    // `\i`/`\c` use the XML 1.0 5th-edition `Letter`/`NameChar` productions for both
    // `SchemaVersion::Xsd10` and `Xsd11`, not the narrower 4th-edition tables: the W3C XSD test
    // suite requires it. `saxonMeta/XmlVersions.testSet` group `xv100i` carries no `version` tag
    // (so it applies to XSD 1.0 *and* 1.1) and expects `xv100.i.xml` — whose `<e>` values include
    // U+0370..U+037D, name-start characters added by the 5th edition and absent from the
    // 4th-edition `BaseChar` production — to be *valid* against `<xs:pattern value="[\i]+"/>`.
    let schema = schema_with_pattern(r"\i");
    let opts10 = SchemaOptions::default().with_version(SchemaVersion::Xsd10);
    let doc = "<v>\u{0370}</v>";
    let schema10 = crate::support::compile_str_with_options(&schema, |_| None, &opts10).unwrap();
    assert!(
        schema10
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(doc)))
            .is_ok()
    );
    assert!(crate::support::compile_and_validate(&schema, doc, |_| None).is_ok());
    // A character that is a name char in neither edition is still rejected in both.
    assert!(
        schema10
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                "<v>-</v>"
            )))
            .is_err()
    );
    assert!(
        crate::support::compile_and_validate(&schema, "<v>-</v>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn malformed_pattern_rejects_every_default_of_its_type() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="code">
        <xs:restriction base="xs:string"><xs:pattern value="(a"/></xs:restriction>
      </xs:simpleType>
      <xs:element name="v" type="code" default="a"/>
    </xs:schema>"#;
    let error = crate::support::compile_str(schema, |_| None)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains(r#"invalid 'pattern' facet value "(a""#),
        "{error}"
    );
    assert!(
        error.contains(r#"value constraint "a" violates a pattern facet of type code"#),
        "{error}"
    );
}
