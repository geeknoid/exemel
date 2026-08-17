use crate::Result;
use crate::dom::{Navigator, NodeHandle, NodeRef};
use crate::xpath::{Value, XPath};
use alloc::vec::Vec;

/// Compiles `expr` and evaluates it once, with the document element as the context node.
///
/// If the document has no document element, the context node is the document root. So relative
/// paths and `"."` start at the document element. This is different from [`XPath::evaluate`] with
/// `doc.root().as_node()`, which starts at the document root. Absolute paths start at the root in
/// both cases. Use a compiled [`XPath`] when you reuse the expression, choose the context node, or
/// need a [`Context`](super::Context).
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
/// use exemel::xpath::evaluate;
///
/// let doc = Document::parse(StringEventReader::from_str(
///     "<books><book>Dune</book><book>Emma</book></books>",
/// ))?;
///
/// // An absolute path starts at the document root.
/// assert_eq!(evaluate(&doc, "string(/books/book)")?.into_string(&doc), "Dune");
///
/// // A relative path starts at the document element, `books`.
/// assert_eq!(evaluate(&doc, "count(book)")?.to_number(&doc), 2.0);
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
///
/// # Errors
///
/// Returns an error if the expression is malformed or if evaluation fails. Evaluation fails, for
/// example, for an unbound variable, an unknown function, an invalid function argument, or an
/// evaluation limit.
pub fn evaluate(doc: &(impl Navigator + ?Sized), expr: impl AsRef<str>) -> Result<Value> {
    let xp = XPath::compile(expr)?;
    let root = doc.root();
    let context = root
        .child_elements()
        .next()
        .map_or(root, crate::dom::ElementRef::as_node);
    xp.evaluate(context)
}

/// Selects nodes inside `holder` with an `XPointer` `xpointer()` expression, and returns `None` on failure.
///
/// Give the `XPath` expression inside `xpointer(...)`, without the wrapper. The holder is the
/// element that contains an included resource. Evaluation starts at the holder. The result keeps
/// only the holder and its descendants, even for absolute paths and `//`. This filter applies to
/// the result, and evaluation can still visit other nodes.
///
/// The function returns `None` for an error, for a result that is not a node-set, and for an empty
/// selection. An `XInclude` processor can then report the resource as unavailable, so the fallback
/// runs. To tell errors apart from empty selections, use [`try_resolve_xpointer`]. To reuse one
/// expression, compile it once and call [`XPath::resolve_xpointer`]. With the `xinclude` feature,
/// `exemel::xpath::resolve_xinclude_selection` answers an `XInclude` selection request for you.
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
/// use exemel::xpath::resolve_xpointer;
///
/// let doc = Document::parse(StringEventReader::from_str(
///     "<resource><chapter id='one'/><chapter id='two'/></resource>",
/// ))?;
/// let holder = doc.document_element().ok_or("missing resource")?.as_node();
///
/// let two = resolve_xpointer(holder, "chapter[@id='two']").ok_or("no match")?;
/// assert_eq!(two.len(), 1);
/// assert!(resolve_xpointer(holder, "chapter[@id='three']").is_none());
/// assert!(resolve_xpointer(holder, "chapter[").is_none());
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
///
/// A callback type that takes `&str` needs a closure with an explicit type:
///
/// ```
/// use exemel::dom::{Navigator, NodeHandle, NodeRef};
/// use exemel::xpath::resolve_xpointer;
///
/// let select: fn(NodeRef<'_, dyn Navigator>, &str) -> Option<Vec<NodeHandle>> =
///     |holder, expression| resolve_xpointer(holder, expression);
/// ```
#[must_use]
pub fn resolve_xpointer(
    holder: NodeRef<'_, impl Navigator + ?Sized>,
    expr: impl AsRef<str>,
) -> Option<Vec<NodeHandle>> {
    try_resolve_xpointer(holder, expr).ok().flatten()
}

/// Selects nodes inside `holder` with an `XPointer` `xpointer()` expression, and keeps errors.
///
/// This function works like [`resolve_xpointer`], but it returns errors. It returns `Ok(None)`
/// when no selected node is the holder or one of its descendants. To reuse an expression or bind
/// namespace prefixes, use [`XPath::try_resolve_xpointer`] or [`XPath::try_resolve_xpointer_with`].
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
/// use exemel::xpath::try_resolve_xpointer;
///
/// let doc = Document::parse(StringEventReader::from_str("<resource><chapter/></resource>"))?;
/// let holder = doc.document_element().ok_or("missing resource")?.as_node();
///
/// let chapters = try_resolve_xpointer(holder, "chapter")?.ok_or("no match")?;
/// assert_eq!(chapters.len(), 1);
/// assert!(try_resolve_xpointer(holder, "missing")?.is_none());
///
/// // A number is not a node-set.
/// assert!(try_resolve_xpointer(holder, "42").is_err());
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
///
/// # Errors
///
/// Returns an error if the expression is malformed, if evaluation fails, or if the result is not a
/// node-set.
pub fn try_resolve_xpointer(
    holder: NodeRef<'_, impl Navigator + ?Sized>,
    expr: impl AsRef<str>,
) -> Result<Option<Vec<NodeHandle>>> {
    XPath::compile(expr)?.try_resolve_xpointer(holder)
}
