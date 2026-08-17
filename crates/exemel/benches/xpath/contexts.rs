// XSLT evaluates each `select` and `test` once for each matched node. These cases evaluate one
// compiled expression with each of `CONTEXT_ITEMS` items as the context node, so the work that
// repeats for each context is measured. Divide a count by `CONTEXT_ITEMS` for the cost of one
// call. Each `test` case evaluates as `xsl:if` does, each `select` case as `xsl:for-each`, and each
// `string` case as `xsl:value-of`.

const CONTEXT_ITEMS: usize = 300;

fn context_doc() -> Document {
    let mut s = String::from(r#"<root xmlns:p="urn:p">"#);
    for i in 0..CONTEXT_ITEMS {
        let kind = if i % 3 == 0 { "match" } else { "other" };
        s.push_str(&format!(
            r#"<item kind="{kind}"><a><b/></a><a><b><c/></b></a><description><paragraph>{i}</paragraph></description><p:info><p:note>{i}</p:note></p:info></item>"#
        ));
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

#[derive(Clone, Copy)]
enum Mode {
    Test,
    Select,
    String,
}

struct PerContext {
    document: Document,
    xp: XPath,
    context: Context,
    mode: Mode,
}

fn per_context_run(input: &PerContext) -> usize {
    let items = input
        .document
        .document_element()
        .unwrap()
        .as_node()
        .child_elements();
    let mut total = 0;
    for item in items {
        let node = item.as_node();
        total += match input.mode {
            Mode::Test => usize::from(input.xp.evaluate_boolean_with(node, &input.context).unwrap()),
            Mode::Select => input.xp.select_nodes_with(node, &input.context).unwrap().len(),
            Mode::String => input.xp.evaluate_string_with(node, &input.context).unwrap().len(),
        };
    }
    total
}

fn per_context(expr: &str, mode: Mode, expected: usize) -> PerContext {
    let input = PerContext {
        document: context_doc(),
        xp: XPath::compile(expr).unwrap(),
        context: Context::new().with_namespace("p", "urn:p"),
        mode,
    };
    // A case that matched nothing would measure an early exit, not the work repeated per context.
    assert_eq!(per_context_run(&input), expected, "{expr}");
    input
}

consuming_benchmark!(
    PER_CONTEXT_EVAL,
    register_case_per_context_eval,
    XPATH_GROUP,
    "per_context_eval",
    // Keep the workload frame visible through nested evaluator calls, or Dhat drops their blocks.
    gungraun_config =
        LibraryBenchmarkConfig::default().tool(Dhat::with_args(["--num-callers=256"])),
    [
        attribute_literal(per_context("@kind = 'match'", Mode::Test, CONTEXT_ITEMS / 3)),
        existence_path(per_context("a/b/c", Mode::Test, CONTEXT_ITEMS)),
        long_names_test(per_context("description/paragraph", Mode::Test, CONTEXT_ITEMS)),
        prefixed_names_test(per_context("p:info/p:note", Mode::Test, CONTEXT_ITEMS)),
        long_names_select(per_context("description/paragraph", Mode::Select, CONTEXT_ITEMS)),
        prefixed_names_select(per_context("p:info/p:note", Mode::Select, CONTEXT_ITEMS)),
        // "2000" and "0.25" for each item: an integer-valued and a fractional number-to-string.
        integer_string(per_context("count(a) * 1000", Mode::String, 4 * CONTEXT_ITEMS)),
        fraction_string(per_context("count(a) div 8", Mode::String, 4 * CONTEXT_ITEMS)),
    ],
    fn per_context_eval(input: PerContext) -> usize {
        per_context_run(black_box(&input))
    }
);

// One context evaluates `steps` single-step expressions in a cycle for each item, as a stylesheet
// with many `select` and `test` expressions does. Each expression is compiled separately, so each
// has its own step. With `intern`, the document interns a new name after each item.
struct ContextCycle {
    document: Document,
    xps: Vec<XPath>,
    context: Context,
    intern: bool,
}

fn context_cycle_run(input: &mut ContextCycle, intern: bool) -> usize {
    let root = input.document.document_element_handle().unwrap();
    let items: Vec<_> = input
        .document
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .map(ElementRef::handle)
        .collect();
    let mut total = 0;
    for (index, item) in items.into_iter().enumerate() {
        let node = input.document.resolve_element(item).unwrap().as_node();
        for xp in &input.xps {
            total += usize::from(xp.evaluate_boolean_with(node, &input.context).unwrap());
        }
        if intern {
            input
                .document
                .edit_element(root)
                .unwrap()
                .append_element(format!("interned{index}"))
                .unwrap();
        }
    }
    total
}

fn context_cycle(steps: usize, intern: bool) -> ContextCycle {
    const NAMES: [&str; 3] = ["a", "description", "p:info"];
    let mut input = ContextCycle {
        document: context_doc(),
        xps: (0..steps)
            .map(|index| XPath::compile(NAMES[index % NAMES.len()]).unwrap())
            .collect(),
        context: Context::new().with_namespace("p", "urn:p"),
        intern,
    };
    // This also leaves the context past its first evaluation, so the measured run can use the cache.
    assert_eq!(context_cycle_run(&mut input, false), steps * CONTEXT_ITEMS);
    input
}

consuming_benchmark!(
    PER_CONTEXT_STEP_CYCLE,
    register_case_per_context_step_cycle,
    XPATH_GROUP,
    "per_context_step_cycle",
    [
        steps_16(context_cycle(16, false)),
        steps_32(context_cycle(32, false)),
        steps_48(context_cycle(48, false)),
        steps_16_interning(context_cycle(16, true)),
    ],
    fn per_context_step_cycle(mut input: ContextCycle) -> usize {
        let intern = input.intern;
        context_cycle_run(black_box(&mut input), intern)
    }
);
