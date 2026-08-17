use super::psvi::TypeInfo;
use super::secure_collections::Map as SecureMap;
use crate::dom::{ElementHandle, NodeHandle};
use alloc::sync::Arc;
#[cfg(exemel_seeded_hash)]
use alloc::vec;
use alloc::vec::Vec;
use core::hash;
#[cfg(all(test, exemel_seeded_hash))]
use core::mem;

#[derive(Clone, Debug, Default)]
pub(super) struct ElementAnnotations {
    owner: Option<NodeHandle>,
    dense: Vec<Option<Arc<TypeInfo>>>,
    annotated: Vec<NodeHandle>,
    sparse: SecureMap<ElementHandle, Arc<TypeInfo>>,
}

impl ElementAnnotations {
    #[cfg(all(test, exemel_seeded_hash))]
    pub(super) fn retained_vector_bytes(&self) -> usize {
        self.dense.capacity() * mem::size_of::<Option<Arc<TypeInfo>>>()
            + self.annotated.capacity() * mem::size_of::<NodeHandle>()
    }

    #[cfg(exemel_seeded_hash)]
    pub(super) fn reserved(
        owner: NodeHandle,
        elements: usize,
        maximum: usize,
        same_owner: bool,
    ) -> Self {
        if elements != 0 && same_owner && maximum < elements.saturating_mul(4).saturating_add(32) {
            Self {
                owner: Some(owner),
                dense: vec![None; maximum + 1],
                annotated: Vec::with_capacity(elements),
                sparse: SecureMap::default(),
            }
        } else {
            Self {
                sparse: SecureMap::with_capacity(elements),
                ..Self::default()
            }
        }
    }

    pub(super) fn get(&self, node: NodeHandle) -> Option<&TypeInfo> {
        if self.owner.is_some_and(|owner| node.same_provenance(owner))
            && let Some(info) = self.dense.get(node.index()).and_then(Option::as_ref)
        {
            return Some(info.as_ref());
        }
        self.sparse.get(&node).map(Arc::as_ref)
    }

    pub(super) fn insert(&mut self, node: NodeHandle, info: Arc<TypeInfo>) {
        if self.owner.is_some_and(|owner| node.same_provenance(owner))
            && let Some(slot) = self.dense.get_mut(node.index())
        {
            if slot.is_none() {
                self.annotated.push(node);
            }
            *slot = Some(info);
        } else {
            self.sparse.insert(ElementHandle::new(node), info);
        }
    }

    pub(super) fn finish(&mut self) {
        while self.dense.last().is_some_and(Option::is_none) {
            // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The empty tail slot must be removed to terminate compaction.")]
            self.dense.pop();
        }
        if self.dense.len() > self.annotated.len().saturating_mul(4).saturating_add(32) {
            #[cfg(exemel_seeded_hash)]
            self.sparse.reserve(self.annotated.len());
            for node in self.annotated.drain(..) {
                let info = self.dense[node.index()]
                    .take()
                    .expect("insert lists only elements whose type slot it fills");
                self.sparse.insert(ElementHandle::new(node), info);
            }
            self.dense = Vec::new();
            self.annotated = Vec::new();
            self.owner = None;
        } else {
            self.dense.shrink_to_fit();
            self.annotated.shrink_to_fit();
        }
        #[cfg(exemel_seeded_hash)]
        self.sparse.shrink_to_fit();
    }

    fn len(&self) -> usize {
        self.annotated.len() + self.sparse.len()
    }
}

impl PartialEq for ElementAnnotations {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len()
            && self
                .annotated
                .iter()
                .all(|&node| self.get(node) == other.get(node))
            && self
                .sparse
                .iter()
                .all(|(&node, info)| other.get(node.as_node()) == Some(info.as_ref()))
    }
}

impl Eq for ElementAnnotations {}

impl hash::Hash for ElementAnnotations {
    fn hash<H: hash::Hasher>(&self, state: &mut H) {
        let mut entries: Vec<_> = self
            .annotated
            .iter()
            .map(|&node| (node, self.get(node)))
            .chain(
                self.sparse
                    .iter()
                    .map(|(&node, info)| (node.as_node(), Some(info.as_ref()))),
            )
            .collect();
        entries.sort_unstable_by_key(|entry| entry.0);
        entries.hash(state);
    }
}

#[cfg(all(test, exemel_seeded_hash))]
mod tests {
    #![expect(clippy::unwrap_used, reason = "document and handle test fixtures")]

    use super::super::psvi::TypeKind;
    use super::*;
    use crate::dom::ReadOnlyDocument as Document;
    use crate::stream::adapters::StringEventReader;
    use std::hash;

    #[test]
    fn campaign_annotation_compaction_keeps_the_exact_dense_boundary_then_moves_values() {
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let owner = source.document_element_handle().unwrap().as_node();
        let info = Arc::new(TypeInfo {
            name: Some("T".into()),
            namespace: Some("urn:t".into()),
            kind: TypeKind::Complex,
        });
        for extent in [36, 37] {
            let node = owner.with_index(extent - 1);
            let mut annotations = ElementAnnotations::reserved(owner, 128, 128, true);
            annotations.insert(node, Arc::clone(&info));
            annotations.finish();
            assert_eq!(annotations.len(), 1);
            assert_eq!(annotations.get(node), Some(info.as_ref()));
            if extent == 36 {
                assert_eq!(
                    annotations.dense.capacity(),
                    usize::try_from(extent).unwrap()
                );
                assert_eq!(annotations.annotated.capacity(), 1);
                assert!(annotations.sparse.is_empty());
                assert_eq!(annotations.owner, Some(owner));
            } else {
                assert_eq!(annotations.dense.capacity(), 0);
                assert_eq!(annotations.annotated.capacity(), 0);
                assert_eq!(annotations.sparse.len(), 1);
                assert_eq!(annotations.owner, None);
            }
        }
    }

    #[test]
    fn campaign_annotation_equality_checks_both_stores_and_cardinality() {
        let source = Document::parse(StringEventReader::from_str("<r><a/></r>")).unwrap();
        let root = source.document_element_handle().unwrap().as_node();
        let make_info = |name: &str| {
            Arc::new(TypeInfo {
                name: Some(name.into()),
                namespace: None,
                kind: TypeKind::Complex,
            })
        };
        for dense in [false, true] {
            let mut first = if dense {
                ElementAnnotations::reserved(root, 1, root.index(), true)
            } else {
                ElementAnnotations::default()
            };
            first.insert(root, make_info("First"));
            let mut changed = first.clone();
            changed.insert(root, make_info("Changed"));
            assert_ne!(first, changed);
            assert_ne!(changed, first);
            let mut extra = first.clone();
            extra.insert(root.with_index(100_000), make_info("Extra"));
            assert_ne!(first, extra);
            assert_ne!(extra, first);
        }
    }

    #[test]
    fn dense_annotations_keep_provenance_overwrites_and_sparse_outliers() {
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let foreign = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let handle = source.document_element_handle().unwrap().as_node();
        let foreign_handle = foreign.document_element_handle().unwrap().as_node();
        let info = Arc::new(TypeInfo {
            name: Some("T".into()),
            namespace: None,
            kind: TypeKind::Simple,
        });
        let mut dense = ElementAnnotations::reserved(handle, 1, handle.index(), true);
        assert_eq!(
            dense,
            ElementAnnotations::default(),
            "reservation is not annotation"
        );
        dense.insert(handle, Arc::clone(&info));
        assert_eq!(dense.get(handle), Some(info.as_ref()));
        assert_eq!(
            dense.get(foreign_handle),
            None,
            "equal indices in another document are foreign"
        );
        let replacement = Arc::new(TypeInfo {
            name: Some("U".into()),
            namespace: None,
            kind: TypeKind::Complex,
        });
        dense.insert(handle, Arc::clone(&replacement));
        assert_eq!(dense.len(), 1);
        assert_eq!(dense.get(handle), Some(replacement.as_ref()));
        let sparse = handle.with_index(100_000);
        dense.insert(sparse, Arc::clone(&info));
        assert_eq!(dense.get(sparse), Some(info.as_ref()));
        let mut reference = ElementAnnotations::default();
        reference.insert(handle, replacement);
        reference.insert(sparse, info);
        assert_eq!(dense, reference);
        assert_eq!(dense.clone(), reference);
        let hash = |annotations: &ElementAnnotations| {
            use core::hash::{Hash, Hasher};
            let mut state = hash::DefaultHasher::new();
            annotations.hash(&mut state);
            state.finish()
        };
        assert_eq!(hash(&dense), hash(&reference));
        assert_ne!(hash(&dense), hash(&ElementAnnotations::default()));
        let mut single = ElementAnnotations::default();
        single.insert(
            handle,
            Arc::new(TypeInfo {
                name: Some("Only".into()),
                namespace: None,
                kind: TypeKind::Simple,
            }),
        );
        assert_ne!(hash(&dense), hash(&single));
    }

    #[test]
    fn sparse_handle_spaces_do_not_allocate_a_dense_extent() {
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let handle = source.document_element_handle().unwrap().as_node();
        let annotations = ElementAnnotations::reserved(handle, 1, 100_000, true);
        assert_eq!(annotations.dense.len(), 0);
        assert_eq!(annotations, ElementAnnotations::default());
    }

    #[test]
    fn finished_annotations_trim_unassessed_tails_and_sparse_assessed_extents() {
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let handle = source.document_element_handle().unwrap().as_node();
        let info = Arc::new(TypeInfo {
            name: None,
            namespace: None,
            kind: TypeKind::Complex,
        });
        let mut trailing = ElementAnnotations::reserved(handle, 128, 128, true);
        trailing.insert(handle, Arc::clone(&info));
        trailing.finish();
        assert_eq!(trailing.dense.len(), handle.index() + 1);
        assert_eq!(trailing.get(handle), Some(info.as_ref()));
        let mut sparse = ElementAnnotations::reserved(handle, 128, 128, true);
        let distant = handle.with_index(128);
        sparse.insert(distant, Arc::clone(&info));
        sparse.finish();
        assert_eq!(sparse.dense.capacity(), 0);
        assert_eq!(sparse.annotated.capacity(), 0);
        assert_eq!(sparse.get(distant), Some(info.as_ref()));
        let mut empty = ElementAnnotations::reserved(handle, 128, 128, true);
        empty.finish();
        assert_eq!(empty.dense.capacity(), 0);
        assert_eq!(empty.annotated.capacity(), 0);
        assert_eq!(empty, ElementAnnotations::default());
    }
}
