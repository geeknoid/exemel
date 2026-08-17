use alloc::vec::Vec;
use core::convert::Infallible;

use core::any::Any;
use core::fmt;

use crate::NodeKind;
use crate::stream::adapters::EventReader;

use super::node_index::NodeIndex;
use super::{AttributeMut, Document, ElementMut, NodeAccessError, NodeHandle, NodeRef, TextMut};

/// An exclusive view of one node in an editable [`Document`], used to edit the node.
///
/// A `NodeMut` borrows the whole document mutably. While the view exists, no other code can
/// read or edit that document. Get a view from [`Document::edit`], from [`Document::root_mut`],
/// or by navigation from another view. A `NodeMut` works with every node kind. For edits that
/// only an element or an attribute allows, convert the view with
/// [`into_element`](Self::into_element) or [`into_attribute`](Self::into_attribute).
/// Use [`try_into_element`](Self::try_into_element) or
/// [`try_into_attribute`](Self::try_into_attribute) to recover the view on a kind mismatch.
///
/// To edit the same node again after the view ends, keep its handle (a small copyable node
/// identifier). Call [`handle`](Self::handle) or [`into_handle`](Self::into_handle), and pass
/// the handle to [`Document::edit`] later.
///
/// # Navigation
///
/// The borrowing methods, such as [`first_child`](Self::first_child), return a new view that
/// reborrows the document. The original view becomes usable again when the new view ends. The
/// consuming methods, such as [`into_first_child`](Self::into_first_child), move the view
/// itself. If the target node does not exist, they return the unchanged view as `Err`.
/// Attributes and namespace nodes have no siblings, so `next_sibling` and `prev_sibling`
/// return `None` for them.
///
/// # Handles after edits
///
/// The document never reuses the storage of a node, so no edit makes a handle invalid. A
/// detached node (a node without a parent) stays in the document with all its descendants.
/// Its handle still resolves, and [`append_child`](Self::append_child) can attach it again.
/// A move keeps the identity of the node, so its old handle finds it at the new position.
/// References such as [`NodeRef`] borrow the document, so the compiler does not let them live
/// across an edit.
///
/// # Capacity limits
///
/// A method that creates a node or stores text can return
/// [`NodeAccessError::CapacityExceeded`]. This happens only when the document reaches one of
/// its [storage limits](Document#capacity-limits). A method that creates one node returns this
/// error before it changes the tree. [`append_events`](Self::append_events) keeps the nodes
/// that it inserted before an error.
///
/// # Examples
///
/// Build a small tree, then change the text of a child:
///
/// ```
/// use exemel::dom::Document;
///
/// let mut doc = Document::new()?;
/// let mut root = doc.root_mut().into_node();
/// root.append_element("note")?.append_text("draft")?;
///
/// let mut note = root.first_child().ok_or("missing note")?;
/// note.set_value("final")?;
/// assert_eq!(doc.to_xml_string()?, "<note>final</note>");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// Detach a node, then attach it again through its handle:
///
/// ```
/// use exemel::dom::Document;
/// use exemel::stream::adapters::StringEventReader;
///
/// let mut doc = Document::parse(StringEventReader::from_str("<list><a/><b/></list>"))?;
/// let list = doc.document_element().ok_or("missing list")?;
/// let a = list.as_node().child_elements().next().ok_or("missing a")?.handle();
/// let list = list.handle();
///
/// doc.edit(a)?.detach()?;
/// assert_eq!(doc.to_xml_string()?, "<list><b></b></list>");
///
/// // The handle still identifies the detached node.
/// doc.edit_element(list)?.append_child(a)?;
/// assert_eq!(doc.to_xml_string()?, "<list><b></b><a></a></list>");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// Two exclusive views of the same document cannot exist at the same time:
///
/// ```compile_fail,E0499
/// use exemel::dom::Document;
/// let mut document = Document::new().unwrap();
/// let mut root = document.root_mut().into_node();
/// let first = root.first_child();
/// let second = root.first_child();
/// println!("{first:?} {second:?}");
/// ```
///
/// A visitor cannot keep an exclusive view after its callback returns:
///
/// ```compile_fail,E0521
/// use exemel::dom::Document;
/// let mut document = Document::new().unwrap();
/// let mut root = document.root_mut().into_node();
/// let mut saved = None;
/// root.for_each_child(|node| saved = Some(node));
/// ```
pub struct NodeMut<'a> {
    pub(super) doc: &'a mut Document,
    pub(super) id: NodeIndex,
}

impl<'a> From<NodeMut<'a>> for NodeRef<'a, super::Document> {
    fn from(node: NodeMut<'a>) -> Self {
        node.into_ref()
    }
}

impl fmt::Debug for NodeMut<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("NodeMut").field(&self.as_ref()).finish()
    }
}

macro_rules! navigate {
    ($borrow:ident, $consume:ident, $link:ident, $content_only:expr) => {
        #[doc = concat!("Returns a view of the `", stringify!($borrow), "` of this node.")]
        ///
        /// Returns `None` if that node does not exist. The returned view borrows the document.
        /// This view becomes usable again when the returned view ends.
        pub fn $borrow(&mut self) -> Option<NodeMut<'_>> {
            let node = &self.doc.nodes[self.id.get() as usize];
            if $content_only && node.data.is_owned_by_element() {
                return None;
            }
            let id = node.$link?;
            Some(NodeMut { doc: self.doc, id })
        }

        #[doc = concat!("Moves this view to the `", stringify!($borrow), "` of this node.")]
        ///
        /// # Errors
        ///
        /// Returns the unchanged view as `Err` if the target node does not exist.
        pub fn $consume(mut self) -> Result<Self, Self> {
            let node = &self.doc.nodes[self.id.get() as usize];
            if $content_only && node.data.is_owned_by_element() {
                return Err(self);
            }
            match node.$link {
                Some(id) => {
                    self.id = id;
                    Ok(self)
                }
                None => Err(self),
            }
        }
    };
}

impl<'a> NodeMut<'a> {
    navigate!(parent, into_parent, parent, false);
    navigate!(first_child, into_first_child, first_child, false);
    navigate!(last_child, into_last_child, last_child, false);
    navigate!(next_sibling, into_next_sibling, next, true);
    navigate!(prev_sibling, into_prev_sibling, prev, true);

    /// Returns a shorter-lived view of the same node.
    ///
    /// Use it to pass the view to a function that consumes a `NodeMut`, and keep this view for
    /// later.
    pub fn reborrow(&mut self) -> NodeMut<'_> {
        NodeMut {
            doc: self.doc,
            id: self.id,
        }
    }

    /// Returns the kind of this node, for example element, text, or comment.
    #[must_use]
    pub fn kind(&self) -> NodeKind {
        self.doc.nodes[self.id.get() as usize].data.kind()
    }

    /// Calls `visit` with a view of each child of this node, in document order.
    ///
    /// The method takes a snapshot of the children when the call begins. It visits each child
    /// in the snapshot exactly once, even if an earlier callback detaches the child or moves it
    /// to another parent. It does not visit nodes that a callback inserts. Detached nodes stay
    /// available through their handles. Each view borrows the document only for one callback.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// #[derive(Debug, PartialEq)]
    /// struct Position(usize);
    ///
    /// let mut doc = Document::parse(StringEventReader::from_str("<list><a/><b/></list>"))?;
    /// let list = doc.document_element().ok_or("missing list")?.handle();
    /// let mut index = 0;
    /// doc.edit(list)?.for_each_child(|mut child| {
    ///     child.add_annotation(Position(index));
    ///     index += 1;
    /// });
    ///
    /// let list = doc.document_element().ok_or("missing list")?;
    /// let b = list.as_node().child_elements().nth(1).ok_or("missing b")?;
    /// assert_eq!(b.as_node().annotation::<Position>(), Some(&Position(1)));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn for_each_child(&mut self, mut visit: impl FnMut(NodeMut<'_>)) {
        let Ok(()) = self.try_for_each_child::<Infallible>(|node| {
            visit(node);
            Ok(())
        });
    }

    /// Calls `visit` with a view of each child of this node, and stops at the first error.
    ///
    /// The method follows the snapshot rules of [`for_each_child`](Self::for_each_child). If a
    /// callback fails, the edits of the earlier callbacks stay in the tree.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::{Document, NodeAccessError};
    /// use exemel::model::NodeKind;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut doc = Document::parse(StringEventReader::from_str("<r><!--old--><a/></r>"))?;
    /// let r = doc.document_element().ok_or("missing r")?.handle();
    /// doc.edit(r)?.try_for_each_child(|mut child| {
    ///     if child.kind() == NodeKind::Comment {
    ///         child.detach()?;
    ///     }
    ///     Ok::<(), NodeAccessError>(())
    /// })?;
    /// assert_eq!(doc.to_xml_string()?, "<r><a></a></r>");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the first error from `visit`. The method does not visit the remaining children.
    pub fn try_for_each_child<E>(
        &mut self,
        mut visit: impl FnMut(NodeMut<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut ids = Vec::new();
        let mut next = self.doc.nodes[self.id.get() as usize].first_child;
        while let Some(id) = next {
            ids.push(id);
            // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Without advancing, the attribute list grows without bound.")]
            next = self.doc.nodes[id.get() as usize].next;
        }
        for id in ids {
            visit(NodeMut { doc: self.doc, id })?;
        }
        Ok(())
    }

    /// Calls `visit` with a view of each descendant of this node, in document order.
    ///
    /// Descendants are the children, their children, and so on. Attributes and namespace nodes
    /// are not descendants. Like [`for_each_child`](Self::for_each_child), the method takes a
    /// snapshot when the call begins, and it does not visit inserted nodes. If a callback
    /// detaches a node, the method still visits the descendants of that node. If a callback
    /// moves a node, the method visits it once, at its position in the snapshot.
    pub fn for_each_descendant(&mut self, mut visit: impl FnMut(NodeMut<'_>)) {
        let Ok(()) = self.try_for_each_descendant::<Infallible>(|node| {
            visit(node);
            Ok(())
        });
    }

    /// Calls `visit` with a view of each descendant of this node, and stops at the first error.
    ///
    /// The method follows the snapshot rules of
    /// [`for_each_descendant`](Self::for_each_descendant). If a callback fails, the edits of
    /// the earlier callbacks stay in the tree.
    ///
    /// # Examples
    ///
    /// Remove the comments at every depth:
    ///
    /// ```
    /// use exemel::dom::{Document, NodeAccessError};
    /// use exemel::model::NodeKind;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = "<r><!--a--><item><!--b-->text</item></r>";
    /// let mut doc = Document::parse(StringEventReader::from_str(xml))?;
    /// doc.root_mut().try_for_each_descendant(|mut node| {
    ///     if node.kind() == NodeKind::Comment {
    ///         node.detach()?;
    ///     }
    ///     Ok::<(), NodeAccessError>(())
    /// })?;
    /// assert_eq!(doc.to_xml_string()?, "<r><item>text</item></r>");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the first error from `visit`. The method does not visit the remaining
    /// descendants.
    pub fn try_for_each_descendant<E>(
        &mut self,
        mut visit: impl FnMut(NodeMut<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut ids = Vec::new();
        let mut pending = Vec::new();
        let mut next = self.doc.nodes[self.id.get() as usize].first_child;
        while let Some(id) = next {
            ids.push(id);
            let node = &self.doc.nodes[
                // #[gamma::skip(expr.decrement, tag = "outofmem", reason = "Reading an adjacent node can repeat descendants indefinitely.")]
                id.get() as usize
            ];
            if let Some(sibling) = node.next {
                pending.push(sibling);
            }
            // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Without advancing, the descendant list grows without bound.")]
            next = node.first_child.or_else(|| pending.pop());
        }
        for id in ids {
            visit(NodeMut { doc: self.doc, id })?;
        }
        Ok(())
    }

    pub(super) fn new(doc: &'a mut Document, handle: NodeHandle) -> Self {
        doc.check_provenance(handle);
        doc.note_edit();
        Self {
            doc,
            id: handle.storage_index(),
        }
    }

    /// Returns a read-only reference to this node.
    ///
    /// The reference borrows this view, so the view cannot edit while the reference exists.
    #[must_use]
    pub fn as_ref(&self) -> NodeRef<'_, super::Document> {
        NodeRef::from_index(self.doc, self.id)
    }

    /// Converts this view into a read-only reference with the same lifetime.
    ///
    /// The reference keeps the exclusive borrow of the document, so no other view can edit the
    /// document while the reference exists.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::{Document, NodeMut, NodeRef};
    /// fn freeze(node: NodeMut<'_>) -> NodeRef<'_, Document> {
    ///     node.into_ref()
    /// }
    /// let mut doc = Document::new()?;
    /// let root = freeze(doc.root_mut().into_node());
    /// assert!(root.as_document().is_some());
    /// # Ok::<(), exemel::dom::NodeAccessError>(())
    /// ```
    ///
    /// The reference still prevents another edit:
    ///
    /// ```compile_fail
    /// use exemel::dom::Document;
    /// let mut doc = Document::new().unwrap();
    /// let read = doc.root_mut().into_ref();
    /// let edit = doc.root_mut();
    /// println!("{read:?} {edit:?}");
    /// ```
    #[must_use]
    pub fn into_ref(self) -> NodeRef<'a, super::Document> {
        NodeRef::from_index(self.doc, self.id)
    }

    /// Returns the handle of this node and keeps this view.
    #[must_use]
    pub fn handle(&self) -> NodeHandle {
        self.doc.handle_from_index(self.id)
    }

    /// Ends this view and returns the handle of its node.
    ///
    /// Pass the handle to [`Document::edit`] or [`Document::resolve`] later.
    #[must_use]
    pub fn into_handle(self) -> NodeHandle {
        self.handle()
    }

    pub(crate) fn into_parts(self) -> (&'a mut Document, NodeHandle) {
        let handle = self.handle();
        (self.doc, handle)
    }

    /// Converts this view into an element view.
    ///
    /// Use [`Self::try_into_element`] to keep the view on a kind mismatch.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::Document;
    ///
    /// let mut doc = Document::new()?;
    /// doc.root_mut().append_element("item")?;
    /// let item = doc.root_mut().into_node().into_first_child().map_err(|_| "missing item")?;
    /// item.into_element()?.set_attribute("id", "7")?;
    /// assert_eq!(doc.to_xml_string()?, r#"<item id="7"></item>"#);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::WrongKind`] if the node is not an element.
    pub fn into_element(self) -> Result<ElementMut<'a>, NodeAccessError> {
        self.try_into_element()
            .map_err(|node| NodeAccessError::WrongKind {
                expected: NodeKind::Element,
                actual: node.kind(),
            })
    }

    /// Converts this view into an element view, or returns the original view.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::Document;
    ///
    /// let mut doc = Document::new()?;
    /// let root = doc.root_mut().append_element("r")?.into_handle();
    /// let node = doc.edit(root.as_node())?;
    /// let node = match node.try_into_attribute() {
    ///     Err(node) => node,
    ///     Ok(_) => return Err("expected an element, not an attribute".into()),
    /// };
    /// let mut elem = node
    ///     .try_into_element()
    ///     .map_err(|_| "recovered node was not an element")?;
    /// elem.set_attribute("id", "7")?;
    /// let root = doc.document_element().ok_or("missing document element")?;
    /// assert_eq!(root.attribute("id").as_deref(), Some("7"));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns `self` unchanged if the node is not an element.
    pub fn try_into_element(self) -> Result<ElementMut<'a>, Self> {
        if self.kind() == NodeKind::Element {
            Ok(ElementMut::new(self))
        } else {
            Err(self)
        }
    }

    /// Returns a shorter-lived element view of this node.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::WrongKind`] if the node is not an element.
    pub fn as_element_mut(&mut self) -> Result<ElementMut<'_>, NodeAccessError> {
        self.reborrow().into_element()
    }

    /// Converts this view into an attribute view.
    ///
    /// Use [`Self::try_into_attribute`] to keep the view on a kind mismatch.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::WrongKind`] if the node is not an attribute.
    pub fn into_attribute(self) -> Result<AttributeMut<'a>, NodeAccessError> {
        self.try_into_attribute()
            .map_err(|node| NodeAccessError::WrongKind {
                expected: NodeKind::Attribute,
                actual: node.kind(),
            })
    }

    /// Converts this view into an attribute view, or returns the original view.
    ///
    /// See [`Self::try_into_element`] for an example that recovers a view.
    ///
    /// # Errors
    ///
    /// Returns `self` unchanged if the node is not an attribute.
    pub fn try_into_attribute(self) -> Result<AttributeMut<'a>, Self> {
        if self.kind() == NodeKind::Attribute {
            Ok(AttributeMut::new(self))
        } else {
            Err(self)
        }
    }

    /// Returns a shorter-lived attribute view of this node.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::WrongKind`] if the node is not an attribute.
    pub fn as_attribute_mut(&mut self) -> Result<AttributeMut<'_>, NodeAccessError> {
        self.reborrow().into_attribute()
    }

    /// Moves an existing node to the end of the children of this node.
    ///
    /// The node can be detached, or it can have a parent. If it has a parent, the method
    /// removes it from that parent first. The node keeps its descendants and its handle.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = "<r><from><item/></from><to/></r>";
    /// let mut doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let r = doc.document_element().ok_or("missing r")?;
    /// let from = r.as_node().child_elements().next().ok_or("missing from")?;
    /// let item = from.as_node().child_elements().next().ok_or("missing item")?.handle();
    /// let to = r.as_node().child_elements().nth(1).ok_or("missing to")?.handle();
    ///
    /// doc.edit_element(to)?.append_child(item)?;
    /// assert_eq!(doc.to_xml_string()?, "<r><from></from><to><item></item></to></r>");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// The method returns an error before it changes the tree:
    ///
    /// - [`NodeAccessError::InvalidHandle`] if `child` belongs to another document.
    /// - [`NodeAccessError::NotContainer`] if this node is not a document or an element.
    /// - [`NodeAccessError::NotContentNode`] if `child` is a document, an attribute, or a
    ///   namespace node.
    /// - [`NodeAccessError::NotContentNode`] if `child` is a document type and this node is not
    ///   the document.
    /// - [`NodeAccessError::Cycle`] if `child` is this node or one of its ancestors.
    pub fn append_child(&mut self, child: impl Into<NodeHandle>) -> Result<(), NodeAccessError> {
        let child = child.into();
        let child = self.validate_attachment(self.id, child)?;
        self.doc.append_child_local(self.id, child);
        Ok(())
    }

    /// Moves an existing node to the start of the children of this node.
    ///
    /// The method follows the same rules as [`append_child`](Self::append_child).
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`append_child`](Self::append_child), before it changes the
    /// tree.
    pub fn prepend_child(&mut self, child: impl Into<NodeHandle>) -> Result<(), NodeAccessError> {
        let child = child.into();
        let child = self.validate_attachment(self.id, child)?;
        self.doc.prepend_child_local(self.id, child);
        Ok(())
    }

    /// Creates an element without a namespace and appends it as the last child of this node.
    ///
    /// The method returns a view of the new element, so you can continue to build it. The
    /// method does not check that `local` is a valid XML name.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::NotContainer`] if this node is not a document or an element.
    /// Returns [`NodeAccessError::CapacityExceeded`] if the document is full. In both cases,
    /// the tree does not change.
    pub fn append_element(
        &mut self,
        local: impl AsRef<str>,
    ) -> Result<ElementMut<'_>, NodeAccessError> {
        self.append_element_ns(None, None, local)
    }

    /// Creates an element with a namespace and appends it as the last child of this node.
    ///
    /// `uri` is the namespace URI, and `prefix` is the prefix that the element name uses. The
    /// method does not add a namespace declaration. When the document is written, the writer
    /// declares the bindings that the names need.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::Document;
    ///
    /// let mut doc = Document::new()?;
    /// doc.root_mut().append_element_ns(Some("urn:books"), Some("b"), "book")?;
    /// let book = doc.document_element().ok_or("missing book")?;
    /// assert_eq!(book.namespace_uri(), Some("urn:books"));
    /// assert_eq!(book.local_name(), "book");
    /// assert_eq!(doc.to_xml_string()?, r#"<b:book xmlns:b="urn:books"></b:book>"#);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::NotContainer`] if this node is not a document or an element.
    /// Returns [`NodeAccessError::CapacityExceeded`] if the document is full. In both cases,
    /// the tree does not change.
    pub fn append_element_ns(
        &mut self,
        uri: Option<&str>,
        prefix: Option<&str>,
        local: impl AsRef<str>,
    ) -> Result<ElementMut<'_>, NodeAccessError> {
        if !matches!(self.kind(), NodeKind::Document | NodeKind::Element) {
            return Err(NodeAccessError::NotContainer);
        }
        let id = self
            .doc
            .create_element_ns_handle(uri, prefix, local)?
            .storage_index();
        self.doc.append_child_local(self.id, id);
        Ok(ElementMut::new(NodeMut { doc: self.doc, id }))
    }

    /// Creates a child element, configures it with a closure, and returns this view.
    ///
    /// The element has no namespace. The closure receives a view of the new element and
    /// returns it, so a chain of builder calls needs no `Ok(())`. Because the method returns
    /// this view, you can chain the next sibling directly.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::Document;
    ///
    /// let mut doc = Document::new()?;
    /// doc.root_mut().append_element_with("order", |order| {
    ///     order
    ///         .set_attribute("id", "17")?
    ///         .append_element_with("line", |line| line.set_text("pen"))?
    ///         .append_element_with("line", |line| line.set_text("ink"))?;
    ///     Ok(order)
    /// })?;
    /// assert_eq!(
    ///     doc.to_xml_string()?,
    ///     r#"<order id="17"><line>pen</line><line>ink</line></order>"#,
    /// );
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::NotContainer`] before it creates the element if this node is
    /// not a document or an element. Returns a capacity error, or the error from the closure.
    /// If the closure fails, the new element and the edits before the failure stay in the tree.
    pub fn append_element_with(
        &mut self,
        local: impl AsRef<str>,
        configure: impl for<'node, 'doc> FnOnce(
            &'node mut ElementMut<'doc>,
        )
            -> Result<&'node mut ElementMut<'doc>, NodeAccessError>,
    ) -> Result<&mut Self, NodeAccessError> {
        self.append_element_ns_with(None, None, local, configure)
    }

    /// Appends a namespaced child element and configures it with a closure.
    ///
    /// Returns this view after running the closure on the new child.
    /// The method works like [`append_element_with`](Self::append_element_with), and it names
    /// the element like [`append_element_ns`](Self::append_element_ns).
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::NotContainer`] before it creates the element if this node is
    /// not a document or an element. Returns a capacity error, or the error from the closure.
    /// If the closure fails, the new element and the edits before the failure stay in the tree.
    pub fn append_element_ns_with(
        &mut self,
        uri: Option<&str>,
        prefix: Option<&str>,
        local: impl AsRef<str>,
        configure: impl for<'node, 'doc> FnOnce(
            &'node mut ElementMut<'doc>,
        )
            -> Result<&'node mut ElementMut<'doc>, NodeAccessError>,
    ) -> Result<&mut Self, NodeAccessError> {
        configure(&mut self.append_element_ns(uri, prefix, local)?)?;
        Ok(self)
    }

    /// Reads events from `events` and appends their content to the children of this node.
    ///
    /// The source can hold a whole document or one element with its content. The method copies
    /// the content directly into the tree, with the names of the source. It checks the start
    /// and end of the document, but it does not insert a document node. Namespace declarations
    /// in the source add to the bindings of this node. Prefixes that the source does not
    /// declare use the bindings of this node. The method does not copy the XML declaration,
    /// the DTD ID declarations, or the unparsed-entity metadata of the source.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut doc = Document::parse(StringEventReader::from_str("<order/>"))?;
    /// let order = doc.document_element().ok_or("missing order")?.handle();
    /// doc.edit(order)?
    ///     .append_events(StringEventReader::from_str("<line sku='a1'/>"))?;
    /// assert_eq!(doc.to_xml_string()?, r#"<order><line sku="a1"></line></order>"#);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error before it reads input if this node is not a document or an element.
    /// Returns an error if the source fails, if the events do not form a document or one
    /// element, or if the document is full. The nodes that the method inserted before the
    /// error stay in the tree.
    pub fn append_events<'input>(
        &mut self,
        mut events: impl EventReader<'input>,
    ) -> crate::Result<&mut Self> {
        if !matches!(self.kind(), NodeKind::Document | NodeKind::Element) {
            return Err(NodeAccessError::NotContainer.into());
        }
        let parent = self.handle();
        let mut sink = self.doc.append_sink(parent);
        sink.reserve_ahead();
        super::event_reader::drive_document_events(&mut events, |event, names, origin| {
            use crate::sink::Sink as _;
            crate::sink::forward_event(event, names, &mut sink)?;
            sink.retain_event_origin(event, origin);
            Ok(())
        })?;
        Ok(self)
    }

    /// Creates a text node and appends it as the last child of this node.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::NotContainer`] if this node is not a document or an element.
    /// Returns [`NodeAccessError::CapacityExceeded`] if the document is full. In both cases,
    /// the tree does not change.
    pub fn append_text(&mut self, text: impl AsRef<str>) -> Result<TextMut<'_>, NodeAccessError> {
        if !matches!(self.kind(), NodeKind::Document | NodeKind::Element) {
            return Err(NodeAccessError::NotContainer);
        }
        let id = self.doc.create_text_handle(text)?.storage_index();
        self.doc.append_child_local(self.id, id);
        Ok(TextMut::new(NodeMut { doc: self.doc, id }))
    }

    /// Inserts a new unqualified element before this node.
    ///
    /// Creates an element without a namespace and inserts it as the previous sibling.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut doc = Document::parse(StringEventReader::from_str("<r><b/></r>"))?;
    /// let r = doc.document_element().ok_or("missing r")?;
    /// let b = r.as_node().child_elements().next().ok_or("missing b")?.handle();
    /// doc.edit(b)?.insert_element_before("a")?.set_text("first")?;
    /// assert_eq!(doc.to_xml_string()?, "<r><a>first</a><b></b></r>");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// The method returns an error, and does not change the tree, in these cases:
    ///
    /// - [`NodeAccessError::NotContentNode`] if this node is a document, an attribute, or a
    ///   namespace node.
    /// - [`NodeAccessError::NoParent`] if this node is detached.
    /// - [`NodeAccessError::CapacityExceeded`] if the document is full.
    pub fn insert_element_before(
        &mut self,
        local: impl AsRef<str>,
    ) -> Result<ElementMut<'_>, NodeAccessError> {
        self.create_relative_element(local, Document::insert_before_local)
    }

    /// Creates an element without a namespace and inserts it as the next sibling of this node.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`insert_element_before`](Self::insert_element_before),
    /// and does not change the tree.
    pub fn insert_element_after(
        &mut self,
        local: impl AsRef<str>,
    ) -> Result<ElementMut<'_>, NodeAccessError> {
        self.create_relative_element(local, Document::insert_after_local)
    }

    /// Replaces this node with a new element without a namespace.
    ///
    /// This node becomes detached, with its descendants. This view stays on the detached node.
    /// The returned view reborrows the document at the new element.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut doc = Document::parse(StringEventReader::from_str("<r><old>1</old></r>"))?;
    /// let r = doc.document_element().ok_or("missing r")?;
    /// let old = r.as_node().child_elements().next().ok_or("missing old")?.handle();
    /// doc.edit(old)?.replace_with_element("new")?.set_text("2")?;
    /// assert_eq!(doc.to_xml_string()?, "<r><new>2</new></r>");
    ///
    /// // The replaced element is detached, but its handle still resolves.
    /// assert_eq!(doc.resolve(old)?.string_value(), "1");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`insert_element_before`](Self::insert_element_before),
    /// and does not change the tree.
    pub fn replace_with_element(
        &mut self,
        local: impl AsRef<str>,
    ) -> Result<ElementMut<'_>, NodeAccessError> {
        self.create_relative_element(local, Document::replace_with_local)
    }

    /// Moves an existing node to the position just before this node.
    ///
    /// If `node` has a parent, the method removes it from that parent first. The node keeps
    /// its descendants and its handle.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut doc = Document::parse(StringEventReader::from_str("<r><b/><a/></r>"))?;
    /// let r = doc.document_element().ok_or("missing r")?;
    /// let b = r.as_node().child_elements().next().ok_or("missing b")?.handle();
    /// let a = r.as_node().child_elements().nth(1).ok_or("missing a")?.handle();
    /// doc.edit(b)?.insert_before(a)?;
    /// assert_eq!(doc.to_xml_string()?, "<r><a></a><b></b></r>");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// The method returns an error before it changes the tree:
    ///
    /// - [`NodeAccessError::NotContentNode`] if this node is a document, an attribute, or a
    ///   namespace node.
    /// - [`NodeAccessError::NotContentNode`] if `node` cannot be a child of the parent of this
    ///   node.
    /// - [`NodeAccessError::NoParent`] if this node is detached.
    /// - [`NodeAccessError::InvalidHandle`] if `node` belongs to another document.
    /// - [`NodeAccessError::Cycle`] if `node` is this node or one of its ancestors.
    pub fn insert_before(&mut self, node: impl Into<NodeHandle>) -> Result<(), NodeAccessError> {
        let node = node.into();
        let node = self.validate_sibling(node)?;
        self.doc.insert_before_local(self.id, node);
        Ok(())
    }

    /// Moves an existing node to the position just after this node.
    ///
    /// The method follows the same rules as [`insert_before`](Self::insert_before).
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`insert_before`](Self::insert_before), before it changes
    /// the tree.
    pub fn insert_after(&mut self, node: impl Into<NodeHandle>) -> Result<(), NodeAccessError> {
        let node = node.into();
        let node = self.validate_sibling(node)?;
        self.doc.insert_after_local(self.id, node);
        Ok(())
    }

    /// Puts an existing node at the position of this node, and detaches this node.
    ///
    /// The method follows the same rules as [`insert_before`](Self::insert_before).
    /// The detached node keeps its handle. If the replacement is a descendant, it moves out
    /// with its subtree. All other descendants stay with the detached node.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::Document;
    ///
    /// let mut doc = Document::parse_str("<r><a><b/><c/></a></r>")?;
    /// let r = doc.document_element().ok_or("missing r")?.as_node();
    /// let a = r.first_child().ok_or("missing a")?;
    /// let b = a.first_child().ok_or("missing b")?.handle();
    /// let (r, a) = (r.handle(), a.handle());
    /// doc.edit(a)?.replace_with(b)?;
    /// assert_eq!(doc.resolve(b)?.parent().ok_or("missing parent")?.handle(), r);
    /// let detached = doc.resolve(a)?;
    /// assert!(detached.parent().is_none());
    /// assert!(detached.children().map(|child| child.local_name()).eq([Some("c")]));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`insert_before`](Self::insert_before), before it changes
    /// the tree.
    pub fn replace_with(&mut self, node: impl Into<NodeHandle>) -> Result<(), NodeAccessError> {
        let node = node.into();
        let node = self.validate_sibling(node)?;
        self.doc.replace_with_local(self.id, node);
        Ok(())
    }

    /// Removes this node from its parent and keeps it in the document as a detached node.
    ///
    /// The node keeps its descendants. Its handle stays valid, because the document never
    /// reuses node identities. A node that is already detached stays detached, and the method
    /// returns `Ok`. For an attribute or a namespace node, the method removes the node from its
    /// element.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::{Document, NodeAccessError};
    ///
    /// let mut doc = Document::new()?;
    /// let mut root = doc.root_mut().into_node();
    /// assert_eq!(root.detach(), Err(NodeAccessError::NoParent));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::NoParent`] if this node is the document node.
    pub fn detach(&mut self) -> Result<(), NodeAccessError> {
        if self.kind() == NodeKind::Document {
            return Err(NodeAccessError::NoParent);
        }
        self.doc.detach_local(self.id);
        Ok(())
    }

    /// Replaces the text value of this node with the [`Display`](fmt::Display) text of
    /// `value`.
    ///
    /// For an element, the method replaces all children with one text node. The old children
    /// become detached, and their handles stay valid. For an attribute, a text node, a CDATA
    /// section, or a comment, the method replaces the value. For a processing instruction,
    /// it replaces the data after the target.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut doc = Document::parse(StringEventReader::from_str("<count>0</count>"))?;
    /// let count = doc.document_element().ok_or("missing count")?.handle();
    /// doc.edit(count)?.set_value(42)?;
    /// assert_eq!(doc.to_xml_string()?, "<count>42</count>");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::NotContentNode`] for a document, a document type, or a
    /// namespace node, because these nodes have no text value. Returns
    /// [`NodeAccessError::CapacityExceeded`] if the document is full.
    pub fn set_value(&mut self, value: impl fmt::Display) -> Result<(), NodeAccessError> {
        self.doc.set_typed_local(self.id, value)
    }

    /// Attaches an application value (an annotation) to this node.
    ///
    /// An annotation is private data of your program. A node holds at most one annotation of
    /// each type. If the node already holds a value of type `T`, the new value replaces it.
    /// The writer does not write annotations, and copies of the document do not keep them.
    /// Read the value with [`annotation`](Self::annotation) or [`NodeRef::annotation`].
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::Document;
    ///
    /// #[derive(Debug, PartialEq)]
    /// struct Reviewed(bool);
    ///
    /// let mut doc = Document::new()?;
    /// let mut root = doc.root_mut();
    /// let mut item = root.append_element("item")?.into_node();
    /// item.add_annotation(Reviewed(true));
    /// assert_eq!(item.annotation::<Reviewed>(), Some(&Reviewed(true)));
    ///
    /// assert_eq!(item.remove_annotation::<Reviewed>(), Some(Reviewed(true)));
    /// assert_eq!(item.annotation::<Reviewed>(), None);
    /// assert_eq!(doc.to_xml_string()?, "<item></item>");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn add_annotation<T: Any + Send + Sync>(&mut self, value: T) {
        self.doc.add_annotation_local(self.id, value);
    }

    /// Returns the annotation of type `T` on this node, or `None` if there is none.
    #[must_use]
    pub fn annotation<T: 'static>(&self) -> Option<&T> {
        self.doc.annotation_local(self.id)
    }

    /// Removes the annotation of type `T` from this node and returns it.
    ///
    /// Returns `None` if the node holds no annotation of type `T`.
    pub fn remove_annotation<T: 'static>(&mut self) -> Option<T> {
        self.doc.remove_annotation_local(self.id)
    }

    fn validate_sibling(&self, node: NodeHandle) -> Result<NodeIndex, NodeAccessError> {
        let parent = self.sibling_parent()?;
        let node = self.validate_attachment(parent, node)?;
        if node == self.id {
            return Err(NodeAccessError::Cycle);
        }
        Ok(node)
    }

    fn sibling_parent(&self) -> Result<NodeIndex, NodeAccessError> {
        if matches!(
            self.kind(),
            NodeKind::Document | NodeKind::Attribute | NodeKind::Namespace
        ) {
            return Err(NodeAccessError::NotContentNode);
        }
        self.doc.nodes[self.id.get() as usize]
            .parent
            .ok_or(NodeAccessError::NoParent)
    }

    fn create_relative_element(
        &mut self,
        local: impl AsRef<str>,
        attach: fn(&mut Document, NodeIndex, NodeIndex),
    ) -> Result<ElementMut<'_>, NodeAccessError> {
        self.sibling_parent()?;
        let id = self.doc.create_element_handle(local)?.storage_index();
        attach(self.doc, self.id, id);
        Ok(ElementMut::new(NodeMut { doc: self.doc, id }))
    }

    fn validate_attachment(
        &self,
        parent: NodeIndex,
        child: NodeHandle,
    ) -> Result<NodeIndex, NodeAccessError> {
        if !self.doc.contains_handle(child) {
            return Err(NodeAccessError::InvalidHandle);
        }
        let child = child.storage_index();
        let parent_kind = self.doc.nodes[parent.get() as usize].data.kind();
        if !matches!(parent_kind, NodeKind::Document | NodeKind::Element) {
            return Err(NodeAccessError::NotContainer);
        }
        if matches!(
            self.doc.nodes[child.get() as usize].data.kind(),
            NodeKind::Document | NodeKind::Attribute | NodeKind::Namespace
        ) || (self.doc.nodes[child.get() as usize].data.kind() == NodeKind::DocumentType
            && parent_kind != NodeKind::Document)
        {
            return Err(NodeAccessError::NotContentNode);
        }
        if self.doc.is_inclusive_ancestor_local(child, parent) {
            return Err(NodeAccessError::Cycle);
        }
        Ok(child)
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    use super::*;
    use crate::dom::NodeSource;

    #[test]
    fn document_types_can_be_reparented_to_the_document_but_not_to_elements() {
        let mut document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<!DOCTYPE r><r/>",
        ))
        .expect("document");
        let doctype = document
            .root()
            .as_node()
            .children()
            .find(|node| node.kind() == NodeKind::DocumentType)
            .expect("doctype")
            .handle();
        let root = document.root_handle();
        let element = document.document_element_handle().expect("root element");
        document
            .edit(doctype)
            .expect("doctype edit")
            .detach()
            .expect("detach");
        document
            .edit(root)
            .expect("document edit")
            .append_child(doctype)
            .expect("document accepts doctype");
        assert_eq!(
            document
                .edit(element)
                .expect("element edit")
                .append_child(doctype),
            Err(NodeAccessError::NotContentNode),
        );
    }

    #[test]
    fn appending_text_returns_node_capacity_errors_without_panicking() {
        let mut document =
            Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>"))
                .expect("document");
        let root = document.document_element_handle().expect("element");
        document.limit_campaign_nodes(document.storage_len());
        let error = document
            .edit(root)
            .expect("edit")
            .append_text("text")
            .expect_err("node ceiling");
        assert_eq!(
            error,
            NodeAccessError::CapacityExceeded {
                resource: "node arena"
            }
        );
        assert_eq!(
            document
                .document_element()
                .expect("element")
                .as_node()
                .string_value(),
            ""
        );
    }
}
