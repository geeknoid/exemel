fn ns_document() -> Document {
    let mut s =
        String::from(r#"<root xmlns:a="urn:a" xmlns:b="urn:b" xmlns:c="urn:c" xmlns="urn:d">"#);
    for _ in 0..300 {
        s.push_str(r#"<a:x xmlns:d="urn:e"><b:y><c:z>t</c:z></b:y></a:x>"#);
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

/// A wide root scope with records that repeatedly resolve its earliest prefix and prefixed
/// attribute from descendants.
fn inherited_namespace_input(width: usize) -> String {
    let mut s = String::from("<root");
    for prefix in 0..width {
        s.push_str(&format!(r#" xmlns:p{prefix}="urn:p{prefix}""#));
    }
    s.push('>');
    for _ in 0..256 {
        s.push_str(r#"<p0:item p0:attr="v"/>"#);
    }
    s.push_str("</root>");
    s
}

fn inherited_namespace_document(width: usize) -> Document {
    Document::parse(StringEventReader::from_str(
        &(inherited_namespace_input(width)),
    ))
    .unwrap()
}

fn inherited_namespace_append_destination(width: usize) -> (Document, NodeHandle) {
    let mut input = String::from("<host");
    for prefix in 0..width {
        input.push_str(&format!(r#" xmlns:p{prefix}="urn:p{prefix}""#));
    }
    input.push_str("><parent/></host>");
    let doc = Document::parse(StringEventReader::from_str(
        &input,
    ))
    .unwrap();
    let host = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let parent = doc
        .resolve(host)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    (doc, parent)
}

fn namespace_axis_document(depth: usize, width: usize) -> Document {
    let mut input = String::from("<root");
    for prefix in 0..width {
        input.push_str(&format!(r#" xmlns:p{prefix}="urn:root:{prefix}""#));
    }
    input.push('>');
    for level in 0..depth {
        let prefix = level % width.max(1);
        input.push_str(&format!(r#"<level xmlns:p{prefix}="urn:level:{level}">"#));
    }
    for _ in 0..depth {
        input.push_str("</level>");
    }
    input.push_str("</root>");
    {
        let load_options: &DocumentLoadOptions =
            &DocumentLoadOptions::from(DocumentOptions::from(
                ReaderOptions::default().with_max_depth(depth.max(512) + 8),
            ));
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                &input,
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
    .unwrap()
}

/// A single root carrying `n` namespace declarations, for namespace-declaration-count scaling.
fn namespace_decl_count_n(n: usize) -> Document {
    let mut s = String::from("<root");
    for p in 0..n {
        s.push_str(&format!(" xmlns:p{p}=\"urn:p{p}\""));
    }
    s.push('>');
    for i in 0..300 {
        let p = i % n.max(1);
        s.push_str(&format!("<p{p}:item>{i}</p{p}:item>"));
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

fn namespaced_width_document(width: usize) -> Document {
    let mut s = String::from(r#"<root xmlns="urn:source" xmlns:p="urn:p" xmlns:q="urn:q">"#);
    for _ in 0..width {
        s.push_str(r#"<p:item q:a="v"><leaf/></p:item>"#);
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

fn namespaced_depth_document(depth: usize) -> Document {
    let mut s = String::from(r#"<root xmlns="urn:source" xmlns:p="urn:p" xmlns:q="urn:q">"#);
    for _ in 0..depth {
        s.push_str(r#"<p:item q:a="v">"#);
    }
    s.push_str("<leaf/>");
    for _ in 0..depth {
        s.push_str("</p:item>");
    }
    s.push_str("</root>");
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

fn namespaced_width_fragment(width: usize) -> String {
    let mut s = String::from(r#"<root xmlns:p="urn:p" xmlns:q="urn:q">"#);
    for _ in 0..width {
        s.push_str(r#"<p:item q:a="v"><leaf/></p:item>"#);
    }
    s.push_str("</root>");
    s
}

fn namespaced_depth_fragment(depth: usize) -> String {
    let mut s = String::from(r#"<root xmlns:p="urn:p" xmlns:q="urn:q">"#);
    for _ in 0..depth {
        s.push_str(r#"<p:item q:a="v">"#);
    }
    s.push_str("<leaf/>");
    for _ in 0..depth {
        s.push_str("</p:item>");
    }
    s.push_str("</root>");
    s
}

// All three namespace ingress/egress paths must resolve an inherited earliest prefix
// through 32, 128, and 512 bindings. Setup builds the document outside each measurement.
consuming_benchmark!(
    BUILDER_NAMESPACE_SCOPE_WIDTH,
    register_case_builder_namespace_scope_width,
    DOM_GROUP,
    "builder_namespace_scope_width",
    [
        n16(inherited_namespace_input(16)),
        n17(inherited_namespace_input(17)),
        n32(inherited_namespace_input(32)),
        n128(inherited_namespace_input(128)),
        n512(inherited_namespace_input(512)),
    ],
    fn builder_namespace_scope_width(input: String) -> usize {
        let mut reader = StringEventReader::from_str(black_box(&input));
        let mut parser = EventParser::new().unwrap();
        while let Some(event) = reader.next_event() {
            parser.push(&event.unwrap()).unwrap();
        }
        let ParserItem::Complete(doc) =
            parser.finish().unwrap().next_item().unwrap().unwrap()
        else {
            panic!("benchmark input has no external resources")
        };
        doc.root().as_node().descendants().count()
    }
);

consuming_benchmark!(
    APPEND_SINK_NAMESPACE_SCOPE_WIDTH,
    register_case_append_sink_namespace_scope_width,
    DOM_GROUP,
    "append_sink_namespace_scope_width",
    [
        n16(inherited_namespace_append_destination(16)),
        n17(inherited_namespace_append_destination(17)),
        n32(inherited_namespace_append_destination(32)),
        n128(inherited_namespace_append_destination(128)),
        n512(inherited_namespace_append_destination(512)),
    ],
    fn append_sink_namespace_scope_width(
        (mut doc, parent): (Document, NodeHandle),
    ) -> Option<NodeHandle> {
        element!(
            item,
            end,
            qualified("item", "urn:p0", "p0"),
            &[(qualified("attr", "urn:p0", "p0"), "v")],
            &[],
        );
        let mut target = doc.edit(black_box(parent)).unwrap();
        for _ in 0..256 {
            target
                .append_events(EventSequence::new(
                    [reborrow(&item), reborrow(&end)].into_iter(),
                ))
                .unwrap();
        }
        black_box(&doc);
        doc.resolve(parent)
            .unwrap()
            .first_child()
            .map(NodeRef::handle)
    }
);

consuming_benchmark!(
    SERIALIZE_NAMESPACE_SCOPE_WIDTH,
    register_case_serialize_namespace_scope_width,
    DOM_GROUP,
    "serialize_namespace_scope_width",
    [
        n16(inherited_namespace_document(16)),
        n17(inherited_namespace_document(17)),
        n32(inherited_namespace_document(32)),
        n128(inherited_namespace_document(128)),
        n512(inherited_namespace_document(512)),
    ],
    fn serialize_namespace_scope_width(doc: Document) -> usize {
        black_box(&doc).to_xml_string().unwrap().len()
    }
);

// In-scope namespace computation on every element of a namespace-heavy tree.
consuming_benchmark!(
    NAMESPACES_IN_SCOPE,
    register_case_namespaces_in_scope,
    DOM_GROUP,
    "namespaces_in_scope",
    [ns(ns_document()),],
    fn namespaces_in_scope(doc: Document) -> usize {
        let mut acc = 0usize;
        for el in doc.root().as_node().descendants() {
            if let Some(element) = el.as_element() {
                acc += black_box(element).namespaces_in_scope().count();
            }
        }
        acc
    }
);

consuming_benchmark!(
    APPEND_SINK_NAMESPACES_WIDTH,
    register_case_append_sink_namespaces_width,
    DOM_GROUP,
    "append_sink_namespaces_width",
    [wide(append_destination(512)),],
    fn append_sink_namespaces_width(
        (mut doc, parent, width): (Document, NodeHandle, usize),
    ) -> Option<NodeHandle> {
        element!(
            item,
            item_end,
            qualified("item", "urn:p", "p"),
            &[(qualified("a", "urn:q", "q"), "v")],
            &[],
        );
        element!(
            leaf,
            leaf_end,
            XmlName {
                local: "leaf",
                namespace: Some("urn:destination"),
                prefix: None,
            },
            &[],
            &[],
        );
        let mut target = doc.edit(black_box(parent)).unwrap();
        for _ in 0..width {
            target
                .append_events(EventSequence::new(
                    [
                        reborrow(&item),
                        reborrow(&leaf),
                        reborrow(&leaf_end),
                        reborrow(&item_end),
                    ]
                    .into_iter(),
                ))
                .unwrap();
        }
        black_box(&doc);
        doc.resolve(parent)
            .unwrap()
            .first_child()
            .map(NodeRef::handle)
    }
);

consuming_benchmark!(
    APPEND_SINK_NAMESPACES_DEPTH,
    register_case_append_sink_namespaces_depth,
    DOM_GROUP,
    "append_sink_namespaces_depth",
    [
        d16(append_destination(16)),
        d32(append_destination(32)),
        d64(append_destination(64)),
    ],
    fn append_sink_namespaces_depth(
        (mut doc, parent, depth): (Document, NodeHandle, usize),
    ) -> Option<NodeHandle> {
        element!(
            item,
            item_end,
            qualified("item", "urn:p", "p"),
            &[(qualified("a", "urn:q", "q"), "v")],
            &[],
        );
        element!(
            leaf,
            leaf_end,
            XmlName {
                local: "leaf",
                namespace: Some("urn:destination"),
                prefix: None,
            },
            &[],
            &[],
        );
        let events = iter::repeat_with(|| reborrow(&item))
            .take(depth)
            .chain(<[_; 2]>::from((leaf, leaf_end)))
            .chain(iter::repeat_with(|| reborrow(&item_end)).take(depth));
        doc.edit(black_box(parent))
            .unwrap()
            .append_events(EventSequence::new(events))
            .unwrap();
        black_box(&doc);
        doc.resolve(parent)
            .unwrap()
            .first_child()
            .map(NodeRef::handle)
    }
);

consuming_benchmark!(
    FROM_NAV_NAMESPACES_WIDTH,
    register_case_from_nav_namespaces_width,
    DOM_GROUP,
    "from_nav_namespaces_width",
    [wide(namespaced_width_document(512)),],
    fn from_nav_namespaces_width(source: Document) -> Option<NodeHandle> {
        let copy = Document::from_document(black_box(&source)).unwrap();
        black_box(&copy);
        copy.root().as_node().first_child().map(NodeRef::handle)
    }
);

consuming_benchmark!(
    FROM_NAV_NAMESPACES_DEPTH,
    register_case_from_nav_namespaces_depth,
    DOM_GROUP,
    "from_nav_namespaces_depth",
    [
        d16(namespaced_depth_document(16)),
        d32(namespaced_depth_document(32)),
        d64(namespaced_depth_document(64)),
    ],
    fn from_nav_namespaces_depth(source: Document) -> Option<NodeHandle> {
        let copy = Document::from_document(black_box(&source)).unwrap();
        black_box(&copy);
        copy.root().as_node().first_child().map(NodeRef::handle)
    }
);

consuming_benchmark!(
    APPEND_PARSED_NAMESPACES_WIDTH,
    register_case_append_parsed_namespaces_width,
    DOM_GROUP,
    "append_parsed_namespaces_width",
    [wide(append_parsed_fixture(namespaced_width_fragment(512))),],
    fn append_parsed_namespaces_width(
        (mut doc, parent, input): (Document, NodeHandle, String),
    ) -> Option<NodeHandle> {
        doc.edit(black_box(parent))
            .unwrap()
            .append_events(StringEventReader::from_str(
                black_box(&input),
            ))
            .unwrap();
        let appended = doc
            .resolve(parent)
            .unwrap()
            .children()
            .last()
            .map(NodeRef::handle);
        black_box(&doc);
        appended
    }
);

consuming_benchmark!(
    APPEND_PARSED_NAMESPACES_DEPTH,
    register_case_append_parsed_namespaces_depth,
    DOM_GROUP,
    "append_parsed_namespaces_depth",
    [
        d16(append_parsed_fixture(namespaced_depth_fragment(16))),
        d32(append_parsed_fixture(namespaced_depth_fragment(32))),
        d64(append_parsed_fixture(namespaced_depth_fragment(64))),
    ],
    fn append_parsed_namespaces_depth(
        (mut doc, parent, input): (Document, NodeHandle, String),
    ) -> Option<NodeHandle> {
        doc.edit(black_box(parent))
            .unwrap()
            .append_events(StringEventReader::from_str(
                black_box(&input),
            ))
            .unwrap();
        let appended = doc
            .resolve(parent)
            .unwrap()
            .children()
            .last()
            .map(NodeRef::handle);
        black_box(&doc);
        appended
    }
);

consuming_benchmark!(
    MATERIALIZE_NAMESPACE_AXIS,
    register_case_materialize_namespace_axis,
    DOM_GROUP,
    "materialize_namespace_axis",
    [
        shallow_wide(namespace_axis_document(2, 64)),
        deep_narrow(namespace_axis_document(64, 2)),
        deep_wide(namespace_axis_document(64, 64)),
    ],
    fn materialize_namespace_axis(mut doc: Document) -> usize {
        doc.materialize_namespace_nodes().unwrap();
        count_namespace_axis(doc.root().as_node())
    }
);

const FOREST_ELEMENTS: usize = 4096;

fn namespace_forest(trees: usize) -> (Document, Vec<ElementHandle>) {
    let children = r#"<c xmlns:p="urn:p"/>"#.repeat(FOREST_ELEMENTS / trees - 1);
    let xml = format!(r#"<r xmlns:p="urn:p">{children}</r>"#);
    let mut doc = Document::new().unwrap();
    let mut roots = Vec::with_capacity(trees);
    for _ in 0..trees {
        doc.append_events(StringEventReader::from_str(&xml)).unwrap();
        let root = doc.document_element_handle().unwrap();
        doc.edit_element(root).unwrap().detach();
        roots.push(root);
    }
    (doc, roots)
}

// Batched benchmarks drop the result after measuring the walk.
struct MaterializedForest {
    doc: Document,
    roots: Vec<ElementHandle>,
}

impl Drop for MaterializedForest {
    fn drop(&mut self) {
        for &root in &self.roots {
            let root = self.doc.resolve_element(root).unwrap().as_node();
            let mut elements = 0;
            for node in root.descendants_and_self() {
                let mut bindings = 0;
                node.as_element()
                    .unwrap()
                    .for_each_namespace_in_scope(|ns| {
                        assert_eq!(ns.as_node().parent(), Some(node));
                        bindings += 1;
                    });
                assert_eq!(bindings, 2);
                elements += 1;
            }
            assert_eq!(elements, FOREST_ELEMENTS / self.roots.len());
        }
    }
}

consuming_benchmark!(
    MATERIALIZE_NAMESPACE_FOREST,
    register_case_materialize_namespace_forest,
    DOM_GROUP,
    "materialize_namespace_forest",
    gungraun_config = benchmarks::heap_config(),
    [
        roots_1(namespace_forest(1)),
        roots_64(namespace_forest(64)),
        roots_4096(namespace_forest(4096)),
    ],
    fn materialize_namespace_forest(
        (mut doc, roots): (Document, Vec<ElementHandle>),
    ) -> MaterializedForest {
        doc.materialize_namespace_nodes().unwrap();
        MaterializedForest { doc, roots }
    }
);

consuming_benchmark!(
    NAMESPACE_AXIS_VIEW,
    register_case_namespace_axis_view,
    DOM_GROUP,
    "namespace_axis_view",
    [
        shallow_wide(namespace_axis_document(2, 64)),
        deep_narrow(namespace_axis_document(64, 2)),
        deep_wide(namespace_axis_document(64, 64)),
    ],
    fn namespace_axis_view(doc: Document) -> usize {
        let view = doc.namespace_axis_view().unwrap();
        count_namespace_axis(view.root())
    }
);

fn count_namespace_axis<N: Navigator + ?Sized>(root: NodeRef<'_, N>) -> usize {
    let mut count = 0;
    for node in root.descendants() {
        if let Some(element) = node.as_element() {
            element.for_each_namespace_in_scope(|_| count += 1);
        }
    }
    count
}

// Namespace-declaration-count scaling: 4 / 16 / 64 in-scope prefixes (in-scope-namespace-computation
// cost).
consuming_benchmark!(
    NAMESPACE_DECL_COUNT_SCALE,
    register_case_namespace_decl_count_scale,
    DOM_GROUP,
    "namespace_decl_count_scale",
    [
        n4(namespace_decl_count_n(4)),
        n16(namespace_decl_count_n(16)),
        n64(namespace_decl_count_n(64)),
    ],
    fn namespace_decl_count_scale(doc: Document) -> usize {
        let mut acc = 0usize;
        for el in doc.root().as_node().descendants() {
            if let Some(element) = el.as_element() {
                acc += black_box(element).namespaces_in_scope().count();
            }
        }
        acc
    }
);
