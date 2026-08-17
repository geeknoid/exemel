use exemel::dom::{Document, NodeHandle, NodeProvider};
use std::sync::Arc;

use super::counted_navigator::node_provider;
use node_provider::{provider_links, provider_metadata, provider_reads, provider_values};

#[derive(Clone, Debug)]
pub(super) struct SharedDocument(pub(super) Arc<Document>);

impl NodeProvider for SharedDocument {
    fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
        node_provider::visit(self.0.as_ref(), visitor);
    }
    provider_metadata!(self => self.0.as_ref());
    provider_reads!(self => self.0.as_ref());
}
