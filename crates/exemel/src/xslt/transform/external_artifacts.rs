use super::Transform;
use crate::NodeKind;

use crate::dom::NodeHandle;
use crate::xslt::stylesheet_document::OwnedNavigator;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use core::cell::OnceCell;

pub(crate) struct ExternalArtifacts {
    document: OwnedNavigator,
    elements: OnceCell<BTreeMap<NodeHandle, NodeHandle>>,
    pub(super) location: String,
}

impl Transform<'_, '_> {
    pub(super) fn remember_folded_document(
        &self,
        document: OwnedNavigator,
        root: NodeHandle,
        location: String,
    ) {
        self.external_artifacts.borrow_mut().insert(
            root,
            ExternalArtifacts {
                document,
                elements: OnceCell::new(),
                location,
            },
        );
    }

    pub(super) fn document_id(
        &self,
        context: crate::dom::NodeRef<'_, dyn crate::dom::Navigator + '_>,
        id: &str,
    ) -> Option<NodeHandle> {
        let root = context.root_of().handle();
        if let Some(artifacts) = self.external_artifacts.borrow().get(&root) {
            return artifacts
                .document
                .root()
                .element_by_id(id)
                .and_then(|original| {
                    artifacts
                        .elements
                        .get_or_init(|| {
                            let original = artifacts
                                .document
                                .root()
                                .descendants()
                                .filter(|node| node.kind() == NodeKind::Element)
                                .map(crate::dom::NodeRef::handle);
                            let folded = crate::dom::NodeRef::new(self.source(), root)
                                .descendants()
                                .filter(|node| node.kind() == NodeKind::Element)
                                .map(crate::dom::NodeRef::handle);
                            original.zip(folded).collect()
                        })
                        .get(&original.as_node().handle())
                        .copied()
                });
        }
        context
            .element_by_id(id)
            .map(|element| element.as_node().handle())
    }

    pub(super) fn document_entity_uri(
        &self,
        context: crate::dom::NodeRef<'_, dyn crate::dom::Navigator + '_>,
        name: &str,
    ) -> Option<String> {
        let root = context.root_of().handle();
        if let Some(artifacts) = self.external_artifacts.borrow().get(&root) {
            return artifacts
                .document
                .unparsed_entity_uri(name)
                .map(ToString::to_string);
        }
        context
            .document()
            .unparsed_entity_uri(name)
            .map(ToString::to_string)
    }
}
