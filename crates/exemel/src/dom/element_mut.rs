use core::fmt;

use crate::stream::adapters::EventReader;

use super::mutable_navigation::mutable_navigation;
use super::typed_node_muts::mutable_conversions;
use super::{
    AttributeHandle, AttributeMut, ElementHandle, ElementRef, NodeAccessError, NodeHandle, NodeMut,
    TextMut,
};

/// An exclusive view of one element in an editable [`Document`], used to edit the element.
///
/// An `ElementMut` adds the edits that only an element allows: attributes, text content, and
/// the name. It also has the child-building methods of [`NodeMut`]. It dereferences to
/// `NodeMut` for read methods such as [`kind`](NodeMut::kind). For other `NodeMut` edits, call
/// [`as_node_mut`](Self::as_node_mut) or [`into_node`](Self::into_node).
///
/// Get a view from [`Document::edit_element`], [`Document::create_element`],
/// [`NodeMut::into_element`], or a builder method such as
/// [`append_element`](Self::append_element). The view borrows the whole document. To edit
/// elsewhere, end the view with [`into_handle`](Self::into_handle) and keep the handle. The
/// rules for navigation, handles after edits, and capacity limits are the same as for
/// [`NodeMut`].
///
/// [`set_text`](Self::set_text) replaces all children of the element. Attribute methods match
/// an attribute by its namespace URI and local name, and an update keeps the identity of the
/// attribute.
///
/// # Examples
///
/// Set and remove attributes, then replace the text:
///
/// ```
/// use exemel::dom::Document;
/// use exemel::stream::adapters::StringEventReader;
///
/// let xml = r#"<book id="b1" draft="yes">Old title</book>"#;
/// let mut doc = Document::parse(StringEventReader::from_str(xml))?;
/// let book = doc.document_element().ok_or("missing book")?.handle();
///
/// let mut edit = doc.edit_element(book)?;
/// edit.set_attribute("lang", "en")?.set_text("New title")?;
/// edit.remove_attribute("draft").ok_or("missing draft")?;
/// assert_eq!(doc.to_xml_string()?, r#"<book id="b1" lang="en">New title</book>"#);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// A text view has no element methods:
///
/// ```compile_fail,E0599
/// use exemel::dom::Document;
/// let mut doc = Document::new().unwrap();
/// let mut text = doc.create_text("value").unwrap();
/// text.set_attribute("name", "value");
/// ```
///
/// An element view cannot be replaced with a view of another kind:
///
/// ```compile_fail
/// use exemel::dom::Document;
/// let mut first = Document::new().unwrap();
/// let mut second = Document::new().unwrap();
/// let mut element = first.create_element("root").unwrap();
/// *element = second.create_text("not an element").unwrap();
/// ```
///
/// The dereferenced `NodeMut` cannot be replaced either:
///
/// ```compile_fail,E0594
/// use exemel::dom::Document;
/// let mut first = Document::new().unwrap();
/// let mut second = Document::new().unwrap();
/// let mut element = first.create_element("root").unwrap();
/// *element = second.create_text("text").unwrap().into_node();
/// ```
///
/// [`Document`]: crate::dom::Document
/// [`Document::edit_element`]: crate::dom::Document::edit_element
/// [`Document::create_element`]: crate::dom::Document::create_element
pub struct ElementMut<'a> {
    node: NodeMut<'a>,
}

mutable_conversions!(ElementMut, ElementRef, into_element, as_element);

impl fmt::Debug for ElementMut<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ElementMut").field(&self.as_ref()).finish()
    }
}

impl<'a> ElementMut<'a> {
    mutable_navigation! {
        parent, into_parent;
        first_child, into_first_child;
        last_child, into_last_child;
        next_sibling, into_next_sibling;
        prev_sibling, into_prev_sibling;
    }

    /// Calls `visit` with a view of each child of this element, in document order.
    ///
    /// The method visits a snapshot of the children. It does not visit inserted nodes, and it
    /// visits detached or moved children once. See [`NodeMut::for_each_child`].
    pub fn for_each_child(&mut self, visit: impl FnMut(NodeMut<'_>)) {
        self.node.for_each_child(visit);
    }

    /// Calls `visit` with a view of each descendant of this element, in document order.
    ///
    /// The method follows the snapshot rules of [`NodeMut::for_each_descendant`].
    pub fn for_each_descendant(&mut self, visit: impl FnMut(NodeMut<'_>)) {
        self.node.for_each_descendant(visit);
    }

    /// Calls `visit` with a view of each child of this element, and stops at the first error.
    ///
    /// The method follows the rules of [`NodeMut::try_for_each_child`].
    ///
    /// # Errors
    ///
    /// Returns the first error from `visit`. The edits of the earlier callbacks stay in the
    /// tree.
    pub fn try_for_each_child<E>(
        &mut self,
        visit: impl FnMut(NodeMut<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        self.node.try_for_each_child(visit)
    }

    /// Visits each descendant of this element, stopping at the first error.
    ///
    /// Calls `visit` with a mutable view of each descendant, following the rules of
    /// [`NodeMut::try_for_each_descendant`].
    ///
    /// # Errors
    ///
    /// Returns the first error from `visit`. The edits of the earlier callbacks stay in the
    /// tree.
    pub fn try_for_each_descendant<E>(
        &mut self,
        visit: impl FnMut(NodeMut<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        self.node.try_for_each_descendant(visit)
    }

    /// Returns a view of the first attribute of this element, or `None` if it has none.
    ///
    /// Use [`AttributeMut::into_next_attribute`] to visit the other attributes.
    pub fn first_attribute(&mut self) -> Option<AttributeMut<'_>> {
        let id = self.node.doc.nodes[self.node.id.get() as usize].first_attr?;
        Some(AttributeMut::new(NodeMut {
            doc: self.node.doc,
            id,
        }))
    }

    pub(super) fn new(node: NodeMut<'a>) -> Self {
        Self { node }
    }

    /// Returns a read-only reference to this element.
    #[must_use]
    pub fn as_ref(&self) -> ElementRef<'_, super::Document> {
        ElementRef::new(self.node.as_ref())
    }

    /// Returns the handle of this element and keeps this view.
    #[must_use]
    pub fn handle(&self) -> ElementHandle {
        ElementHandle::new(self.node.handle())
    }

    /// Ends this view and returns the handle of its element.
    #[must_use]
    pub fn into_handle(self) -> ElementHandle {
        self.handle()
    }

    /// Converts this view into a [`NodeMut`] that works with every node kind.
    #[must_use]
    pub fn into_node(self) -> NodeMut<'a> {
        self.node
    }

    /// Returns a shorter-lived [`NodeMut`] view of this element.
    ///
    /// Use it for the `NodeMut` edits that `ElementMut` does not repeat, for example
    /// [`NodeMut::insert_before`] or [`NodeMut::add_annotation`].
    pub fn as_node_mut(&mut self) -> NodeMut<'_> {
        self.node.reborrow()
    }

    /// Moves an existing node to the end of the children of this element.
    ///
    /// The method follows the rules of [`NodeMut::append_child`].
    ///
    /// # Errors
    ///
    /// The method returns an error before it changes the tree:
    ///
    /// - [`NodeAccessError::InvalidHandle`] if `child` belongs to another document.
    /// - [`NodeAccessError::NotContentNode`] if `child` cannot be a child of an element.
    /// - [`NodeAccessError::Cycle`] if `child` is this element or one of its ancestors.
    pub fn append_child(&mut self, child: impl Into<NodeHandle>) -> Result<(), NodeAccessError> {
        self.node.append_child(child)
    }

    /// Moves an existing node to the start of the children of this element.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`append_child`](Self::append_child). The tree does not
    /// change.
    pub fn prepend_child(&mut self, child: impl Into<NodeHandle>) -> Result<(), NodeAccessError> {
        self.node.prepend_child(child)
    }

    /// Removes this element from its parent and keeps it in the document as a detached node.
    ///
    /// The element keeps its descendants, and its handle stays valid. If the element is
    /// already detached, it stays detached.
    pub fn detach(&mut self) {
        self.node.doc.detach_local(self.node.id);
    }

    /// Creates an element without a namespace and appends it as the last child of this element.
    ///
    /// The method returns a view of the new element. It does not check that `local` is a
    /// valid XML name.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::CapacityExceeded`] if the node or name storage is full. The
    /// tree does not change.
    pub fn append_element(
        &mut self,
        local: impl AsRef<str>,
    ) -> Result<ElementMut<'_>, NodeAccessError> {
        self.append_element_ns(None, None, local)
    }

    /// Creates an element with a namespace and appends it as the last child of this element.
    ///
    /// The method follows the rules of [`NodeMut::append_element_ns`].
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::CapacityExceeded`] if the node or name storage is full. The
    /// tree does not change.
    pub fn append_element_ns(
        &mut self,
        uri: Option<&str>,
        prefix: Option<&str>,
        local: impl AsRef<str>,
    ) -> Result<ElementMut<'_>, NodeAccessError> {
        self.node.append_element_ns(uri, prefix, local)
    }

    /// Creates a child element, configures it with a closure, and returns this view.
    ///
    /// The closure can return the result of its last builder call. See
    /// [`NodeMut::append_element_with`] for an example.
    ///
    /// # Errors
    ///
    /// Returns a capacity error or the error from the closure. If the closure fails, the new
    /// child and the edits before the failure stay in the tree.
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
    ///
    /// # Errors
    ///
    /// Returns a capacity error or the error from the closure. If the closure fails, the new
    /// child and the edits before the failure stay in the tree.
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
        self.node
            .append_element_ns_with(uri, prefix, local, configure)?;
        Ok(self)
    }

    /// Reads events from `events`, appends their content to this element, and returns this view.
    ///
    /// The source can hold a whole document or one element with its content. The method
    /// follows the rules of [`NodeMut::append_events`]. It does not copy the XML declaration,
    /// the DTD ID declarations, or the unparsed-entity metadata of the source. Namespace
    /// declarations in the source add to the bindings of this element, and undeclared
    /// prefixes use the bindings of this element.
    ///
    /// # Errors
    ///
    /// Returns an error if the source fails, if the events do not form a document or one
    /// element, or if the document is full. The nodes that the method inserted before the
    /// error stay in the tree.
    pub fn append_events<'input>(
        &mut self,
        events: impl EventReader<'input>,
    ) -> crate::Result<&mut Self> {
        self.node.append_events(events)?;
        Ok(self)
    }

    /// Creates a text node and appends it as the last child of this element.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::CapacityExceeded`] if the node or text storage is full. The
    /// tree does not change.
    pub fn append_text(&mut self, text: impl AsRef<str>) -> Result<TextMut<'_>, NodeAccessError> {
        self.node.append_text(text)
    }

    /// Inserts a new unqualified element before this element.
    ///
    /// Creates an element without a namespace and inserts it as the previous sibling.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::NoParent`] if this element is detached, or
    /// [`NodeAccessError::CapacityExceeded`] if the node or name storage is full. The tree
    /// does not change.
    pub fn insert_element_before(
        &mut self,
        local: impl AsRef<str>,
    ) -> Result<ElementMut<'_>, NodeAccessError> {
        self.node.insert_element_before(local)
    }

    /// Inserts a new unqualified element after this element.
    ///
    /// Creates an element without a namespace and inserts it as the next sibling.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::NoParent`] if this element is detached, or
    /// [`NodeAccessError::CapacityExceeded`] if the node or name storage is full. The tree
    /// does not change.
    pub fn insert_element_after(
        &mut self,
        local: impl AsRef<str>,
    ) -> Result<ElementMut<'_>, NodeAccessError> {
        self.node.insert_element_after(local)
    }

    /// Replaces this element with a new element without a namespace.
    ///
    /// This element becomes detached, with its descendants, and this view stays on it. The
    /// returned view edits the new element.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::NoParent`] if this element is detached, or
    /// [`NodeAccessError::CapacityExceeded`] if the node or name storage is full. The tree
    /// does not change.
    pub fn replace_with_element(
        &mut self,
        local: impl AsRef<str>,
    ) -> Result<ElementMut<'_>, NodeAccessError> {
        self.node.replace_with_element(local)
    }

    /// Sets an attribute without a namespace, and returns this view.
    ///
    /// If the element already has an attribute with this local name and no namespace, the
    /// method changes its value and keeps its identity. Otherwise, the method adds the
    /// attribute after the existing attributes. The method does not check that `local` is a
    /// valid XML name.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::CapacityExceeded`] if the storage is full. The attribute
    /// does not change.
    pub fn set_attribute(
        &mut self,
        local: impl AsRef<str>,
        value: impl AsRef<str>,
    ) -> Result<&mut Self, NodeAccessError> {
        self.set_attribute_node(local, value)?;
        Ok(self)
    }

    /// Sets an attribute without a namespace, and returns a view of the attribute.
    ///
    /// The method follows the rules of [`set_attribute`](Self::set_attribute). An update
    /// keeps the identity of the attribute.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::CapacityExceeded`] if the storage is full. The attribute
    /// does not change.
    pub fn set_attribute_node(
        &mut self,
        local: impl AsRef<str>,
        value: impl AsRef<str>,
    ) -> Result<AttributeMut<'_>, NodeAccessError> {
        self.set_attribute_ns_node(None, None, local, value)
    }

    /// Sets an attribute with a namespace, and returns this view.
    ///
    /// `uri` is the namespace URI, and `prefix` is the prefix that the attribute name uses.
    /// The method follows the rules of [`set_attribute_ns_node`](Self::set_attribute_ns_node).
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::Document;
    ///
    /// let mut doc = Document::new()?;
    /// doc.root_mut()
    ///     .append_element("item")?
    ///     .set_attribute_ns(Some("urn:review"), Some("r"), "status", "done")?;
    /// let item = doc.document_element().ok_or("missing item")?;
    /// assert_eq!(item.attribute_ns(Some("urn:review"), "status").as_deref(), Some("done"));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::CapacityExceeded`] if the storage is full. The attribute
    /// does not change.
    pub fn set_attribute_ns(
        &mut self,
        uri: Option<&str>,
        prefix: Option<&str>,
        local: impl AsRef<str>,
        value: impl AsRef<str>,
    ) -> Result<&mut Self, NodeAccessError> {
        self.set_attribute_ns_node(uri, prefix, local, value)?;
        Ok(self)
    }

    /// Sets an attribute with a namespace, and returns a view of the attribute.
    ///
    /// The method matches an existing attribute by its namespace URI and local name. If one
    /// matches, the method changes its value, replaces its prefix with `prefix`, and keeps its
    /// identity. Otherwise, the method adds the attribute after the existing attributes. The
    /// method does not add a namespace declaration. When the document is written, the writer
    /// declares the bindings that the names need.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::CapacityExceeded`] if the storage is full. The attribute
    /// does not change.
    pub fn set_attribute_ns_node(
        &mut self,
        uri: Option<&str>,
        prefix: Option<&str>,
        local: impl AsRef<str>,
        value: impl AsRef<str>,
    ) -> Result<AttributeMut<'_>, NodeAccessError> {
        let id = self.node.doc.set_attribute_qualified_local(
            self.node.id,
            uri,
            prefix,
            local.as_ref(),
            value.as_ref(),
        )?;
        Ok(AttributeMut::new(NodeMut {
            doc: self.node.doc,
            id,
        }))
    }

    /// Removes the attribute with this local name and no namespace, and returns its handle.
    ///
    /// The method returns `None` if no such attribute exists. It does not match attributes
    /// that have a namespace. The removed attribute becomes detached, and its handle stays
    /// valid.
    pub fn remove_attribute(&mut self, local: impl AsRef<str>) -> Option<AttributeHandle> {
        self.node
            .doc
            .remove_attribute_local(self.node.id, local)
            .map(|id| AttributeHandle::new(self.node.doc.handle_from_index(id)))
    }

    /// Replaces all children of this element with one text node, and returns this view.
    ///
    /// The removed children become detached, and their handles stay valid. To edit the new
    /// text node, use [`set_text_node`](Self::set_text_node).
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::Document;
    ///
    /// let mut doc = Document::new()?;
    /// let mut root = doc.append_element("root")?;
    /// let old = root.append_element("old")?.into_handle();
    /// root.set_text("replacement")?;
    /// let root = root.into_handle();
    /// assert_eq!(doc.resolve_element(root)?.as_node().string_value(), "replacement");
    /// assert!(doc.resolve_element(old)?.as_node().parent().is_none());
    /// doc.edit_element(root)?.append_child(old)?;
    /// assert_eq!(doc.resolve_element(root)?.as_node().child_elements().count(), 1);
    /// # Ok::<(), exemel::dom::NodeAccessError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::CapacityExceeded`] if the storage is full. The children do
    /// not change.
    pub fn set_text(&mut self, text: impl AsRef<str>) -> Result<&mut Self, NodeAccessError> {
        self.set_text_node(text)?;
        Ok(self)
    }

    /// Replaces all children of this element with one text node.
    ///
    /// Returns a [`TextMut`] view of the new text node.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::CapacityExceeded`] if the storage is full. The children do
    /// not change.
    pub fn set_text_node(&mut self, text: impl AsRef<str>) -> Result<TextMut<'_>, NodeAccessError> {
        let id = self.node.doc.set_element_text_local(self.node.id, text)?;
        Ok(TextMut::new(NodeMut {
            doc: self.node.doc,
            id,
        }))
    }

    /// Changes the name of this element.
    ///
    /// `uri` is the namespace URI, `prefix` is the prefix, and `local` is the local name. The
    /// element keeps its identity, attributes, and children.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut doc = Document::parse(StringEventReader::from_str("<item>pen</item>"))?;
    /// let item = doc.document_element().ok_or("missing item")?.handle();
    /// doc.edit_element(item)?.rename(None, None, "product")?;
    /// assert_eq!(doc.to_xml_string()?, "<product>pen</product>");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::CapacityExceeded`] if the name storage is full. The name
    /// does not change.
    pub fn rename(
        &mut self,
        uri: Option<&str>,
        prefix: Option<&str>,
        local: impl AsRef<str>,
    ) -> Result<(), NodeAccessError> {
        self.node
            .doc
            .rename_qualified_local(self.node.id, uri, prefix, local)
    }
}
