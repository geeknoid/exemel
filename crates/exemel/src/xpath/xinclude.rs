use crate::dom::IncludeRequest;
use crate::xpath::try_resolve_xpointer;
use crate::{Error, ErrorCategory, Position, Result};

/// Answers a pending `XInclude` selection request with the `XPath` engine.
///
/// An `XInclude` element with an `xpointer` attribute selects part of the included resource. The
/// document loader then gives you a request with a pending selection. Call this function only when
/// [`IncludeRequest::selection`] returns `Some`. The function evaluates the expression against the
/// holder, the element that contains the included resource. It never loads resources, and it
/// selects only nodes inside the holder.
///
/// An invalid expression or an empty result marks the request as unavailable. Then the loader uses
/// the `xi:fallback` element if there is one. A resource-limit error fails the inclusion without
/// falling back.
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
/// use exemel::dom::{DocumentLoadOptions, DocumentOptions, LoadRequest, XIncludeOptions};
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xpath::resolve_xinclude_selection;
///
/// let options = DocumentLoadOptions::from(
///     DocumentOptions::default().with_xinclude(XIncludeOptions::default()),
/// );
/// let reader = StringEventReader::from_str(
///     r#"<doc xmlns:xi="http://www.w3.org/2001/XInclude">
///          <xi:include href="a.xml" xpointer="xpointer(//wanted)"/>
///        </doc>"#,
/// );
/// let doc = Document::parse_with_options(reader, &options, Some(&mut |request| {
///     let LoadRequest::Include(request) = request else {
///         return Err(exemel::Error::unsupported_feature(exemel::Position::START));
///     };
///     if request.selection().is_some() {
///         resolve_xinclude_selection(request)?;
///     } else {
///         request.provide_xml("<resource><skip/><wanted>yes</wanted></resource>")?;
///     }
///     Ok(())
/// }))?;
/// assert_eq!(doc.root().as_node().string_value().trim(), "yes");
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
///
/// # Errors
///
/// Returns an error in these cases:
///
/// - The request is a resource request, not a selection request.
/// - The parsing session is cancelled.
/// - The selection fails and the `XInclude` element has no fallback.
pub fn resolve_xinclude_selection(request: IncludeRequest<'_>) -> Result<()> {
    let Some(selection) = request.selection() else {
        return request.fail(
            Error::xinclude(Position::START)
                .with_context("XInclude request has no pending selection"),
        );
    };
    match try_resolve_xpointer(selection.holder(), selection.expression()) {
        Ok(Some(nodes)) => request.provide_selection(nodes),
        Err(error) if error.category() == ErrorCategory::ResourceLimit => request.fail(error),
        Ok(None) | Err(_) => request.unavailable(),
    }
}
