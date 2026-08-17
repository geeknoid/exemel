//! Retained, document-bound node identities.

use crate::dom::doc_tag::DocTag;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
use crate::dom::node_index::NodeIndex;
use crate::nonmax::NonMaxU32;

/// A copyable identifier for one node in one document.
///
/// A handle borrows nothing. So you can keep it while you edit the document, or store it in your
/// own data. Get a handle from the `handle` method of a reference. Turn it back into a reference
/// with `resolve`. With `Document`, turn it into an editable view with `Document::edit`.
///
/// A handle stays valid after edits, also after its node is detached. A store never reuses the
/// identifier of a removed node.
///
/// A handle records the identity of its document. Equality, order, and hashing include that
/// identity, in every build. A document rejects a handle from another document with
/// [`NodeAccessError::InvalidHandle`], also in release builds. A deep copy has a new identity and
/// rejects the handles of its source.
///
/// The order of handles is not document order. Use [`NodeRef::document_order`] to compare the
/// positions of two nodes. Custom navigators make their own handles with [`DocumentIdentity`].
/// [`ElementHandle`], [`DocumentHandle`], and the other typed handles identify one kind of node.
/// They convert into a `NodeHandle` with `From`.
///
/// # Examples
///
/// ```
/// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # #[cfg(feature = "readwrite-dom")]
/// use exemel::dom::Document;
/// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
/// # use exemel::dom::ReadOnlyDocument as Document;
/// use exemel::dom::NodeHandle;
/// use exemel::stream::adapters::StringEventReader;
///
/// let doc = Document::parse(StringEventReader::from_str("<list><a/><b/></list>"))?;
/// let list = doc.document_element().ok_or("missing list")?;
/// let handles: Vec<NodeHandle> = list.as_node().children().map(|node| node.handle()).collect();
///
/// // The handles borrow nothing. Resolve one to read its node again.
/// assert_eq!(doc.resolve(handles[1])?.local_name(), Some("b"));
///
/// // The same position in another document has a different handle.
/// let other = Document::parse(StringEventReader::from_str("<list><a/><b/></list>"))?;
/// let other_list = other.document_element().ok_or("missing list")?;
/// let other_b = other_list.as_node().children().nth(1).ok_or("missing b")?.handle();
/// assert_ne!(handles[1], other_b);
/// assert!(other.resolve(handles[1]).is_err());
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
///
/// A handle survives edits that end the borrow of a reference:
///
/// ```
/// # #[cfg(feature = "readwrite-dom")]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::dom::Document;
/// use exemel::stream::adapters::StringEventReader;
///
/// let mut doc = Document::parse(StringEventReader::from_str("<list><a/><b/></list>"))?;
/// let list = doc.document_element().ok_or("missing list")?;
/// let b = list.as_node().child_elements().nth(1).ok_or("missing b")?.handle();
///
/// // Detach `b`. The node stays in the document without a parent.
/// doc.edit_element(b)?.detach();
/// assert!(doc.resolve_element(b)?.as_node().parent().is_none());
/// assert_eq!(doc.to_xml_string()?, "<list><a></a></list>");
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "readwrite-dom"))]
/// # fn main() {}
/// ```
///
/// [`NodeAccessError::InvalidHandle`]: super::NodeAccessError::InvalidHandle
/// [`NodeRef::document_order`]: super::NodeRef::document_order
/// [`DocumentIdentity`]: super::DocumentIdentity
/// [`ElementHandle`]: super::ElementHandle
/// [`DocumentHandle`]: super::DocumentHandle
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct NodeHandle {
    tag: DocTag,
    pub(crate) index: NonMaxU32,
}

impl NodeHandle {
    pub(crate) fn fresh_owner() -> Result<Self, super::NodeAccessError> {
        Ok(Self::new(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "This is an identity token, not an exposed node position. NamespaceAxisView, ValidationNavigator, EventStructure, inherited-default views and CompositeNavigator replace its index with with_index for every node; validation stamps compare the unchanged token only. StylesheetDocument likewise replaces root with the indexed source document root during its first add_module before returning. No production caller resolves this initial index.")]
            0,
            DocTag::mint()?,
        ))
    }

    pub(crate) fn new(index: u32, tag: DocTag) -> Self {
        Self {
            index: NonMaxU32::from_index(index),
            tag,
        }
    }

    pub(crate) fn index(self) -> usize {
        self.index.get() as usize
    }

    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(super) fn storage_index(self) -> NodeIndex {
        NodeIndex::new(self.index.get())
    }

    pub(crate) fn with_index(self, index: u32) -> Self {
        Self::new(index, self.tag)
    }

    pub(crate) fn same_provenance(self, other: Self) -> bool {
        self.tag == other.tag
    }

    pub(super) fn belongs_to(self, tag: DocTag) -> bool {
        self.tag == tag
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
#[expect(clippy::unwrap_used, reason = "test fixtures")]
#[expect(
    clippy::assertions_on_result_states,
    reason = "panic probes only require checked access to reject foreign handles"
)]
mod tests {
    use super::{DocTag, NodeHandle};
    use crate::dom::LegacyNavigator;
    use crate::dom::{Document, Navigator};
    use crate::stream::adapters::StringEventReader;
    use alloc::collections::BTreeSet;
    use core::cmp::Ordering;
    use core::hash::{Hash, Hasher};
    use std::collections::hash_map::DefaultHasher;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    #[test]
    fn retained_handle_identity_includes_document() {
        let a = NodeHandle::new(7, DocTag::mint().unwrap());
        let b = NodeHandle::new(7, DocTag::mint().unwrap());
        assert_ne!(a, b);
        assert_ne!(a.cmp(&b), Ordering::Equal);
        assert_eq!(BTreeSet::from([a, b]).len(), 2);
        let hash = |handle: NodeHandle| {
            let mut state = DefaultHasher::new();
            handle.hash(&mut state);
            state.finish()
        };
        assert_ne!(hash(a), hash(b));
        assert_eq!(hash(a), hash(a));
    }

    #[test]
    fn retained_handle_orders_indices_within_one_document() {
        let tag = DocTag::mint().unwrap();
        assert!(NodeHandle::new(1, tag) < NodeHandle::new(2, tag));
        assert!(NodeHandle::new(1, tag).belongs_to(tag));
        assert!(!NodeHandle::new(1, tag).belongs_to(DocTag::mint().unwrap()));
    }

    #[test]
    fn retained_handle_owner_and_bounds_checks_cover_fast_paths() {
        let mut document =
            Document::parse(StringEventReader::from_str("<root><child/></root>")).unwrap();
        let foreign = LegacyNavigator::root_handle(&Document::new().unwrap());
        let root = LegacyNavigator::root_handle(&document);
        assert!(document.contains_handle(root));
        assert!(!document.contains_handle(foreign));
        assert!(!document.contains_handle(root.with_index(100)));
        assert!(catch_unwind(AssertUnwindSafe(|| document.kind(foreign))).is_err());
        assert!(
            catch_unwind(AssertUnwindSafe(
                || document.document_order(foreign, foreign)
            ))
            .is_err()
        );
        assert!(catch_unwind(AssertUnwindSafe(|| document.same_node(foreign, foreign))).is_err());
        assert!(
            catch_unwind(AssertUnwindSafe(|| document.add_annotation(foreign, 1_u32))).is_err()
        );
        assert!(catch_unwind(AssertUnwindSafe(|| document.annotation::<u32>(foreign))).is_err());
        assert!(
            catch_unwind(AssertUnwindSafe(
                || document.remove_annotation::<u32>(foreign)
            ))
            .is_err()
        );
    }

    #[test]
    fn retained_handle_clone_rebinds_links_caches_and_scope_nodes() {
        let mut source = Document::parse(StringEventReader::from_str(
            "<r xml:id='r' xmlns:p='urn:p'><p:c/></r>",
        ))
        .unwrap();
        source.materialize_namespace_nodes().unwrap();
        let source_root =
            LegacyNavigator::cursor_first_child(&source, LegacyNavigator::root_handle(&source))
                .unwrap();
        let clone = source.clone_deep().unwrap();
        let root = clone.remap_cloned_handle(&source, source_root);
        assert!(!clone.contains_handle(source_root));
        assert!(!source.contains_handle(root));
        assert_eq!(
            clone
                .element_by_id("r")
                .map(|element| element.as_node().handle()),
            Some(root)
        );
        assert_eq!(clone.cursor_descendants(root).count(), 1);
        for namespace in clone
            .resolve(root)
            .unwrap()
            .as_element()
            .unwrap()
            .namespaces_in_scope()
        {
            let namespace = namespace.as_node().handle();
            assert!(clone.contains_handle(namespace));
            assert!(!source.contains_handle(namespace));
            assert_eq!(clone.cursor_parent(namespace), Some(root));
        }
        assert_eq!(
            source.to_xml_string().unwrap(),
            clone.to_xml_string().unwrap()
        );
        let unrelated = Document::parse(StringEventReader::from_str(
            "<r xml:id='r' xmlns:p='urn:p'><p:c/></r>",
        ))
        .unwrap();
        assert!(
            catch_unwind(AssertUnwindSafe(|| clone.remap_cloned_handle(
                &unrelated,
                LegacyNavigator::root_handle(&unrelated)
            )))
            .is_err()
        );
        let pristine_clone = unrelated.clone_deep().unwrap();
        for node in pristine_clone.cursor_descendants(pristine_clone.root_handle().as_node()) {
            assert!(pristine_clone.contains_handle(node));
            assert!(!unrelated.contains_handle(node));
        }
    }

    #[cfg(feature = "readonly-dom")]
    #[test]
    fn retained_handle_read_only_owner_checks_cover_fast_paths() {
        use crate::dom::ReadOnlyDocument;
        let first = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).unwrap();
        let second = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).unwrap();
        let foreign = LegacyNavigator::root_handle(&second);
        assert!(!first.contains_handle(foreign));
        assert!(catch_unwind(|| first.kind(foreign)).is_err());
        assert!(catch_unwind(|| LegacyNavigator::same_node(&first, foreign, foreign)).is_err());
        assert!(
            catch_unwind(|| LegacyNavigator::document_order(&first, foreign, foreign)).is_err()
        );
        assert!(
            catch_unwind(|| LegacyNavigator::cursor_element_by_id_in(&first, foreign, "none"))
                .is_err()
        );
    }

    #[test]
    fn retained_handle_namespace_views_have_distinct_owners() {
        let source = Document::parse(StringEventReader::from_str("<r xmlns:p='urn:p'/>")).unwrap();
        let first = source.namespace_axis_view().unwrap();
        let second = source.namespace_axis_view().unwrap();
        let root =
            LegacyNavigator::cursor_first_child(&source, LegacyNavigator::root_handle(&source))
                .unwrap();
        let one = first
            .resolve(root)
            .unwrap()
            .as_element()
            .unwrap()
            .namespaces_in_scope()
            .next()
            .unwrap()
            .as_node()
            .handle();
        let two = second
            .resolve(root)
            .unwrap()
            .as_element()
            .unwrap()
            .namespaces_in_scope()
            .next()
            .unwrap()
            .as_node()
            .handle();
        assert_ne!(one, two);
        assert_eq!(first.cursor_parent(one), Some(root));
        assert!(catch_unwind(AssertUnwindSafe(|| first.kind(two))).is_err());
        assert!(catch_unwind(AssertUnwindSafe(|| first.same_node(two, two))).is_err());
    }
}
