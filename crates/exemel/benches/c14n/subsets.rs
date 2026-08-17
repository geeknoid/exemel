// A document-subset node-set (as an `XPath` reference such as `xpointer(id('…'))` would produce):
// every `<item>` element/attribute/namespace node except the first, so `canonicalize_subset`'s
// distinct code path — element-outside-the-set-but-descendants-processed, deferred end tags, and
// per-node in/out-of-set filtering — actually runs (not just the whole-subtree fast path).

fn subset_doc_and_set() -> (Document, BTreeSet<NodeHandle>) {
    use exemel::xpath::{Value, XPath};
    let mut s = String::from(r#"<root xmlns:a="urn:a">"#);
    for i in 0..300 {
        s.push_str(&format!("<a:item id=\"{i}\">value {i}</a:item>"));
    }
    s.push_str("</root>");
    let mut doc =
        Document::parse(StringEventReader::from_str(&s))
            .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let compiled = XPath::compile("(//. | //@* | //namespace::*)[position() > 1]").unwrap();
    let Value::Nodes(nodes) = compiled
        .evaluate_with(
            NavigatorExt::node(&doc, doc.root_handle().as_node())
                .expect("retained source node"),
            &Context::new(),
        )
        .unwrap()
    else {
        panic!("expected a node-set");
    };
    let set: BTreeSet<NodeHandle> = nodes.into_iter().collect();
    (doc, set)
}

// A document-subset depth ladder with constant element, attribute, and namespace-node counts.
// Each rung contains `width * depth` elements, with pairs chosen to keep that product fixed, so an
// O(n*depth) ancestor walk grows with depth while an O(n) scheme stays flat. Selecting everything
// but the first node exercises orphan elements, deferred end tags, and per-node filtering. Depth
// remains below the reader's default limit of 512.
fn deep_subset_doc_and_set(depth: usize, width: usize) -> (Document, BTreeSet<NodeHandle>) {
    use exemel::xpath::{Value, XPath};
    let mut s = String::from(r#"<root xmlns:a="urn:a">"#);
    for w in 0..width {
        for d in 0..depth {
            let _ = write!(s, r#"<a:e{w}_{d} id="{w}_{d}">"#);
        }
        s.push_str("leaf");
        for d in (0..depth).rev() {
            let _ = write!(s, "</a:e{w}_{d}>");
        }
    }
    s.push_str("</root>");
    let mut doc =
        Document::parse(StringEventReader::from_str(&s))
            .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let compiled = XPath::compile("(//. | //@* | //namespace::*)[position() > 1]").unwrap();
    let Value::Nodes(nodes) = compiled
        .evaluate_with(
            NavigatorExt::node(&doc, doc.root_handle().as_node())
                .expect("retained source node"),
            &Context::new(),
        )
        .unwrap()
    else {
        panic!("expected a node-set");
    };
    let set: BTreeSet<NodeHandle> = nodes.into_iter().collect();
    assert!(!set.is_empty(), "deep subset node-set must be non-empty");
    (doc, set)
}

// Document-subset (node-set) canonicalization exercises selection traversal rather than the
// whole-document event adapter. This is the code path `dsig`
// exercises for an `xpointer(id(…))`-style reference.
consuming_benchmark!(
    CANON_SUBSET,
    register_case_canon_subset,
    C14N_GROUP,
    "canon_subset",
    [subset(subset_doc_and_set()),],
    fn canon_subset(input: (Document, BTreeSet<NodeHandle>)) -> usize {
        let (document, set) = input;
        CanonicalizationEngine::builder()
            .build()
            .collect_subset(black_box(&document), &set)
            .len()
    }
);
