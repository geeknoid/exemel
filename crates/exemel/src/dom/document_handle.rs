use core::borrow::Borrow;

use super::NodeHandle;

/// A copyable identifier for the document node of one document.
///
/// The document node is the node at the top of the tree, above the top element. Get this handle
/// from `root_handle` or from `DocumentRef::handle`. Turn it back into a reference with the
/// `resolve_document` method of the original document.
///
/// Copies and store conversions have new identities, so they reject this handle. Use
/// [`Self::as_node`] or `From` to get a [`NodeHandle`].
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
/// let doc = Document::parse(StringEventReader::from_str("<root/>"))?;
/// let handle = doc.root_handle();
/// let root = doc.resolve_document(handle)?;
/// assert_eq!(root.as_node().kind(), NodeKind::Document);
/// assert_eq!(root.handle(), handle);
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DocumentHandle(NodeHandle);

impl DocumentHandle {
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
    /// assert_eq!(doc.root_handle().as_node(), doc.root().as_node().handle());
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

impl From<DocumentHandle> for NodeHandle {
    fn from(handle: DocumentHandle) -> Self {
        handle.as_node()
    }
}

impl Borrow<NodeHandle> for DocumentHandle {
    fn borrow(&self) -> &NodeHandle {
        &self.0
    }
}
