// Deep clone of a moderately-sized tree (the DOM's own copy path, not a fresh parse).

consuming_benchmark!(
    CLONE_DEEP,
    register_case_clone_deep,
    DOM_GROUP,
    "clone_deep",
    [doc(walk_document()),],
    fn clone_deep(doc: Document) -> usize {
        let cloned = black_box(&doc).clone_deep().unwrap();
        cloned.root().as_node().descendants().count()
    }
);

/// A 1,000-element document over 10 element names, and a small destination to append it to.
fn append_document_fixture() -> (Document, Document) {
    let mut s = String::from("<n0>");
    for i in 1..1_000 {
        let name = i % 10;
        s.push_str(&format!(r#"<n{name} a="{i}">t</n{name}>"#));
    }
    s.push_str("</n0>");
    let source = Document::parse(StringEventReader::from_str(&s)).unwrap();
    let destination = Document::parse(StringEventReader::from_str("<destination/>")).unwrap();
    (destination, source)
}

// Copy a document into another arena, re-mapping every name into the destination's interner.
consuming_benchmark!(
    APPEND_DOCUMENT,
    register_case_append_document,
    DOM_GROUP,
    "append_document",
    [names10(append_document_fixture()),],
    fn append_document((mut destination, source): (Document, Document)) -> usize {
        let handle = destination.append_document(black_box(&source)).unwrap();
        black_box(handle);
        destination.root().as_node().descendants().count()
    }
);

fn deep_equals_fixture(attributes: usize) -> (Document, Document) {
    use std::fmt::Write as _;

    let mut xml = String::from("<root>");
    for element in 0..64 {
        xml.push_str("<item");
        for attribute in 0..attributes {
            write!(xml, " a{attribute}=\"{element}\"").unwrap();
        }
        xml.push_str(">text</item>");
    }
    xml.push_str("</root>");
    let parse = || Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let documents = (parse(), parse());
    assert!(documents.0.root().as_node().deep_equals(documents.1.root().as_node()).unwrap());
    documents
}

prepared_benchmark!(
    DEEP_EQUALS,
    register_case_deep_equals,
    DOM_GROUP,
    "deep_equals",
    [
        attrs0(deep_equals_fixture(0)),
        attrs16(deep_equals_fixture(16)),
        attrs64(deep_equals_fixture(64)),
        attrs256(deep_equals_fixture(256)),
    ],
    fn deep_equals(documents: &(Document, Document)) -> bool {
        black_box(&documents.0)
            .root()
            .as_node().deep_equals(black_box(&documents.1).root().as_node())
            .unwrap()
    }
);

// Document-order comparison between the first and last element of an unedited wide tree. The arena
// is still in document order, so the comparison itself is a constant-time index check; the
// `descendants().last()` walk that finds the last element dominates. The `document_order_*`
// benchmarks below precompute their handles and cover edited trees.
consuming_benchmark!(
    COMPARE_DOCUMENT_ORDER,
    register_case_document_order,
    DOM_GROUP,
    "compare_document_order",
    [wide(wide_document()),],
    fn document_order(doc: Document) -> bool {
        let first = doc.document_element().unwrap().as_node().first_child().unwrap();
        let last = doc.root().as_node().descendants().last().unwrap();
        black_box(first).document_order(last).unwrap() == Ordering::Less
    }
);

// Document-order queries over trees that are unedited, edited once away from the tail, and
// given materialized namespace nodes. An edit drops the cached order ranks, so the first query
// after it pays for a rebuild over the whole arena.
#[derive(Clone, Copy)]
enum OrderShape {
    Wide,
    Deep,
}

#[derive(Clone, Copy)]
enum OrderState {
    Unedited,
    Inserted,
    Materialized,
}

struct OrderFixture {
    doc: Document,
    first: NodeHandle,
    last: NodeHandle,
    scrambled: Vec<NodeHandle>,
}

/// How many elements the node-set sorts reorder, spread over the whole tree. The `no_std` sort
/// ranks a 1,000-node arena once, and compares pairwise along long sibling chains at 10,000.
const ORDER_SORT_LEN: usize = 256;

fn order_document(shape: OrderShape, nodes: usize) -> Document {
    match shape {
        OrderShape::Deep => deep_n(nodes),
        OrderShape::Wide => {
            let mut s = String::from("<root>");
            for _ in 1..nodes {
                s.push_str("<c/>");
            }
            s.push_str("</root>");
            Document::parse(StringEventReader::from_str(&s)).unwrap()
        }
    }
}

fn order_fixture(shape: OrderShape, nodes: usize, state: OrderState) -> OrderFixture {
    let mut doc = order_document(shape, nodes);
    match state {
        OrderState::Unedited => {}
        OrderState::Inserted => insert_order_marker(&mut doc),
        OrderState::Materialized => doc.materialize_namespace_nodes().unwrap(),
    }
    let elements: Vec<NodeHandle> = doc
        .root()
        .as_node().descendants()
        .filter(|node| node.is_element())
        .map(NodeRef::handle)
        .collect();
    let step = elements.len() / ORDER_SORT_LEN;
    // Visit the chosen elements out of order: a stride coprime with the sample length.
    let sample: Vec<NodeHandle> = elements.iter().step_by(step).take(ORDER_SORT_LEN).copied().collect();
    let scrambled = (0..sample.len()).map(|i| sample[i * 97 % sample.len()]).collect();
    OrderFixture {
        first: elements[0],
        last: *elements.last().unwrap(),
        doc,
        scrambled,
    }
}

/// Insert an element before the first child of the document element, away from the tail.
fn insert_order_marker(doc: &mut Document) {
    let anchor = doc
        .document_element()
        .unwrap()
        .as_node()
        .first_child()
        .unwrap()
        .handle();
    let marker = doc.create_element("inserted").unwrap().into_handle().as_node();
    doc.edit(anchor).unwrap().insert_before(marker).unwrap();
}

macro_rules! order_benchmark {
    ($identity:ident, $register:ident, $name:literal, fn $function:ident $signature:tt -> $output:ty $body:block) => {
        consuming_benchmark!(
            $identity,
            $register,
            DOM_GROUP,
            $name,
            [
                wide_1k(order_fixture(OrderShape::Wide, 1_000, OrderState::Unedited)),
                wide_1k_inserted(order_fixture(OrderShape::Wide, 1_000, OrderState::Inserted)),
                wide_1k_materialized(order_fixture(OrderShape::Wide, 1_000, OrderState::Materialized)),
                wide_10k(order_fixture(OrderShape::Wide, 10_000, OrderState::Unedited)),
                wide_10k_inserted(order_fixture(OrderShape::Wide, 10_000, OrderState::Inserted)),
                wide_10k_materialized(order_fixture(OrderShape::Wide, 10_000, OrderState::Materialized)),
                deep_1k(order_fixture(OrderShape::Deep, 1_000, OrderState::Unedited)),
                deep_1k_inserted(order_fixture(OrderShape::Deep, 1_000, OrderState::Inserted)),
                deep_1k_materialized(order_fixture(OrderShape::Deep, 1_000, OrderState::Materialized)),
                deep_10k(order_fixture(OrderShape::Deep, 10_000, OrderState::Unedited)),
                deep_10k_inserted(order_fixture(OrderShape::Deep, 10_000, OrderState::Inserted)),
                deep_10k_materialized(order_fixture(OrderShape::Deep, 10_000, OrderState::Materialized)),
            ],
            fn $function $signature -> $output $body
        );
    };
}

// One comparison of the first and last element. After an edit this includes the rank rebuild.
order_benchmark!(
    DOCUMENT_ORDER_PAIR,
    register_case_document_order_pair,
    "document_order_pair",
    fn document_order_pair(fixture: OrderFixture) -> bool {
        let doc = black_box(&fixture.doc);
        let first = doc.resolve(fixture.first).unwrap();
        let last = doc.resolve(fixture.last).unwrap();
        first.document_order(last).unwrap() == Ordering::Less
    }
);

// Sort a scrambled node-set of `ORDER_SORT_LEN` elements.
order_benchmark!(
    DOCUMENT_ORDER_SORT,
    register_case_document_order_sort,
    "document_order_sort",
    fn document_order_sort(fixture: OrderFixture) -> usize {
        let doc = black_box(&fixture.doc);
        let nodes = fixture
            .scrambled
            .iter()
            .map(|&handle| doc.resolve(handle).unwrap());
        doc.root().as_node().in_document_order(nodes).unwrap().len()
    }
);

// The structural comparator that `no_std` builds use for every comparison, which has no rank
// cache to rebuild.
order_benchmark!(
    DOCUMENT_ORDER_PAIR_NO_STD,
    register_case_document_order_pair_no_std,
    "document_order_pair_no_std",
    fn document_order_pair_no_std(fixture: OrderFixture) -> bool {
        bench_core::dom_structural_document_order(
            black_box(&fixture.doc),
            fixture.first,
            fixture.last,
        ) == Ordering::Less
    }
);

order_benchmark!(
    DOCUMENT_ORDER_SORT_NO_STD,
    register_case_document_order_sort_no_std,
    "document_order_sort_no_std",
    fn document_order_sort_no_std(mut fixture: OrderFixture) -> NodeHandle {
        bench_core::dom_no_std_sort_document_order(
            black_box(&fixture.doc),
            &mut fixture.scrambled,
        );
        fixture.scrambled[0]
    }
);

/// Edit and query cycles in each loop benchmark.
const ORDER_CYCLES: usize = 16;

fn order_loop_fixture(shape: OrderShape, nodes: usize) -> OrderFixture {
    order_fixture(shape, nodes, OrderState::Unedited)
}

// Alternate an insert away from the tail with one order query, as XPath over a document being
// edited does.
consuming_benchmark!(
    DOCUMENT_ORDER_EDIT_LOOP,
    register_case_document_order_edit_loop,
    DOM_GROUP,
    "document_order_edit_loop",
    [
        wide_1k(order_loop_fixture(OrderShape::Wide, 1_000)),
        wide_10k(order_loop_fixture(OrderShape::Wide, 10_000)),
        deep_1k(order_loop_fixture(OrderShape::Deep, 1_000)),
        deep_10k(order_loop_fixture(OrderShape::Deep, 10_000)),
    ],
    fn document_order_edit_loop(mut fixture: OrderFixture) -> usize {
        let mut ordered = 0;
        for _ in 0..ORDER_CYCLES {
            insert_order_marker(&mut fixture.doc);
            let doc = black_box(&fixture.doc);
            let first = doc.resolve(fixture.first).unwrap();
            let last = doc.resolve(fixture.last).unwrap();
            ordered += usize::from(first.document_order(last).unwrap() == Ordering::Less);
        }
        ordered
    }
);

// The same cycle with a namespace materialization before each query, as C14N subset work does.
// Each materialization after an edit appends a fresh set of namespace nodes to the arena.
consuming_benchmark!(
    DOCUMENT_ORDER_EDIT_MATERIALIZE_LOOP,
    register_case_document_order_edit_materialize_loop,
    DOM_GROUP,
    "document_order_edit_materialize_loop",
    [
        wide_1k(order_loop_fixture(OrderShape::Wide, 1_000)),
        wide_10k(order_loop_fixture(OrderShape::Wide, 10_000)),
        deep_1k(order_loop_fixture(OrderShape::Deep, 1_000)),
        deep_10k(order_loop_fixture(OrderShape::Deep, 10_000)),
    ],
    fn document_order_edit_materialize_loop(mut fixture: OrderFixture) -> usize {
        let mut ordered = 0;
        for _ in 0..ORDER_CYCLES {
            insert_order_marker(&mut fixture.doc);
            fixture.doc.materialize_namespace_nodes().unwrap();
            let doc = black_box(&fixture.doc);
            let first = doc.resolve(fixture.first).unwrap();
            let last = doc.resolve(fixture.last).unwrap();
            ordered += usize::from(first.document_order(last).unwrap() == Ordering::Less);
        }
        ordered
    }
);
