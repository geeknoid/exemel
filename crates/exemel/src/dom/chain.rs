//! Iterate forward through linked nodes.

use core::iter::FusedIterator;

use crate::dom::{Document, NodeHandle};

/// Iterates through children, attributes, or namespaces by following `.next` links.
///
/// The public [`NodeRef::children`](crate::dom::NodeRef::children) iterator yields node views
/// rather than handles:
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # {
/// use exemel::dom::Document;
/// let doc = exemel::dom::Document::parse(exemel::stream::adapters::StringEventReader::from_str("<root><a/><b/></root>"))?;
/// let root = doc.document_element().unwrap();
/// assert_eq!(root.as_node().children().count(), 2);
/// # }
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub(crate) struct Chain<'a> {
    doc: &'a Document,
    cur: Option<NodeHandle>,
}

impl<'a> Chain<'a> {
    pub(crate) fn new(doc: &'a Document, start: Option<NodeHandle>) -> Self {
        Chain { doc, cur: start }
    }
}

impl Iterator for Chain<'_> {
    type Item = NodeHandle;
    #[inline]
    fn next(&mut self) -> Option<NodeHandle> {
        let c = self.cur?;
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The chain iterator must advance to terminate.")]
        self.cur = self.doc.next_in_chain(c);
        Some(c)
    }
}

/// The child nodes. See the [`Chain`] example for child traversal.
pub(crate) type Children<'a> = Chain<'a>;
/// The attributes of an element, in insertion order.
#[cfg(any(test, feature = "xinclude"))]
pub(crate) type Attributes<'a> = Chain<'a>;
/// The namespace nodes of an element, in insertion order.
pub(crate) type Namespaces<'a> = Chain<'a>;
/// A sibling/attribute chain terminates once exhausted (fused).
impl FusedIterator for Chain<'_> {}
