// Node-set-to-value conversions: `string()`, `number()`, and `boolean()` applied to a node-set
// argument, each exercising a different core-type coercion.

consuming_benchmark!(
    NODESET_TO_STRING,
    register_case_nodeset_to_string,
    XPATH_GROUP,
    "nodeset_to_string",
    [string_conv(precompiled(doc(), "string(//item)")),],
    fn nodeset_to_string(input: (Document, XPath)) -> usize {
        let (document, xp) = input;
        xp.evaluate(black_box(&document).root().as_node())
            .unwrap()
            .into_string(&document)
            .len()
    }
);

consuming_benchmark!(
    NODESET_TO_NUMBER,
    register_case_nodeset_to_number,
    XPATH_GROUP,
    "nodeset_to_number",
    [number_conv(precompiled(doc(), "number(//item[1])")),],
    fn nodeset_to_number(input: (Document, XPath)) -> f64 {
        let (document, xp) = input;
        xp.evaluate(black_box(&document).root().as_node())
            .unwrap()
            .to_number(&document)
    }
);

consuming_benchmark!(
    NODESET_TO_BOOLEAN,
    register_case_nodeset_to_boolean,
    XPATH_GROUP,
    "nodeset_to_boolean",
    [boolean_conv(precompiled(doc(), "boolean(//item)")),],
    fn nodeset_to_boolean(input: (Document, XPath)) -> bool {
        let (document, xp) = input;
        xp.evaluate(black_box(&document).root().as_node())
            .unwrap()
            .to_boolean()
    }
);

fn sequence_document(n: usize) -> Document {
    let mut xml = String::from("<root>");
    for i in 0..n {
        xml.push_str(&format!("<item>value-{i}</item>"));
    }
    xml.push_str("</root>");
    Document::parse(StringEventReader::from_str(&xml))
        .unwrap()
}

fn scalar_sequence(n: usize) -> String {
    let mut sequence = String::from("(");
    for i in 0..n {
        if i != 0 {
            sequence.push(',');
        }
        sequence.push_str(&format!("'value-{i}'"));
    }
    sequence.push(')');
    sequence
}

fn sequence_function(function: &str, nodes: bool, n: usize) -> (Document, XPath) {
    let argument = if nodes {
        String::from("/root/item")
    } else {
        scalar_sequence(n)
    };
    let expression = if function == "string-join" {
        format!("{function}({argument}, '|')")
    } else {
        format!("{function}({argument})")
    };
    (sequence_document(n), XPath::compile(&expression).unwrap())
}

fn sequence_function_pair(function: &str, n: usize) -> (Document, XPath, XPath) {
    let (document, nodes) = sequence_function(function, true, n);
    let (_, scalars) = sequence_function(function, false, n);
    (document, nodes, scalars)
}

fn value_cardinality(value: &Value) -> usize {
    match value {
        Value::Nodes(items) => items.len(),
        Value::Seq(items) => items.len(),
        _ => 1,
    }
}
