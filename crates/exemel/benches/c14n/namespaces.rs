// Namespace-heavy document: many prefixes declared and used, exercising the namespace rendering
// and in-scope tracking on every element.

fn ns_doc() -> Document {
    let mut s =
        String::from(r#"<root xmlns:a="urn:a" xmlns:b="urn:b" xmlns:c="urn:c" xmlns="urn:d">"#);
    for i in 0..300 {
        s.push_str(&format!(
            r#"<a:item b:id="{i}" c:k="v"><b:child a:x="1">t</b:child></a:item>"#
        ));
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

// A deeply nested, namespace-bearing document, for the depth axis.
//
// Every other corpus here is two levels deep at most, which makes an ancestor re-walk during
// namespace computation indistinguishable from a constant: the cost per element is bounded by a
// depth of 2 regardless of how the algorithm is written. Nesting one element per level makes the
// element count equal the depth, so an O(n * depth) algorithm grows quadratically across the
// ladder below while an O(n) one grows linearly, and the two are told apart by inspection.
//
// Capped below the reader's default `max_depth` of 512.
fn deep_ns_doc(depth: usize) -> Document {
    let mut s =
        String::from(r#"<root xmlns:a="urn:a" xmlns:b="urn:b" xmlns:c="urn:c" xmlns="urn:d">"#);
    for i in 0..depth {
        let _ = write!(s, r#"<a:n{i} b:id="{i}" c:k="v">"#);
    }
    s.push_str("leaf");
    for i in (0..depth).rev() {
        let _ = write!(s, "</a:n{i}>");
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

// Exclusive canonicalization over the depth ladder. Exclusive mode is the one that computes the
// visibly-utilized namespace set per element, so it is where an ancestor re-walk would live.
consuming_benchmark!(
    CANON_EXCLUSIVE_DEPTH_SCALE,
    register_case_canon_exclusive_depth_scale,
    C14N_GROUP,
    "canon_exclusive_depth_scale",
    [
        d16(deep_ns_doc(16)),
        d32(deep_ns_doc(32)),
        d64(deep_ns_doc(64)),
    ],
    fn canon_exclusive_depth_scale(document: Document) -> usize {
        let root = document
            .document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap();
        (CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .build())
        .collect_subtree(
            NavigatorExt::node(black_box(&document), root)
                .expect("retained source node"),
        )
        .len()
    }
);

// The inclusive counterpart over the same ladder, so a depth effect specific to the exclusive
// namespace computation can be separated from one inherent to walking a deep tree.
consuming_benchmark!(
    CANON_DEPTH_SCALE,
    register_case_canon_depth_scale,
    C14N_GROUP,
    "canon_depth_scale",
    [
        d16(deep_ns_doc(16)),
        d32(deep_ns_doc(32)),
        d64(deep_ns_doc(64)),
    ],
    fn canon_depth_scale(document: Document) -> usize {
        CanonicalizationEngine::builder()
            .build()
            .collect_document(black_box(&document))
            .len()
    }
);

// Subset canonicalization at 512 elements per rung (32*16 = 16*32 = 8*64), isolating the
// per-element ancestor-walk cost that the flat `canon_subset` corpus cannot expose.
consuming_benchmark!(
    CANON_SUBSET_DEPTH_SCALE,
    register_case_canon_subset_depth_scale,
    C14N_GROUP,
    "canon_subset_depth_scale",
    [
        d16(deep_subset_doc_and_set(16, 32)),
        d32(deep_subset_doc_and_set(32, 16)),
        d64(deep_subset_doc_and_set(64, 8)),
    ],
    fn canon_subset_depth_scale(input: (Document, BTreeSet<NodeHandle>)) -> usize {
        let (document, set) = input;
        let out = CanonicalizationEngine::builder()
            .build()
            .collect_subset(black_box(&document), black_box(&set));
        assert!(
            !out.is_empty(),
            "subset canonicalization produced empty output"
        );
        out.len()
    }
);

consuming_benchmark!(
    CANON_NAMESPACES,
    register_case_canon_namespaces,
    C14N_GROUP,
    "canon_namespaces",
    [ns(ns_doc()),],
    fn canon_namespaces(document: Document) -> usize {
        CanonicalizationEngine::builder()
            .build()
            .collect_document(black_box(&document))
            .len()
    }
);
