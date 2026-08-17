use super::{
    DocumentHandle, DocumentRef, ElementHandle, ElementRef, Events, NodeAccessError, NodeHandle,
    NodeRef, NodeSource, ReadOnlyDocument,
};
use crate::NodeKind;

impl ReadOnlyDocument {
    /// Returns the [`DocumentRef`] for a [`DocumentHandle`] of this document.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readonly-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<root>text</root>"))?;
    /// let document_node = doc.resolve_document(doc.root_handle())?;
    /// assert_eq!(document_node.as_node().string_value(), "text");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readonly-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another document.
    /// Returns [`NodeAccessError::WrongKind`] if the node is not a document node.
    pub fn resolve_document(
        &self,
        handle: DocumentHandle,
    ) -> Result<DocumentRef<'_, Self>, NodeAccessError> {
        let node = self.resolve(handle)?;
        node.as_document()
            .ok_or_else(|| NodeAccessError::WrongKind {
                expected: NodeKind::Document,
                actual: node.kind(),
            })
    }

    /// Returns the handle of the first element with an ID attribute that has the value `id`.
    ///
    /// This is [`Self::element_by_id`], but it returns a handle instead of a reference.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readonly-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = r#"<list><item xml:id="a"/></list>"#;
    /// let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml))?;
    /// let item = doc.element_by_id_handle("a").ok_or("missing item")?;
    /// assert_eq!(doc.resolve_element(item)?.local_name(), "item");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readonly-dom"))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn element_by_id_handle(&self, id: impl AsRef<str>) -> Option<ElementHandle> {
        self.element_by_id(id).map(ElementRef::handle)
    }

    /// Returns the document node, the top of the tree.
    ///
    /// The document node is the parent of the top element and of the comments and processing
    /// instructions outside it. Use [`Self::document_element`] to get the top element.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readonly-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<!--note--><root/>"))?;
    /// let root = doc.root();
    /// assert_eq!(root.as_node().children().count(), 2);
    /// assert!(root.as_node().parent().is_none());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readonly-dom"))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn root(&self) -> DocumentRef<'_, Self> {
        DocumentRef::new(NodeRef::from_position(self, self.storage_root()))
    }

    /// Returns a reader of the XML events for the whole document.
    ///
    /// The events start with `StartDocument` and end with `EndDocument`. See [`Events`] for the
    /// details.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readonly-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<a><b/></a>"))?;
    /// let mut events = doc.events();
    /// let mut count = 0;
    /// while let Some(event) = events.next() {
    ///     event?;
    ///     count += 1;
    /// }
    /// // StartDocument, <a>, <b>, </b>, </a>, EndDocument
    /// assert_eq!(count, 6);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readonly-dom"))]
    /// # fn main() {}
    /// ```
    pub fn events(&self) -> Events<'_, Self> {
        self.root().events()
    }

    /// Returns the top element of the document, or `None` if the document has no element.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readonly-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = "<catalog><book/></catalog>";
    /// let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml))?;
    /// let catalog = doc.document_element().ok_or("missing catalog")?;
    /// assert_eq!(catalog.local_name(), "catalog");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readonly-dom"))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn document_element(&self) -> Option<ElementRef<'_, Self>> {
        self.storage_document_element()
            .map(|position| ElementRef::new(NodeRef::from_position(self, position)))
    }

    /// Returns the [`NodeRef`] for a handle of any kind from this document.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readonly-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<list><item/></list>"))?;
    /// let list = doc.document_element().ok_or("missing list")?;
    /// let item = list.as_node().first_child().ok_or("missing item")?.handle();
    /// assert_eq!(doc.resolve(item)?.local_name(), Some("item"));
    ///
    /// let copy = ReadOnlyDocument::from_document(&doc)?;
    /// assert!(copy.resolve(item).is_err());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readonly-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another document. A copy
    /// or a conversion of a document is another document.
    pub fn resolve(
        &self,
        handle: impl Into<NodeHandle>,
    ) -> Result<NodeRef<'_, Self>, NodeAccessError> {
        let handle = handle.into();
        if !self.contains_handle(handle) {
            return Err(NodeAccessError::InvalidHandle);
        }
        Ok(NodeRef::from_index(self, handle.storage_index()))
    }

    /// Returns the [`ElementRef`] for an [`ElementHandle`] of this document.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readonly-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = "<root><item>text</item></root>";
    /// let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let item = root.as_node().child_elements().next().ok_or("missing item")?.handle();
    /// assert_eq!(doc.resolve_element(item)?.as_node().string_value(), "text");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readonly-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another document.
    /// Returns [`NodeAccessError::WrongKind`] if the node is not an element.
    pub fn resolve_element(
        &self,
        handle: ElementHandle,
    ) -> Result<ElementRef<'_, Self>, NodeAccessError> {
        let node = self.resolve(handle)?;
        node.as_element().ok_or_else(|| NodeAccessError::WrongKind {
            expected: NodeKind::Element,
            actual: node.kind(),
        })
    }
}

macro_rules! typed_resolve {
    ($($resolve:ident, $handle:ident, $view:ident, $borrow:ident, $kind:ident);+ $(;)?) => {
        $(impl ReadOnlyDocument {
            #[doc = concat!(
                "Returns the [`", stringify!($view), "`](super::", stringify!($view),
                ") for a [`", stringify!($handle), "`](super::", stringify!($handle),
                ") of this document."
            )]
            ///
            /// # Errors
            ///
            /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another
            /// document. Returns [`NodeAccessError::WrongKind`] if the node has another kind.
            pub fn $resolve(&self, handle: super::$handle)
                -> Result<super::$view<'_, Self>, NodeAccessError>
            {
                let node = self.resolve(handle)?;
                node.$borrow().ok_or_else(|| NodeAccessError::WrongKind {
                    expected: NodeKind::$kind,
                    actual: node.kind(),
                })
            }
        })+
    };
}

typed_resolve!(
    resolve_attribute, AttributeHandle, AttributeRef, as_attribute, Attribute;
    resolve_text, TextHandle, TextRef, as_text, Text;
    resolve_cdata, CDataHandle, CDataRef, as_cdata, CData;
    resolve_comment, CommentHandle, CommentRef, as_comment, Comment;
    resolve_processing_instruction, ProcessingInstructionHandle, ProcessingInstructionRef,
        as_processing_instruction, ProcessingInstruction;
    resolve_namespace, NamespaceHandle, NamespaceRef, as_namespace, Namespace;
    resolve_document_type, DocumentTypeHandle, DocumentTypeRef, as_document_type,
        DocumentType;
);
