// Iterative node count over any `Navigator` source, so the read-only and mutable stores are walked
// through the identical generic path for a fair comparison.

fn count_nodes<N: Navigator>(root: NodeRef<'_, N>) -> usize {
    copy_fixtures::count_nodes(root)
}

/// A deeply-nested document parameterized by depth, for depth-scaling benches.
fn deep_n(depth: usize) -> Document {
    let mut s = String::new();
    for _ in 0..depth {
        s.push_str("<a>");
    }
    s.push_str("leaf");
    for _ in 0..depth {
        s.push_str("</a>");
    }
    // Depths used by callers here stay within the default `max_depth` (512); raise the limit
    // anyway so this helper is safe for any depth a caller passes.
    {
        let load_options: &DocumentLoadOptions =
            &DocumentLoadOptions::from(DocumentOptions::from(
                ReaderOptions::default().with_max_depth(depth.max(512) + 8),
            ));
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                &s,
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
    .unwrap()
}

consuming_benchmark!(
    MUTABLE_WALK,
    register_case_mutable_walk,
    DOM_GROUP,
    "mutable_walk",
    [doc(walk_document()),],
    fn mutable_walk(doc: Document) -> usize {
        count_nodes(black_box(&doc).root().as_node())
    }
);

consuming_benchmark!(
    WALK_SHAPES,
    register_case_walk_shapes,
    DOM_GROUP,
    "walk_shapes",
    [deep(deep_document()), wide(wide_document()),],
    fn walk_shapes(doc: Document) -> usize {
        black_box(&doc).root().as_node().descendants().count()
    }
);

// Ancestor-chain walk from every leaf up to the root of a deep tree.
consuming_benchmark!(
    ANCESTORS_WALK,
    register_case_ancestors_walk,
    DOM_GROUP,
    "ancestors_walk",
    [deep(deep_document()),],
    fn ancestors_walk(doc: Document) -> usize {
        let leaves: Vec<_> = doc
            .root()
            .as_node().descendants()
            .filter(|n| n.first_child().is_none())
            .collect();
        let mut acc = 0usize;
        for leaf in leaves {
            acc += black_box(leaf).ancestors().count();
        }
        acc
    }
);

// Forward and reverse sibling axes over a wide flat tree.
consuming_benchmark!(
    SIBLING_AXES,
    register_case_sibling_axes,
    DOM_GROUP,
    "sibling_axes",
    [wide(wide_document()),],
    fn sibling_axes(doc: Document) -> usize {
        let first = doc.document_element().unwrap().as_node().first_child().unwrap();
        let last = doc.root().as_node().descendants().last().unwrap();
        black_box(first).following_siblings().count() + black_box(last).preceding_siblings().count()
    }
);

// Depth scaling: nesting depth 16 / 32 / 64 (ancestor-walk / recursion cost).
consuming_benchmark!(
    WALK_DEPTH_SCALE,
    register_case_walk_depth_scale,
    DOM_GROUP,
    "walk_depth_scale",
    [d16(deep_n(16)), d32(deep_n(32)), d64(deep_n(64)),],
    fn walk_depth_scale(doc: Document) -> usize {
        black_box(&doc).root().as_node().descendants().count()
    }
);
