use core::borrow::Borrow;

use super::NodeHandle;

/// A copyable identifier for one element in one document.
///
/// It works like [`NodeHandle`], but it can only identify an element. Get it from
/// [`ElementRef::handle`], or from `ElementMut::handle` with `readwrite-dom`. Turn it back into an
/// [`ElementRef`] with the `resolve_element` method of the original document. With `Document`,
/// `Document::edit_element` turns it into an editable view.
///
/// The handle stays valid after edits. Copies and store conversions of a document have new
/// identities, so they reject this handle. Use [`Self::as_node`] or `From` to get a
/// [`NodeHandle`]. The type implements `Borrow<NodeHandle>`, so it can look up a map keyed by
/// `NodeHandle`.
///
/// [`ElementRef`]: super::ElementRef
/// [`ElementRef::handle`]: super::ElementRef::handle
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
/// let doc = Document::parse(StringEventReader::from_str("<list><item>1</item></list>"))?;
/// let list = doc.document_element().ok_or("missing list")?;
/// let item = list.as_node().child_elements().next().ok_or("missing item")?.handle();
///
/// let resolved = doc.resolve_element(item)?;
/// assert_eq!(resolved.local_name(), "item");
/// assert_eq!(resolved.as_node().string_value(), "1");
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ElementHandle(NodeHandle);

impl ElementHandle {
    pub(crate) fn new(handle: NodeHandle) -> Self {
        Self(handle)
    }

    /// Returns this handle as a [`NodeHandle`] for the same node.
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
    /// let doc = Document::parse(StringEventReader::from_str("<root/>"))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// assert_eq!(root.handle().as_node(), root.as_node().handle());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn as_node(self) -> NodeHandle {
        self.0
    }
}

impl From<ElementHandle> for NodeHandle {
    fn from(handle: ElementHandle) -> Self {
        handle.as_node()
    }
}

impl Borrow<NodeHandle> for ElementHandle {
    fn borrow(&self) -> &NodeHandle {
        &self.0
    }
}
