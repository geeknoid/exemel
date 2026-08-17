use super::NodeSource;
use crate::NodeKind;

use super::{
    CDataMut, CommentMut, Document, DocumentHandle, DocumentMut, DocumentRef, ElementHandle,
    ElementMut, ElementRef, Events, NodeAccessError, NodeHandle, NodeMut, NodeRef,
    ProcessingInstructionMut, TextMut,
};

impl Document {
    /// Returns a reader of the XML events for the whole document.
    ///
    /// The events start with `StartDocument` and end with `EndDocument`. Names and namespace
    /// bindings in the events borrow the document. See [`Events`] for the details.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<a><b/></a>"))?;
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
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    pub fn events(&self) -> Events<'_, Self> {
        self.root().events()
    }

    /// Returns the [`DocumentRef`] for a [`DocumentHandle`] of this document.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<root>text</root>"))?;
    /// let document_node = doc.resolve_document(doc.root_handle())?;
    /// assert_eq!(document_node.as_node().string_value(), "text");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another document.
    /// Returns [`NodeAccessError::WrongKind`] if the node is not a document node. Only a custom
    /// source that reports a wrong kind can cause this second error.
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

    /// Starts an edit of the document node that a [`DocumentHandle`] identifies.
    ///
    /// The returned [`DocumentMut`] borrows the document exclusively. The main document node is
    /// also available through [`Self::root_mut`]. Use this method for the document node of a tree
    /// that [`Document::append_document`] added.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut doc = Document::new()?;
    /// let other = Document::new()?;
    /// let tree = doc.append_document(&other)?;
    /// doc.edit_document(tree)?.append_element("extra")?;
    /// assert_eq!(doc.resolve_document(tree)?.as_node().children().count(), 1);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another document.
    /// Returns [`NodeAccessError::WrongKind`] if the node is not a document node. Only a custom
    /// source that reports a wrong kind can cause this second error.
    pub fn edit_document(
        &mut self,
        handle: DocumentHandle,
    ) -> Result<DocumentMut<'_>, NodeAccessError> {
        self.edit(handle)?.into_document()
    }

    /// Returns the handle of the first element with an ID attribute that has the value `id`.
    ///
    /// This is [`Self::element_by_id`], but it returns a handle that you can keep while you edit
    /// the document.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = r#"<list><item xml:id="a"/></list>"#;
    /// let mut doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let item = doc.element_by_id_handle("a").ok_or("missing item")?;
    /// doc.edit_element(item)?.set_text("found")?;
    /// assert_eq!(doc.to_xml_string()?, r#"<list><item xml:id="a">found</item></list>"#);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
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
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<!--note--><root/>"))?;
    /// let root = doc.root();
    /// assert_eq!(root.as_node().children().count(), 2);
    /// assert!(root.as_node().parent().is_none());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn root(&self) -> DocumentRef<'_, Self> {
        DocumentRef::new(NodeRef::from_index(self, self.root.storage_index()))
    }

    /// Returns the top element of the document, or `None` if the document has no element.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<catalog><book/></catalog>"))?;
    /// let catalog = doc.document_element().ok_or("missing catalog")?;
    /// assert_eq!(catalog.local_name(), "catalog");
    /// assert!(Document::new()?.document_element().is_none());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn document_element(&self) -> Option<ElementRef<'_, Self>> {
        self.storage_document_element()
            .map(|position| ElementRef::new(NodeRef::from_position(self, position)))
    }

    /// Starts an edit of the document node.
    ///
    /// The returned [`DocumentMut`] borrows the document exclusively. Use it to add or remove the
    /// top element and the nodes outside it.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// let mut doc = Document::new()?;
    /// doc.root_mut().append_element("root")?;
    /// assert_eq!(doc.to_xml_string()?, "<root></root>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    pub fn root_mut(&mut self) -> DocumentMut<'_> {
        let id = self.root.storage_index();
        self.note_edit();
        DocumentMut::new(NodeMut { doc: self, id })
    }

    /// Creates an element that is not in the tree yet, and returns an [`ElementMut`] to edit it.
    ///
    /// The new element has no parent. To create the top element in the tree in one step, use
    /// [`Self::append_element`]. To add the new element to the tree later, keep its handle and pass
    /// it to an `append_child` method.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// let mut doc = Document::new()?;
    /// let root = doc.create_element("root")?.into_handle();
    /// assert!(doc.document_element().is_none());
    ///
    /// doc.root_mut().append_child(root)?;
    /// assert_eq!(doc.document_element().ok_or("missing root")?.handle(), root);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::CapacityExceeded`] if the document has no room for the new node
    /// or its name.
    pub fn create_element(
        &mut self,
        local: impl AsRef<str>,
    ) -> Result<ElementMut<'_>, NodeAccessError> {
        let handle = self.create_element_handle(local)?;
        Ok(ElementMut::new(NodeMut::new(self, handle)))
    }

    /// Creates a detached element in a namespace.
    ///
    /// Returns an [`ElementMut`] to edit the new element.
    /// `uri` is the namespace URI, or `None` for no namespace. `prefix` is the prefix to write, or
    /// `None` for no prefix. The new element has no parent.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// let mut doc = Document::new()?;
    /// let item = doc.create_element_ns(Some("urn:shop"), Some("s"), "item")?.into_handle();
    /// doc.root_mut().append_child(item)?;
    ///
    /// let item = doc.resolve_element(item)?;
    /// assert_eq!(item.namespace_uri(), Some("urn:shop"));
    /// assert_eq!(item.local_name(), "item");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::CapacityExceeded`] if the document has no room for the new node
    /// or its name.
    pub fn create_element_ns(
        &mut self,
        uri: Option<&str>,
        prefix: Option<&str>,
        local: impl AsRef<str>,
    ) -> Result<ElementMut<'_>, NodeAccessError> {
        let handle = self.create_element_ns_handle(uri, prefix, local)?;
        Ok(ElementMut::new(NodeMut::new(self, handle)))
    }

    /// Creates a text node that is not in the tree yet, and returns a [`TextMut`] to edit it.
    ///
    /// Give the text without escapes. The writer escapes characters such as `&` and `<`.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut doc = Document::parse(StringEventReader::from_str("<p/>"))?;
    /// let p = doc.document_element_handle().ok_or("missing p")?;
    /// let text = doc.create_text("fish & chips")?.into_handle();
    /// doc.edit_element(p)?.append_child(text)?;
    /// assert_eq!(doc.to_xml_string()?, "<p>fish &amp; chips</p>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::CapacityExceeded`] if the document has no room for the new node
    /// or its text.
    pub fn create_text(&mut self, text: impl AsRef<str>) -> Result<TextMut<'_>, NodeAccessError> {
        let handle = self.create_text_handle(text)?;
        Ok(TextMut::new(NodeMut::new(self, handle)))
    }

    /// Creates a CDATA section that is not in the tree yet, and returns a [`CDataMut`] to edit it.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut doc = Document::parse(StringEventReader::from_str("<code/>"))?;
    /// let code = doc.document_element_handle().ok_or("missing code")?;
    /// let cdata = doc.create_cdata("a < b")?.into_handle();
    /// doc.edit_element(code)?.append_child(cdata)?;
    /// assert_eq!(doc.to_xml_string()?, "<code><![CDATA[a < b]]></code>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::CapacityExceeded`] if the document has no room for the new node
    /// or its text.
    pub fn create_cdata(&mut self, text: impl AsRef<str>) -> Result<CDataMut<'_>, NodeAccessError> {
        let handle = self.create_cdata_handle(text)?;
        Ok(CDataMut::new(NodeMut::new(self, handle)))
    }

    /// Creates a comment that is not in the tree yet, and returns a [`CommentMut`] to edit it.
    ///
    /// Give the text without the `<!--` and `-->` markers. The method does not check the text. If
    /// the text contains `--`, writing the document later returns an error.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// let mut doc = Document::new()?;
    /// let comment = doc.create_comment(" generated ")?.into_handle();
    /// doc.root_mut().append_child(comment)?;
    /// doc.root_mut().append_element("root")?;
    /// assert_eq!(doc.to_xml_string()?, "<!-- generated --><root></root>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::CapacityExceeded`] if the document has no room for the new node
    /// or its text.
    pub fn create_comment(
        &mut self,
        text: impl AsRef<str>,
    ) -> Result<CommentMut<'_>, NodeAccessError> {
        let handle = self.create_comment_handle(text)?;
        Ok(CommentMut::new(NodeMut::new(self, handle)))
    }

    /// Creates a detached processing instruction.
    ///
    /// Returns a [`ProcessingInstructionMut`] to edit it.
    /// `target` is the name after `<?`, and `data` is the rest of the instruction.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// let mut doc = Document::new()?;
    /// let pi = doc.create_pi("render", "fast")?.into_handle();
    /// doc.root_mut().append_child(pi)?;
    /// doc.root_mut().append_element("root")?;
    /// assert_eq!(doc.to_xml_string()?, "<?render fast?><root></root>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::CapacityExceeded`] if the document has no room for the new node.
    pub fn create_pi(
        &mut self,
        target: impl AsRef<str>,
        data: impl AsRef<str>,
    ) -> Result<ProcessingInstructionMut<'_>, NodeAccessError> {
        let handle = self.create_pi_handle(target, data)?;
        Ok(ProcessingInstructionMut::new(NodeMut::new(self, handle)))
    }

    /// Returns the [`NodeRef`] for a handle of any kind from this document.
    ///
    /// The handle stays valid after edits, also when the node is detached.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut doc = Document::parse(StringEventReader::from_str("<list><item/></list>"))?;
    /// let list = doc.document_element().ok_or("missing list")?;
    /// let item = list.as_node().first_child().ok_or("missing item")?.handle();
    ///
    /// doc.edit(item)?.detach()?;
    /// assert!(doc.resolve(item)?.parent().is_none());
    ///
    /// let copy = doc.clone_deep()?;
    /// assert!(copy.resolve(item).is_err());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another document. A deep
    /// copy of this document is another document.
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
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<root><item>text</item></root>"))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let item = root.as_node().child_elements().next().ok_or("missing item")?.handle();
    /// assert_eq!(doc.resolve_element(item)?.as_node().string_value(), "text");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another document.
    /// Returns [`NodeAccessError::WrongKind`] if the node is not an element. Only a custom source
    /// that reports a wrong kind can cause this second error.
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

    /// Starts an edit of the node that a handle identifies, and returns a [`NodeMut`].
    ///
    /// The [`NodeMut`] borrows the document exclusively. Use [`Self::edit_element`] or another
    /// typed method to get the methods for one kind of node.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut doc = Document::parse(StringEventReader::from_str("<list><a/><b/></list>"))?;
    /// let list = doc.document_element().ok_or("missing list")?;
    /// let a = list.as_node().first_child().ok_or("missing a")?.handle();
    /// doc.edit(a)?.detach()?;
    /// assert_eq!(doc.to_xml_string()?, "<list><b></b></list>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another document.
    pub fn edit(&mut self, handle: impl Into<NodeHandle>) -> Result<NodeMut<'_>, NodeAccessError> {
        let handle = handle.into();
        if !self.contains_handle(handle) {
            return Err(NodeAccessError::InvalidHandle);
        }
        Ok(NodeMut::new(self, handle))
    }

    /// Starts an edit of the element that an [`ElementHandle`] identifies, and returns an
    /// [`ElementMut`].
    ///
    /// The [`ElementMut`] borrows the document exclusively.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut doc = Document::parse(StringEventReader::from_str("<book/>"))?;
    /// let book = doc.document_element_handle().ok_or("missing book")?;
    /// doc.edit_element(book)?.set_attribute("lang", "en")?.set_text("Dune")?;
    /// assert_eq!(doc.to_xml_string()?, r#"<book lang="en">Dune</book>"#);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another document.
    /// Returns [`NodeAccessError::WrongKind`] if the node is not an element. Only a custom source
    /// that reports a wrong kind can cause this second error.
    pub fn edit_element(
        &mut self,
        handle: ElementHandle,
    ) -> Result<ElementMut<'_>, NodeAccessError> {
        self.edit(handle)?.into_element()
    }
}

// A custom navigator can report a different kind for an otherwise valid native handle.
// Typed retention therefore cannot replace validation at a concrete store boundary.
macro_rules! typed_access {
    ($($resolve:ident, $edit:ident, $handle:ident, $view:ident, $mut_view:ident,
       $borrow:ident, $convert:ident, $kind:ident);+ $(;)?) => {
        $(impl Document {
            #[doc = concat!(
                "Returns the [`", stringify!($view), "`](super::", stringify!($view),
                ") for a [`", stringify!($handle), "`](super::", stringify!($handle),
                ") of this document."
            )]
            ///
            /// # Errors
            ///
            /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another
            /// document. Returns [`NodeAccessError::WrongKind`] if the node has another kind. Only
            /// a custom source that reports a wrong kind can cause this second error.
            pub fn $resolve(&self, handle: super::$handle)
                -> Result<super::$view<'_, Self>, NodeAccessError>
            {
                let node = self.resolve(handle)?;
                node.$borrow().ok_or_else(|| NodeAccessError::WrongKind {
                    expected: NodeKind::$kind,
                    actual: node.kind(),
                })
            }

            #[doc = concat!(
                "Starts an edit of the node that a [`", stringify!($handle), "`](super::",
                stringify!($handle), ") identifies, and returns a [`", stringify!($mut_view),
                "`](super::", stringify!($mut_view), ")."
            )]
            ///
            /// The returned value borrows the document exclusively.
            ///
            /// # Errors
            ///
            /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another
            /// document. Returns [`NodeAccessError::WrongKind`] if the node has another kind. Only
            /// a custom source that reports a wrong kind can cause this second error.
            pub fn $edit(&mut self, handle: super::$handle)
                -> Result<super::$mut_view<'_>, NodeAccessError>
            {
                self.edit(handle)?.$convert()
            }
        })+
    };
}

typed_access!(
    resolve_attribute, edit_attribute, AttributeHandle, AttributeRef, AttributeMut,
        as_attribute, into_attribute, Attribute;
    resolve_text, edit_text, TextHandle, TextRef, TextMut, as_text, into_text, Text;
    resolve_cdata, edit_cdata, CDataHandle, CDataRef, CDataMut, as_cdata, into_cdata, CData;
    resolve_comment, edit_comment, CommentHandle, CommentRef, CommentMut,
        as_comment, into_comment, Comment;
    resolve_processing_instruction, edit_processing_instruction, ProcessingInstructionHandle,
        ProcessingInstructionRef, ProcessingInstructionMut,
        as_processing_instruction, into_processing_instruction, ProcessingInstruction;
    resolve_namespace, edit_namespace, NamespaceHandle, NamespaceRef, NamespaceMut,
        as_namespace, into_namespace, Namespace;
    resolve_document_type, edit_document_type, DocumentTypeHandle, DocumentTypeRef,
        DocumentTypeMut, as_document_type, into_document_type, DocumentType;
);
