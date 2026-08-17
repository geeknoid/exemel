//! Document order comparison and sorting, including detached trees.
#![expect(clippy::panic, clippy::unwrap_used, reason = "test code")]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::rich_document;
use core::cmp::Ordering;
use exemel::dom::ElementHandle;
use exemel::dom::{Document, NodeHandle};
use exemel::model::NodeKind;
use exemel::stream::adapters::StringEventReader;
#[cfg(feature = "xpath")]
use exemel::xpath::Value;
#[cfg(feature = "xpath")]
use exemel::xpath::XPath;

#[test]
fn is_total_and_correct() {
    let doc = Document::parse(StringEventReader::from_str("<r><a><x/></a><b/></r>")).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let all: Vec<_> = doc
        .cursor_descendants(doc.root_handle().as_node())
        .collect();
    // Verify order matches the depth-first document order for a few known nodes.
    let a = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let b = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .nth(1)
        .unwrap();
    let x = doc
        .child_elements(a)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(doc.document_order(root, a), Ordering::Less);
    assert_eq!(doc.document_order(a, x), Ordering::Less);
    assert_eq!(doc.document_order(x, b), Ordering::Less);
    assert_eq!(doc.document_order(b, a), Ordering::Greater);
    // Sorting `all` by document order must be stable identity (already in order).
    let mut sorted = all.clone();
    sorted.sort_by(|&p, &q| doc.document_order(p, q));
    assert_eq!(all, sorted);
}

#[test]
fn compares_nodes_of_every_rank() {
    let doc = rich_document();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let child = doc
        .cursor_children(root)
        .find(|&c| doc.kind(c) == NodeKind::Element)
        .unwrap();

    let ns = doc.cursor_namespaces(child).next().unwrap();
    let attr = doc.cursor_attributes(child).next().unwrap();
    let text = doc.cursor_first_child(child).unwrap();

    // namespace < attribute < child content, all under the same parent
    assert_eq!(doc.document_order(ns, attr), Ordering::Less);
    assert_eq!(doc.document_order(attr, text), Ordering::Less);
    assert_eq!(doc.document_order(text, attr), Ordering::Greater);
    // identical node
    assert_eq!(doc.document_order(root, root), Ordering::Equal);
    // ancestor precedes descendant
    assert_eq!(doc.document_order(root, child), Ordering::Less);

    // Two detached (parentless) nodes must compare with a strict, antisymmetric total
    // order (never Equal for distinct nodes).
    let mut d = Document::new().unwrap();
    let a = d.create_element("a").unwrap().into_handle().as_node();
    assert_ne!(
        d.document_order(a, d.root_handle().as_node()),
        Ordering::Equal
    );
    assert_eq!(
        d.document_order(a, d.root_handle().as_node()),
        d.document_order(d.root_handle().as_node(), a).reverse()
    );
}

#[test]
fn mutated_document_order_compares_divergent_and_detached_subtrees() {
    let mut doc =
        Document::parse(StringEventReader::from_str("<r><a><x/></a><b><y/></b></r>")).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let a = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let b = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .nth(1)
        .unwrap();
    let x = doc
        .child_elements(a)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let y = doc
        .child_elements(b)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    doc.edit(a).unwrap().detach().unwrap();
    doc.edit(root).unwrap().append_child(a).unwrap();

    assert_eq!(doc.document_order(b, a), Ordering::Less);
    assert_eq!(doc.document_order(y, x), Ordering::Less);
    assert_eq!(doc.document_order(a, x), Ordering::Less);
    assert_eq!(doc.document_order(x, a), Ordering::Greater);

    doc.edit(b).unwrap().detach().unwrap();
    assert_ne!(doc.document_order(y, x), Ordering::Equal);
    assert_eq!(doc.document_order(b, y), Ordering::Less);
    assert_eq!(doc.document_order(y, b), Ordering::Greater);
    assert_eq!(doc.document_order(y, x), doc.document_order(x, y).reverse());
}

#[cfg(feature = "xpath")]
#[test]
fn appended_copy_of_an_edited_tree_sorts_in_tree_order() {
    let mut source = Document::parse(StringEventReader::from_str("<r><b/></r>")).unwrap();
    let b = source
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap()
        .as_node()
        .handle();
    let a = source.create_element("a").unwrap().into_handle().as_node();
    source.edit(b).unwrap().insert_before(a).unwrap();

    let mut doc = Document::parse(StringEventReader::from_str("<host/>")).unwrap();
    let copy = doc.append_document(&source).unwrap();
    let value = XPath::compile("(r/a | r/b)[1]")
        .unwrap()
        .evaluate(doc.resolve(copy).unwrap())
        .unwrap();
    let Value::Nodes(nodes) = value else {
        panic!("expected a node-set, got {value:?}");
    };
    assert_eq!(nodes.len(), 1);
    assert_eq!(doc.resolve(nodes[0]).unwrap().local_name(), Some("a"));
}

// ---- Document order must be a strict total order --------------------------------------

#[test]
fn is_a_total_order_across_detached_trees() {
    let mut doc = Document::new().unwrap();
    // Ids are minted in creation order, so `child` < `other_root` < `parent` by id while
    // `parent` is structurally before `child`.
    let child = doc.create_element("child").unwrap().into_handle().as_node();
    let other_root = doc.create_element("other").unwrap().into_handle().as_node();
    let parent = doc
        .create_element("parent")
        .unwrap()
        .into_handle()
        .as_node();
    doc.edit(parent).unwrap().append_child(child).unwrap();

    let nodes = [parent, child, other_root];
    for &a in &nodes {
        for &b in &nodes {
            assert_eq!(
                doc.document_order(a, b),
                doc.document_order(b, a).reverse(),
                "comparison must be antisymmetric"
            );
        }
    }
    // Transitivity: no 3-cycle may exist.
    for &a in &nodes {
        for &b in &nodes {
            for &c in &nodes {
                if doc.document_order(a, b) == Ordering::Less
                    && doc.document_order(b, c) == Ordering::Less
                {
                    assert_eq!(
                        doc.document_order(a, c),
                        Ordering::Less,
                        "document order must be transitive"
                    );
                }
            }
        }
    }
}

#[test]
fn in_document_order_sorts_and_dedups_with_detached_trees() {
    let mut doc = Document::new().unwrap();
    let mut all: Vec<NodeHandle> = Vec::new();
    // Interleave detached roots with re-parented children so ids disagree with structure: each
    // triple is a `parent < child` (structural) / `child < extra < parent` (id) cycle.
    for i in 0..3 {
        let child = doc
            .create_element(format!("c{i}"))
            .unwrap()
            .into_handle()
            .as_node();
        let extra = doc
            .create_element(format!("x{i}"))
            .unwrap()
            .into_handle()
            .as_node();
        let parent = doc
            .create_element(format!("p{i}"))
            .unwrap()
            .into_handle()
            .as_node();
        doc.edit(parent).unwrap().append_child(child).unwrap();
        all.push(child);
        all.push(extra);
        all.push(parent);
    }
    let mut duplicated = all.clone();
    duplicated.extend(all.iter().copied());
    let ordered = doc.cursor_in_document_order(duplicated);
    assert_eq!(
        ordered.len(),
        all.len(),
        "duplicates must be removed once the order is consistent"
    );
    for pair in ordered.windows(2) {
        assert_ne!(
            doc.document_order(pair[0], pair[1]),
            Ordering::Greater,
            "output must be sorted"
        );
    }
}

fn parse(xml: &str) -> Document {
    Document::parse(StringEventReader::from_str(xml)).unwrap()
}

fn element_children(doc: &Document, parent: NodeHandle) -> Vec<NodeHandle> {
    doc.child_elements(parent)
        .map(|element| element.as_node().handle())
        .collect()
}

fn document_element(doc: &Document) -> NodeHandle {
    doc.document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap()
}

#[test]
fn materialized_namespace_nodes_outside_the_ranks_order_within_their_element() {
    let mut doc = parse(r#"<r><a xmlns:q="urn:q" q:at="1"><b k="v"><c/></b></a><z/></r>"#);
    let root = document_element(&doc);
    let lone = doc.create_element("lone").unwrap().into_handle().as_node();
    let [a, z] = element_children(&doc, root)[..] else {
        panic!("expected two children");
    };
    doc.edit(root).unwrap().prepend_child(z).unwrap();
    // The first comparison of the edited document ranks it, with `lone` as a tree of its own.
    assert_eq!(doc.document_order(z, a), Ordering::Less);
    doc.edit(a).unwrap().detach().unwrap();
    doc.materialize_namespace_nodes().unwrap();

    let b = element_children(&doc, a)[0];
    let c = element_children(&doc, b)[0];
    let attribute = doc.cursor_attributes(b).next().unwrap();
    let namespaces = doc.cursor_namespaces_in_scope(b);
    assert_eq!(namespaces.len(), 2);
    for &namespace in &namespaces {
        assert_eq!(doc.cursor_parent(namespace), Some(b));
        assert_eq!(doc.document_order(b, namespace), Ordering::Less);
        assert_eq!(doc.document_order(namespace, attribute), Ordering::Less);
        assert_eq!(doc.document_order(attribute, namespace), Ordering::Greater);
        assert_eq!(doc.document_order(namespace, c), Ordering::Less);
    }
    assert_eq!(
        doc.document_order(namespaces[0], namespaces[1]),
        Ordering::Less
    );

    // The declaration of `q` and the first node in scope share a position; the declaration wins.
    let [declaration] = doc.cursor_namespaces(a).collect::<Vec<_>>()[..] else {
        panic!("expected one declaration");
    };
    let in_scope = doc.cursor_namespaces_in_scope(a);
    assert_eq!(in_scope.len(), 2);
    for &namespace in &in_scope {
        assert_ne!(namespace, declaration);
        assert_eq!(doc.document_order(declaration, namespace), Ordering::Less);
        assert_eq!(
            doc.document_order(namespace, declaration),
            Ordering::Greater
        );
    }

    let [lone_namespace] = doc.cursor_namespaces_in_scope(lone)[..] else {
        panic!("expected only the xml namespace node");
    };
    assert_eq!(doc.cursor_parent(lone_namespace), Some(lone));
    assert_eq!(doc.document_order(lone, lone_namespace), Ordering::Less);
    assert_eq!(doc.document_order(lone_namespace, lone), Ordering::Greater);
    assert_eq!(doc.document_order(z, lone_namespace), Ordering::Less);
}

#[test]
#[expect(
    clippy::many_single_char_names,
    reason = "the names match the element names"
)]
fn moves_next_to_nodes_outside_the_ranks_keep_document_order() {
    let mut doc = parse("<r><a/><b/><y/><w/><v/></r>");
    let root = document_element(&doc);
    let tree = doc.create_element("t").unwrap().into_handle().as_node();
    let [a, b, y, w, v] = element_children(&doc, root)[..] else {
        panic!("expected five children");
    };
    doc.edit(root).unwrap().append_child(a).unwrap();
    // Rank the edited document, `tree` included.
    assert_eq!(doc.document_order(b, a), Ordering::Less);

    // Nothing follows `a` in `tree`, so it stays unranked; `y` goes before it.
    doc.edit(tree).unwrap().append_child(a).unwrap();
    doc.edit(a).unwrap().insert_before(y).unwrap();
    assert_eq!(doc.document_order(root, tree), Ordering::Less);
    assert_eq!(doc.document_order(tree, y), Ordering::Less);
    assert_eq!(doc.document_order(y, a), Ordering::Less);
    assert_eq!(doc.document_order(a, y), Ordering::Greater);

    // `w` lands unranked at the end of `tree`, and `v` follows it.
    doc.edit(tree).unwrap().append_child(w).unwrap();
    doc.edit(tree).unwrap().append_child(v).unwrap();
    assert_eq!(doc.document_order(a, w), Ordering::Less);
    assert_eq!(doc.document_order(w, v), Ordering::Less);
    assert_eq!(doc.document_order(v, y), Ordering::Greater);
    assert_eq!(element_children(&doc, tree), [y, a, w, v]);

    // A new parent outside the ranks takes a new child.
    let parent = doc.create_element("p").unwrap().into_handle().as_node();
    let child = doc.create_element("c").unwrap().into_handle().as_node();
    doc.edit(parent).unwrap().append_child(child).unwrap();
    assert_eq!(doc.document_order(parent, child), Ordering::Less);
    assert_eq!(doc.document_order(child, parent), Ordering::Greater);
    assert_eq!(doc.document_order(b, child), Ordering::Less);
}

#[test]
fn namespace_nodes_materialized_after_many_prepends_stay_before_the_children() {
    let mut doc = parse(r#"<r xmlns:p="urn:p" xmlns:q="urn:q"><e><last/></e></r>"#);
    let root = document_element(&doc);
    let element = element_children(&doc, root)[0];
    let last = element_children(&doc, element)[0];
    // Each prepend narrows the free ranks after `element`, until the namespace nodes of the
    // newest child no longer fit there and the ranks are rebuilt.
    for i in 0..120 {
        let child = doc
            .create_element(format!("c{i}"))
            .unwrap()
            .into_handle()
            .as_node();
        doc.edit(element).unwrap().prepend_child(child).unwrap();
        doc.materialize_namespace_nodes().unwrap();
        for owner in [element, child] {
            let namespaces = doc.cursor_namespaces_in_scope(owner);
            assert_eq!(namespaces.len(), 3);
            for pair in namespaces.windows(2) {
                assert_eq!(doc.document_order(pair[0], pair[1]), Ordering::Less);
            }
            for namespace in namespaces {
                assert_eq!(doc.document_order(owner, namespace), Ordering::Less);
                assert_eq!(doc.document_order(namespace, last), Ordering::Less);
            }
        }
        let namespace = doc.cursor_namespaces_in_scope(element)[0];
        assert_eq!(doc.document_order(namespace, child), Ordering::Less);
        assert_eq!(doc.document_order(child, last), Ordering::Less);
    }
}

#[cfg(feature = "xpath")]
#[test]
fn xpath_unions_sort_with_stale_or_partial_ranks() {
    let mut doc = parse("<r><a><x/><y/></a><b/></r>");
    let root = document_element(&doc);
    let [a, b] = element_children(&doc, root)[..] else {
        panic!("expected two children");
    };
    doc.edit(root).unwrap().prepend_child(b).unwrap();
    let names = |doc: &Document, context: NodeHandle, expression: &str| -> Vec<String> {
        let value = XPath::compile(expression)
            .unwrap()
            .evaluate(doc.resolve(context).unwrap())
            .unwrap();
        let Value::Nodes(nodes) = value else {
            panic!("expected a node-set, got {value:?}");
        };
        nodes
            .iter()
            .map(|&node| doc.resolve(node).unwrap().local_name().unwrap().to_owned())
            .collect()
    };
    assert_eq!(names(&doc, root, "a | b"), ["b", "a"]);
    // A new node leaves the ranks one slot short, so the next sort ranks the document again.
    doc.create_element("spare").unwrap();
    assert_eq!(names(&doc, root, "a | b"), ["b", "a"]);
    // A detached subtree loses its ranks, so its nodes sort by structure.
    doc.edit(a).unwrap().detach().unwrap();
    assert_eq!(names(&doc, a, "y | x"), ["x", "y"]);
}

#[cfg(feature = "internal-bench")]
#[test]
fn benchmark_order_facades_order_an_edited_document() {
    use exemel::bench_core::{dom_no_std_sort_document_order, dom_structural_document_order};

    let mut doc = parse(&format!("<r><a/><b/><c/>{}</r>", "<n/>".repeat(100)));
    let root = document_element(&doc);
    let children = element_children(&doc, root);
    let (a, b, c) = (children[0], children[1], children[2]);
    doc.edit(root).unwrap().append_child(a).unwrap();
    assert_eq!(dom_structural_document_order(&doc, b, a), Ordering::Less);
    assert_eq!(dom_structural_document_order(&doc, a, c), Ordering::Greater);
    assert_eq!(dom_structural_document_order(&doc, a, a), Ordering::Equal);

    // Two handles are too few to repay ranking the document, so they sort pairwise.
    let mut few = [a, b];
    dom_no_std_sort_document_order(&doc, &mut few);
    assert_eq!(few, [b, a]);

    let mut many: Vec<_> = children.iter().rev().copied().collect();
    dom_no_std_sort_document_order(&doc, &mut many);
    let mut expected = children[1..].to_vec();
    expected.push(a);
    assert_eq!(many, expected);
}
