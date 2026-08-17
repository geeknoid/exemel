use crate::dom::{Document, ElementMut, NodeAccessError, NodeMut};
use crate::stream::adapters::EventReader;

impl Document {
    /// Reads events from `events`, appends their content to the document node, and returns this
    /// document.
    ///
    /// The source can be the events of another document, a stream reader, or your own
    /// [`EventReader`]. The method reads names through the name table of the source. It does not
    /// copy the XML declaration, the DTD ID declarations, or the unparsed-entity metadata of the
    /// source. Namespace declarations in the source add to the bindings in scope.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let source = Document::parse(StringEventReader::from_str("<item>value</item>"))?;
    /// let mut target = Document::new()?;
    /// target.append_element("items")?.append_events(source.events())?;
    /// assert_eq!(target.to_xml_string()?, "<items><item>value</item></items>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the source fails, if the events do not form a document or one element,
    /// or if the document is full. The nodes that the method inserted before the error stay in the
    /// tree.
    pub fn append_events<'input>(
        &mut self,
        events: impl EventReader<'input>,
    ) -> crate::Result<&mut Self> {
        self.root_mut().append_events(events)?;
        Ok(self)
    }

    /// Appends a new element to the document node.
    ///
    /// Returns an [`ElementMut`] to edit the new child, borrowing the document exclusively.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// let mut doc = Document::new()?;
    /// doc.append_element("root")?.set_attribute("id", "1")?;
    /// assert_eq!(doc.to_xml_string()?, r#"<root id="1"></root>"#);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::CapacityExceeded`] if the node or name storage is full. The tree
    /// does not change.
    pub fn append_element(
        &mut self,
        local: impl AsRef<str>,
    ) -> Result<ElementMut<'_>, NodeAccessError> {
        self.append_element_ns(None, None, local)
    }

    /// Appends a new namespaced element to the document node.
    ///
    /// Returns an [`ElementMut`] to edit the new child.
    /// `uri` is the namespace URI, or `None` for no namespace. `prefix` is the prefix to write, or
    /// `None` for no prefix.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// let mut doc = Document::new()?;
    /// doc.append_element_ns(Some("urn:shop"), None, "order")?;
    ///
    /// let order = doc.document_element().ok_or("missing order")?;
    /// assert_eq!(order.namespace_uri(), Some("urn:shop"));
    /// assert_eq!(order.local_name(), "order");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::CapacityExceeded`] if the node or name storage is full. The tree
    /// does not change.
    pub fn append_element_ns(
        &mut self,
        uri: Option<&str>,
        prefix: Option<&str>,
        local: impl AsRef<str>,
    ) -> Result<ElementMut<'_>, NodeAccessError> {
        let id = self
            .root_mut()
            .append_element_ns(uri, prefix, local)?
            .into_node()
            .id;
        Ok(ElementMut::new(NodeMut { doc: self, id }))
    }

    /// Appends a new element under the document node and configures it.
    ///
    /// Returns this document after running the closure on the new element.
    /// The closure gets the new element. It can return the result of its last setter or
    /// `append_element_with` call directly, without a separate `Ok(())`.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// let mut doc = Document::new()?;
    /// doc.append_element_with("book", |book| {
    ///     book.set_attribute("id", "7")?
    ///         .set_attribute("language", "en")?
    ///         .append_element_with("title", |title| title.set_text("Dune"))
    /// })?;
    /// assert_eq!(
    ///     doc.to_xml_string()?,
    ///     r#"<book id="7" language="en"><title>Dune</title></book>"#
    /// );
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a capacity error or the error from the closure. If the closure fails, the new
    /// element and the edits before the failure stay in the tree.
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

    /// Appends a new namespaced element under the document node and configures it.
    ///
    /// Returns this document after running the closure on the new element.
    /// The arguments `uri` and `prefix` work as in [`Self::append_element_ns`]. The closure works
    /// as in [`Self::append_element_with`].
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// let mut doc = Document::new()?;
    /// doc.append_element_ns_with(Some("urn:shop"), Some("s"), "order", |order| {
    ///     order.set_attribute("id", "42")
    /// })?;
    ///
    /// let order = doc.document_element().ok_or("missing order")?;
    /// assert_eq!(order.namespace_uri(), Some("urn:shop"));
    /// assert_eq!(order.display_name(), "s:order");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a capacity error or the error from the closure. If the closure fails, the new
    /// element and the edits before the failure stay in the tree.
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
        self.root_mut()
            .append_element_ns_with(uri, prefix, local, configure)?;
        Ok(self)
    }
}
