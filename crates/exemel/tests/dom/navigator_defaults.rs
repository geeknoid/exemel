//! Custom node providers navigated through the public source-document API.
#![expect(clippy::unwrap_used, clippy::too_many_lines, reason = "test code")]

use crate::legacy_dom::LegacyNavigator;
use crate::raw_provider::{checked_raw_links, checked_raw_provider, checked_raw_values};
use exemel::dom::Navigator;
use exemel::dom::{DocumentIdentity, NodeAccessError, NodeHandle, NodeProvider, SourceDocument};
use exemel::model::{ExpandedName, NodeKind, QName};
use std::borrow::Cow;
use std::cmp::Ordering;

#[test]
fn default_views_accept_any_navigator_with_mutable_features_enabled() {
    use exemel::dom::{AttributeRef, Document, ElementRef, NodeRef};

    let document = SourceDocument::new(TestNav::new()).unwrap();
    let navigator: &dyn Navigator = &document;
    let root: NodeRef<'_> = navigator.root();
    let element: ElementRef<'_> = root.child_elements().next().unwrap();
    let _: Option<AttributeRef<'_>> = element.attributes().next();

    let document = Document::parse_str("<r/>").unwrap();
    let _: NodeRef<'_, Document> = document.root().as_node();
    let _: ElementRef<'_, Document> = document.document_element().unwrap();
}

trait FixtureHandle {
    fn handle(&self, position: usize) -> NodeHandle;
}
impl FixtureHandle for SourceDocument<TestNav> {
    fn handle(&self, position: usize) -> NodeHandle {
        self.provider().handle(position)
    }
}
impl FixtureHandle for SourceDocument<TinyDoc> {
    fn handle(&self, position: usize) -> NodeHandle {
        self.provider().handle(position)
    }
}

#[derive(Clone, Copy)]
struct TestNode {
    kind: NodeKind,
    parent: Option<usize>,
    first_child: Option<usize>,
    next_sibling: Option<usize>,
    prev_sibling: Option<usize>,
    first_attribute: Option<usize>,
    next_attribute: Option<usize>,
    qname: Option<QName<'static>>,
    expanded: Option<ExpandedName<'static>>,
    value: &'static str,
    first_namespace: Option<usize>,
    next_namespace: Option<usize>,
    namespace_name: Option<&'static str>,
    namespace_binding: Option<(Option<&'static str>, &'static str)>,
    pi_target: Option<&'static str>,
}

struct TestNav {
    handles: DocumentIdentity,
    nodes: Vec<TestNode>,
}

impl TestNav {
    fn handle(&self, index: usize) -> NodeHandle {
        self.handles.handle(u32::try_from(index).unwrap()).unwrap()
    }

    fn new() -> Self {
        let root = "root";
        let item = "item";
        let class = "class";
        let id = "id";
        let p = "p";
        let ns = "urn:test";
        let nodes = vec![
            TestNode {
                kind: NodeKind::Document,
                parent: None,
                first_child: Some(1),
                next_sibling: Some(10),
                prev_sibling: None,
                first_attribute: None,
                next_attribute: None,
                qname: None,
                expanded: None,
                value: "not an id",
                first_namespace: None,
                next_namespace: None,
                namespace_name: None,
                namespace_binding: None,
                pi_target: None,
            },
            TestNode {
                kind: NodeKind::Element,
                parent: Some(0),
                first_child: Some(4),
                next_sibling: None,
                prev_sibling: None,
                first_attribute: Some(2),
                next_attribute: None,
                qname: Some(QName::local(root)),
                expanded: Some(ExpandedName::new(Some(ns), root)),
                value: "root text",
                first_namespace: Some(8),
                next_namespace: None,
                namespace_name: None,
                namespace_binding: None,
                pi_target: None,
            },
            TestNode {
                kind: NodeKind::Attribute,
                parent: Some(1),
                first_child: None,
                next_sibling: None,
                prev_sibling: None,
                first_attribute: None,
                next_attribute: Some(3),
                qname: Some(QName::local(class)),
                expanded: Some(ExpandedName::local(class)),
                value: "not-id",
                first_namespace: None,
                next_namespace: None,
                namespace_name: None,
                namespace_binding: None,
                pi_target: None,
            },
            TestNode {
                kind: NodeKind::Attribute,
                parent: Some(1),
                first_child: None,
                next_sibling: None,
                prev_sibling: None,
                first_attribute: None,
                next_attribute: None,
                qname: Some(QName::local(id)),
                expanded: Some(ExpandedName::local(id)),
                value: "root-id",
                first_namespace: None,
                next_namespace: None,
                namespace_name: None,
                namespace_binding: None,
                pi_target: None,
            },
            TestNode {
                kind: NodeKind::Element,
                parent: Some(1),
                first_child: None,
                next_sibling: Some(6),
                prev_sibling: None,
                first_attribute: Some(5),
                next_attribute: None,
                qname: Some(QName::local(item)),
                expanded: Some(ExpandedName::local(item)),
                value: "child text",
                first_namespace: None,
                next_namespace: None,
                namespace_name: None,
                namespace_binding: None,
                pi_target: None,
            },
            TestNode {
                kind: NodeKind::Attribute,
                parent: Some(4),
                first_child: None,
                next_sibling: None,
                prev_sibling: None,
                first_attribute: None,
                next_attribute: None,
                qname: Some(QName::local(id)),
                expanded: Some(ExpandedName::local(id)),
                value: "target",
                first_namespace: None,
                next_namespace: None,
                namespace_name: None,
                namespace_binding: None,
                pi_target: None,
            },
            TestNode {
                kind: NodeKind::Element,
                parent: Some(1),
                first_child: Some(9),
                next_sibling: None,
                prev_sibling: Some(4),
                first_attribute: Some(7),
                next_attribute: None,
                qname: Some(QName::local(item)),
                expanded: Some(ExpandedName::local(item)),
                value: "other text",
                first_namespace: None,
                next_namespace: None,
                namespace_name: None,
                namespace_binding: None,
                pi_target: None,
            },
            TestNode {
                kind: NodeKind::Attribute,
                parent: Some(6),
                first_child: None,
                next_sibling: None,
                prev_sibling: None,
                first_attribute: None,
                next_attribute: None,
                qname: Some(QName::local(id)),
                expanded: Some(ExpandedName::local(id)),
                value: "sibling-target",
                first_namespace: None,
                next_namespace: None,
                namespace_name: None,
                namespace_binding: None,
                pi_target: None,
            },
            TestNode {
                kind: NodeKind::Namespace,
                parent: Some(1),
                first_child: None,
                next_sibling: None,
                prev_sibling: None,
                first_attribute: None,
                next_attribute: None,
                qname: None,
                expanded: None,
                value: "urn:test",
                first_namespace: None,
                next_namespace: None,
                namespace_name: Some("p"),
                namespace_binding: Some((Some(p), ns)),
                pi_target: None,
            },
            TestNode {
                kind: NodeKind::ProcessingInstruction,
                parent: Some(6),
                first_child: None,
                next_sibling: None,
                prev_sibling: None,
                first_attribute: None,
                next_attribute: None,
                qname: None,
                expanded: None,
                value: "data",
                first_namespace: None,
                next_namespace: None,
                namespace_name: None,
                namespace_binding: None,
                pi_target: Some("pi"),
            },
            TestNode {
                kind: NodeKind::Document,
                parent: None,
                first_child: Some(11),
                next_sibling: None,
                prev_sibling: Some(0),
                first_attribute: None,
                next_attribute: None,
                qname: None,
                expanded: None,
                value: "",
                first_namespace: None,
                next_namespace: None,
                namespace_name: None,
                namespace_binding: None,
                pi_target: None,
            },
            TestNode {
                kind: NodeKind::Element,
                parent: Some(10),
                first_child: None,
                next_sibling: None,
                prev_sibling: None,
                first_attribute: Some(12),
                next_attribute: None,
                qname: Some(QName::local(item)),
                expanded: Some(ExpandedName::local(item)),
                value: "",
                first_namespace: None,
                next_namespace: None,
                namespace_name: None,
                namespace_binding: None,
                pi_target: None,
            },
            TestNode {
                kind: NodeKind::Attribute,
                parent: Some(11),
                first_child: None,
                next_sibling: None,
                prev_sibling: None,
                first_attribute: None,
                next_attribute: None,
                qname: Some(QName::local(id)),
                expanded: Some(ExpandedName::local(id)),
                value: "other-document",
                first_namespace: None,
                next_namespace: None,
                namespace_name: None,
                namespace_binding: None,
                pi_target: None,
            },
        ];
        Self {
            nodes,
            handles: DocumentIdentity::new().unwrap(),
        }
    }
}

impl NodeProvider for TestNav {
    checked_raw_provider!();
}

impl TestNav {
    #[expect(
        clippy::unused_self,
        reason = "fixture primitive matches checked forwarding signatures"
    )]
    fn storage_root(&self) -> usize {
        0
    }

    fn storage_kind(&self, c: usize) -> NodeKind {
        assert!(c < self.storage_len());
        self.nodes[c].kind
    }

    fn storage_parent(&self, c: usize) -> Option<usize> {
        assert!(c < self.storage_len());
        self.nodes[c].parent
    }

    fn storage_first_child(&self, c: usize) -> Option<usize> {
        assert!(c < self.storage_len());
        self.nodes[c].first_child
    }

    fn storage_next_sibling(&self, c: usize) -> Option<usize> {
        assert!(c < self.storage_len());
        self.nodes[c].next_sibling
    }

    fn storage_prev_sibling(&self, c: usize) -> Option<usize> {
        assert!(c < self.storage_len());
        self.nodes[c].prev_sibling
    }

    fn storage_first_attribute(&self, c: usize) -> Option<usize> {
        assert!(c < self.storage_len());
        self.nodes[c].first_attribute
    }

    fn storage_next_attribute(&self, c: usize) -> Option<usize> {
        assert!(c < self.storage_len());
        self.nodes[c].next_attribute
    }

    fn storage_first_namespace(&self, c: usize) -> Option<usize> {
        assert!(c < self.storage_len());
        self.nodes[c].first_namespace
    }

    fn storage_next_namespace(&self, c: usize) -> Option<usize> {
        assert!(c < self.storage_len());
        self.nodes[c].next_namespace
    }

    fn storage_same_node(&self, a: usize, b: usize) -> bool {
        assert!(a < self.storage_len());
        assert!(b < self.storage_len());
        a == b
    }

    fn storage_document_order(&self, a: usize, b: usize) -> Ordering {
        assert!(a < self.storage_len());
        assert!(b < self.storage_len());
        a.cmp(&b)
    }

    fn storage_expanded_name(&self, c: usize) -> Option<ExpandedName<'static>> {
        assert!(c < self.storage_len());
        self.nodes[c].expanded
    }

    fn storage_qname(&self, c: usize) -> Option<QName<'static>> {
        assert!(c < self.storage_len());
        self.nodes[c].qname
    }

    fn storage_string_value(&self, c: usize) -> Cow<'_, str> {
        assert!(c < self.storage_len());
        Cow::Borrowed(self.nodes[c].value)
    }

    fn storage_pi_target(&self, c: usize) -> Option<&str> {
        assert!(c < self.storage_len());
        self.nodes[c].pi_target
    }

    fn storage_namespace_node_name(&self, c: usize) -> Option<&str> {
        assert!(c < self.storage_len());
        self.nodes[c].namespace_name
    }

    fn storage_namespace_binding(&self, c: usize) -> Option<(Option<&'static str>, &'static str)> {
        assert!(c < self.storage_len());
        self.nodes[c].namespace_binding
    }

    fn storage_len(&self) -> usize {
        self.nodes.len()
    }

    fn storage_handle(&self, position: usize) -> NodeHandle {
        assert!(position < self.storage_len());
        self.handle(position)
    }

    fn storage_resolve(&self, handle: NodeHandle) -> Result<usize, NodeAccessError> {
        self.handles.resolve(handle, self.storage_len())
    }
}

#[test]
fn navigator_default_id_search_and_index_defaults() {
    let nav = SourceDocument::new(TestNav::new()).unwrap();
    assert_eq!(nav.cursor_element_by_id("root-id"), Some(nav.handle(1)));
    assert_eq!(nav.cursor_element_by_id("target"), Some(nav.handle(4)));
    assert_eq!(
        nav.cursor_element_by_id("sibling-target"),
        Some(nav.handle(6))
    );
    assert_eq!(nav.cursor_element_by_id("other-document"), None);
    assert_eq!(
        nav.cursor_element_by_id_in(nav.handle(4), "other-document"),
        None
    );
    assert_eq!(
        nav.cursor_element_by_id_in(nav.handle(11), "other-document"),
        Some(nav.handle(11))
    );
    assert_eq!(nav.cursor_element_by_id("absent"), None);
    assert!(!nav.has_element_name_index());
    assert_eq!(
        nav.cursor_descendant_elements_named(nav.root_handle(), "item", true),
        None
    );

    assert_eq!(nav.cursor_parent(nav.handle(4)), Some(nav.handle(1)));
    assert_eq!(nav.cursor_first_child(nav.handle(1)), Some(nav.handle(4)));
    assert_eq!(nav.cursor_next_sibling(nav.handle(4)), Some(nav.handle(6)));
    assert_eq!(nav.cursor_prev_sibling(nav.handle(6)), Some(nav.handle(4)));
    assert_eq!(
        nav.cursor_first_namespace(nav.handle(1)),
        Some(nav.handle(8))
    );
    assert_eq!(nav.cursor_next_namespace(nav.handle(8)), None);
    assert!(nav.same_node(nav.handle(4), nav.handle(4)));
    assert_eq!(
        nav.document_order(nav.handle(4), nav.handle(6)),
        Ordering::Less
    );
    assert_eq!(
        nav.expanded_name(nav.handle(4)),
        Some(ExpandedName::local("item"))
    );
    assert_eq!(nav.qname(nav.handle(4)), Some(QName::local("item")));
    assert_eq!(nav.string_value(nav.handle(4)), "child text");
    assert_eq!(nav.pi_target(nav.handle(9)), Some("pi"));
    assert_eq!(nav.namespace_node_name(nav.handle(8)), Some("p"));
    assert_eq!(
        nav.namespace_binding(nav.handle(8)),
        Some((Some("p"), "urn:test"))
    );
}

/// A minimal tree used to exercise navigation defaults through public API only.
struct TinyDoc {
    handles: DocumentIdentity,
    id_local: &'static str,
    e_local: &'static str,
}

impl TinyDoc {
    fn handle(&self, index: usize) -> NodeHandle {
        self.handles.handle(u32::try_from(index).unwrap()).unwrap()
    }

    fn new() -> Self {
        let id_local = "id";
        let e_local = "e";
        Self {
            id_local,
            e_local,
            handles: DocumentIdentity::new().unwrap(),
        }
    }
}

impl NodeProvider for TinyDoc {
    checked_raw_provider!();
}

impl TinyDoc {
    #[expect(
        clippy::unused_self,
        reason = "fixture primitive matches checked forwarding signatures"
    )]
    fn storage_root(&self) -> usize {
        0
    }

    fn storage_kind(&self, c: usize) -> NodeKind {
        assert!(c < self.storage_len());
        match c {
            0 => NodeKind::Document,
            1 => NodeKind::Element,
            _ => NodeKind::Attribute,
        }
    }

    fn storage_parent(&self, c: usize) -> Option<usize> {
        assert!(c < self.storage_len());
        match c {
            0 => None,
            1 => Some(0),
            _ => Some(1),
        }
    }

    fn storage_first_child(&self, c: usize) -> Option<usize> {
        assert!(c < self.storage_len());
        (c == 0).then_some(1)
    }

    fn storage_next_sibling(&self, c: usize) -> Option<usize> {
        assert!(c < self.storage_len());
        None
    }

    fn storage_prev_sibling(&self, c: usize) -> Option<usize> {
        assert!(c < self.storage_len());
        None
    }

    fn storage_first_attribute(&self, c: usize) -> Option<usize> {
        assert!(c < self.storage_len());
        (c == 1).then_some(2)
    }

    fn storage_next_attribute(&self, c: usize) -> Option<usize> {
        assert!(c < self.storage_len());
        None
    }

    fn storage_first_namespace(&self, c: usize) -> Option<usize> {
        assert!(c < self.storage_len());
        None
    }

    fn storage_next_namespace(&self, c: usize) -> Option<usize> {
        assert!(c < self.storage_len());
        None
    }

    fn storage_same_node(&self, a: usize, b: usize) -> bool {
        assert!(a < self.storage_len());
        assert!(b < self.storage_len());
        a == b
    }

    fn storage_document_order(&self, a: usize, b: usize) -> Ordering {
        assert!(a < self.storage_len());
        assert!(b < self.storage_len());
        a.cmp(&b)
    }

    fn storage_expanded_name(&self, c: usize) -> Option<ExpandedName<'static>> {
        assert!(c < self.storage_len());
        match c {
            1 => Some(ExpandedName::local(self.e_local)),
            2 => Some(ExpandedName::local(self.id_local)),
            _ => None,
        }
    }

    fn storage_qname(&self, c: usize) -> Option<QName<'static>> {
        assert!(c < self.storage_len());
        match c {
            1 => Some(QName::local(self.e_local)),
            2 => Some(QName::local(self.id_local)),
            _ => None,
        }
    }

    fn storage_string_value(&self, c: usize) -> Cow<'_, str> {
        assert!(c < self.storage_len());
        Cow::Borrowed(if c == 2 { "x" } else { "" })
    }

    fn storage_pi_target(&self, c: usize) -> Option<&str> {
        assert!(c < self.storage_len());
        None
    }

    fn storage_namespace_node_name(&self, c: usize) -> Option<&str> {
        assert!(c < self.storage_len());
        None
    }

    fn storage_namespace_binding(&self, c: usize) -> Option<(Option<&'static str>, &'static str)> {
        assert!(c < self.storage_len());
        None
    }

    #[expect(
        clippy::unused_self,
        reason = "fixture primitive matches checked forwarding signatures"
    )]
    fn storage_len(&self) -> usize {
        3
    }

    fn storage_handle(&self, position: usize) -> NodeHandle {
        assert!(position < self.storage_len());
        self.handle(position)
    }

    fn storage_resolve(&self, handle: NodeHandle) -> Result<usize, NodeAccessError> {
        self.handles.resolve(handle, self.storage_len())
    }
}

#[test]
fn required_methods_describe_the_tree() {
    let doc = SourceDocument::new(TinyDoc::new()).unwrap();
    assert_eq!(doc.root_handle(), doc.handle(0));
    assert_eq!(doc.kind(doc.handle(0)), NodeKind::Document);
    assert_eq!(doc.kind(doc.handle(1)), NodeKind::Element);
    assert_eq!(doc.kind(doc.handle(2)), NodeKind::Attribute);
    assert_eq!(doc.cursor_parent(doc.handle(0)), None);
    assert_eq!(doc.cursor_parent(doc.handle(1)), Some(doc.handle(0)));
    assert_eq!(doc.cursor_parent(doc.handle(2)), Some(doc.handle(1)));
    assert_eq!(doc.cursor_first_child(doc.handle(0)), Some(doc.handle(1)));
    assert_eq!(doc.cursor_first_child(doc.handle(1)), None);
    assert_eq!(doc.cursor_next_sibling(doc.handle(1)), None);
    assert_eq!(doc.cursor_prev_sibling(doc.handle(1)), None);
    assert_eq!(
        doc.cursor_first_attribute(doc.handle(1)),
        Some(doc.handle(2))
    );
    assert_eq!(doc.cursor_first_attribute(doc.handle(0)), None);
    assert_eq!(doc.cursor_next_attribute(doc.handle(2)), None);
    assert_eq!(doc.cursor_first_namespace(doc.handle(1)), None);
    assert_eq!(doc.cursor_next_namespace(doc.handle(1)), None);
    assert!(doc.same_node(doc.handle(1), doc.handle(1)));
    assert!(!doc.same_node(doc.handle(0), doc.handle(1)));
    assert_eq!(
        doc.document_order(doc.handle(0), doc.handle(1)),
        Ordering::Less
    );
    assert_eq!(
        doc.expanded_name(doc.handle(1)),
        Some(ExpandedName::local(doc.provider().e_local))
    );
    assert_eq!(
        doc.expanded_name(doc.handle(2)),
        Some(ExpandedName::local(doc.provider().id_local))
    );
    assert_eq!(doc.expanded_name(doc.handle(0)), None);
    assert_eq!(
        doc.qname(doc.handle(1)),
        Some(QName::local(doc.provider().e_local))
    );
    assert_eq!(
        doc.qname(doc.handle(2)),
        Some(QName::local(doc.provider().id_local))
    );
    assert_eq!(doc.qname(doc.handle(0)), None);
    assert_eq!(doc.string_value(doc.handle(2)), "x");
    assert_eq!(doc.string_value(doc.handle(0)), "");
    assert_eq!(doc.provider().id_local, "id");
    assert_eq!(doc.pi_target(doc.handle(1)), None);
    assert_eq!(doc.namespace_node_name(doc.handle(1)), None);
    assert_eq!(doc.namespace_binding(doc.handle(1)), None);
}

#[test]
fn navigator_defaults_report_no_entities_or_index_and_search_ids() {
    let doc = SourceDocument::new(TinyDoc::new()).unwrap();
    assert!(!doc.is_unparsed_entity("e"));
    assert_eq!(doc.unparsed_entity_uri("e"), None);
    assert!(doc.cursor_namespace_axis_nodes(doc.handle(1)).is_none());
    assert!(!doc.has_element_name_index());
    assert!(
        doc.cursor_descendant_elements_named(doc.handle(0), doc.provider().e_local, true)
            .is_none()
    );
    assert_eq!(doc.cursor_element_by_id("x"), Some(doc.handle(1)));
    assert_eq!(doc.cursor_element_by_id("missing"), None);
    assert_eq!(
        doc.cursor_element_by_id_in(doc.handle(2), "x"),
        Some(doc.handle(1))
    );
    assert_eq!(doc.cursor_element_by_id_in(doc.handle(2), "missing"), None);
}
