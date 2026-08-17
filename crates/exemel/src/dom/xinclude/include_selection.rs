use crate::dom::{Navigator, NodeRef};

/// The input for an `XPointer` selection that the caller evaluates.
///
/// The session supports `XPointer` selection by ID and by child sequence. For a general
/// `XPath` expression, such as `xpointer(//chapter)`, the session gives the work to the caller.
/// It loads the resource, expands the nested inclusions, and then returns a request whose
/// [`IncludeRequest::selection`] is an `IncludeSelection`.
///
/// To answer the request:
///
/// 1. Evaluate the [`expression`](Self::expression) with the [`holder`](Self::holder) as the
///    context node.
/// 2. Keep the handles of the selected nodes, and then end the borrow of the selection.
/// 3. Pass the handles to [`IncludeRequest::provide_selection`].
///
/// The evaluation does not move nodes. If nothing matches, answer with
/// [`IncludeRequest::unavailable`].
///
/// # Examples
///
/// Select the elements by name, instead of a full `XPath` evaluation:
///
/// ```
/// # #[cfg(feature = "readwrite-dom")]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::dom::{Document, NodeRef, XIncludeOptions};
/// use exemel::stream::adapters::StringEventReader;
///
/// let xml = concat!(
///     r#"<book xmlns:xi="http://www.w3.org/2001/XInclude">"#,
///     r#"<xi:include href="all.xml" xpointer="xpointer(//chapter)"/></book>"#,
/// );
/// let mut doc = Document::parse(StringEventReader::from_str(xml))?;
/// let mut session = doc.xinclude_session(&XIncludeOptions::new());
///
/// // The first request asks for the resource.
/// let request = session.next().ok_or("missing request")??;
/// assert!(request.selection().is_none());
/// request.provide_xml("<all><intro/><chapter>One</chapter></all>")?;
///
/// // The second request asks for the selection.
/// let request = session.next().ok_or("missing request")??;
/// let selection = request.selection().ok_or("missing selection")?;
/// assert_eq!(selection.expression(), "//chapter");
/// let nodes: Vec<_> = selection
///     .holder()
///     .descendants()
///     .filter(|node| node.local_name() == Some("chapter"))
///     .map(NodeRef::handle)
///     .collect();
/// request.provide_selection(nodes)?;
/// session.finish()?;
/// assert!(doc.to_xml_string()?.contains("<chapter>One</chapter>"));
/// assert!(!doc.to_xml_string()?.contains("intro"));
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "readwrite-dom"))]
/// # fn main() {}
/// ```
///
/// [`IncludeRequest::selection`]: crate::dom::IncludeRequest::selection
/// [`IncludeRequest::provide_selection`]: crate::dom::IncludeRequest::provide_selection
/// [`IncludeRequest::unavailable`]: crate::dom::IncludeRequest::unavailable
#[derive(Clone, Copy, Debug)]
pub struct IncludeSelection<'a> {
    holder: NodeRef<'a, dyn Navigator>,
    expression: &'a str,
}

impl<'a> IncludeSelection<'a> {
    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(super) fn new(holder: NodeRef<'a, dyn Navigator>, expression: &'a str) -> Self {
        Self { holder, expression }
    }

    /// Returns the temporary container that holds the loaded resource.
    ///
    /// The session expands all nested inclusions in the resource before it returns the
    /// selection. The selected nodes must be descendants of this container. They cannot be the
    /// container itself, attributes, namespace nodes, or nodes from another document.
    #[must_use]
    pub fn holder(self) -> NodeRef<'a, dyn Navigator> {
        self.holder
    }

    /// Returns the expression inside `xpointer(...)`, without the `xpointer(` and `)` parts.
    #[must_use]
    pub fn expression(self) -> &'a str {
        self.expression
    }
}
