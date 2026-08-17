use core::fmt;

use super::typed_node_muts::mutable_conversions;
use super::{AttributeHandle, AttributeRef, ElementMut, NodeAccessError, NodeMut};

/// An exclusive view of one attribute in an editable [`Document`], used to edit the attribute.
///
/// An attribute belongs to its element, but it is not a child of the element. Get a view from
/// [`ElementMut::set_attribute_node`], [`ElementMut::first_attribute`], or
/// [`NodeMut::into_attribute`]. The view borrows the whole document.
///
/// [`set_value`](Self::set_value) and [`rename`](Self::rename) change the attribute and keep
/// its identity, so its handle stays valid. [`parent`](Self::parent) reborrows the element
/// that owns the attribute. [`into_parent`](Self::into_parent) moves this view to that
/// element. Unlike the other edit views, `AttributeMut` does not dereference to [`NodeMut`].
/// For `NodeMut` methods, call [`as_node_mut`](Self::as_node_mut) or
/// [`into_node`](Self::into_node).
///
/// # Examples
///
/// Change the values of all attributes of an element:
///
/// ```
/// use exemel::dom::Document;
/// use exemel::stream::adapters::StringEventReader;
///
/// let mut doc = Document::parse(StringEventReader::from_str(r#"<size w="10" h="20"/>"#))?;
/// let size = doc.document_element().ok_or("missing size")?.handle();
///
/// let mut edit = doc.edit_element(size)?;
/// let mut attribute = edit.first_attribute().ok_or("no attributes")?;
/// loop {
///     let doubled = attribute.as_ref().value().parse::<u32>()? * 2;
///     attribute.set_value(doubled)?;
///     match attribute.into_next_attribute() {
///         Ok(next) => attribute = next,
///         Err(_) => break,
///     }
/// }
/// assert_eq!(doc.to_xml_string()?, r#"<size w="20" h="40"></size>"#);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// [`Document`]: crate::dom::Document
pub struct AttributeMut<'a> {
    node: NodeMut<'a>,
}

mutable_conversions!(AttributeMut, AttributeRef, into_attribute, as_attribute);

impl fmt::Debug for AttributeMut<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("AttributeMut").field(&self.as_ref()).finish()
    }
}

impl<'a> AttributeMut<'a> {
    /// Returns a view of this attribute's owning element.
    ///
    /// Returns `None` if the attribute is detached.
    pub fn parent(&mut self) -> Option<ElementMut<'_>> {
        self.node.parent().map(ElementMut::new)
    }

    /// Moves this view to the element that owns this attribute.
    ///
    /// # Errors
    ///
    /// Returns the unchanged view as `Err` if the attribute is detached.
    pub fn into_parent(self) -> Result<ElementMut<'a>, Self> {
        self.node
            .into_parent()
            .map(ElementMut::new)
            .map_err(Self::new)
    }

    /// Returns a view of the next attribute on the same element.
    ///
    /// Returns `None` if this is the last attribute.
    pub fn next_attribute(&mut self) -> Option<AttributeMut<'_>> {
        let id = self.node.doc.nodes[self.node.id.get() as usize].next?;
        Some(AttributeMut::new(NodeMut {
            doc: self.node.doc,
            id,
        }))
    }

    /// Moves this view to the next attribute of the same element.
    ///
    /// # Errors
    ///
    /// Returns the unchanged view as `Err` if this is the last attribute.
    pub fn into_next_attribute(mut self) -> Result<Self, Self> {
        match self.node.doc.nodes[self.node.id.get() as usize].next {
            Some(id) => {
                self.node.id = id;
                Ok(self)
            }
            None => Err(self),
        }
    }

    pub(super) fn new(node: NodeMut<'a>) -> Self {
        Self { node }
    }

    /// Returns a read-only reference to this attribute.
    #[must_use]
    pub fn as_ref(&self) -> AttributeRef<'_, super::Document> {
        AttributeRef::new(self.node.as_ref())
    }

    /// Ends this view and returns the handle of its attribute.
    #[must_use]
    pub fn into_handle(self) -> AttributeHandle {
        self.handle()
    }

    /// Returns the handle of this attribute and keeps this view.
    #[must_use]
    pub fn handle(&self) -> AttributeHandle {
        AttributeHandle::new(self.node.handle())
    }

    /// Converts this view into a [`NodeMut`] that works with every node kind.
    #[must_use]
    pub fn into_node(self) -> NodeMut<'a> {
        self.node
    }

    /// Returns a shorter-lived [`NodeMut`] view of this attribute.
    ///
    /// Use it for `NodeMut` methods such as [`NodeMut::detach`].
    pub fn as_node_mut(&mut self) -> NodeMut<'_> {
        self.node.reborrow()
    }

    /// Replaces the value of this attribute with the [`Display`](fmt::Display) text of
    /// `value`.
    ///
    /// The attribute keeps its identity.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::CapacityExceeded`] if the text storage is full. The value
    /// does not change.
    pub fn set_value(&mut self, value: impl fmt::Display) -> Result<(), NodeAccessError> {
        self.node.doc.set_typed_local(self.node.id, value)
    }

    /// Changes the name of this attribute.
    ///
    /// `uri` is the namespace URI, `prefix` is the prefix, and `local` is the local name. The
    /// attribute keeps its identity and value. An element cannot have two attributes with the
    /// same expanded name, so the method fails if another attribute already has the new name.
    /// The expanded name is the namespace URI and the local name. The prefix is not part of it.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut doc = Document::parse(StringEventReader::from_str(r#"<line qty="2"/>"#))?;
    /// let line = doc.document_element().ok_or("missing line")?.handle();
    /// let mut edit = doc.edit_element(line)?;
    /// edit.first_attribute().ok_or("missing qty")?.rename(None, None, "quantity")?;
    /// assert_eq!(doc.to_xml_string()?, r#"<line quantity="2"></line>"#);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// The name does not change if the method fails.
    ///
    /// - [`NodeAccessError::DuplicateAttribute`] if another attribute of the element has the
    ///   same namespace URI and local name. A rename to the current name succeeds.
    /// - [`NodeAccessError::CapacityExceeded`] if the name storage is full.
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
