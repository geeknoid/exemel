//! Tree comparison, document order, and the wider axes of [`NodeRef`].
//!
//! An iterator from a reference also borrows the document, so the document cannot change while
//! the iterator is alive:
//!
//! ```compile_fail,E0502
//! use exemel::dom::Document;
//! let mut doc = Document::new().unwrap();
//! let mut nodes = doc.root().descendants_and_self();
//! doc.create_text("new").unwrap();
//! println!("{:?}", nodes.next());
//! ```

use crate::dom::NodeSource;
use core::iter;

use alloc::vec::Vec;
use core::cmp::Ordering;
use core::ptr;
use smallvec::SmallVec;

#[cfg(feature = "readwrite-dom")]
use super::Document;
use super::{Navigator, NodeAccessError, NodeRef};
use crate::reader::secure_collections::{Map, map_with_capacity};
use crate::{Atom, NodeKind};
use core::slice;

impl<'a, S: Navigator + ?Sized> NodeRef<'a, S> {
    /// Reports whether this subtree matches `other` in structure and content.
    ///
    /// Returns `true` if the subtree at this node has the same structure and content as the subtree
    /// at `other`. The two nodes can be in different documents, also in documents of different store types. The
    /// comparison has these rules:
    ///
    /// - Element and attribute names compare by namespace URI and local name. The prefix of the
    ///   name does not matter.
    /// - The order of attributes and of namespace declarations does not matter.
    /// - Node kinds, namespace declarations, text, processing-instruction targets, document type
    ///   identifiers, and the order of children must match.
    /// - The XML declaration and annotations are not compared.
    ///
    /// This method does not change what `==` means. `==` compares node identity.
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
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let left = Document::parse(StringEventReader::from_str(r#"<r a="1" b="2">x</r>"#))?;
    /// let right = Document::parse(StringEventReader::from_str(r#"<r b="2" a="1">x</r>"#))?;
    /// let other = Document::parse(StringEventReader::from_str(r#"<r a="1" b="2">y</r>"#))?;
    ///
    /// assert!(left.root().as_node().deep_equals(right.root().as_node())?);
    /// assert!(!left.root().as_node().deep_equals(other.root().as_node())?);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidMetadata`] if a node lacks a name, a target, or other data
    /// that the comparison needs. Only a custom [`NodeProvider`](super::NodeProvider) can cause
    /// this error.
    pub fn deep_equals<T: Navigator + ?Sized>(
        self,
        other: NodeRef<'_, T>,
    ) -> Result<bool, NodeAccessError> {
        let mut pending = SmallVec::<[_; 64]>::new();
        pending.push((self, other));
        while let Some((left, right)) = pending.pop() {
            if !shallow_equals(left, right)? {
                return Ok(false);
            }
            if left.kind() == NodeKind::Element
                && (!member_sets_equal(left.attribute_nodes(), right.attribute_nodes())?
                    || !member_sets_equal(left.namespace_nodes(), right.namespace_nodes())?)
            {
                return Ok(false);
            }
            let mut left = left.children();
            let mut right = right.children();
            loop {
                match (left.next(), right.next()) {
                    (Some(left), Some(right)) => pending.push((left, right)),
                    (None, None) =>
                    // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "Exhausted paired iterators must terminate.")]
                    {
                        // #[gamma::skip(loop.delete_break, tag="timeout", reason="Dec10 879d51115380 repeats the completed sibling comparison indefinitely.")]
                        break;
                    }
                    _ => return Ok(false),
                }
            }
        }
        Ok(true)
    }

    /// Returns an iterator over this node and then its ancestors, nearest first.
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
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<a><b/></a>"))?;
    /// let b = doc.root().as_node().descendants().find(|node| node.local_name() == Some("b")).ok_or("no b")?;
    /// let names: Vec<Option<&str>> = b.ancestors_and_self().map(|n| n.local_name()).collect();
    /// assert_eq!(names, [Some("b"), Some("a"), None]);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    pub fn ancestors_and_self(self) -> impl Iterator<Item = Self> + 'a {
        iter::once(self).chain(self.ancestors())
    }

    /// Returns an iterator over this node and then its descendants, in document order.
    ///
    /// Attributes and namespace nodes are not included.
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
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<a><b/><c/></a>"))?;
    /// let a = doc.document_element().ok_or("missing a")?;
    /// let names: Vec<&str> = a.as_node().descendants_and_self().filter_map(|n| n.local_name()).collect();
    /// assert_eq!(names, ["a", "b", "c"]);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    pub fn descendants_and_self(self) -> impl Iterator<Item = Self> + 'a {
        iter::once(self).chain(self.descendants())
    }

    /// Returns the top node of the tree that holds this node.
    ///
    /// For an attached node, the result is the document node. For a detached node, the result is
    /// the top of its detached subtree. A node without a parent returns itself.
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
    /// use exemel::model::NodeKind;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<a><b/></a>"))?;
    /// let b = doc.root().as_node().descendants().find(|node| node.local_name() == Some("b")).ok_or("no b")?;
    /// assert_eq!(b.root_of().kind(), NodeKind::Document);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn root_of(self) -> Self {
        self.ancestors().last().unwrap_or(self)
    }

    /// Calls `visit` for each descendant of this node, in document order.
    ///
    /// This method visits the same nodes as [`Self::descendants`], without this node, attributes,
    /// or namespace nodes. It can be faster than the iterator.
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
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<a><b>text</b><c/></a>"))?;
    /// let a = doc.document_element().ok_or("missing a")?;
    /// let mut count = 0;
    /// a.as_node().for_each_descendant(|_| count += 1);
    /// assert_eq!(count, 3);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    pub fn for_each_descendant(self, mut visit: impl FnMut(Self)) {
        self.document()
            .storage_for_each_descendant(self.position(), &mut |position| {
                visit(Self::from_position(self.document(), position));
            });
    }

    /// Calls `visit` for each descendant of this node, with its number of attributes.
    ///
    /// The nodes are the same as for [`Self::for_each_descendant`]. Nodes that are not elements
    /// have a count of zero.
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
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str(r#"<a><b x="1" y="2"/>text</a>"#))?;
    /// let a = doc.document_element().ok_or("missing a")?;
    /// let mut counts = Vec::new();
    /// a.as_node().for_each_descendant_with_attribute_count(|_, count| counts.push(count));
    /// assert_eq!(counts, [2, 0]);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    pub fn for_each_descendant_with_attribute_count(self, mut visit: impl FnMut(Self, usize)) {
        let document = self.document();
        document.storage_for_each_descendant_with_attribute_count(
            self.position(),
            &mut move |position, count| {
                visit(Self::from_index(document, position), count);
            },
        );
    }

    /// Compares the positions of this node and `other` in the document.
    ///
    /// `Ordering::Less` means that this node comes first. An element comes before its attributes
    /// and its children.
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
    /// use std::cmp::Ordering;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<root><a/><b/></root>"))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let a = root.as_node().first_child().ok_or("missing a")?;
    /// let b = a.next_sibling().ok_or("missing b")?;
    /// assert_eq!(a.document_order(b)?, Ordering::Less);
    /// assert_eq!(root.as_node().document_order(a)?, Ordering::Less);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::DifferentSource`] if `other` is from another document. This check
    /// works also if both documents have the same Rust type and lifetime.
    pub fn document_order(self, other: Self) -> Result<Ordering, NodeAccessError> {
        self.ensure_same_source(other)?;
        Ok(self
            .document()
            .storage_document_order(self.position(), other.position()))
    }

    /// Returns `nodes` sorted in document order, with duplicates removed.
    ///
    /// All nodes must be from the same document as this node. This node is only the reference for
    /// that check. It is not added to the result.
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
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<root><a/><b/><c/></root>"))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let children: Vec<_> = root.as_node().children().collect();
    /// let mixed = [children[2], children[0], children[2], children[1]];
    /// let sorted = root.as_node().in_document_order(mixed)?;
    /// let names: Vec<Option<&str>> = sorted.iter().map(|node| node.local_name()).collect();
    /// assert_eq!(names, [Some("a"), Some("b"), Some("c")]);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::DifferentSource`] if any node is from another document. The
    /// method checks all nodes before it sorts.
    pub fn in_document_order(
        self,
        nodes: impl IntoIterator<Item = Self>,
    ) -> Result<Vec<Self>, NodeAccessError> {
        let mut nodes: Vec<_> = nodes.into_iter().collect();
        for &node in &nodes {
            self.ensure_same_source(node)?;
        }
        nodes.sort_by(|left, right| {
            self.document()
                .storage_document_order(left.position(), right.position())
        });
        nodes.dedup();
        Ok(nodes)
    }

    pub(super) fn ensure_same_source(self, other: Self) -> Result<(), NodeAccessError> {
        let left = self.document().as_navigator();
        let right = other.document().as_navigator();
        // Vtables are not identities. The retained root also distinguishes overlapping sources.
        if !ptr::addr_eq(left, right)
            || left.storage_handle(left.storage_root())
                != right.storage_handle(right.storage_root())
        {
            return Err(NodeAccessError::DifferentSource);
        }
        Ok(())
    }
    /// Returns an iterator over all nodes following this subtree in document order.
    ///
    /// This is the `following` axis of `XPath`. It yields nodes after this node and outside its
    /// subtree, and does not include descendants, attributes, or namespace nodes.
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
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<r><a><x/></a><b><y/></b></r>"))?;
    /// let a = doc.root().as_node().descendants().find(|node| node.local_name() == Some("a")).ok_or("no a")?;
    /// let names: Vec<&str> = a.following().filter_map(|node| node.local_name()).collect();
    /// assert_eq!(names, ["b", "y"]);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    pub fn following(self) -> impl Iterator<Item = Self> + 'a {
        let after_subtree = |node: Self| node.ancestors_and_self().find_map(Self::next_sibling);
        let first = if matches!(self.kind(), NodeKind::Attribute | NodeKind::Namespace) {
            self.parent()
                .and_then(|owner| owner.first_child().or_else(|| after_subtree(owner)))
        } else {
            after_subtree(self)
        };
        iter::successors(first, move |node| after_subtree(*node))
            .flat_map(Self::descendants_and_self)
    }

    /// Returns an iterator over the nodes before this node, without its ancestors, in document
    /// order.
    ///
    /// This is the `preceding` axis of `XPath`. It does not include attributes or namespace nodes.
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
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<r><a><x/></a><b><y/></b></r>"))?;
    /// let y = doc.root().as_node().descendants().find(|node| node.local_name() == Some("y")).ok_or("no y")?;
    /// let names: Vec<&str> = y.preceding().filter_map(|node| node.local_name()).collect();
    /// assert_eq!(names, ["a", "x"]);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    pub fn preceding(self) -> impl Iterator<Item = Self> + 'a {
        let boundary = if matches!(self.kind(), NodeKind::Attribute | NodeKind::Namespace) {
            self.parent().unwrap_or(self)
        } else {
            self
        };
        let mut ancestors: SmallVec<[_; 16]> = boundary.ancestors().collect();
        let root = ancestors.pop().unwrap_or(boundary);
        let is_root = root == boundary;
        root.descendants()
            .take_while(move |node| !is_root && *node != boundary)
            .filter(move |node| {
                if ancestors.last() == Some(node) {
                    ancestors.pop();
                    false
                } else {
                    true
                }
            })
    }
}

#[cfg(feature = "readwrite-dom")]
impl<'a> NodeRef<'a, Document> {
    /// Returns a number that is different for each node of this document.
    ///
    /// The number is not a position in document order. Use [`Self::document_order`] to compare
    /// positions. Numbers from different documents can be equal for different nodes.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<root><a/><b/></root>"))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let a = root.as_node().first_child().ok_or("missing a")?;
    /// let b = a.next_sibling().ok_or("missing b")?;
    /// assert_ne!(a.node_ordinal(), b.node_ordinal());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn node_ordinal(self) -> usize {
        // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Dec13 f47cf87509c8: Node ordinals are opaque per-arena discriminators; adding one preserves uniqueness, and every index is below the u32::MAX row-count limit.")]
        self.position()
    }

    /// Returns the annotation of type `T` on this node, or `None` if there is none.
    ///
    /// An annotation is a Rust value that you attach to a node with `NodeMut::add_annotation`. It
    /// is not part of the XML.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// #[derive(Debug, PartialEq)]
    /// struct Reviewed(bool);
    ///
    /// let mut doc = Document::parse(StringEventReader::from_str("<root/>"))?;
    /// let root = doc.document_element().ok_or("missing root")?.handle();
    /// doc.edit(root)?.add_annotation(Reviewed(true));
    ///
    /// let root = doc.resolve(root)?;
    /// assert_eq!(root.annotation::<Reviewed>(), Some(&Reviewed(true)));
    /// assert_eq!(root.annotation::<String>(), None);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn annotation<T: 'static>(self) -> Option<&'a T> {
        self.document().annotation_local(self.local_index())
    }
}

fn resolve_atom<S: Navigator + ?Sized>(doc: &S, atom: Atom) -> Result<&str, NodeAccessError> {
    let names = doc.interner();
    if atom.index() as usize >= names.len() {
        return Err(NodeAccessError::InvalidMetadata);
    }
    Ok(names.resolve(atom))
}

fn resolved_name<S: Navigator + ?Sized>(
    node: NodeRef<'_, S>,
) -> Result<(Option<&str>, &str), NodeAccessError> {
    let name = node
        .raw_expanded_name()
        .ok_or(NodeAccessError::InvalidMetadata)?;
    Ok((
        name.namespace
            .map(|atom| resolve_atom(node.document(), atom))
            .transpose()?,
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Every production navigator interns or remaps admitted name atoms into its own checked table.")]
        resolve_atom(node.document(), name.local)?,
    ))
}

fn resolved_binding<S: Navigator + ?Sized>(
    node: NodeRef<'_, S>,
) -> Result<(Option<&str>, &str), NodeAccessError> {
    let (prefix, uri) = node
        .raw_namespace_binding()
        .ok_or(NodeAccessError::InvalidMetadata)?;
    Ok((
        prefix
            .map(|atom| resolve_atom(node.document(), atom))
            .transpose()?,
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "A present binding URI is interned or checked/remapped by its owning navigator.")]
        resolve_atom(node.document(), uri)?,
    ))
}

fn shallow_equals<S: Navigator + ?Sized, T: Navigator + ?Sized>(
    left: NodeRef<'_, S>,
    right: NodeRef<'_, T>,
) -> Result<bool, NodeAccessError> {
    if left.kind() != right.kind() {
        return Ok(false);
    }
    Ok(match left.kind() {
        NodeKind::Document => true,
        NodeKind::Element => resolved_name(left)? == resolved_name(right)?,
        NodeKind::Attribute => {
            resolved_name(left)? == resolved_name(right)?
                && left.string_value() == right.string_value()
        }
        NodeKind::Namespace => resolved_binding(left)? == resolved_binding(right)?,
        NodeKind::Text | NodeKind::CData | NodeKind::Comment => {
            left.string_value() == right.string_value()
        }
        NodeKind::ProcessingInstruction => {
            left.pi_target().ok_or(NodeAccessError::InvalidMetadata)?
                == right.pi_target().ok_or(NodeAccessError::InvalidMetadata)?
                && left.string_value() == right.string_value()
        }
        NodeKind::DocumentType => {
            left.doctype_info()
                .ok_or(NodeAccessError::InvalidMetadata)?
                == right
                    .doctype_info()
                    .ok_or(NodeAccessError::InvalidMetadata)?
        }
    })
}

fn member_sets_equal<'a, 'b, S: Navigator + ?Sized + 'a, T: Navigator + ?Sized + 'b>(
    mut left: impl Iterator<Item = NodeRef<'a, S>>,
    mut right: impl Iterator<Item = NodeRef<'b, T>>,
) -> Result<bool, NodeAccessError> {
    let (left_first, right_first) = match (left.next(), right.next()) {
        (Some(left), Some(right)) => (left, right),
        (None, None) => return Ok(true),
        _ => return Ok(false),
    };
    let (left_second, right_second) = match (left.next(), right.next()) {
        (Some(left), Some(right)) => (left, right),
        (None, None) => return member_matches(left_first, slice::from_ref(&right_first)),
        _ => return Ok(false),
    };
    let left: SmallVec<[_; 16]> = [left_first, left_second].into_iter().chain(left).collect();
    let right: SmallVec<[_; 16]> = [right_first, right_second]
        .into_iter()
        .chain(right)
        .collect();
    if left.len() != right.len() {
        return Ok(false);
    }
    if right.len() > 16 {
        let index: Map<_, SmallVec<[_; 1]>> = map_with_capacity(right.len());
        let index = right.iter().try_fold(index, |mut index, &node| {
            let name = member_name(node).ok()?;
            index.entry(name).or_default().push(node);
            Some(index)
        });
        // Invalid metadata must retain the ordinary comparison's short-circuit order.
        if let Some(index) = index {
            for node in left {
                let Some(candidates) = index.get(&member_name(node)?) else {
                    return Ok(false);
                };
                if !member_matches(node, candidates)? {
                    return Ok(false);
                }
            }
            return Ok(true);
        }
    }
    for left in left {
        if !member_matches(left, &right)? {
            return Ok(false);
        }
    }
    Ok(true)
}

// #[gamma::skip(fn_value.ok, tag = "timeout", reason = "Returning an empty name for every member node causes deep-equality member matching to time out.")]
fn member_name<S: Navigator + ?Sized>(
    node: NodeRef<'_, S>,
) -> Result<(Option<&str>, &str), NodeAccessError> {
    if node.kind() == NodeKind::Namespace {
        resolved_binding(node)
    } else {
        resolved_name(node)
    }
}

fn member_matches<S: Navigator + ?Sized, T: Navigator + ?Sized>(
    left: NodeRef<'_, S>,
    right: &[NodeRef<'_, T>],
) -> Result<bool, NodeAccessError> {
    for &right in right {
        #[cfg(all(test, feature = "std"))]
        super::campaign_work::record(super::campaign_work::Work::DeepMemberComparison);
        if shallow_equals(left, right)? {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(all(test, feature = "readwrite-dom", feature = "std"))]
mod tests {
    use super::*;
    use crate::dom::campaign_work::{self, Work};
    use alloc::string::String;
    use core::fmt::Write as _;

    #[test]
    fn member_set_comparison_indexes_large_sets_and_checks_each_attribute_once() {
        let mut xml = String::from("<r");
        for index in 0..64 {
            write!(&mut xml, " a{index}='value-{index}'").expect("XML");
        }
        xml.push_str("/>");
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(&xml))
            .expect("document");
        let root = document.document_element().expect("root").as_node();
        let attributes = root.attribute_nodes().count();
        let namespaces = root.namespace_nodes().count();
        let (equal, work) = campaign_work::observe(|| root.deep_equals(root).expect("comparison"));
        assert!(equal);
        assert_eq!(
            work.get(&Work::DeepMemberComparison),
            Some(&(attributes + namespaces * (namespaces + 1) / 2))
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        clippy::items_after_statements,
        clippy::unwrap_used,
        clippy::cast_possible_truncation,
        reason = "test fixture exercising quadratic/indexed member-set comparison and error paths"
    )]
    fn member_sets_equal_preserves_order_threshold_namespace_indexing_and_error_propagation() {
        use crate::dom::NodeHandle;
        use crate::dom::node_storage::NodeStorage;
        use crate::interner::{Atom, Interner};
        use crate::name::{ExpandedName, QName};
        use alloc::borrow::Cow;
        use alloc::vec;
        use alloc::vec::Vec;
        use core::cmp::Ordering;

        // 16 attributes stays quadratic (136 comparisons on reversed sets); 17 indexes (17).
        let build_attrs = |count: usize, reversed: bool| {
            let mut xml = String::from("<r");
            if reversed {
                for i in (0..count).rev() {
                    write!(&mut xml, " a{i}='v{i}'").expect("xml");
                }
            } else {
                for i in 0..count {
                    write!(&mut xml, " a{i}='v{i}'").expect("xml");
                }
            }
            xml.push_str("/>");
            Document::parse(crate::stream::adapters::StringEventReader::from_str(&xml))
                .expect("doc")
        };
        let l16 = build_attrs(16, false);
        let r16 = build_attrs(16, true);
        let (eq16, w16) = campaign_work::observe(|| {
            member_sets_equal(
                l16.document_element().unwrap().as_node().attribute_nodes(),
                r16.document_element().unwrap().as_node().attribute_nodes(),
            )
            .unwrap()
        });
        assert!(eq16);
        assert_eq!(w16.get(&Work::DeepMemberComparison), Some(&(16 * 17 / 2)));

        let l17 = build_attrs(17, false);
        let r17 = build_attrs(17, true);
        let (eq17, w17) = campaign_work::observe(|| {
            member_sets_equal(
                l17.document_element().unwrap().as_node().attribute_nodes(),
                r17.document_element().unwrap().as_node().attribute_nodes(),
            )
            .unwrap()
        });
        assert!(eq17);
        assert_eq!(w17.get(&Work::DeepMemberComparison), Some(&17));

        // 17 reversed namespace nodes use member_name's Namespace branch to index in 18 steps.
        let build_ns = |reversed: bool| {
            let mut xml = String::from("<r");
            if reversed {
                for i in (0..17).rev() {
                    write!(&mut xml, " xmlns:p{i}='urn:n{i}'").expect("xml");
                }
            } else {
                for i in 0..17 {
                    write!(&mut xml, " xmlns:p{i}='urn:n{i}'").expect("xml");
                }
            }
            xml.push_str("/>");
            Document::parse(crate::stream::adapters::StringEventReader::from_str(&xml))
                .expect("doc")
        };
        let nsl = build_ns(false);
        let nsr = build_ns(true);
        let (ns_eq, ns_work) = campaign_work::observe(|| {
            member_sets_equal(
                nsl.document_element().unwrap().as_node().namespace_nodes(),
                nsr.document_element().unwrap().as_node().namespace_nodes(),
            )
            .unwrap()
        });
        assert!(ns_eq);
        assert_eq!(ns_work.get(&Work::DeepMemberComparison), Some(&17));

        // Custom NodeStorage for short-circuit ordering (L595/L596) and indexed error propagation.
        struct AttrNav {
            owner: NodeHandle,
            interner: Interner,
            attrs: Vec<(Option<Atom>, &'static str)>,
            fail_on_second_call_pos: Option<usize>,
            second_call_hits: core::sync::atomic::AtomicUsize,
        }
        impl AttrNav {
            fn new(
                entries: &[(Option<&str>, &'static str)],
                fail_on_second_call_pos: Option<usize>,
            ) -> Self {
                let mut interner = Interner::new();
                let attrs = entries
                    .iter()
                    .map(|&(name, val)| (name.map(|n| interner.intern(n)), val))
                    .collect();
                Self {
                    owner: NodeHandle::fresh_owner().expect("owner"),
                    interner,
                    attrs,
                    fail_on_second_call_pos,
                    second_call_hits: core::sync::atomic::AtomicUsize::new(0),
                }
            }
        }
        impl NodeStorage for AttrNav {
            fn local_len(&self) -> usize {
                self.attrs.len()
            }
            fn local_resolve(&self, handle: NodeHandle) -> Result<usize, NodeAccessError> {
                Ok(handle.index())
            }
            fn local_handle(&self, position: usize) -> NodeHandle {
                self.owner.with_index(position as u32)
            }
            fn local_same_node(&self, a: usize, b: usize) -> bool {
                a == b
            }
            fn local_namespace_node_name(&self, _c: usize) -> Option<&str> {
                None
            }
            fn local_root(&self) -> usize {
                0
            }
            fn local_kind(&self, _c: usize) -> NodeKind {
                NodeKind::Attribute
            }
            fn local_parent(&self, _c: usize) -> Option<usize> {
                None
            }
            fn local_first_child(&self, _c: usize) -> Option<usize> {
                None
            }
            fn local_next_sibling(&self, _c: usize) -> Option<usize> {
                None
            }
            fn local_prev_sibling(&self, _c: usize) -> Option<usize> {
                None
            }
            fn local_first_attribute(&self, _c: usize) -> Option<usize> {
                None
            }
            fn local_next_attribute(&self, _c: usize) -> Option<usize> {
                None
            }
            fn local_first_namespace(&self, _c: usize) -> Option<usize> {
                None
            }
            fn local_next_namespace(&self, _c: usize) -> Option<usize> {
                None
            }
            fn local_document_order(&self, a: usize, b: usize) -> Ordering {
                a.cmp(&b)
            }
            fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
                if self.fail_on_second_call_pos == Some(c) {
                    let hits = self
                        .second_call_hits
                        .fetch_add(1, core::sync::atomic::Ordering::Relaxed)
                        + 1;
                    if hits >= 2 {
                        return None;
                    }
                }
                self.attrs[c].0.map(ExpandedName::no_namespace)
            }
            fn local_qname(&self, c: usize) -> Option<QName> {
                self.attrs[c].0.map(QName::local)
            }
            fn local_string_value(&self, c: usize) -> Cow<'_, str> {
                Cow::Borrowed(self.attrs[c].1)
            }
            fn local_interner(&self) -> &Interner {
                &self.interner
            }
            fn local_pi_target(&self, _c: usize) -> Option<&str> {
                None
            }
            fn local_namespace_binding(&self, _c: usize) -> Option<(Option<Atom>, Atom)> {
                None
            }
        }
        fn iter_of(nav: &AttrNav) -> impl Iterator<Item = NodeRef<'_, AttrNav>> {
            (0..nav.attrs.len()).map(move |i| NodeRef::from_position(nav, i))
        }

        // L595: left[0] mismatches all right -> returns Ok(false) before hitting invalid left[1].
        let left_l595 = AttrNav::new(&[(Some("a"), "x"), (None, "y"), (Some("c"), "z")], None);
        let right_l595 = AttrNav::new(
            &[(Some("b"), "1"), (Some("c"), "2"), (Some("d"), "3")],
            None,
        );
        assert_eq!(
            member_sets_equal(iter_of(&left_l595), iter_of(&right_l595)),
            Ok(false)
        );

        // L596: all 3 left match right[0] -> returns Ok(true) before hitting invalid right[1].
        let left_l596 = AttrNav::new(
            &[(Some("a"), "1"), (Some("a"), "1"), (Some("a"), "1")],
            None,
        );
        let right_l596 = AttrNav::new(&[(Some("a"), "1"), (None, "bad"), (Some("b"), "2")], None);
        assert_eq!(
            member_sets_equal(iter_of(&left_l596), iter_of(&right_l596)),
            Ok(true)
        );

        // L613: right has 17 valid attrs (indexed), left[0] has invalid name -> propagates Err.
        let valid_17: Vec<(Option<&str>, &'static str)> = vec![
            (Some("a0"), "v"),
            (Some("a1"), "v"),
            (Some("a2"), "v"),
            (Some("a3"), "v"),
            (Some("a4"), "v"),
            (Some("a5"), "v"),
            (Some("a6"), "v"),
            (Some("a7"), "v"),
            (Some("a8"), "v"),
            (Some("a9"), "v"),
            (Some("a10"), "v"),
            (Some("a11"), "v"),
            (Some("a12"), "v"),
            (Some("a13"), "v"),
            (Some("a14"), "v"),
            (Some("a15"), "v"),
            (Some("a16"), "v"),
        ];
        let right_17 = AttrNav::new(&valid_17, None);
        let mut left_bad_name = valid_17.clone();
        left_bad_name[0].0 = None;
        let left_l613 = AttrNav::new(&left_bad_name, None);
        assert_eq!(
            member_sets_equal(iter_of(&left_l613), iter_of(&right_17)),
            Err(NodeAccessError::InvalidMetadata)
        );

        // L616: right has 17 valid attrs, left[0] succeeds in member_name then fails in member_matches.
        let left_l616 = AttrNav::new(&valid_17, Some(0));
        assert_eq!(
            member_sets_equal(iter_of(&left_l616), iter_of(&right_17)),
            Err(NodeAccessError::InvalidMetadata)
        );
    }
}
