//! A structural invariant checker for the links in the DOM node arena.
//!
//! [`Document`] stores each node in an arena with the links `parent`, `first_child`, `next`,
//! `prev`, `first_attr`, and `first_ns`. These links must stay consistent through every mutation.
//! The serializer walks only `first_child` and `next`, so a broken `prev` link, a dangling
//! `parent` back-pointer, or a stale `first_attr` does not change the output of `to_xml_string`. This module closes that hole: one walk over the
//! whole reachable tree asserting the relations serialization cannot see.
//!
//! Include it from any test binary that mutates a document and call
//! [`assert_tree_invariants`] after each operation. It is deliberately written against the public
//! navigation API only, so it checks what a caller can observe rather than restating the store's
//! private layout.

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};

use std::collections::HashSet;
use std::fmt;

use exemel::dom::{Document, NodeHandle};
use exemel::model::NodeKind;

/// Ceiling on any single sibling, attribute or namespace chain, so a chain that loops back on
/// itself fails with a diagnosable message instead of hanging the test run. No document any test
/// builds comes close.
const MAX_CHAIN: usize = 1_000_000;

/// Asserts every structural invariant of the tree rooted at `root`.
///
/// For each reachable node this checks that:
///
/// - it is reachable exactly once — no cycles, and no subtree spliced under two parents;
/// - every child's `parent` points back at the node;
/// - the forward and backward sibling chains are mutual inverses, and the first child has no
///   `prev`;
/// - every chain terminates;
/// - every attribute and namespace node parents back to its owning element, is of the right kind,
///   owns no children, and reports no siblings (the store threads them onto the same `next` link
///   as children, and the public API must keep that hidden);
/// - only an element carries attributes, and only an element or the document node — which parks
///   the implicit `xml` binding — carries namespaces.
///
/// The stored last-child link has no public accessor; the inline tests in `document.rs` check it.
///
/// # Panics
///
/// Panics with the offending node and relation whenever an invariant does not hold.
#[track_caller]
pub(crate) fn assert_tree_invariants(doc: &Document, root: NodeHandle) {
    assert_tree_invariants_in(doc, root, "");
}

/// [`assert_tree_invariants`] with `context` prefixed to every failure message, so a generated
/// test can name its replay key.
///
/// # Panics
///
/// Panics with `context`, the offending node, and the relation whenever an invariant does not
/// hold.
#[track_caller]
pub(crate) fn assert_tree_invariants_in(doc: &Document, root: NodeHandle, context: &str) {
    let ctx = Ctx(context);
    let mut seen = HashSet::new();
    assert!(seen.insert(root), "{ctx}unreachable: the set starts empty");

    let mut stack = vec![(root, doc.cursor_parent(root))];
    while let Some((node, expected_parent)) = stack.pop() {
        assert_eq!(
            doc.cursor_parent(node),
            expected_parent,
            "{ctx}node {node:?} has a stale parent back-pointer"
        );

        check_child_chain(doc, node, &mut seen, &mut stack, ctx);
        check_owned_chain(doc, node, Owned::Attribute, &mut seen, ctx);
        check_owned_chain(doc, node, Owned::Namespace, &mut seen, ctx);
    }
}

/// A failure-message prefix: empty, or the caller's context followed by `": "`.
#[derive(Clone, Copy)]
struct Ctx<'a>(&'a str);

impl fmt::Display for Ctx<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            Ok(())
        } else {
            write!(f, "{}: ", self.0)
        }
    }
}

/// Walks the children of `node`, checking that the two sibling chains agree, and pushes each child
/// onto `stack` for its own turn.
#[track_caller]
fn check_child_chain(
    doc: &Document,
    node: NodeHandle,
    seen: &mut HashSet<NodeHandle>,
    stack: &mut Vec<(NodeHandle, Option<NodeHandle>)>,
    ctx: Ctx<'_>,
) {
    let first = doc.cursor_first_child(node);
    if let Some(first) = first {
        assert_eq!(
            doc.cursor_prev_sibling(first),
            None,
            "{ctx}the first child {first:?} of {node:?} has a prev link"
        );
    }

    let mut prev: Option<NodeHandle> = None;
    let mut cursor = first;
    let mut steps = 0usize;
    while let Some(child) = cursor {
        steps += 1;
        assert!(
            steps <= MAX_CHAIN,
            "{ctx}the child chain of {node:?} did not terminate"
        );
        assert!(
            seen.insert(child),
            "{ctx}node {child:?} is reachable more than once — the tree has a cycle or a shared subtree"
        );
        assert_eq!(
            doc.cursor_prev_sibling(child),
            prev,
            "{ctx}the prev link of {child:?} disagrees with the forward chain of {node:?}"
        );
        if let Some(prev) = prev {
            assert_eq!(
                doc.cursor_next_sibling(prev),
                Some(child),
                "{ctx}the next link of {prev:?} disagrees with the backward chain of {node:?}"
            );
        }

        stack.push((child, Some(node)));
        prev = Some(child);
        cursor = doc.cursor_next_sibling(child);
    }
}

/// Which of the two element-owned chains [`check_owned_chain`] is walking.
#[derive(Clone, Copy)]
enum Owned {
    Attribute,
    Namespace,
}

impl Owned {
    fn kind(self) -> NodeKind {
        match self {
            Self::Attribute => NodeKind::Attribute,
            Self::Namespace => NodeKind::Namespace,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Attribute => "attribute",
            Self::Namespace => "namespace",
        }
    }
}

/// Walks one of the element-owned chains, checking that each entry parents back to `elem`.
#[track_caller]
fn check_owned_chain(
    doc: &Document,
    elem: NodeHandle,
    which: Owned,
    seen: &mut HashSet<NodeHandle>,
    ctx: Ctx<'_>,
) {
    let (head, chain): (_, Vec<NodeHandle>) = match which {
        Owned::Attribute => (
            doc.cursor_first_attribute(elem),
            doc.cursor_attributes(elem).collect(),
        ),
        Owned::Namespace => (
            doc.cursor_first_namespace(elem),
            doc.cursor_namespaces(elem).collect(),
        ),
    };
    let label = which.label();

    if head.is_none() {
        assert!(
            chain.is_empty(),
            "{ctx}{elem:?} has no first {label} yet its {label} chain is not empty"
        );
        return;
    }
    let owner = doc.kind(elem);
    match which {
        // The document node parks the implicit `xml` binding that XPath 1.0 §5.4 puts in scope
        // everywhere without it ever being declared, so it is the one non-element allowed a
        // namespace chain — and that chain must be exactly that one binding.
        Owned::Namespace if owner == NodeKind::Document => {
            assert_eq!(
                chain.len(),
                1,
                "{ctx}the document node's namespace chain holds more than the implicit xml binding"
            );
            assert_eq!(
                doc.namespace_binding(chain[0])
                    .map(|(prefix, uri)| (prefix.map(ToOwned::to_owned), uri.to_owned())),
                Some((
                    Some("xml".to_owned()),
                    "http://www.w3.org/XML/1998/namespace".to_owned()
                )),
                "{ctx}the document node's namespace chain is not the implicit xml binding"
            );
        }
        Owned::Attribute | Owned::Namespace => assert_eq!(
            owner,
            NodeKind::Element,
            "{ctx}{elem:?} is not an element yet carries a {label} chain"
        ),
    }
    assert!(
        chain.len() <= MAX_CHAIN,
        "{ctx}the {label} chain of {elem:?} did not terminate"
    );
    assert_eq!(
        chain.first().copied(),
        head,
        "{ctx}the {label} chain of {elem:?} does not start at its first {label}"
    );

    for &owned in &chain {
        assert!(
            seen.insert(owned),
            "{ctx}{label} node {owned:?} is reachable more than once"
        );
        assert_eq!(
            doc.cursor_parent(owned),
            Some(elem),
            "{ctx}{label} node {owned:?} does not parent back to {elem:?}"
        );
        assert_eq!(
            doc.kind(owned),
            which.kind(),
            "{ctx}{owned:?} sits on the {label} chain of {elem:?} but is not a {label} node"
        );
        assert_eq!(
            doc.cursor_first_child(owned),
            None,
            "{ctx}{label} node {owned:?} owns children"
        );
        assert_eq!(
            doc.cursor_next_sibling(owned),
            None,
            "{ctx}{label} node {owned:?} reports a next sibling — the owned chain is leaking through the sibling API"
        );
        assert_eq!(
            doc.cursor_prev_sibling(owned),
            None,
            "{ctx}{label} node {owned:?} reports a prev sibling — the owned chain is leaking through the sibling API"
        );
    }
}

/// Documents exercising every node kind the store threads onto a chain: elements, text, CDATA,
/// comments, processing instructions, attributes, prefixed and default namespace declarations, and
/// content outside the document element.
pub(crate) const INVARIANT_SAMPLES: &[&str] = &[
    "<r/>",
    "<r>text</r>",
    "<?pi first?><!--before--><r a='1' b='2'>x<![CDATA[raw]]><c/><!--in--><?go?>y</r><!--after-->",
    "<r xmlns='urn:d' xmlns:p='urn:p' p:a='1' a='2'><p:c/><c xmlns=''/></r>",
    "<r><a><b><c><d>deep</d></c></b></a></r>",
];
