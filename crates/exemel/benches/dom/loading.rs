fn document() -> String {
    copy_fixtures::canonical_document()
}

// A deeply nested tree (recursion / ancestor-walk cost) and a wide tree (flat sibling iteration).
fn deep_document() -> Document {
    let mut s = String::new();
    for _ in 0..64 {
        s.push_str("<a>");
    }
    s.push_str("leaf");
    for _ in 0..64 {
        s.push_str("</a>");
    }
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

fn wide_document() -> Document {
    let mut s = String::from("<root>");
    for i in 0..3000 {
        s.push_str(&format!("<c>{i}</c>"));
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

/// A flat document with `n` `<item>` elements, for size-scaling benches.
fn doc_n(n: usize) -> String {
    let mut s = String::from("<root>");
    for i in 0..n {
        s.push_str(&format!("<item id=\"{i}\">value {i}</item>"));
    }
    s.push_str("</root>");
    s
}

fn append_parsed_fixture(input: String) -> (Document, NodeHandle, String) {
    let (doc, parent, _) = append_destination(0);
    (doc, parent, input)
}

consuming_benchmark!(
    PARSE_AND_WALK,
    register_case_parse_and_walk,
    DOM_GROUP,
    "parse_and_walk",
    [doc(document()),],
    fn parse_and_walk(xml: String) -> usize {
        let doc = Document::parse(
            StringEventReader::from_str(black_box(&xml)),
        )
        .unwrap();
        doc.root().as_node().descendants().count()
    }
);

fn walk_document() -> Document {
    Document::parse(StringEventReader::from_str(
        &(document()),
    ))
    .unwrap()
}

// Read-only projection: build the compact `ReadOnlyDocument` and walk it, vs. walking the mutable DOM.
consuming_benchmark!(
    READ_ONLY_BUILD_AND_WALK,
    register_case_read_only_build_and_walk,
    DOM_GROUP,
    "read_only_build_and_walk",
    [doc(walk_document()),],
    fn read_only_build_and_walk(doc: Document) -> usize {
        let ro = ReadOnlyDocument::from_document(black_box(&doc))
            .expect("document fits read-only storage");
        count_nodes(ro.root().as_node())
    }
);

// Compare direct packed parsing, which skips the mutable arena, with
// `read_only_build_and_walk`, which converts through `Document`.
consuming_benchmark!(
    READ_ONLY_PARSE_AND_WALK,
    register_case_read_only_parse_and_walk,
    DOM_GROUP,
    "read_only_parse_and_walk",
    [doc(document()),],
    fn read_only_parse_and_walk(xml: String) -> usize {
        let ro = ReadOnlyDocument::parse(
            StringEventReader::from_str(black_box(&xml)),
        )
        .unwrap();
        count_nodes(ro.root().as_node())
    }
);

// The conversion route to the same destination, from already-parsed text, so the pair differ only
// in whether the mutable tree is built on the way.
consuming_benchmark!(
    READ_ONLY_CONVERT_AND_WALK,
    register_case_read_only_convert_and_walk,
    DOM_GROUP,
    "read_only_convert_and_walk",
    [doc(document()),],
    fn read_only_convert_and_walk(xml: String) -> usize {
        let doc = Document::parse(
            StringEventReader::from_str(black_box(&xml)),
        )
        .unwrap();
        let ro = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
        count_nodes(ro.root().as_node())
    }
);

// Size scaling: the same flat shape at 1x / 10x / 100x, so scaling behaviour (not just a fixed
// instruction count) is visible for parse + tree-build.
consuming_benchmark!(
    PARSE_SCALE,
    register_case_parse_scale,
    DOM_GROUP,
    "parse_scale",
    [x1(doc_n(500)), x10(doc_n(5_000)), x100(doc_n(100_000)),],
    fn parse_scale(xml: String) -> usize {
        let doc = Document::parse(
            StringEventReader::from_str(black_box(&xml)),
        )
        .unwrap();
        doc.root().as_node().descendants().count()
    }
);
