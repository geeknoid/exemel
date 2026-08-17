use super::{ElementRef, Navigator, NodeAccessError, NodeHandle, NodeRef};
use crate::dom::NodeSource;

/// Node lookups that keep the concrete source type of a navigator.
///
/// Every [`Navigator`] implements this trait, and `dyn Navigator` does too. The references that
/// it returns use the source type itself, not `dyn Navigator`. So generic code reads
/// descendants, attributes, children, and namespaces without dynamic dispatch.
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
/// use exemel::dom::{Navigator, NavigatorExt};
/// use exemel::stream::adapters::StringEventReader;
///
/// fn summarize<N: Navigator + ?Sized>(source: &N) -> Option<(usize, usize, usize, usize)> {
///     let shelf = source.document_element()?;
///     let book = source.element_by_id("b1")?;
///     let same_book = source.node(book.as_node().handle()).ok()?.as_element()?;
///     Some((
///         shelf.as_node().descendants().count(),
///         same_book.attributes().count(),
///         shelf.as_node().child_elements().filter(|child| child.local_name() == "book").count(),
///         shelf.namespaces_in_scope().count(),
///     ))
/// }
///
/// let doc = Document::parse(StringEventReader::from_str(
///     r#"<shelf xmlns:m="urn:maps"><book xml:id="b1" lang="en"/><book/><m:map/></shelf>"#,
/// ))?;
/// // Three descendants, two attributes on the first book, two books, and the `m` and `xml`
/// // namespaces in scope.
/// assert_eq!(summarize(&doc), Some((3, 2, 2, 2)));
/// assert_eq!(summarize(doc.as_navigator()), Some((3, 2, 2, 2)));
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
pub trait NavigatorExt: Navigator {
    /// Returns a reference to the node that `handle` identifies.
    ///
    /// The reference keeps the concrete source type. [`Navigator::resolve`] returns a
    /// reference to `dyn Navigator` instead.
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
    /// use exemel::dom::NavigatorExt;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<root><item/></root>"))?;
    /// let root = NavigatorExt::document_element(&doc).ok_or("missing root")?;
    /// let item = root.as_node().child_elements().next().ok_or("missing item")?.as_node().handle();
    /// assert_eq!(doc.node(item)?.local_name(), Some("item"));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] for a handle from another source or from a
    /// copy, or for a node outside this source.
    fn node(&self, handle: NodeHandle) -> Result<NodeRef<'_, Self>, NodeAccessError> {
        NodeRef::resolve(self, handle)
    }

    /// Returns the top element of the document.
    ///
    /// Returns `None` when the document has no element, for example a new empty document.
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
    /// use exemel::dom::{Navigator, NavigatorExt};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<!-- intro --><root/>"))?;
    /// let source: &dyn Navigator = &doc;
    /// let root = source.document_element().ok_or("missing root")?;
    /// assert_eq!(root.local_name(), "root");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    fn document_element(&self) -> Option<ElementRef<'_, Self>> {
        self.storage_document_element()
            .and_then(|position| NodeRef::from_position(self, position).as_element())
    }

    /// Returns the first element with an ID attribute whose value is `id`.
    ///
    /// The source decides which attributes are IDs. Both stores use `xml:id`, DTD ID
    /// declarations, and names that `Document::declare_id_attribute` adds.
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
    /// use exemel::dom::{Navigator, NavigatorExt};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str(
    ///     r#"<list><item xml:id="a"/><item xml:id="b"/></list>"#,
    /// ))?;
    /// let source: &dyn Navigator = &doc;
    /// let item = source.element_by_id("b").ok_or("missing b")?;
    /// assert_eq!(item.attribute("id"), None);
    /// let xml_ns = Some("http://www.w3.org/XML/1998/namespace");
    /// assert_eq!(item.attribute_ns(xml_ns, "id").as_deref(), Some("b"));
    /// assert!(source.element_by_id("c").is_none());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    fn element_by_id(&self, id: &str) -> Option<ElementRef<'_, Self>> {
        self.storage_element_by_id(id)
            .and_then(|position| NodeRef::from_position(self, position).as_element())
    }
}
impl<T: Navigator + ?Sized> NavigatorExt for T {}
