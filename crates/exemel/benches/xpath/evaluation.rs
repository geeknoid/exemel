fn doc() -> Document {
    let mut s = String::from("<root>");
    for i in 0..300 {
        s.push_str(&format!("<item>{i}</item>"));
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

fn attr_doc() -> Document {
    let mut s = String::from("<root>");
    for i in 0..300 {
        s.push_str(&format!("<item a=\"1\" b=\"2\" c=\"3\">{i}</item>"));
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

// Document with DTD-declared ID attributes so the `id()` function has an ID index to resolve.
fn id_doc() -> Document {
    let mut s = String::from("<!DOCTYPE root [<!ATTLIST item ref ID #IMPLIED>]><root>");
    for i in 0..300 {
        s.push_str(&format!("<item ref=\"i{i}\">{i}</item>"));
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

// Namespace-heavy document for the `namespace::` axis.
fn ns_doc() -> Document {
    let mut s = String::from(r#"<root xmlns:a="urn:a" xmlns:b="urn:b" xmlns:c="urn:c">"#);
    for i in 0..300 {
        s.push_str(&format!("<a:item b:id=\"{i}\">{i}</a:item>"));
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

// A flat document with `n` `<item>` elements, for node-set-cardinality scaling.
fn cardinality_doc(n: usize) -> Document {
    let mut s = String::from("<root>");
    for i in 0..n {
        s.push_str(&format!("<item>{i}</item>"));
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

// Node-set function family: `id()` resolution through the ID index, and a three-way union that
// forces a document-order sort with duplicate removal.
consuming_benchmark!(
    NODESET_FUNCTION_EVAL,
    register_case_nodeset_function_eval,
    XPATH_GROUP,
    "nodeset_function_eval",
    [
        id(precompiled(id_doc(), "id('i50 i150 i250')")),
        union(precompiled(wide_child_doc(), "//note | //item | //*")),
    ],
    fn nodeset_function_eval(input: (Document, XPath)) -> usize {
        let (document, xp) = input;
        xp.select_nodes(black_box(&document).root().as_node())
            .unwrap()
            .len()
    }
);

// Number function family: `sum`/`count` (string-to-number coercion across a node-set).
consuming_benchmark!(
    FUNCTION_NUMBER_EVAL,
    register_case_function_number_eval,
    XPATH_GROUP,
    "function_number_eval",
    [sum_count(precompiled(
        wide_child_doc(),
        "sum(//note) + count(//item)"
    )),],
    fn function_number_eval(input: (Document, XPath)) -> usize {
        let (document, xp) = input;
        xp.evaluate(black_box(&document).root().as_node())
            .unwrap()
            .to_number(&document) as usize
    }
);

// Boolean function family: `not`/`true`/`false`/`and`/`or` composition.
consuming_benchmark!(
    FUNCTION_BOOLEAN_EVAL,
    register_case_function_boolean_eval,
    XPATH_GROUP,
    "function_boolean_eval",
    [boolean_ops(precompiled(
        doc(),
        "not(/root/item[1]/@missing) and (true() or false())"
    )),],
    fn function_boolean_eval(input: (Document, XPath)) -> bool {
        let (document, xp) = input;
        xp.evaluate(black_box(&document).root().as_node())
            .unwrap()
            .to_boolean()
    }
);

// Node-set-cardinality scaling: the same `//item` selection at 100 / 1,000 / 10,000 elements
// (compile excluded from measurement).
consuming_benchmark!(
    NODESET_CARDINALITY_SCALE,
    register_case_nodeset_cardinality_scale,
    XPATH_GROUP,
    "nodeset_cardinality_scale",
    [
        x100(precompiled(cardinality_doc(100), "//item")),
        x1000(precompiled(cardinality_doc(1_000), "//item")),
        x10000(precompiled(cardinality_doc(10_000), "//item")),
    ],
    fn nodeset_cardinality_scale(input: (Document, XPath)) -> usize {
        let (document, xp) = input;
        xp.select_nodes(black_box(&document).root().as_node())
            .unwrap()
            .len()
    }
);
