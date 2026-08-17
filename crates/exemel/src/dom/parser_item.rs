use crate::stream::ResourceRequest;

/// One step of progress from a parser operation or a [`DocumentFinish`].
///
/// A byte parser or an event parser returns items until the document is complete. Some items
/// are requests that you must answer before you ask for the next item. The last item is
/// [`Complete`](Self::Complete), which holds the document. The type parameter `D` is the type
/// of that document: an editable [`Document`] or a compact [`ReadOnlyDocument`].
///
/// The enum is `#[non_exhaustive]`, so a `match` needs a wildcard arm.
///
/// # Examples
///
/// Load a document with an inclusion, and supply the included XML from memory:
///
/// ```
/// # #[cfg(all(feature = "xinclude", feature = "readwrite-dom"))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::dom::{ByteParser, DocumentOptions, ParserItem, XIncludeOptions};
///
/// let options = DocumentOptions::default().with_xinclude(XIncludeOptions::new());
/// let mut parser = ByteParser::with_options(&options)?;
/// let xml = r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="a.xml"/></r>"#;
/// let mut operation = parser.push(xml)?;
/// while let Some(item) = operation.next_item() {
///     if let ParserItem::Resource(request) = item? {
///         request.unavailable();
///     }
/// }
/// drop(operation);
///
/// let mut operation = parser.finish()?;
/// let doc = loop {
///     match operation.next_item().ok_or("missing document")?? {
///         ParserItem::Include(request) => {
///             assert_eq!(request.href(), "a.xml");
///             request.provide_xml("<a>included</a>")?;
///         }
///         ParserItem::Resource(request) => request.unavailable(),
///         ParserItem::Complete(doc) => break doc,
///         _ => return Err("unexpected item".into()),
///     }
/// };
/// let expected = r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><a>included</a></r>"#;
/// assert_eq!(doc.to_xml_string()?, expected);
/// # Ok(())
/// # }
/// # #[cfg(not(all(feature = "xinclude", feature = "readwrite-dom")))]
/// # fn main() {}
/// ```
///
/// [`DocumentFinish`]: crate::dom::DocumentFinish
#[cfg_attr(feature = "readwrite-dom", doc = "[`Document`]: crate::dom::Document")]
#[cfg_attr(
    not(feature = "readwrite-dom"),
    doc = "[`Document`]: crate#cargo-features"
)]
#[cfg_attr(
    feature = "readonly-dom",
    doc = "[`ReadOnlyDocument`]: crate::dom::ReadOnlyDocument"
)]
#[cfg_attr(
    not(feature = "readonly-dom"),
    doc = "[`ReadOnlyDocument`]: crate#cargo-features"
)]
#[derive(Debug)]
#[must_use]
#[non_exhaustive]
pub enum ParserItem<'a, D> {
    /// A request for an external DTD or an external entity.
    ///
    /// Answer the request before you advance the operation. If you drop the request without an
    /// answer, the session stops with a cancellation error. Only a parser from
    /// `with_resource_requests` returns this item.
    Resource(ResourceRequest<'a>),
    /// A request for the resource of one `XInclude` inclusion.
    ///
    /// This item appears only after the parser accepts the whole main document. Answer the
    /// request before you advance the operation. The request does not borrow the operation, so
    /// an async task can keep it across an `.await`. If you drop the request without an answer,
    /// the next call to `next_item` returns an error.
    #[cfg(feature = "xinclude")]
    Include(super::IncludeRequest<'static>),
    /// The finished document.
    ///
    /// The document does not borrow the operation or the parser. After this item, the
    /// operation returns `None`.
    Complete(D),
}
