use super::*;

#[test]
fn campaign_nfa_advance_reports_failure_when_character_class_work_exhausts_the_budget() {
    let regex = Regex::compile("([a-z]|[0-9])*");
    let program = regex.program.as_ref().expect("program");
    let mut scratch = Scratch::new(program.insts.len());
    program.add_state(
        program.start,
        &mut scratch.current,
        &mut scratch.seen,
        &mut scratch.stack,
        &mut 0,
    );
    let mut steps = MAX_MATCH_STEPS - scratch.current.len() as u64;
    assert!(!program.advance('a', &mut scratch, &mut steps));
    assert!(steps > MAX_MATCH_STEPS);
}

#[test]
fn campaign_regex_fast_paths_spend_no_table_budget_and_allocate_no_match_scratch() {
    for (pattern, value) in [("abc", "abc"), ("a+", "aaaa")] {
        let mut table_budget = 256;
        let (regex, _) = Regex::compile_with_budget(
            pattern,
            RegexConfig::default(),
            usize::MAX,
            &mut table_budget,
        )
        .expect("bounded fast-path pattern");
        assert_eq!(table_budget, 256, "{pattern}");
        let mut scratch = MatchScratch::default();
        let mut allowance = 100;
        assert_eq!(
            regex.match_charged(value, &mut scratch, &mut allowance),
            PatternMatch::Matched
        );
        assert!(scratch.0.is_none(), "{pattern}");
    }
}

#[test]
fn campaign_regex_scratch_growth_discards_old_rows_and_retains_the_largest_program() {
    fn without_table(pattern: &str) -> Regex {
        let mut regex = Regex::compile(pattern);
        Arc::get_mut(regex.program.as_mut().expect("compiled pattern"))
            .expect("unique program")
            .dfa = None;
        regex
    }
    let small = without_table("(a|b)c");
    let large = without_table("(a|b|c|d|e|f|g|h|i|j)z");
    let width = large.program.as_ref().expect("large program").insts.len();
    let mut scratch = MatchScratch::default();
    for (index, (regex, value)) in [(&small, "ac"), (&large, "az"), (&small, "ac")]
        .into_iter()
        .enumerate()
    {
        assert_eq!(
            regex.match_charged(value, &mut scratch, &mut 1000),
            PatternMatch::Matched
        );
        if index == 0 {
            continue;
        }
        let states = scratch.0.as_ref().expect("state-set scratch");
        for set in [&states.current, &states.next, &states.seen] {
            assert_eq!(set.dense.capacity(), width);
            assert_eq!(set.sparse.len(), width);
        }
    }
}

#[test]
fn campaign_regex_visit_cap_accepts_exactly_one_full_allowance() {
    let regex = Regex::compile("a+");
    let length = usize::try_from(MAX_MATCH_STEPS / 5).expect("bounded match length");
    let value = "a".repeat(length);
    let mut allowance = u64::MAX;
    assert_eq!(
        regex.match_charged(&value, &mut MatchScratch::default(), &mut allowance),
        PatternMatch::Matched
    );
    assert_eq!(allowance, u64::MAX - 5 * length as u64);
}

#[test]
fn campaign_parser_rejects_incomplete_branches_classes_and_overflowing_bounds() {
    for pattern in [
        "a|(",
        "[\\",
        "[\\p",
        "[\\p{",
        r"\p{L",
        "[\\p{DefinitelyNotACategory}]",
        "a{42949672960}",
        "a{99999999999}",
        "a{2",
    ] {
        assert!(!Regex::compile(pattern).is_valid(), "{pattern:?}");
    }
    for (pattern, accepted, rejected) in [
        ("a{12}", "aaaaaaaaaaaa", "aaaaaaaaaaa"),
        ("a{2,}", "aaa", "a"),
        (r"[\i]", "λ", "1"),
        (r"[\c]", "1", "!"),
        (r"[\I]", "1", "λ"),
        (r"[\C]", "!", "1"),
        ("[λμ-[μ-[μ]]]", "μ", "x"),
    ] {
        let regex = Regex::compile(pattern);
        assert!(regex.is_valid(), "{pattern:?}");
        assert!(regex.is_match(accepted), "{pattern:?}: {accepted:?}");
        assert!(!regex.is_match(rejected), "{pattern:?}: {rejected:?}");
    }
    assert!(
        !Regex::compile_with(
            r"[\p{IsNoSuchBlock}]",
            RegexConfig {
                unknown_block: UnknownBlockPolicy::Error,
                ..RegexConfig::default()
            },
        )
        .is_valid()
    );
}

#[test]
fn campaign_instruction_sizing_propagates_oversized_children() {
    let oversized = || Node::Repeat {
        node: Box::new(Node::Char('x')),
        min: u32::MAX,
        max: Some(u32::MAX),
    };
    assert_eq!(
        Node::Concat(vec![oversized(), Node::Char('b')]).instruction_len(),
        None
    );
    assert_eq!(
        Node::Alt(vec![oversized(), Node::Char('b')]).instruction_len(),
        None
    );
    let mut budget = 0;
    let (regex, used) = Regex::compile_with_budget("[", RegexConfig::default(), 0, &mut budget)
        .expect("malformed patterns do not consume instruction budget");
    assert!(!regex.is_valid());
    assert_eq!(used, 0);
}
