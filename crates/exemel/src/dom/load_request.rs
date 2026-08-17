use crate::stream::ResourceRequest;

/// A request that a whole-document loader passes to the [`LoadHandler`].
///
/// `parse_with_options` on a document type calls the handler when the input needs an external
/// resource. The handler must answer the request before it returns, and each answer consumes
/// the request. If the handler drops or forgets the request, loading stops with a
/// cancellation error. An explicit `unavailable` answer lets the loader use the fallback that
/// the standard defines. If you pass no handler, the loader answers each request as
/// unavailable.
///
/// The enum is `#[non_exhaustive]`, so a `match` needs a wildcard arm.
///
/// # Examples
///
/// Answer from a table in memory, and report every other resource as unavailable:
///
/// ```
/// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # #[cfg(feature = "readwrite-dom")]
/// use exemel::dom::Document;
/// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
/// # use exemel::dom::ReadOnlyDocument as Document;
/// use std::collections::HashMap;
///
/// use exemel::dom::{DocumentLoadOptions, LoadRequest};
/// use exemel::stream::adapters::StringEventReader;
///
/// let files = HashMap::from([("names.ent", "<!ENTITY who 'world'>")]);
/// let xml = "<!DOCTYPE r SYSTEM 'names.ent'><r>Hello, &who;!</r>";
/// let doc = Document::parse_with_options(
///     StringEventReader::from_str(xml),
///     &DocumentLoadOptions::new(),
///     Some(&mut |request| {
///         match request {
///             LoadRequest::Resource(request) => match files.get(request.system_id()) {
///                 Some(text) => request.provide(text),
///                 None => request.unavailable(),
///             },
///             #[cfg(feature = "xinclude")]
///             LoadRequest::Include(request) => request.unavailable()?,
///             _ => return Err(exemel::Error::unsupported_feature(exemel::Position::START)),
///         }
///         Ok(())
///     }),
/// )?;
/// assert_eq!(doc.root().as_node().string_value(), "Hello, world!");
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
#[derive(Debug)]
#[must_use]
#[non_exhaustive]
pub enum LoadRequest<'a> {
    /// A request for an external DTD or an external entity.
    ///
    /// Answer it with the decoded text of the resource. The text is DTD or entity text, not an
    /// XML document.
    Resource(ResourceRequest<'a>),
    /// A request for the resource of one `XInclude` inclusion.
    ///
    /// Answer it with XML, with text, or with the nodes of a selection that the caller
    /// evaluates.
    #[cfg(feature = "xinclude")]
    Include(super::IncludeRequest<'static>),
}

/// A function that answers the requests of a whole-document loader.
///
/// `parse_with_options` on a document type takes an optional `&mut LoadHandler`. The loader
/// calls it for each [`LoadRequest`], and waits for it to return. The loader borrows the
/// handler only for the call, and the loaded document does not keep it. So the handler can
/// borrow mutable state, and that state does not need to be `Send`. If the handler returns an
/// error, loading stops and returns that error unchanged.
///
/// See [`LoadRequest`] for an example.
pub type LoadHandler<'a> = dyn for<'r> FnMut(LoadRequest<'r>) -> crate::Result<()> + 'a;
