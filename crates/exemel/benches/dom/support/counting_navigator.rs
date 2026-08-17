use core::sync::atomic::{AtomicU64, Ordering};
use exemel::dom::{Document, NodeAccessError, NodeHandle, NodeProvider, SourceDocument};

#[path = "../../../tests/dom/support/node_provider.rs"]
mod node_provider;
use exemel::model::ExpandedName;
use exemel::model::NodeKind;
use exemel::model::QName;
use node_provider::{provider_links, provider_metadata, provider_values};
use std::borrow::Cow;

pub(crate) struct CountingNav<'a> {
    doc: &'a Document,
    visits: AtomicU64,
}

impl<'a> CountingNav<'a> {
    pub(crate) fn adapt(doc: &'a Document) -> SourceDocument<Self> {
        SourceDocument::new(Self {
            doc,
            visits: AtomicU64::new(0),
        })
        .unwrap()
    }

    pub(crate) fn visits(&self) -> u64 {
        self.visits.load(Ordering::Relaxed)
    }
}

macro_rules! counted_link {
    ($($method:ident;)*) => {$(
        fn $method(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
            let result = self.doc.resolve(node)?.$method().map(|node| node.handle());
            self.visits.fetch_add(u64::from(result.is_some()), Ordering::Relaxed);
            Ok(result)
        }
    )*};
}

impl NodeProvider for CountingNav<'_> {
    fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
        node_provider::visit(self.doc, visitor);
    }
    provider_metadata!(self => self.doc);
    counted_link! { first_child; next_sibling; prev_sibling; }
    provider_links! {
        self => self.doc;
        parent;
        first_attribute;
        next_attribute;
        first_namespace;
        next_namespace;
    }
    provider_values! {
        self => self.doc;
        kind -> NodeKind;
        expanded_name -> Option<ExpandedName<'_>>;
        qname -> Option<QName<'_>>;
        string_value -> Cow<'_, str>;
        pi_target -> Option<&str>;
        namespace_node_name -> Option<&str>;
        namespace_binding -> Option<(Option<&str>, &str)>;
    }
}
