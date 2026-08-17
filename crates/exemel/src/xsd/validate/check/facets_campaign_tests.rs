use super::*;
use crate::xsd::XSD_NS;
use crate::xsd::validate::schema::{Schema, expanded_key};
use alloc::boxed::Box;
use alloc::format;
use alloc::vec;
use core::iter;

#[test]
fn campaign_fallback_list_item_keys_preserve_lexical_distinctions() {
    let doc = crate::dom::ReadOnlyDocument::parse(
        crate::stream::adapters::StringEventReader::from_str("<r/>"),
    )
    .expect("document");
    let schema = Schema::new();
    let checker = Checker::new(&schema, &doc);
    let item_type = SimpleType {
        variety: SimpleVariety::Union(Vec::new()),
        ..SimpleType::atomic(BuiltIn::String)
    };
    let mut first = String::new();
    let mut second = String::new();
    checker.push_canonical_item(&mut first, &item_type, "alpha", None);
    checker.push_canonical_item(&mut second, &item_type, "beta", None);
    assert_ne!(first.len(), 0);
    assert_ne!(first, second);
}

#[test]
fn campaign_simple_assertions_share_large_value_bindings_only_across_multiple_tests() {
    let doc = crate::dom::ReadOnlyDocument::parse(
        crate::stream::adapters::StringEventReader::from_str("<r/>"),
    )
    .expect("document");
    let schema = super::super::super::schema::Schema::new();
    let checker = Checker::new(&schema, &doc);
    let root = doc
        .root()
        .as_node()
        .child_elements()
        .next()
        .expect("root")
        .as_node();
    let binding = Value::Str("x".repeat(4096));
    for count in [1, 2, 4] {
        let facets = Facets {
            assertions: (0..count)
                .map(|_| super::super::super::model::Assertion {
                    test: "string-length($value) = 4096".into(),
                    namespaces: Arc::default(),
                    default_ns: None,
                })
                .collect(),
            ..Facets::default()
        };
        SHARED_ASSERTION_BINDINGS.with(|count| count.set(0));
        checker
            .check_simple_assertions(&facets, Some(root), &binding)
            .expect("assertions");
        assert_eq!(
            SHARED_ASSERTION_BINDINGS.with(Cell::get),
            usize::from(count > 1)
        );
    }
}

#[test]
fn campaign_list_enumeration_diagnostics_reserve_each_token_and_separator_once() {
    let doc = crate::dom::ReadOnlyDocument::parse(
        crate::stream::adapters::StringEventReader::from_str("<r/>"),
    )
    .expect("document");
    let schema = super::super::super::schema::Schema::new();
    let checker = Checker::new(&schema, &doc);
    let item_type = SimpleType::atomic(BuiltIn::String);
    let facets = Facets {
        enumeration: vec!["different".into()],
        ..Facets::default()
    };
    let values = ["a".repeat(511), "b".repeat(773), "c".repeat(19)];
    let tokens = values.iter().map(String::as_str).collect::<Vec<_>>();
    LIST_DIAGNOSTIC_CAPACITY.with(|capacity| capacity.set(0));
    let error = checker
        .check_list_enumeration(&facets, &item_type, &tokens, None)
        .expect_err("not enumerated");
    assert_eq!(
        error,
        format!("{:?} is not one of the enumerated values", tokens.join(" "))
    );
    assert_eq!(
        LIST_DIAGNOSTIC_CAPACITY.with(Cell::get),
        tokens.join(" ").len()
    );
}

#[test]
fn campaign_absent_post_enumeration_and_digit_facets_do_not_rescan_long_values() {
    let text = "é".repeat(8192);
    let digits = "9".repeat(8192);
    let empty = Facets::default();
    VALUE_LENGTH_INPUT_BYTES.with(|bytes| bytes.set(0));
    DIGIT_SCAN_BYTES.with(|bytes| bytes.set(0));
    validate_atomic_after_enumeration(BuiltIn::String, &empty, &text, |_, _| Ok(()))
        .expect("unconstrained string");
    check_digits(&empty, &digits).expect("no digit limits");
    assert_eq!(VALUE_LENGTH_INPUT_BYTES.with(Cell::get), 0);
    assert_eq!(DIGIT_SCAN_BYTES.with(Cell::get), 0);
    let bounded = Facets {
        max_length: Some(4),
        total_digits: Some(4),
        ..Facets::default()
    };
    assert!(
        validate_atomic_after_enumeration(BuiltIn::String, &bounded, &text, |_, _| Ok(())).is_err()
    );
    assert!(check_digits(&bounded, &digits).is_err());
    assert_eq!(VALUE_LENGTH_INPUT_BYTES.with(Cell::get), text.len());
    assert_eq!(DIGIT_SCAN_BYTES.with(Cell::get), digits.len());
}

#[test]
fn campaign_cached_simple_validation_reuses_prepared_enumerations_without_local_copies() {
    let schema = crate::xsd::validate::parse::compile(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="E"><xs:restriction base="xs:int"><xs:enumeration value="1"/><xs:enumeration value="2"/></xs:restriction></xs:simpleType></xs:schema>"#,
        &|_| None,
    ).expect("schema");
    let doc = crate::dom::ReadOnlyDocument::parse(
        crate::stream::adapters::StringEventReader::from_str("<r/>"),
    )
    .expect("instance");
    let simple = schema.simple_type_by(None, "E").expect("simple type");
    assert!(
        schema
            .preparation
            .atomic_enumerations
            .contains_key(&(Arc::as_ptr(simple) as usize))
    );
    let checker = Checker::new(&schema, &doc);
    checker
        .validate_simple_cached(simple, "1", None)
        .expect("enumerated value");
    assert!(checker.validate_simple_cached(simple, "9", None).is_err());
    assert!(checker.atomic_enumeration_cache.borrow().is_empty());
}

#[test]
fn campaign_prepared_decimal_bounds_parse_each_input_only_when_needed() {
    let value = "9".repeat(256);
    let upper = format!("1{}", "0".repeat(256));
    let unprepared = Facets {
        max_inclusive: Some(upper.clone().into()),
        ..Facets::default()
    };
    DECIMAL_PARSES.with(|count| count.set(0));
    check_bounds(BuiltIn::Decimal, &value, &unprepared).expect("value is below the upper bound");
    assert_eq!(DECIMAL_PARSES.with(Cell::get), 2);

    let prepared = Facets {
        min_inclusive: Some("0".into()),
        prepared_bounds: [
            BigDecimal::parse("0").map(Arc::new),
            BigDecimal::parse(&upper).map(Arc::new),
            None,
            None,
        ],
        ..unprepared
    };
    DECIMAL_PARSES.with(|count| count.set(0));
    check_bounds(BuiltIn::Decimal, &value, &prepared).expect("value is inside both bounds");
    assert_eq!(DECIMAL_PARSES.with(Cell::get), 1);
}

#[test]
fn campaign_decimal_comparison_handles_arbitrary_scales_in_normalized_form() {
    let large = BigDecimal::parse(&"9".repeat(256)).expect("large decimal");
    let one = BigDecimal::parse("1").expect("one");
    let boundary = BigDecimal::parse(&format!("0.{}1", "0".repeat(127))).expect("scale 128");
    let beyond = BigDecimal::parse(&format!("0.{}1", "0".repeat(128))).expect("scale 129");

    assert_eq!(large.cmp(&large), Ordering::Equal);
    assert_eq!(one.cmp(&boundary), Ordering::Greater);
    assert_eq!(one.cmp(&beyond), Ordering::Greater);
    assert_eq!(boundary.cmp(&beyond), Ordering::Greater);
}

#[test]
fn campaign_union_member_fast_path_does_not_skip_union_assertions() {
    let schema = crate::xsd::validate::parse::compile(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="U"><xs:restriction><xs:simpleType><xs:union memberTypes="xs:string"/></xs:simpleType><xs:assertion test="$value = 'ok'"/></xs:restriction></xs:simpleType></xs:schema>"#,
        &|_| None,
    )
    .expect("schema");
    let document = crate::dom::ReadOnlyDocument::parse(
        crate::stream::adapters::StringEventReader::from_str("<r/>"),
    )
    .expect("document");
    let node = NodeRef::new(
        &document,
        document.document_element_handle().expect("root").as_node(),
    );
    let checker = Checker::new(&schema, &document);
    let member = SimpleRef::Inline(Arc::clone(&schema.simple_types["U"]));
    assert!(checker.union_member_matches(&member, "ok", Some(node)));
    assert!(!checker.union_member_matches(&member, "bad", Some(node)));
    assert!(!checker.resource_failed());
}

#[test]
fn campaign_notation_uses_expanded_names_when_a_focus_is_available() {
    let mut schema = crate::xsd::validate::schema::Schema::new();
    schema.notations.insert("known".into());
    schema.notations_ns.insert("urn:declared\u{1f}known".into());
    let document =
        crate::dom::ReadOnlyDocument::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:p='urn:declared' xmlns:q='urn:other'/>",
        ))
        .expect("document");
    let node = NodeRef::new(
        &document,
        document.document_element_handle().expect("root").as_node(),
    );
    let checker = Checker::new(&schema, &document);
    assert!(checker.notation_declared("p:known", Some(node)));
    assert!(!checker.notation_declared("q:known", Some(node)));
    assert!(checker.notation_declared("known", None));
    assert!(!checker.notation_declared("missing", None));
}

#[test]
fn campaign_recursive_classification_bounds_lists_and_unions_separately() {
    let schema = crate::xsd::validate::schema::Schema::new();
    let document = crate::dom::ReadOnlyDocument::new().expect("document");
    for layers in [0, 1, 15, 16, 30, 31, 32, 33] {
        let mut inner = Arc::new(SimpleType::atomic(BuiltIn::String));
        for _ in 0..layers {
            let mut outer = SimpleType::atomic(BuiltIn::String);
            outer.variety = SimpleVariety::Union(vec![SimpleRef::Inline(inner)]);
            inner = Arc::new(outer);
        }
        for list in [false, true] {
            let mut outer = SimpleType::atomic(BuiltIn::String);
            outer.variety = if list {
                SimpleVariety::List(Box::new(SimpleRef::Inline(Arc::clone(&inner))))
            } else {
                SimpleVariety::Union(vec![SimpleRef::Inline(Arc::clone(&inner))])
            };
            let outer = Arc::new(outer);
            let checker = Checker::new(&schema, &document);
            let reaches_limit = layers + 1 >= 32;
            assert_eq!(checker.union_member_needs_context(&outer, 0), reaches_limit);
            assert_eq!(
                checker.enumeration_is_context_free(&outer, 0, &mut BTreeMap::new()),
                !reaches_limit,
            );
            assert_eq!(
                checker.simple_type_is_namespace_sensitive(&outer, 0),
                reaches_limit,
            );
        }
    }
    for depth in [0, 1, 31, 32, 33] {
        let checker = Checker::new(&schema, &document);
        let scalar = Arc::new(SimpleType::atomic(BuiltIn::String));
        assert_eq!(
            checker.union_member_needs_context(&scalar, depth),
            depth >= 32
        );
        assert_eq!(
            checker.enumeration_is_context_free(&scalar, depth, &mut BTreeMap::new()),
            depth < 32,
        );
        assert_eq!(
            checker.simple_type_is_namespace_sensitive(&scalar, depth),
            depth >= 32,
        );
    }
}

#[test]
fn campaign_union_memo_avoids_premature_and_resource_failed_entries() {
    let schema = crate::xsd::validate::schema::Schema::new();
    let document = crate::dom::ReadOnlyDocument::new().expect("document");
    let member = SimpleRef::Inline(Arc::new(SimpleType::atomic(BuiltIn::String)));
    let checker = Checker::new(&schema, &document);
    assert!(checker.union_member_matches(&member, "a", None));
    assert_eq!(
        checker.union_cache.borrow().get(&member, None, "a", None),
        None
    );

    let checker = Checker::new(&schema, &document);
    for _ in 0..64 {
        checker.union_cache.borrow_mut().records();
    }
    let mut patterned = SimpleType::atomic(BuiltIn::String);
    patterned.facets.patterns = vec![vec![super::super::super::regex::Regex::compile(r"[\p{L}]")]];
    let patterned = SimpleRef::Inline(Arc::new(patterned));
    checker.validation_work.set(0);
    assert!(!checker.union_member_matches(&patterned, "a", None));
    assert!(checker.resource_failed());
    assert_eq!(
        checker
            .union_cache
            .borrow()
            .get(&patterned, None, "a", None),
        None,
    );
    UNION_MEMBER_CHECKS.with(|checks| checks.set(0));
    assert!(!checker.union_member_matches(&member, "a", None));
    assert_eq!(UNION_MEMBER_CHECKS.with(Cell::get), 0);
}

#[test]
fn campaign_deep_context_free_union_shares_memo_across_focus_nodes() {
    let schema = crate::xsd::validate::schema::Schema::new();
    let document = crate::dom::ReadOnlyDocument::parse(
        crate::stream::adapters::StringEventReader::from_str("<r/>"),
    )
    .expect("document");
    let node = NodeRef::new(
        &document,
        document.document_element_handle().expect("root").as_node(),
    );
    let mut model = Arc::new(SimpleType::atomic(BuiltIn::String));
    for _ in 0..31 {
        let mut outer = SimpleType::atomic(BuiltIn::String);
        outer.variety = SimpleVariety::Union(vec![SimpleRef::Inline(model)]);
        model = Arc::new(outer);
    }
    let member = SimpleRef::Inline(model);
    let checker = Checker::new(&schema, &document);
    for _ in 0..64 {
        assert!(checker.union_member_matches(&member, "a", Some(node)));
    }
    UNION_MEMBER_CHECKS.with(|checks| checks.set(0));
    assert!(checker.union_member_matches(&member, "a", None));
    assert_eq!(UNION_MEMBER_CHECKS.with(Cell::get), 0);
}

#[test]
fn campaign_pattern_failure_distinguishes_step_and_shared_work_limits() {
    let schema = crate::xsd::validate::schema::Schema::new();
    let document = crate::dom::ReadOnlyDocument::new().expect("document");
    let checker = Checker::new(&schema, &document);
    assert_eq!(checker.pattern_exhausted(1), PATTERN_STEP_LIMIT);
    assert!(checker.resource_failed());
    let checker = Checker::new(&schema, &document);
    assert_eq!(checker.pattern_exhausted(0), VALIDATION_WORK_LIMIT);
    assert!(checker.resource_failed());
}

#[test]
fn campaign_union_enumeration_skips_rejected_middle_members_without_stopping() {
    let schema = crate::xsd::validate::schema::Schema::new();
    let document = crate::dom::ReadOnlyDocument::new().expect("document");
    let checker = Checker::new(&schema, &document);
    let members: Vec<_> = [BuiltIn::String, BuiltIn::Boolean, BuiltIn::Integer]
        .into_iter()
        .map(|base| SimpleRef::Inline(Arc::new(SimpleType::atomic(base))))
        .collect();
    let facets = Facets {
        enumeration: vec!["1".into()],
        ..Facets::default()
    };
    checker
        .check_union_enumeration(None, &members, 0, &facets, "01", None)
        .expect("later integer member");
    let keys = checker.union_enumeration_keys(&members, &facets, None);
    checker
        .check_union_enumeration_keys(&members, &keys, 0, "01", None)
        .expect("later integer member");
    let members: Vec<_> = [BuiltIn::String, BuiltIn::Float]
        .into_iter()
        .map(|base| SimpleRef::Inline(Arc::new(SimpleType::atomic(base))))
        .collect();
    let facets = Facets {
        enumeration: vec!["INF".into()],
        ..Facets::default()
    };
    let keys = checker.union_enumeration_keys(&members, &facets, None);
    checker
        .check_union_enumeration_keys(&members, &keys, 0, "inf", None)
        .expect_err("invalid float spelling");
}

#[test]
fn campaign_union_enumeration_does_not_revalidate_the_known_first_member() {
    let schema = crate::xsd::validate::schema::Schema::new();
    let document = crate::dom::ReadOnlyDocument::new().expect("document");
    let checker = Checker::new(&schema, &document);
    let mut patterned = SimpleType::atomic(BuiltIn::String);
    patterned.facets.patterns = vec![vec![super::super::super::regex::Regex::compile(r"[\p{L}]")]];
    let members = vec![SimpleRef::Inline(Arc::new(patterned))];
    assert!(checker.union_member_matches(&members[0], "a", None));
    checker.validation_work.set(0);
    let keys = vec![iter::once("a".to_string()).collect()];
    checker
        .check_union_enumeration_keys(&members, &keys, 0, "a", None)
        .expect("already validated member");
    assert!(!checker.resource_failed());
}

#[test]
fn campaign_list_capacity_matches_dense_token_counts_without_large_allocations() {
    let facets = Facets::default();
    for len in 0..=70 {
        let text: String = (0..len)
            .map(|index| if index % 2 == 0 { 'a' } else { ' ' })
            .collect();
        let tokens = split_xml_whitespace(&text).count();
        assert_eq!(list_token_capacity(&facets, text.len()), tokens.min(32));
    }
    assert_eq!(list_token_capacity(&facets, isize::MAX as usize), 32);
    let facets = Facets {
        length: Some(1000),
        ..Facets::default()
    };
    assert_eq!(list_token_capacity(&facets, usize::MAX), 256);
}

#[test]
fn campaign_matched_pattern_alternatives_do_not_spend_the_remaining_work() {
    let first = super::super::super::regex::Regex::compile(r"[\p{L}]");
    let mut scratch = MatchScratch::default();
    let mut allowance = 1000;
    assert!(matches!(
        first.match_charged("a", &mut scratch, &mut allowance),
        PatternMatch::Matched
    ));
    let mut allowance = 1000 - allowance;
    let facets = Facets {
        patterns: vec![vec![
            first,
            super::super::super::regex::Regex::compile("[0-9]"),
        ]],
        ..Facets::default()
    };
    check_patterns_with(&facets, "a", &mut MatchScratch::default(), &mut allowance)
        .expect("first alternative matches");
    assert_eq!(allowance, 0);
}

#[test]
fn campaign_qname_context_failures_and_exact_key_allocation() {
    let document =
        crate::dom::ReadOnlyDocument::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:p='urn:a-long-namespace-for-canonicalization' xmlns:q='urn:a-long-namespace-for-canonicalization'/>",
        ))
        .expect("document");
    let node = NodeRef::new(
        &document,
        document.document_element_handle().expect("root").as_node(),
    );
    let key = canonical_qname(
        "p:a_long_local_name_for_canonicalization",
        Some(node),
        &document,
        None,
    )
    .expect("bound QName");
    assert_eq!(
        key,
        "urn:a-long-namespace-for-canonicalization|a_long_local_name_for_canonicalization"
    );
    assert_eq!(key.capacity(), key.len());
    assert_eq!(canonical_qname("p:n", None, &document, None), None);
    let qname = Arc::new(SimpleType::atomic(BuiltIn::QName));
    assert!(value_equal(&qname, "p:n", "q:n", Some(node), &document));
    assert!(!value_equal(&qname, "p:n", "q:m", Some(node), &document));
    let schema = crate::xsd::validate::schema::Schema::new();
    let checker = Checker::new(&schema, &document);
    let members = vec![SimpleRef::Inline(Arc::clone(&qname))];
    assert!(checker.union_member_matches(&members[0], "q:n", Some(node)));
    let keys = vec![
        iter::once(canonical_qname("p:n", Some(node), &document, None).expect("bound QName"))
            .collect(),
    ];
    checker
        .check_union_enumeration_keys(&members, &keys, 0, "q:n", Some(node))
        .expect("same expanded QName");
    let mut list_key = String::new();
    checker.push_canonical_item(&mut list_key, &qname, "p:n", Some(node));
    assert_eq!(list_key, "urn:a-long-namespace-for-canonicalization|n\0");
}

#[test]
fn campaign_fraction_only_decimals_and_large_negative_calendar_keys() {
    let facets = Facets {
        total_digits: Some(1),
        fraction_digits: Some(1),
        ..Facets::default()
    };
    check_digits(&facets, ".5").expect("one fractional digit");
    check_digits(&facets, ".55").expect_err("two fractional digits");
    let positive = "123456789012345678901234567890-01-01";
    let negative = format!("-{positive}");
    assert_eq!(
        compare_calendar(BuiltIn::Date, &negative, positive),
        Ordering::Less,
    );
    assert_eq!(
        canonical_datetime(BuiltIn::DateTime, "2000-01-01T25:00:00"),
        None,
    );
}

#[test]
fn campaign_zero_year_timezone_sign_and_unbounded_year_order() {
    assert!(has_year_zero("0000+14:00"));
    assert!(has_year_zero("0000-14:00"));
    assert!(!has_year_zero("0001+14:00"));
    let year = "123456789012345678901234567890";
    let next = "123456789012345678901234567891Z";
    let same = format!("{year}Z");
    assert_eq!(compare_calendar_partial(BuiltIn::GYear, year, &same), None);
    assert_eq!(
        compare_calendar_partial(BuiltIn::GYear, year, next),
        Some(Ordering::Less),
    );
    assert_eq!(
        compare_calendar_partial(BuiltIn::GYear, next, year),
        Some(Ordering::Greater),
    );
}

#[test]
fn campaign_whitespace_tokens_remain_exhausted_and_preserve_non_xml_spaces() {
    assert_eq!(apply_white_space(WhiteSpace::Replace, "a\rb"), "a b");
    for (raw, collapsed) in [
        ("a b", "a b"),
        ("a\r b", "a b"),
        ("\ta\n\r b\t", "a b"),
        ("a\u{a0}b", "a\u{a0}b"),
    ] {
        assert_eq!(apply_white_space(WhiteSpace::Collapse, raw), collapsed);
    }
    assert!(!is_already_collapsed("a\r b"));
    let mut tokens = split_xml_whitespace("a\t b \r\n");
    assert_eq!(tokens.next(), Some("a"));
    assert_eq!(tokens.next(), Some("b"));
    assert_eq!(tokens.next(), None);
    assert_eq!(tokens.next(), None);
}

#[test]
fn campaign_calendar_keys_distinguish_timezone_presence_and_normalize_instants() {
    for base in [BuiltIn::DateTime, BuiltIn::DateTimeStamp] {
        let zoned = canonical_datetime(base, "2000-01-02T03:04:05Z");
        assert!(zoned.as_deref().is_some_and(|key| key.starts_with('Z')));
        assert_eq!(zoned, canonical_datetime(base, "2000-01-02T04:04:05+01:00"));
        assert_ne!(zoned, canonical_datetime(base, "2000-01-02T03:04:05"));
        assert_eq!(canonical_datetime(base, "2000-01-02Tbad"), None);
        assert_eq!(canonical_datetime(base, "badT03:04:05Z"), None);
    }
    assert_eq!(canonical_datetime(BuiltIn::Time, "bad"), None);
    assert_eq!(canonical_datetime(BuiltIn::DateTime, "2000-01-02"), None);
    assert!(canonical_datetime(BuiltIn::Date, "2000-01-02").is_some());
}

#[test]
fn campaign_calendar_order_uses_gregorian_values_and_local_years() {
    for base in [BuiltIn::GMonth, BuiltIn::GDay, BuiltIn::GMonthDay] {
        let (a, b) = match base {
            BuiltIn::GMonth => ("--01Z", "--01+01:00"),
            BuiltIn::GDay => ("---01Z", "---01+01:00"),
            _ => ("--01-01Z", "--01-01+01:00"),
        };
        assert_eq!(compare_calendar(base, a, b), Ordering::Greater);
        assert_eq!(compare_calendar(base, b, a), Ordering::Less);
    }
    assert_eq!(
        compare_gregorian_local(BuiltIn::GYear, "-100", "-99"),
        Ordering::Less
    );
    assert_eq!(
        compare_gregorian_local(BuiltIn::GYear, "-100", "-101"),
        Ordering::Greater
    );
    assert_eq!(
        compare_gregorian_local(BuiltIn::GYear, "2000", "2000"),
        Ordering::Equal
    );
    assert_eq!(
        compare_gregorian_local(BuiltIn::GYearMonth, "-100-02", "-100-01"),
        Ordering::Greater
    );
    assert_eq!(
        compare_calendar(BuiltIn::GDay, "---02", "---01"),
        Ordering::Greater
    );
    assert_eq!(
        compare_calendar_partial(BuiltIn::GDay, "---01", "---01Z"),
        None
    );
    assert_eq!(
        compare_calendar_partial(BuiltIn::GDay, "---01", "---02Z"),
        Some(Ordering::Less)
    );
}

#[test]
fn campaign_ordered_parsers_reject_invalid_operands_without_panicking() {
    for base in [BuiltIn::Float, BuiltIn::Double] {
        assert_eq!(compare_ordered(base, "bad", "1"), None);
        assert_eq!(compare_ordered(base, "1", "bad"), None);
    }
    assert_eq!(duration_partial_cmp("bad", "P1D"), None);
    assert_eq!(duration_partial_cmp("P1D", "bad"), None);
    assert_eq!(canonical_duration("bad"), None);
    assert_eq!(canonical_g_year_month(BuiltIn::GYearMonth, "bad"), None);
    assert_eq!(compare_decimal("zzz", "bad"), Ordering::Greater);
    assert_eq!(canonical_duration("-PT1S"), Some("D0|-1".to_string()));
}
#[test]
fn campaign_collapsed_values_keep_the_borrowed_fast_path() {
    for value in ["", "a", "a b", "λ μ"] {
        assert!(matches!(
            apply_white_space(WhiteSpace::Collapse, value),
            Cow::Borrowed(actual) if actual == value
        ));
    }
}
#[test]
fn campaign_absent_atomic_assertions_and_shallow_namespace_free_enumerations_do_no_value_work() {
    let doc = crate::dom::ReadOnlyDocument::parse(
        crate::stream::adapters::StringEventReader::from_str("<r/>"),
    )
    .expect("document");
    let schema = Schema::new();
    let checker = Checker::new(&schema, &doc);
    ATOMIC_ASSERTION_COPY_BYTES.with(|count| count.set(0));
    let large = "value".repeat(1024);
    checker
        .check_atomic_assertions(&Facets::default(), None, Cow::Borrowed(&large))
        .expect("no assertions");
    assert_eq!(ATOMIC_ASSERTION_COPY_BYTES.with(Cell::get), 0);
    let mut ty = SimpleType::atomic(BuiltIn::String);
    for _ in 0..31 {
        ty = SimpleType {
            variety: SimpleVariety::Union(vec![SimpleRef::Inline(Arc::new(ty))]),
            ..SimpleType::atomic(BuiltIn::String)
        };
    }
    ty.facets.enumeration = vec!["value".into()];
    SIMPLE_VALIDATIONS.with(|count| count.set(0));
    checker
        .check_enumeration_namespaces(&ty)
        .expect("namespace-free union");
    assert_eq!(SIMPLE_VALIDATIONS.with(Cell::get), 0);
}

#[test]
fn campaign_unconstrained_atomic_union_members_skip_recursive_validation_and_ur_types_keep_namespaces()
 {
    let doc = crate::dom::ReadOnlyDocument::parse(
        crate::stream::adapters::StringEventReader::from_str("<r/>"),
    )
    .expect("document");
    let mut schema = Schema::new();
    schema.simple_types_ns.insert(
        expanded_key(Some("urn:user"), "anyType"),
        Arc::new(SimpleType::atomic(BuiltIn::Int)),
    );
    let checker = Checker::new(&schema, &doc);
    SIMPLE_VALIDATIONS.with(|count| count.set(0));
    let union = SimpleType {
        variety: SimpleVariety::Union(vec![SimpleRef::Inline(Arc::new(SimpleType::atomic(
            BuiltIn::Int,
        )))]),
        ..SimpleType::atomic(BuiltIn::String)
    };
    assert!(
        checker
            .union_member_match(&SimpleRef::Inline(Arc::new(union)), "12", None)
            .is_some()
    );
    assert_eq!(SIMPLE_VALIDATIONS.with(Cell::get), 1);
    for local in ["anyType", "anySimpleType"] {
        checker
            .validate_named_value_constraint(
                &expanded_key(Some(XSD_NS), local),
                "not-an-integer",
                None,
            )
            .expect("built-in ur type");
    }
    assert!(
        checker
            .validate_named_value_constraint(
                &expanded_key(Some("urn:user"), "anyType"),
                "not-an-integer",
                None
            )
            .is_err()
    );
}
