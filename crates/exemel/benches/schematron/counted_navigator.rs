use exemel::dom::{Navigator, NodeAccessError, NodeHandle, NodeProvider, NodeRef, SourceDocument};
use std::sync::atomic::{AtomicUsize, Ordering};

#[path = "../../tests/dom/support/node_provider.rs"]
pub(super) mod node_provider;
use exemel::model::ExpandedName;
use exemel::model::NodeKind;
use exemel::model::QName;
use node_provider::{provider_links, provider_metadata, provider_values};
use std::borrow::Cow;

pub(super) struct CountedNavigator<'a, N: Navigator> {
    source: &'a N,
    pub(super) predecessor_calls: AtomicUsize,
    pub(super) successor_calls: AtomicUsize,
}

impl<'a, N: Navigator> CountedNavigator<'a, N> {
    pub(super) fn adapt(source: &'a N) -> SourceDocument<Self> {
        SourceDocument::new(Self {
            source,
            predecessor_calls: AtomicUsize::new(0),
            successor_calls: AtomicUsize::new(0),
        })
        .unwrap()
    }
}

impl<N: Navigator> NodeProvider for CountedNavigator<'_, N> {
    fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
        node_provider::visit(self.source, visitor);
    }
    provider_metadata!(self => self.source);
    fn prev_sibling(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        let node = self.source.resolve(node)?;
        self.predecessor_calls.fetch_add(1, Ordering::Relaxed);
        Ok(node.prev_sibling().map(NodeRef::handle))
    }
    fn next_sibling(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        let node = self.source.resolve(node)?;
        self.successor_calls.fetch_add(1, Ordering::Relaxed);
        Ok(node.next_sibling().map(NodeRef::handle))
    }
    provider_links! {
        self => self.source;
        parent;
        first_child;
        first_attribute;
        next_attribute;
        first_namespace;
        next_namespace;
    }
    provider_values! {
        self => self.source;
        kind -> NodeKind;
        expanded_name -> Option<ExpandedName<'_>>;
        qname -> Option<QName<'_>>;
        string_value -> Cow<'_, str>;
        pi_target -> Option<&str>;
        namespace_node_name -> Option<&str>;
        namespace_binding -> Option<(Option<&str>, &str)>;
    }
}
