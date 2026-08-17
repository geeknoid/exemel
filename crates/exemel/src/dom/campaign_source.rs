use alloc::borrow::Cow;
use core::cmp::Ordering;

use super::campaign_work::{self, Work};
use super::{Document, NodeAccessError, NodeHandle, NodeSource, NodeStorage};
use crate::{Atom, ExpandedName, Interner, NodeKind, QName};

pub(super) struct OwnedValues<'a>(pub(super) &'a Document);

#[cfg(feature = "dsig")]
pub(super) struct RotatedRoot<'a>(pub(crate) &'a Document);

#[cfg(feature = "dsig")]
fn rotate(position: usize) -> usize {
    match position {
        0 => 1,
        1 => 0,
        other => other,
    }
}

#[cfg(feature = "dsig")]
macro_rules! rotated_links {
    ($($method:ident => $storage:ident;)*) => {$(
        fn $method(&self, node: usize) -> Option<usize> {
            self.0.$storage(rotate(node)).map(rotate)
        }
    )*};
}

#[cfg(feature = "dsig")]
#[expect(
    clippy::renamed_function_params,
    reason = "consistent node-position names in forwarding fixture"
)]
impl NodeStorage for RotatedRoot<'_> {
    fn local_len(&self) -> usize {
        self.0.storage_len()
    }
    fn local_resolve(&self, node: NodeHandle) -> Result<usize, NodeAccessError> {
        self.0.storage_resolve(node).map(rotate)
    }
    fn local_handle(&self, node: usize) -> NodeHandle {
        self.0.storage_handle(rotate(node))
    }
    fn local_root(&self) -> usize {
        rotate(self.0.storage_root())
    }
    fn local_kind(&self, node: usize) -> NodeKind {
        self.0.storage_kind(rotate(node))
    }
    rotated_links! {
        local_parent => storage_parent;
        local_first_child => storage_first_child;
        local_next_sibling => storage_next_sibling;
        local_prev_sibling => storage_prev_sibling;
        local_first_attribute => storage_first_attribute;
        local_next_attribute => storage_next_attribute;
        local_first_namespace => storage_first_namespace;
        local_next_namespace => storage_next_namespace;
    }
    fn local_namespace_node_name(&self, node: usize) -> Option<&str> {
        self.0.storage_namespace_node_name(rotate(node))
    }
    fn local_namespace_binding(&self, node: usize) -> Option<(Option<Atom>, Atom)> {
        self.0.storage_namespace_binding(rotate(node))
    }
    fn local_same_node(&self, a: usize, b: usize) -> bool {
        self.0.storage_same_node(rotate(a), rotate(b))
    }
    fn local_document_order(&self, a: usize, b: usize) -> Ordering {
        self.0.storage_document_order(rotate(a), rotate(b))
    }
    fn local_expanded_name(&self, node: usize) -> Option<ExpandedName> {
        self.0.storage_expanded_name(rotate(node))
    }
    fn local_qname(&self, node: usize) -> Option<QName> {
        self.0.storage_qname(rotate(node))
    }
    fn local_pi_target(&self, node: usize) -> Option<&str> {
        self.0.storage_pi_target(rotate(node))
    }
    fn local_string_value(&self, node: usize) -> Cow<'_, str> {
        self.0.storage_string_value(rotate(node))
    }
    fn local_interner(&self) -> &Interner {
        self.0.interner()
    }
}

macro_rules! forward_links {
    ($($method:ident => $storage:ident;)*) => {$(
        fn $method(&self, node: usize) -> Option<usize> {
            self.0.$storage(node)
        }
    )*};
}

#[expect(
    clippy::renamed_function_params,
    reason = "use one node-position name throughout the forwarding fixture"
)]
impl NodeStorage for OwnedValues<'_> {
    fn local_len(&self) -> usize {
        self.0.storage_len()
    }
    fn local_resolve(&self, node: NodeHandle) -> Result<usize, NodeAccessError> {
        self.0.storage_resolve(node)
    }
    fn local_handle(&self, node: usize) -> NodeHandle {
        self.0.storage_handle(node)
    }
    fn local_root(&self) -> usize {
        self.0.storage_root()
    }
    fn local_kind(&self, node: usize) -> NodeKind {
        self.0.storage_kind(node)
    }
    forward_links! {
        local_parent => storage_parent;
        local_first_child => storage_first_child;
        local_next_sibling => storage_next_sibling;
        local_prev_sibling => storage_prev_sibling;
        local_first_attribute => storage_first_attribute;
        local_next_attribute => storage_next_attribute;
        local_next_namespace => storage_next_namespace;
    }
    fn local_first_namespace(&self, node: usize) -> Option<usize> {
        if !matches!(
            self.0.storage_kind(node),
            NodeKind::Element | NodeKind::Document
        ) {
            campaign_work::record(Work::LeafNamespaceLookup);
        }
        self.0.storage_first_namespace(node)
    }
    fn local_namespace_node_name(&self, node: usize) -> Option<&str> {
        self.0.storage_namespace_node_name(node)
    }
    fn local_namespace_binding(&self, node: usize) -> Option<(Option<Atom>, Atom)> {
        self.0.storage_namespace_binding(node)
    }
    fn local_same_node(&self, a: usize, b: usize) -> bool {
        self.0.storage_same_node(a, b)
    }
    fn local_document_order(&self, a: usize, b: usize) -> Ordering {
        self.0.storage_document_order(a, b)
    }
    fn local_expanded_name(&self, node: usize) -> Option<ExpandedName> {
        self.0.storage_expanded_name(node)
    }
    fn local_qname(&self, node: usize) -> Option<QName> {
        self.0.storage_qname(node)
    }
    fn local_pi_target(&self, node: usize) -> Option<&str> {
        self.0.storage_pi_target(node)
    }
    fn local_string_value(&self, node: usize) -> Cow<'_, str> {
        Cow::Owned(self.0.storage_string_value(node).into_owned())
    }
    fn local_interner(&self) -> &Interner {
        self.0.interner()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::adapters::StringEventReader;
    use alloc::vec::Vec;

    fn document() -> Document {
        let mut document = Document::parse(StringEventReader::from_str(
            "<r xmlns:p='urn:p'><a/><?first one?><b>two</b><?second three?><!--four--></r>",
        ))
        .expect("provider fixture");
        document
            .materialize_namespace_nodes()
            .expect("namespace rows");
        document
    }

    fn assert_provider(source: &impl NodeStorage, document: &Document, rotated: bool) {
        let underlying = |position| match (rotated, position) {
            (true, 0) => 1,
            (true, 1) => 0,
            _ => position,
        };
        assert!(document.storage_len() > 5);
        assert_eq!(source.local_len(), document.storage_len());
        assert_eq!(source.local_root(), underlying(document.storage_root()));
        let mut pi_targets = Vec::new();
        let mut namespace_names = Vec::new();
        for position in 0..document.storage_len() {
            let original = underlying(position);
            let handle = document.storage_handle(original);
            assert_eq!(source.local_handle(position), handle, "{position}");
            assert_eq!(source.local_resolve(handle), Ok(position), "{position}");
            assert_eq!(
                source.local_string_value(position),
                document.storage_string_value(original),
                "{position}"
            );
            assert_eq!(
                source.local_pi_target(position),
                document.storage_pi_target(original),
                "{position}"
            );
            assert_eq!(
                source.local_namespace_node_name(position),
                document.storage_namespace_node_name(original),
                "{position}"
            );
            if let Some(target) = source.local_pi_target(position) {
                pi_targets.push(target);
            }
            if let Some(name) = source.local_namespace_node_name(position) {
                namespace_names.push(name);
            }
            for other in 0..document.storage_len() {
                assert_eq!(
                    source.local_same_node(position, other),
                    position == other,
                    "{position}, {other}"
                );
                assert_eq!(
                    source.local_document_order(position, other),
                    document.storage_document_order(original, underlying(other)),
                    "{position}, {other}"
                );
            }
        }
        assert_eq!(pi_targets, ["first", "second"]);
        assert!(namespace_names.contains(&"p"));
        let foreign = Document::new().expect("foreign document");
        assert_eq!(
            source.local_resolve(foreign.storage_handle(0)),
            Err(NodeAccessError::InvalidHandle)
        );
    }

    #[test]
    fn gamma_owned_provider_preserves_values_identity_order_and_errors() {
        let document = document();
        let source = OwnedValues(&document);
        assert_provider(&source, &document, false);
        for position in 0..document.storage_len() {
            assert!(matches!(source.local_string_value(position), Cow::Owned(_)));
        }
    }

    #[cfg(feature = "dsig")]
    #[test]
    fn gamma_rotated_provider_preserves_values_identity_order_and_errors() {
        let document = document();
        assert_provider(&RotatedRoot(&document), &document, true);
    }

    #[test]
    fn gamma_owned_provider_forwards_a_secondary_document_root() {
        let mut document = document();
        let secondary = Document::parse(StringEventReader::from_str("<secondary/>"))
            .expect("secondary document");
        let root = document
            .append_document(&secondary)
            .expect("append secondary")
            .as_node();
        assert!(root.index() > 1);
        document.root = root;
        assert_eq!(OwnedValues(&document).local_root(), root.index());
        #[cfg(feature = "dsig")]
        assert_eq!(RotatedRoot(&document).local_root(), root.index());
    }

    #[test]
    fn gamma_owned_namespace_queries_record_only_leaf_work() {
        let document = document();
        let source = OwnedValues(&document);
        let ((), work) = campaign_work::observe(|| {
            for position in 0..document.storage_len() {
                assert_eq!(
                    source.local_first_namespace(position),
                    document.storage_first_namespace(position)
                );
            }
        });
        let leaf_count = (0..document.storage_len())
            .filter(|&position| {
                !matches!(
                    document.storage_kind(position),
                    NodeKind::Document | NodeKind::Element
                )
            })
            .count();
        assert!(leaf_count > 0);
        assert_eq!(work.len(), 1);
        assert_eq!(work.get(&Work::LeafNamespaceLookup), Some(&leaf_count));
    }
}
