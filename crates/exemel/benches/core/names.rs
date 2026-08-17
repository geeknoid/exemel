/// A mix of valid and invalid XML names, for the `is_valid_name` validation path.
fn name_corpus() -> Vec<String> {
    let mut v = Vec::new();
    for i in 0..500 {
        v.push(format!("valid-name.{i}_ok"));
        v.push(format!("1invalid-{i}")); // starts with a digit: not a valid `NameStartChar`
    }
    v
}

consuming_benchmark!(
    VALIDATE_NAMES,
    register_case_validate_names,
    CORE_GROUP,
    "validate_names",
    [names(name_corpus()),],
    fn validate_names(names: Vec<String>) -> usize {
        black_box(&names)
            .iter()
            .filter(|n| is_valid_name(n.as_str()))
            .count()
    }
);

consuming_benchmark!(
    CLASSIFY_CHARS,
    register_case_classify_chars,
    CORE_GROUP,
    "classify_chars",
    [classify(char_class_corpus()),],
    fn classify_chars(text: String) -> usize {
        black_box(&text)
            .chars()
            .filter(|&c| is_name_start(c) || is_name_char(c))
            .count()
    }
);

/// Qualified names in both prefixed and unprefixed forms, for the `QName` split/validate path.
fn qname_corpus() -> Vec<String> {
    (0..1000)
        .map(|i| {
            if i % 2 == 0 {
                format!("ns{}:local{i}", i % 10)
            } else {
                format!("local{i}")
            }
        })
        .collect()
}

consuming_benchmark!(
    SPLIT_QNAMES,
    register_case_split_qnames,
    CORE_GROUP,
    "split_qnames",
    [split(qname_corpus()),],
    fn split_qnames(names: Vec<String>) -> usize {
        black_box(&names)
            .iter()
            .filter_map(|n| split_qname_validated(n))
            .count()
    }
);

/// Interned `QName`s for the display-formatting path (`prefix:local` reconstruction).
fn qname_display_corpus() -> QNameDisplayCorpus {
    QNameDisplayCorpus::new(500)
}

consuming_benchmark!(
    QNAME_TO_DISPLAY_STRING,
    register_case_qname_to_display_string,
    CORE_GROUP,
    "qname_to_display_string",
    [display(qname_display_corpus()),],
    fn qname_to_display_string(input: QNameDisplayCorpus) -> usize {
        input.run()
    }
);

/// Two independently-populated interners holding the same logical names, for the cross-interner
/// `ExpandedName::equals_across` comparison path.
fn expanded_name_pairs() -> ExpandedNameCorpus {
    ExpandedNameCorpus::new(500)
}

consuming_benchmark!(
    EXPANDED_NAME_EQUALS_ACROSS,
    register_case_expanded_name_equals_across,
    CORE_GROUP,
    "expanded_name_equals_across",
    [cross(expanded_name_pairs()),],
    fn expanded_name_equals_across(input: ExpandedNameCorpus) -> usize {
        input.run()
    }
);

/// The five predefined XML entity names, repeated, for the entity-name-to-char decode path.
fn entity_name_corpus() -> Vec<&'static str> {
    ["amp", "lt", "gt", "quot", "apos"]
        .into_iter()
        .cycle()
        .take(2000)
        .collect()
}

consuming_benchmark!(
    CLASSIFY_CHARS_SCALE,
    register_case_classify_chars_scale,
    CORE_GROUP,
    "classify_chars_scale",
    [
        x1(char_class_corpus_n(200)),
        x10(char_class_corpus_n(2_000)),
        x100(char_class_corpus_n(20_000)),
    ],
    fn classify_chars_scale(text: String) -> usize {
        black_box(&text)
            .chars()
            .filter(|&c| is_name_start(c) || is_name_char(c))
            .count()
    }
);

/// A long run of text mixing name-start, name-continuation, and non-name characters, for the
/// per-character classification tables (`is_name_start` / `is_name_char`).
fn char_class_corpus() -> String {
    "abc123_:.- <>&\u{300}\u{203F}".repeat(2000)
}

/// Character-classification scanning over inputs of increasing length, for scan-cost scaling.
fn char_class_corpus_n(n: usize) -> String {
    "abc123_:.- <>&\u{300}\u{203F}".repeat(n)
}
