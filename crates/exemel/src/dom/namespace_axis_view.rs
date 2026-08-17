use super::DefaultNavigator;
#[cfg(feature = "readwrite-dom")]
use super::Document;
use alloc::borrow::Cow;
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::ops::Range;
#[cfg(all(test, feature = "readwrite-dom"))]
use core::ptr;

use crate::{Atom, ExpandedName, Interner, NodeKind, QName, XML_NS_URI};

use crate::dom::namespace_scope::NamespaceAxisScope;
use crate::dom::{Navigator, NodeAccessError, NodeHandle, NodeSource};
use core::iter;

#[derive(Debug)]
struct NamespaceNode {
    /// The source element. Every view position fits in `u32`, so this one does too.
    parent: u32,
    prefix: Option<Atom>,
    uri: Atom,
}

/// A read-only view of a document that gives every element its own namespace nodes.
///
/// In a document, a namespace node belongs only to the element that declares it. The `XPath`
/// namespace axis needs more. Each element must have one namespace node for each prefix in scope,
/// including the `xml` prefix. The view adds these nodes and borrows the rest from the document. It
/// does not copy or change the document.
///
/// The nodes of the document keep their handles in the view. The added namespace nodes have handles
/// that only the view can resolve. The view implements [`Navigator`], so you can use it anywhere
/// that accepts a navigator, such as `XPath` evaluation and canonicalization.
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
/// use exemel::dom::{NamespaceAxisView, NavigatorExt};
/// use exemel::stream::adapters::StringEventReader;
///
/// let xml = r#"<root xmlns:p="urn:p"><child/></root>"#;
/// let doc = Document::parse(StringEventReader::from_str(xml))?;
/// let root = doc.document_element().ok_or("missing root")?;
/// let child = root.as_node().child_elements().next().ok_or("missing child")?;
/// // In the document, the `p` namespace node in scope at `child` belongs to `root`.
/// let p = child.namespaces_in_scope().find(|ns| ns.prefix() == Some("p"));
/// assert_eq!(p.and_then(|ns| ns.as_node().parent()).and_then(|node| node.local_name()), Some("root"));
///
/// let view = NamespaceAxisView::new(&doc)?;
/// let view_root = view.document_element().ok_or("missing root")?;
/// let view_child = view_root.as_node().child_elements().next().ok_or("missing child")?;
/// assert_eq!(view_child.handle(), child.handle());
/// let mut prefixes: Vec<Option<&str>> =
///     view_child.namespaces_in_scope().map(|ns| ns.prefix()).collect();
/// prefixes.sort_unstable();
/// assert_eq!(prefixes, [Some("p"), Some("xml")]);
/// // In the view, each of these namespace nodes belongs to `child`.
/// assert!(view_child.namespaces_in_scope().all(|ns| {
///     ns.as_node().parent().and_then(|node| node.local_name()) == Some("child")
/// }));
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
#[derive(Debug)]
pub struct NamespaceAxisView<'a, N: ?Sized = DefaultNavigator<'a>> {
    document: &'a N,
    identity: NodeHandle,
    base_len: usize,
    nodes: Vec<NamespaceNode>,
    /// Per source position, the `(start, len)` range of `nodes` holding that element's
    /// namespace nodes. Non-elements have an empty range.
    scope_ns: Vec<(u32, u32)>,
}

enum Work {
    Enter(usize),
    Leave(usize),
}

impl<'a, N: Navigator + ?Sized> NamespaceAxisView<'a, N> {
    /// Creates a view of `doc` that gives every element its own namespace nodes.
    ///
    /// The view holds only the added namespace nodes. Nodes that are detached from the tree keep
    /// their handles in the view too.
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
    /// use exemel::dom::{NamespaceAxisView, NavigatorExt};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<root/>"))?;
    /// let view = NamespaceAxisView::new(&doc)?;
    /// let root = view.document_element().ok_or("missing root")?;
    /// let xml = root.namespaces_in_scope().next().ok_or("missing namespace")?;
    /// assert_eq!(xml.binding(), (Some("xml"), "http://www.w3.org/XML/1998/namespace"));
    /// assert_eq!(xml.as_node().parent().and_then(|node| node.local_name()), Some("root"));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a capacity error if the document and the added nodes need more than `u32::MAX`
    /// nodes. Also returns a capacity error if this copy of Exemel runs out of document identities.
    pub fn new(doc: &'a N) -> crate::Result<Self> {
        Self::with_extent(doc, doc.storage_len())
    }

    /// Borrow a navigator with distinct, per-element namespace-axis nodes.
    ///
    /// Added namespace nodes use indices beyond all reachable source nodes.
    /// Original nodes keep the source's handles.
    #[cfg(any(feature = "xslt", all(test, feature = "readwrite-dom")))]
    pub(crate) fn from_document(document: &'a N) -> crate::Result<Self> {
        Self::from_document_with_admission(document, |_| Ok(()))
    }

    #[cfg(any(
        feature = "xslt",
        feature = "dsig",
        all(test, feature = "readwrite-dom")
    ))]
    pub(crate) fn from_document_with_admission(
        document: &'a N,
        mut admit: impl FnMut(usize) -> crate::Result<()>,
    ) -> crate::Result<Self> {
        let base_len = document.storage_len();
        admit(base_len)?;
        Self::try_new(document, base_len, admit)
    }

    fn with_extent(document: &'a N, base_len: usize) -> crate::Result<Self> {
        Self::try_new(document, base_len, |_| Ok(()))
    }

    fn try_new(
        document: &'a N,
        base_len: usize,
        mut admit: impl FnMut(usize) -> crate::Result<()>,
    ) -> crate::Result<Self> {
        let mut view = Self {
            document,
            identity: NodeHandle::fresh_owner()?,
            base_len: base_len.max(document.storage_len()),
            nodes: Vec::new(),
            scope_ns: Vec::new(),
        };
        view.scope_ns.resize(document.storage_len(), (0, 0));
        let xml_uri = document
            .interner()
            .get(XML_NS_URI)
            .expect("Navigator must intern the implicit xml namespace URI");
        let mut work = vec![Work::Enter(document.storage_root())];
        let mut scope = NamespaceAxisScope::new();
        let mut first_element = true;
        let mut children = Vec::new();
        while let Some(item) = work.pop() {
            match item {
                Work::Enter(node) => {
                    if document.storage_kind(node) == NodeKind::Element {
                        let mark = scope.mark();
                        let base_scope = first_element;
                        first_element =
                        // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "This complete assignment block evaluates only false, which is the boolean default.")]
                        {
                            false
                        };
                        for namespace in
                            iter::successors(document.storage_first_namespace(node), |&position| {
                                document.storage_next_namespace(position)
                            })
                        {
                            let (prefix, uri) = document
                                .storage_namespace_binding(namespace)
                                .expect("namespace-chain nodes carry bindings");
                            if prefix != Some(Atom::XML) {
                                let uri = (uri != Atom::EMPTY).then_some(uri);
                                if base_scope {
                                    scope.set_base(prefix, uri);
                                } else {
                                    scope.set(prefix, uri);
                                }
                            }
                        }
                        let count = scope.bindings().len().saturating_add(1);
                        admit(count)?;
                        let start = view.nodes.len();
                        view.reserve_namespaces(count)?;
                        // `reserve_namespaces` keeps every view position, including the source
                        // element's, below `u32::MAX`.
                        let parent = u32::try_from(node).expect("source position fits in u32");
                        #[cfg(all(test, feature = "std"))]
                        if view.nodes.capacity() - view.nodes.len() < count {
                            super::campaign_work::record(
                                super::campaign_work::Work::NamespaceNodeGrowth,
                            );
                        }
                        view.nodes.extend(
                            scope
                                .bindings()
                                .iter()
                                .map(|&(prefix, uri)| NamespaceNode {
                                    parent,
                                    prefix,
                                    uri,
                                })
                                .chain(iter::once(NamespaceNode {
                                    parent,
                                    prefix: Some(Atom::XML),
                                    uri: xml_uri,
                                })),
                        );
                        view.scope_ns[node] = (
                            u32::try_from(start).expect("namespace-axis index fits in u32"),
                            u32::try_from(count).expect("namespace-axis count fits in u32"),
                        );
                        work.push(Work::Leave(mark));
                    }
                    children.clear();
                    children.extend(iter::successors(
                        document.storage_first_child(node),
                        |&position| document.storage_next_sibling(position),
                    ));
                    for &child in children.iter().rev() {
                        work.push(Work::Enter(child));
                    }
                }
                Work::Leave(mark) => scope.truncate(mark),
            }
        }
        Ok(view)
    }

    /// Returns the document that this view borrows.
    #[must_use]
    pub const fn document(&self) -> &'a N {
        self.document
    }

    /// Make room for `count` more namespace nodes, failing unless each of their positions
    /// stays below `u32::MAX`.
    fn reserve_namespaces(&mut self, count: usize) -> crate::Result<()> {
        self.base_len
            .checked_add(self.nodes.len())
            .and_then(|end| end.checked_add(count))
            .filter(|&end| u32::try_from(end).is_ok())
            .ok_or_else(|| {
                crate::Error::capacity_exceeded(crate::Position::START)
                    .with_context("namespace-axis node capacity exceeded")
            })?;
        self.nodes.reserve(count);
        Ok(())
    }

    /// The positions of the namespace-axis nodes of the source element at `element`, if it is
    /// an element.
    fn scope(&self, element: usize) -> Option<Range<usize>> {
        let &(start, len) = self.scope_ns.get(element)?;
        let start = self.base_len + start as usize;
        (len != 0).then(|| start..start + len as usize)
    }

    fn synthetic(&self, node: usize) -> Option<&NamespaceNode> {
        assert!(node < self.storage_len(), "position outside namespace view");
        if node < self.base_len {
            assert!(
                node < self.document.storage_len(),
                "position outside source"
            );
            None
        } else {
            Some(&self.nodes[node - self.base_len])
        }
    }

    fn ancestors_including_self(&self, node: usize) -> Vec<usize> {
        let mut chain = Vec::new();
        let mut current = Some(node);
        while let Some(node) = current {
            chain.push(node);
            // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Without advancing, the ancestor chain grows without bound.")]
            current = self.storage_parent(node);
        }
        chain.reverse();
        chain
    }

    fn rank_in_parent(&self, node: usize) -> (u8, usize) {
        let Some(parent) = self.storage_parent(node) else {
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "This parentless return block produces (0u8, 0usize), exactly the tuple's Default value.")]
            return {
                (
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Parentless ranks are compared only with other parentless ranks where ancestor chains diverge at their roots; changing this common constant preserves all comparisons and the handle tie-break.")]
                    0,
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Both differing root chains compare this same parentless offset constant, so increasing it leaves their ordering unchanged.")]
                    0,
                )
            };
        };
        if let Some(scope) = self.scope(parent)
            && scope.contains(&node)
        {
            return (0, node - scope.start);
        }
        let (category, mut current) = match self.storage_kind(node) {
            NodeKind::Namespace => (0, self.document.storage_first_namespace(parent)),
            NodeKind::Attribute => (1, self.document.storage_first_attribute(parent)),
            _ => (2, self.document.storage_first_child(parent)),
        };
        let mut index = 0;
        while let Some(candidate) = current {
            if candidate == node {
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "Continuing at the matching candidate bypasses cursor advancement and repeats it forever.")]
                break;
            }
            index += 1;
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Deleting advancement leaves the namespace, attribute, or child cursor at the same slot forever.")]
            current = match category {
                0 => self.document.storage_next_namespace(candidate),
                1 => self.document.storage_next_attribute(candidate),
                _ => self.document.storage_next_sibling(candidate),
            };
        }
        (
            category,
            current.map_or(
                // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Every real chain offset is below u32::MAX-1 because parent and member require source slots. Both usize::MAX and usize::MAX-1 sort above all real offsets, even on 32-bit views; missing members still tie by handle.")]
                usize::MAX,
                |_| index,
            ),
        )
    }

    fn is_implicit_xml_namespace(&self, node: usize) -> bool {
        (
            // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "The later local_namespace_binding condition returns Some only for namespace rows, proving this kind test.")]
            self.synthetic(node).is_none()
                && self.document.storage_kind(node) == NodeKind::Namespace
        ) && self.document.storage_parent(node) == Some(self.document.storage_root())
            && self
                .document
                .storage_namespace_binding(node)
                .is_some_and(|(prefix, uri)| {
                    prefix == Some(Atom::XML) && self.document.interner().resolve(uri) == XML_NS_URI
                })
    }

    fn structural_order(&self, a: usize, b: usize) -> Ordering {
        #[cfg(all(test, feature = "std"))]
        super::campaign_work::record(super::campaign_work::Work::NamespaceStructuralOrder);
        if a == b {
            return Ordering::Equal;
        }
        if self.is_implicit_xml_namespace(a) {
            return Ordering::Greater;
        }
        if self.is_implicit_xml_namespace(b) {
            return Ordering::Less;
        }
        let a_chain = self.ancestors_including_self(a);
        let b_chain = self.ancestors_including_self(b);
        let common = a_chain.len().min(b_chain.len());
        for index in 0..common {
            if a_chain[index] != b_chain[index] {
                return self
                    .rank_in_parent(a_chain[index])
                    .cmp(&self.rank_in_parent(b_chain[index]))
                    .then_with(|| a_chain[index].cmp(&b_chain[index]));
            }
        }
        a_chain.len().cmp(&b_chain.len())
    }
}

#[cfg(feature = "readwrite-dom")]
impl Document {
    /// Returns a view of this document that gives every element its own namespace nodes.
    ///
    /// [`Document::materialize_namespace_nodes`] adds the same nodes to the document itself. This
    /// method does not change or copy the document. The view holds only the added namespace nodes.
    /// See [`NamespaceAxisView`] for the details.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::dom::NavigatorExt;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str(r#"<a xmlns:p="urn:p"><b/></a>"#))?;
    /// let view = doc.namespace_axis_view()?;
    /// let a = view.document_element().ok_or("missing a")?;
    /// let b = a.as_node().child_elements().next().ok_or("missing b")?;
    /// let p = b.namespaces_in_scope().find(|ns| ns.prefix() == Some("p")).ok_or("missing p")?;
    /// assert_eq!(p.as_node().parent().and_then(|node| node.local_name()), Some("b"));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a capacity error if the document and the added nodes need more than `u32::MAX`
    /// nodes. Also returns a capacity error if this copy of Exemel runs out of document identities.
    pub fn namespace_axis_view(&self) -> crate::Result<NamespaceAxisView<'_, Self>> {
        NamespaceAxisView::new(self)
    }
}

impl<N: Navigator + ?Sized> crate::dom::NodeStorage for NamespaceAxisView<'_, N> {
    fn local_len(&self) -> usize {
        self.base_len + self.nodes.len()
    }
    fn local_resolve(&self, handle: NodeHandle) -> Result<usize, NodeAccessError> {
        if handle.same_provenance(self.identity) {
            let position = handle.index();
            if position >= self.base_len && position < self.storage_len() {
                Ok(position)
            } else {
                Err(NodeAccessError::InvalidHandle)
            }
        } else {
            let position = self.document.storage_resolve(handle)?;
            // #[gamma::skip(logical.and_remove_left, logical.and_remove_right, logical.and_to_or, relational.lt_to_le, tag = "equivalent", reason = "Successful source resolution guarantees position < source storage_len by the NodeStorage contract; try_new sets base_len >= source storage_len, so both comparisons are always true.")]
            if position < self.document.storage_len() && position < self.base_len {
                Ok(position)
            } else {
                Err(NodeAccessError::InvalidHandle)
            }
        }
    }
    fn local_handle(&self, position: usize) -> NodeHandle {
        if self.synthetic(position).is_some() {
            self.identity
                .with_index(u32::try_from(position).expect("source position fits local index"))
        } else {
            self.document.storage_handle(position)
        }
    }

    fn local_root(&self) -> usize {
        self.document.storage_root()
    }

    fn local_entity_origin(&self, node: usize) -> Option<&str> {
        self.synthetic(node)
            .is_none()
            .then(|| self.document.storage_entity_origin(node))
            .flatten()
    }

    fn local_base_uri(&self) -> Option<&str> {
        self.document.base_uri()
    }
    #[cfg(feature = "dsig")]
    fn local_edit_observer(&self) -> crate::dom::EditObserver {
        self.document.storage_edit_observer()
    }
    fn local_declaration(&self) -> Option<&crate::model::Declaration> {
        self.document.declaration()
    }

    fn local_doctype_info(&self, c: usize) -> Option<(&str, Option<&str>, Option<&str>)> {
        self.synthetic(c)
            .is_none()
            .then(|| self.document.storage_doctype_info(c))
            .flatten()
    }

    fn local_is_unparsed_entity(&self, name: &str) -> bool {
        self.document.is_unparsed_entity(name)
    }

    fn local_unparsed_entity_uri(&self, name: &str) -> Option<&str> {
        self.document.unparsed_entity_uri(name)
    }
    fn local_for_each_unparsed_entity(&self, visit: &mut dyn FnMut(&str, &str)) {
        self.document.for_each_unparsed_entity(visit);
    }
    fn local_for_each_declared_id_attribute(&self, visit: &mut dyn FnMut(ExpandedName)) {
        self.document.raw_for_each_declared_id_attribute(visit);
    }
    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    fn local_for_each_scoped_id_attribute(&self, visit: &mut dyn FnMut(Atom, Atom)) {
        self.document.storage_for_each_scoped_id_attribute(visit);
    }

    fn local_kind(&self, c: usize) -> NodeKind {
        if self.synthetic(c).is_some() {
            NodeKind::Namespace
        } else {
            self.document.storage_kind(c)
        }
    }

    fn local_parent(&self, c: usize) -> Option<usize> {
        self.synthetic(c).map_or_else(
            || self.document.storage_parent(c),
            |namespace| Some(namespace.parent as usize),
        )
    }

    fn local_first_child(&self, c: usize) -> Option<usize> {
        self.synthetic(c)
            .is_none()
            .then(|| self.document.storage_first_child(c))
            .flatten()
    }

    fn local_next_sibling(&self, c: usize) -> Option<usize> {
        self.synthetic(c)
            .is_none()
            .then(|| self.document.storage_next_sibling(c))
            .flatten()
    }

    fn local_prev_sibling(&self, c: usize) -> Option<usize> {
        self.synthetic(c)
            .is_none()
            .then(|| self.document.storage_prev_sibling(c))
            .flatten()
    }

    fn local_first_attribute(&self, c: usize) -> Option<usize> {
        self.synthetic(c)
            .is_none()
            .then(|| self.document.storage_first_attribute(c))
            .flatten()
    }

    fn local_next_attribute(&self, c: usize) -> Option<usize> {
        self.synthetic(c)
            .is_none()
            .then(|| self.document.storage_next_attribute(c))
            .flatten()
    }

    fn local_first_namespace(&self, c: usize) -> Option<usize> {
        self.synthetic(c)
            .is_none()
            .then(|| self.document.storage_first_namespace(c))
            .flatten()
    }

    fn local_next_namespace(&self, c: usize) -> Option<usize> {
        self.synthetic(c)
            .is_none()
            .then(|| self.document.storage_next_namespace(c))
            .flatten()
    }

    fn local_namespace_axis_nodes(&self, c: usize) -> Option<super::SourceNodes<'_>> {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "This discarded synthetic lookup only asserts bounds already checked by the following scope lookup.")]
        self.synthetic(c);
        self.scope(c).map(super::SourceNodes::from_range)
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn local_same_node(&self, a: usize, b: usize) -> bool {
        self.synthetic(a);
        self.synthetic(b);
        a == b
    }

    fn local_document_order(&self, a: usize, b: usize) -> Ordering {
        if self.synthetic(a).is_none() && self.synthetic(b).is_none() {
            self.document.storage_document_order(a, b)
        } else {
            self.structural_order(a, b)
        }
    }

    fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
        self.synthetic(c)
            .is_none()
            .then(|| self.document.storage_expanded_name(c))
            .flatten()
    }

    fn local_qname(&self, c: usize) -> Option<QName> {
        self.synthetic(c)
            .is_none()
            .then(|| self.document.storage_qname(c))
            .flatten()
    }

    fn local_string_value(&self, c: usize) -> Cow<'_, str> {
        self.synthetic(c).map_or_else(
            || NodeSource::storage_string_value(self.document, c),
            |namespace| Cow::Borrowed(self.document.interner().resolve(namespace.uri)),
        )
    }

    fn local_interner(&self) -> &Interner {
        self.document.interner()
    }

    fn local_pi_target(&self, c: usize) -> Option<&str> {
        self.synthetic(c)
            .is_none()
            .then(|| self.document.storage_pi_target(c))
            .flatten()
    }

    fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
        self.synthetic(c).map_or_else(
            || self.document.storage_namespace_node_name(c),
            |namespace| {
                Some(
                    namespace
                        .prefix
                        .map_or("", |prefix| self.document.interner().resolve(prefix)),
                )
            },
        )
    }

    fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)> {
        self.synthetic(c).map_or_else(
            || self.document.storage_namespace_binding(c),
            |namespace| Some((namespace.prefix, namespace.uri)),
        )
    }

    fn local_element_by_id(&self, id: &str) -> Option<usize> {
        self.document.storage_element_by_id(id)
    }

    fn local_element_by_id_in(&self, context: usize, id: &str) -> Option<usize> {
        let context = self
            .synthetic(context)
            .map_or(context, |namespace| namespace.parent as usize);
        self.document.storage_element_by_id_in(context, id)
    }

    fn local_has_element_name_index(&self) -> bool {
        self.document.has_element_name_index()
    }

    #[cfg(feature = "xpath")]
    fn local_descendant_elements_named(
        &self,
        c: usize,
        name: Atom,
        include_self: bool,
    ) -> Option<super::SourceNodes<'_>> {
        if self.synthetic(c).is_some() {
            Some(super::SourceNodes::from_positions(&[]))
        } else {
            self.document
                .storage_descendant_elements_named(c, name, include_self)
        }
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::*;
    #[cfg(feature = "xpath")]
    use crate::dom::NodeRef;
    use crate::dom::{DocumentLoadOptions, LegacyNavigator, LoadRequest};
    use crate::stream::adapters::StringEventReader;
    #[cfg(feature = "std")]
    use alloc::format;
    use alloc::string::String;

    trait NamespaceHandles: NodeSource {
        fn namespace_handles(&self, node: NodeHandle) -> Option<Vec<NodeHandle>> {
            self.storage_namespace_axis_nodes(self.storage_resolve(node).unwrap())
                .map(|nodes| {
                    nodes
                        .map(|position| self.storage_handle(position))
                        .collect()
                })
        }
    }
    impl<T: NodeSource + ?Sized> NamespaceHandles for T {}

    struct NamespaceMetadata<'a> {
        document: &'a Document,
        node: usize,
        binding: (Option<Atom>, Atom),
    }

    macro_rules! forward_metadata {
        ($(fn $method:ident => $storage:ident ($($argument:ident: $ty:ty),*) -> $result:ty;)+) => {
            $(fn $method(&self, $($argument: $ty),*) -> $result {
                self.document.$storage($($argument),*)
            })+
        };
    }

    impl crate::dom::NodeStorage for NamespaceMetadata<'_> {
        forward_metadata! {
            fn local_len => storage_len() -> usize;
            fn local_resolve => storage_resolve(handle: NodeHandle) -> Result<usize, NodeAccessError>;
            fn local_handle => storage_handle(position: usize) -> NodeHandle;
            fn local_root => storage_root() -> usize;
            fn local_kind => storage_kind(c: usize) -> NodeKind;
            fn local_parent => storage_parent(c: usize) -> Option<usize>;
            fn local_first_child => storage_first_child(c: usize) -> Option<usize>;
            fn local_next_sibling => storage_next_sibling(c: usize) -> Option<usize>;
            fn local_prev_sibling => storage_prev_sibling(c: usize) -> Option<usize>;
            fn local_first_attribute => storage_first_attribute(c: usize) -> Option<usize>;
            fn local_next_attribute => storage_next_attribute(c: usize) -> Option<usize>;
            fn local_first_namespace => storage_first_namespace(c: usize) -> Option<usize>;
            fn local_next_namespace => storage_next_namespace(c: usize) -> Option<usize>;
            fn local_same_node => storage_same_node(a: usize, b: usize) -> bool;
            fn local_document_order => storage_document_order(a: usize, b: usize) -> Ordering;
            fn local_expanded_name => storage_expanded_name(c: usize) -> Option<ExpandedName>;
            fn local_qname => storage_qname(c: usize) -> Option<QName>;
            fn local_string_value => storage_string_value(c: usize) -> Cow<'_, str>;
            fn local_interner => interner() -> &Interner;
            fn local_pi_target => storage_pi_target(c: usize) -> Option<&str>;
        }
        fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)> {
            if c == self.node {
                Some(self.binding)
            } else {
                self.document.storage_namespace_binding(c)
            }
        }
        fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
            if c == self.node {
                self.binding
                    .0
                    .map(|prefix| self.document.interner().resolve(prefix))
            } else {
                self.document.storage_namespace_node_name(c)
            }
        }
    }

    #[test]
    fn root_namespace_metadata_is_not_assumed_to_be_the_reserved_xml_binding() {
        let mut document =
            Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>")).unwrap();
        let other_prefix = document.interner.intern("p");
        let other_uri = document.interner.intern("urn:other");
        let xml_uri = document.interner().get(XML_NS_URI).unwrap();
        let node = (0..document.storage_len())
            .find(|&node| document.storage_kind(node) == NodeKind::Namespace)
            .unwrap();
        for binding in [
            (Some(other_prefix), other_uri),
            (Some(other_prefix), xml_uri),
            (Some(Atom::XML), other_uri),
            (Some(Atom::XML), xml_uri),
        ] {
            let source = NamespaceMetadata {
                document: &document,
                node,
                binding,
            };
            let view = NamespaceAxisView::new(&source).unwrap();
            assert_eq!(
                view.is_implicit_xml_namespace(node),
                binding == (Some(Atom::XML), xml_uri)
            );
        }
        document.materialize_namespace_nodes().unwrap();
        let view = NamespaceAxisView::new(&document).unwrap();
        for position in 0..document.storage_len() {
            let expected = document.storage_kind(position) == NodeKind::Namespace
                && document.storage_parent(position) == Some(document.storage_root());
            assert_eq!(view.is_implicit_xml_namespace(position), expected);
        }
    }

    #[test]
    fn namespace_views_preserve_secondary_document_roots_id_domains_and_entity_origins() {
        use crate::dom::NodeStorage;
        let mut document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<primary xml:id='primary'/>",
        ))
        .unwrap();
        let source = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<secondary xml:id='secondary'><?origin data?></secondary>",
        ))
        .unwrap();
        let secondary = document.append_document(&source).unwrap().as_node();
        document.root = secondary;
        let pi = (secondary.index()..document.storage_len())
            .find(|&node| document.storage_kind(node) == NodeKind::ProcessingInstruction)
            .unwrap();
        document.entity_origins.insert(pi, "urn:included-entity");
        let view = NamespaceAxisView::new(&document).unwrap();
        assert_eq!(view.local_root(), secondary.index());
        assert_eq!(view.local_entity_origin(pi), Some("urn:included-entity"));
        for position in 0..document.storage_len() {
            for id in ["primary", "secondary", "absent"] {
                assert_eq!(
                    view.local_element_by_id_in(position, id),
                    document.storage_element_by_id_in(position, id)
                );
            }
        }
        for position in view.base_len..view.storage_len() {
            let parent = view.local_parent(position).unwrap();
            assert_eq!(
                view.local_element_by_id_in(position, "secondary"),
                document.storage_element_by_id_in(parent, "secondary")
            );
            assert_eq!(view.local_entity_origin(position), None);
        }
    }

    #[cfg(feature = "xpath")]
    #[test]
    fn namespace_view_name_indexes_preserve_the_requested_context_and_inclusive_self() {
        use crate::dom::NodeStorage;
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<n><n/><other/></n>",
        ))
        .unwrap();
        let root = document
            .document_element()
            .unwrap()
            .as_node()
            .handle()
            .index();
        let name = document.interner().get("n").unwrap();
        let view = NamespaceAxisView::new(&document).unwrap();
        let last = document.storage_len() - 1;
        let last_name = document.interner().get("other").unwrap();
        assert_eq!(
            view.local_descendant_elements_named(last, last_name, true)
                .unwrap()
                .collect::<Vec<_>>(),
            [last],
            "the last native row is not the first synthetic namespace",
        );
        assert_eq!(
            view.local_descendant_elements_named(root, name, true)
                .unwrap()
                .collect::<Vec<_>>(),
            document
                .storage_descendant_elements_named(root, name, true)
                .unwrap()
                .collect::<Vec<_>>()
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn namespace_views_reserve_rows_before_population_and_keep_native_order_fast_paths() {
        use crate::dom::NodeStorage;
        use core::fmt::Write as _;
        let mut declarations = String::new();
        for i in 0..256 {
            write!(declarations, " xmlns:p{i}='urn:{i}'").expect("namespace declaration");
        }
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            &format!("<r{declarations}><a/><b/></r>"),
        ))
        .unwrap();
        let (view, work) =
            crate::dom::campaign_work::observe(|| NamespaceAxisView::new(&document).unwrap());
        assert!(!work.contains_key(&crate::dom::campaign_work::Work::NamespaceNodeGrowth));
        let ((), work) = crate::dom::campaign_work::observe(|| {
            for a in 0..document.storage_len() {
                for b in 0..document.storage_len() {
                    assert_eq!(
                        view.local_document_order(a, b),
                        document.storage_document_order(a, b)
                    );
                }
            }
        });
        assert!(!work.contains_key(&crate::dom::campaign_work::Work::NamespaceStructuralOrder));
        let last = view.storage_len() - 1;
        let root = document
            .document_element()
            .unwrap()
            .as_node()
            .handle()
            .index();
        assert_eq!(
            view.local_document_order(root, last),
            view.structural_order(root, last)
        );
        assert_eq!(
            view.local_document_order(last, root),
            view.structural_order(last, root)
        );
        let first_child = document
            .document_element()
            .unwrap()
            .as_node()
            .first_child()
            .unwrap()
            .position();
        let root_namespace = view
            .storage_namespace_axis_nodes(root)
            .unwrap()
            .next()
            .unwrap();
        assert_eq!(
            view.local_document_order(first_child, root_namespace),
            Ordering::Greater
        );
        assert_eq!(
            view.local_document_order(root_namespace, first_child),
            Ordering::Less
        );
        let error = NamespaceAxisView::with_extent(&document, u32::MAX as usize).unwrap_err();
        assert_eq!(
            error.context(),
            Some("namespace-axis node capacity exceeded")
        );
    }

    #[test]
    fn retained_view_identities_reject_indices_just_outside_the_synthetic_domain() {
        use crate::dom::NodeStorage;

        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><child/></r>",
        ))
        .expect("document");
        let view = NamespaceAxisView::new(&document).expect("namespace view");
        for position in view.base_len..view.storage_len() {
            let handle = view
                .identity
                .with_index(u32::try_from(position).expect("small source"));
            assert_eq!(view.local_resolve(handle), Ok(position));
        }
        for position in [
            view.base_len - 1,
            view.storage_len(),
            view.storage_len() + 1,
        ] {
            let handle = view
                .identity
                .with_index(u32::try_from(position).expect("small source"));
            assert_eq!(
                view.local_resolve(handle),
                Err(NodeAccessError::InvalidHandle)
            );
        }
    }

    #[test]
    fn base_links_are_preserved_and_synthetic_namespace_nodes_are_leaves() {
        use crate::dom::NodeStorage;

        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:p='urn:p' a='one' b='two'><?first data?><a/><b/><?last data?></r>",
        ))
        .unwrap();
        let view = document.namespace_axis_view().unwrap();
        for position in 0..document.storage_len() {
            assert_eq!(
                view.local_next_sibling(position),
                document.storage_next_sibling(position)
            );
            assert_eq!(
                view.local_prev_sibling(position),
                document.storage_prev_sibling(position)
            );
            assert_eq!(
                view.local_first_attribute(position),
                document.storage_first_attribute(position)
            );
            assert_eq!(
                view.local_next_attribute(position),
                document.storage_next_attribute(position)
            );
            assert_eq!(
                view.local_first_namespace(position),
                document.storage_first_namespace(position)
            );
            assert_eq!(
                view.local_next_namespace(position),
                document.storage_next_namespace(position)
            );
            assert_eq!(
                view.local_pi_target(position),
                document.storage_pi_target(position)
            );
        }
        for position in view.base_len..view.storage_len() {
            assert_eq!(view.local_next_sibling(position), None);
            assert_eq!(view.local_prev_sibling(position), None);
            assert_eq!(view.local_first_attribute(position), None);
            assert_eq!(view.local_next_attribute(position), None);
            assert_eq!(view.local_first_namespace(position), None);
            assert_eq!(view.local_next_namespace(position), None);
            assert_eq!(view.local_pi_target(position), None);
            assert_eq!(view.local_first_child(position), None);
        }
    }

    #[cfg(feature = "std")]
    #[test]
    fn campaign_view_propagates_identity_exhaustion() {
        let document = Document::new().unwrap();
        crate::dom::doc_tag::DocTag::with_identity_exhausted(|| {
            let error = NamespaceAxisView::from_document(&document).unwrap_err();
            assert!(error.is_capacity_exceeded());
        });
    }

    #[test]
    fn campaign_view_scopes_cover_only_elements_and_follow_preorder() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:p='urn:r'><a xmlns:p='urn:a'>text</a><b/></r>",
        ))
        .unwrap();
        let view = NamespaceAxisView::from_document(&document).unwrap();
        let mut owners = Vec::new();
        for namespace in &view.nodes {
            if owners.last() != Some(&namespace.parent) {
                owners.push(namespace.parent);
            }
        }

        let expected: Vec<_> = (0..document.storage_len())
            .filter(|&position| document.storage_kind(position) == NodeKind::Element)
            .map(|position| u32::try_from(position).unwrap())
            .collect();
        assert_eq!(owners, expected);
        for position in 0..document.storage_len() {
            assert_eq!(
                view.scope(position).is_some(),
                document.storage_kind(position) == NodeKind::Element,
            );
            if document.storage_kind(position) != NodeKind::Element {
                assert_eq!(view.scope_ns[position], (0, 0));
            }
            assert_eq!(view.structural_order(position, position), Ordering::Equal);
        }
        let root = document.document_element_handle().unwrap().as_node();
        let a = document.cursor_first_child(root).unwrap();
        let b = document.cursor_next_sibling(a).unwrap();
        for (element, uri) in [(a, "urn:a"), (b, "urn:r")] {
            let axis = view.namespace_handles(element).unwrap();
            let p = axis
                .into_iter()
                .find(|&node| view.namespace_node_name(node) == Some("p"))
                .unwrap();
            assert_eq!(view.string_value(p), uri);
        }
    }

    #[test]
    fn campaign_forests_preserve_base_scope_and_distinct_root_order() {
        let mut document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:p='urn:base'/>",
        ))
        .unwrap();
        let second = document.create_element_handle("second").unwrap();
        document.append_child(document.root_handle().as_node(), second);
        let detached = document.create_element_handle("detached").unwrap();
        let view = NamespaceAxisView::from_document(&document).unwrap();
        let p = view
            .namespace_handles(second)
            .unwrap()
            .into_iter()
            .find(|&node| view.namespace_node_name(node) == Some("p"))
            .unwrap();
        assert_eq!(view.string_value(p), "urn:base");
        assert_eq!(view.structural_order(0, detached.index()), Ordering::Less);
        assert_eq!(
            view.structural_order(detached.index(), 0),
            Ordering::Greater
        );
    }

    #[test]
    fn synthetic_indices_reject_the_reserved_handle_value() {
        let document = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let root = document
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let view = NamespaceAxisView::with_extent(&document, u32::MAX as usize - 1).unwrap();
        let namespaces = view.namespace_handles(root).unwrap();
        assert_eq!(namespaces.len(), 1);
        let namespace = namespaces[0];
        assert_eq!(namespace.index(), u32::MAX as usize - 1);
        assert_eq!(view.kind(namespace), NodeKind::Namespace);
        assert!(
            NamespaceAxisView::with_extent(&document, u32::MAX as usize)
                .unwrap_err()
                .is_capacity_exceeded()
        );
    }

    #[test]
    fn generic_view_reserves_space_for_materialized_source_namespaces() {
        let mut document = Document::parse(StringEventReader::from_str(
            r#"<root xmlns:p="urn:p"><p:child/></root>"#,
        ))
        .unwrap();
        document.materialize_namespace_nodes().unwrap();
        let root = document
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let source_axis = document.namespace_handles(root).unwrap();
        let view = NamespaceAxisView::from_document(&document).unwrap();
        let new_axis = view.namespace_handles(root).unwrap();
        assert!(
            new_axis
                .iter()
                .all(|node| node.index() >= document.arena_len())
        );
        assert_eq!(source_axis.len(), new_axis.len());
        assert_eq!(
            new_axis
                .iter()
                .map(|&node| (
                    view.namespace_node_name(node),
                    view.string_value(node).into_owned()
                ))
                .collect::<Vec<_>>(),
            source_axis
                .iter()
                .map(|&node| (
                    document.namespace_node_name(node),
                    document.string_value(node).into_owned()
                ))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn view_preserves_document_declaration_and_doctype_metadata() {
        let document = Document::parse_with_options(
            StringEventReader::from_str(
                r#"<?xml version="1.0"?><!DOCTYPE root SYSTEM "root.dtd"><root/>"#,
            ),
            &DocumentLoadOptions::default(),
            Some(&mut |request| match request {
                LoadRequest::Resource(request) => {
                    request.unavailable();
                    Ok(())
                }
                #[cfg(feature = "xinclude")]
                LoadRequest::Include(_) => Err(crate::Error::invalid_state(crate::Position::START)),
            }),
        )
        .unwrap();
        let view = document.namespace_axis_view().unwrap();
        assert_eq!(view.declaration(), document.declaration());
        let doctype = document
            .cursor_children(document.root_handle().as_node())
            .find(|&node| document.kind(node) == NodeKind::DocumentType)
            .unwrap();
        assert_eq!(view.doctype_info(doctype), document.doctype_info(doctype));
        let synthetic = view
            .namespace_handles(
                document
                    .document_element_handle()
                    .map(crate::dom::ElementHandle::as_node)
                    .unwrap(),
            )
            .unwrap()[0];
        assert_eq!(view.doctype_info(synthetic), None);
    }

    #[test]
    fn view_materializes_distinct_parented_namespace_nodes_without_copying_base_nodes() {
        let document = Document::parse(StringEventReader::from_str(
            r#"<root xmlns:p="urn:p"><child xml:id="target" a="1"/></root>"#,
        ))
        .expect("valid XML parses");
        let root = document
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .expect("document has a root");
        let child = document
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .next()
            .expect("root has a child element");
        let base_len = document.nodes.len();

        let view = document.namespace_axis_view().unwrap();
        assert_eq!(document.nodes.len(), base_len);
        assert!(ptr::eq(view.document(), ptr::from_ref(&document)));
        assert_eq!(view.kind(child), NodeKind::Element);
        assert_eq!(
            view.resolve(child)
                .unwrap()
                .element_by_id("target")
                .map(|element| element.as_node().handle()),
            Some(child)
        );

        let root_namespaces = view
            .namespace_handles(root)
            .expect("root has namespace nodes");
        let child_namespaces = view
            .namespace_handles(child)
            .expect("child has namespace nodes");
        assert_eq!(root_namespaces.len(), child_namespaces.len());
        assert_ne!(root_namespaces, child_namespaces);
        for &namespace in &child_namespaces {
            assert_eq!(view.kind(namespace), NodeKind::Namespace);
            assert_eq!(view.cursor_parent(namespace), Some(child));
            assert_eq!(view.cursor_first_child(namespace), None);
            assert_eq!(
                view.resolve(namespace)
                    .unwrap()
                    .element_by_id("target")
                    .map(|element| element.as_node().handle()),
                Some(child)
            );
        }

        let p = child_namespaces
            .iter()
            .copied()
            .find(|&namespace| view.namespace_node_name(namespace) == Some("p"))
            .expect("p namespace is in scope");
        let attribute = document
            .cursor_attributes(child)
            .next()
            .expect("child has an attribute");
        assert_eq!(view.string_value(p), "urn:p");
        assert_eq!(view.document_order(child, p), Ordering::Less);
        assert_eq!(view.document_order(p, attribute), Ordering::Less);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one fixture verifies the total-order contract across every node category"
    )]
    fn view_restores_scopes_and_orders_every_node_category() {
        let document = Document::parse(StringEventReader::from_str(r#"<root xmlns="urn:root" xmlns:p="urn:outer" xmlns:xml="http://www.w3.org/XML/1998/namespace"><before/><mid xmlns="" xmlns:p="urn:inner"><child a="1" b="2"><?pi data?></child></mid><after/></root>"#))
        .expect("valid XML parses");
        let root = document
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .expect("document element");
        let mut elements = document
            .cursor_descendants(root)
            .filter(|&node| document.kind(node) == NodeKind::Element);
        let before = elements.next().expect("before");
        let mid = elements.next().expect("mid");
        let child = elements.next().expect("child");
        let after = elements.next().expect("after");
        let mut attributes = document.cursor_attributes(child);
        let attribute = attributes.next().expect("first attribute");
        let second_attribute = attributes.next().expect("second attribute");
        let pi = document
            .cursor_first_child(child)
            .expect("processing instruction");
        let view = document.namespace_axis_view().unwrap();

        let bindings = |element| {
            view.namespace_handles(element)
                .expect("element scope")
                .iter()
                .map(|&node| {
                    (
                        view.namespace_node_name(node).expect("namespace name"),
                        view.string_value(node).into_owned(),
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            bindings(root),
            [
                ("", String::from("urn:root")),
                ("p", String::from("urn:outer")),
                ("xml", String::from(XML_NS_URI)),
            ]
        );
        assert_eq!(
            bindings(root)
                .iter()
                .filter(|(prefix, _)| *prefix == "xml")
                .count(),
            1
        );
        assert_eq!(bindings(before), bindings(root));
        assert_eq!(
            bindings(mid),
            [
                ("p", String::from("urn:inner")),
                ("xml", String::from(XML_NS_URI)),
            ]
        );
        assert_eq!(bindings(child), bindings(mid));
        assert_eq!(bindings(after), bindings(root));

        let child_namespaces = view.namespace_handles(child).expect("child scope");
        let root_namespaces = view.namespace_handles(root).expect("root scope");
        assert_eq!(view.rank_in_parent(root_namespaces[0].index()), (0, 0));
        assert_eq!(view.rank_in_parent(root_namespaces[1].index()), (0, 1));
        assert_eq!(view.rank_in_parent(root_namespaces[2].index()), (0, 2));
        assert_eq!(
            view.structural_order(root_namespaces[0].index(), root_namespaces[1].index()),
            Ordering::Less
        );
        let declared: Vec<_> = document.cursor_namespaces(root).collect();
        assert_eq!(view.rank_in_parent(declared[0].index()), (0, 0));
        assert_eq!(view.rank_in_parent(declared[1].index()), (0, 1));
        assert_eq!(
            view.structural_order(declared[0].index(), root_namespaces[0].index()),
            Ordering::Less
        );
        assert_eq!(view.rank_in_parent(attribute.index()), (1, 0));
        assert_eq!(view.rank_in_parent(second_attribute.index()), (1, 1));
        assert_eq!(view.rank_in_parent(before.index()), (2, 0));
        assert_eq!(view.rank_in_parent(mid.index()), (2, 1));
        assert_eq!(view.rank_in_parent(after.index()), (2, 2));

        let implicit_xml = document
            .cursor_namespaces(document.root_handle().as_node())
            .next()
            .expect("implicit xml namespace");
        assert!(view.is_implicit_xml_namespace(implicit_xml.index()));
        assert!(!view.is_implicit_xml_namespace(child_namespaces[0].index()));
        assert_eq!(
            view.ancestors_including_self(child_namespaces[0].index()),
            [
                document.root_handle().as_node(),
                root,
                mid,
                child,
                child_namespaces[0]
            ]
            .map(NodeHandle::index)
        );
        assert_eq!(view.cursor_first_child(child), Some(pi));
        assert_eq!(view.cursor_next_sibling(before), Some(mid));
        assert_eq!(view.cursor_first_attribute(child), Some(attribute));
        assert_eq!(
            view.cursor_next_attribute(attribute),
            Some(second_attribute)
        );
        assert_eq!(view.cursor_first_child(child_namespaces[0]), None);
        assert_eq!(
            view.document_order(child_namespaces[0], attribute),
            Ordering::Less
        );
        assert_eq!(view.document_order(attribute, pi), Ordering::Less);
        assert_eq!(view.document_order(child, after), Ordering::Less);
        assert_eq!(
            view.structural_order(attribute.index(), child_namespaces[0].index()),
            Ordering::Greater
        );
        assert_eq!(
            view.structural_order(implicit_xml.index(), attribute.index()),
            Ordering::Greater
        );
        assert_eq!(
            view.structural_order(child_namespaces[0].index(), implicit_xml.index()),
            Ordering::Less
        );
        assert_eq!(
            view.structural_order(root.index(), child_namespaces[0].index()),
            Ordering::Less
        );
        assert_eq!(
            view.structural_order(child_namespaces[0].index(), root.index()),
            Ordering::Greater
        );
        let after_namespace = view.namespace_handles(after).expect("after scope")[0];
        assert_eq!(
            view.structural_order(child_namespaces[0].index(), after_namespace.index()),
            Ordering::Less
        );
        assert!(!view.is_unparsed_entity("missing"));
        assert_eq!(view.unparsed_entity_uri("missing"), None);
        assert_eq!(view.pi_target(pi), Some("pi"));
        assert!(view.expanded_name(child).is_some());
        assert!(view.qname(child).is_some());
        assert_eq!(view.expanded_name(child_namespaces[0]), None);
        assert_eq!(view.qname(child_namespaces[0]), None);
        assert!(view.namespace_binding(child_namespaces[0]).is_some());

        let empty = Document::new().unwrap();
        assert!(
            !empty
                .namespace_axis_view()
                .unwrap()
                .has_element_name_index()
        );
    }

    #[test]
    fn synthetic_lookup_checks_node_provenance() {
        let document = Document::parse(StringEventReader::from_str("<r/>")).expect("valid XML");
        let foreign =
            Document::parse(StringEventReader::from_str("<r><a/><b/></r>")).expect("valid XML");
        let foreign_node = foreign
            .cursor_descendants(foreign.root_handle().as_node())
            .last()
            .expect("node");
        let view = document.namespace_axis_view().unwrap();
        assert_eq!(
            view.resolve(foreign_node),
            Err(NodeAccessError::InvalidHandle)
        );
    }

    #[test]
    fn forged_view_handles_outside_the_namespace_nodes_are_invalid() {
        let document = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let view = document.namespace_axis_view().unwrap();
        let below = view.identity.with_index(0);
        let beyond = view
            .identity
            .with_index(u32::try_from(view.storage_len()).unwrap());
        assert_eq!(view.resolve(below), Err(NodeAccessError::InvalidHandle));
        assert_eq!(view.resolve(beyond), Err(NodeAccessError::InvalidHandle));
    }

    #[cfg(feature = "xpath")]
    #[test]
    fn namespace_view_name_indexes_delegate_elements_but_never_namespace_descendants() {
        let document = Document::parse(StringEventReader::from_str(
            "<r xmlns:p='urn:p'><n/><group><n/></group></r>",
        ))
        .unwrap();
        let root = document.document_element().unwrap().as_node().handle();
        let name = document.interner().get("n").unwrap();
        let expected: Vec<_> = document
            .resolve(root)
            .unwrap()
            .descendant_elements_named("n")
            .map(|element| element.as_node().handle())
            .collect();
        let view = document.namespace_axis_view().unwrap();
        assert!(view.has_element_name_index());
        assert_eq!(
            view.resolve(root)
                .unwrap()
                .indexed_descendant_elements(name, false)
                .unwrap()
                .map(NodeRef::handle)
                .collect::<Vec<_>>(),
            expected
        );
        for namespace in view.namespace_handles(root).unwrap() {
            for include_self in [false, true] {
                let mut descendants = view
                    .resolve(namespace)
                    .unwrap()
                    .indexed_descendant_elements(name, include_self)
                    .unwrap();
                assert_eq!(descendants.len(), 0);
                assert_eq!(descendants.next(), None);
                assert_eq!(descendants.next_back(), None);
            }
        }
    }
}
