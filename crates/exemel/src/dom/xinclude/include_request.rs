use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crate::dom::{Navigator, NodeHandle};
use crate::stream::adapters::EventReader;
use crate::{Error, Result};

use super::include_details::IncludeDetails;
use super::{IncludeParseMode, IncludeSelection, xi_error};

#[cfg_attr(
    not(any(feature = "readwrite-dom", feature = "readonly-dom")),
    expect(
        dead_code,
        reason = "the inclusion engines that read answers need a document store"
    )
)]
pub(super) enum IncludeContent<'r, 'e> {
    Document(&'r dyn Navigator),
    Events(&'r mut dyn EventReader<'e>),
    Xml { chunk: &'r str, complete: bool },
    Text { chunk: &'r str, complete: bool },
    Selection(Vec<NodeHandle>),
}

#[cfg_attr(
    not(any(feature = "readwrite-dom", feature = "readonly-dom")),
    expect(
        dead_code,
        reason = "the inclusion engines that read answers need a document store"
    )
)]
pub(super) struct IncludeInput<'r, 'e> {
    pub content: IncludeContent<'r, 'e>,
    pub resource_uri: Option<String>,
}

pub(super) type IncludeAnswer<'r, 'e> = Result<Option<IncludeInput<'r, 'e>>>;
pub(super) trait IncludeContinuation: Send {
    fn selection(&self) -> Option<IncludeSelection<'_>> {
        None
    }
    fn answer(self: Box<Self>, answer: IncludeAnswer<'_, '_>) -> Result<()>;
}

#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
struct ResourceContinuation<F>(F);

#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
impl<F> IncludeContinuation for ResourceContinuation<F>
where
    F: for<'r, 'e> FnOnce(IncludeAnswer<'r, 'e>) -> Result<()> + Send,
{
    fn answer(self: Box<Self>, answer: IncludeAnswer<'_, '_>) -> Result<()> {
        (self.0)(answer)
    }
}

/// A request for the content of one `XInclude` inclusion, or for the result of a selection.
///
/// An [`XIncludeSession`] returns these requests. With inclusion loading on, the finish
/// operation of a byte parser or an event parser also returns them. The session does no I/O.
/// The caller loads each resource under its own access rules, and answers the request.
///
/// # Two kinds of requests
///
/// First, call [`selection`](Self::selection):
///
/// - If it returns `Some`, the session already loaded the resource and expanded its nested
///   inclusions. Evaluate the expression against the holder, and answer with
///   [`provide_selection`](Self::provide_selection) or [`unavailable`](Self::unavailable).
/// - If it returns `None`, the request asks for the resource. Read the
///   [`location`](Self::location) and the [`parse_mode`](Self::parse_mode), and load the
///   resource.
///
/// # Answers
///
/// Answer a resource request with one of these methods:
///
/// - [`provide_xml`](Self::provide_xml) or [`provide_text`](Self::provide_text): the whole
///   resource as a string.
/// - [`provide_events`](Self::provide_events): the XML resource as events from a reader.
/// - [`provide`](Self::provide): the XML resource as a parsed document.
/// - [`unavailable`](Self::unavailable): the resource is not available, so the session uses the
///   `xi:fallback` child of the inclusion.
/// - [`fail`](Self::fail): stop the session with an error.
///
/// Each answer consumes the request, and the session processes the input at once.
///
/// # Chunks
///
/// To supply a resource in chunks, send each chunk except the last with
/// [`push_xml`](Self::push_xml) or [`push_text`](Self::push_text). After each of these chunks,
/// the session returns another request for the same inclusion, and
/// [`is_continuation`](Self::is_continuation) returns `true` for it. Continue the same load. Do
/// not open the resource again. Send the last chunk with `provide_xml` or `provide_text`. If
/// the XML in the early chunks is not well-formed, the session can use `xi:fallback` before
/// the last chunk.
///
/// # Lifetime and threads
///
/// If you drop a request without an answer, the next step of the session fails. If the
/// session ended, an answer returns a cancellation error. Requests are `Send`, so an async task
/// can hold a request across `.await`.
///
/// # Examples
///
/// Supply an XML resource in two chunks:
///
/// ```
/// # #[cfg(feature = "readwrite-dom")]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::dom::{Document, XIncludeOptions};
/// use exemel::stream::adapters::StringEventReader;
///
/// let xml = concat!(
///     r#"<order xmlns:xi="http://www.w3.org/2001/XInclude">"#,
///     r#"<xi:include href="items.xml"/></order>"#,
/// );
/// let mut doc = Document::parse(StringEventReader::from_str(xml))?;
/// let mut session = doc.xinclude_session(&XIncludeOptions::new());
///
/// let request = session.next().ok_or("missing request")??;
/// assert!(!request.is_continuation());
/// request.push_xml("<items><item>Te")?;
///
/// let request = session.next().ok_or("missing request")??;
/// assert!(request.is_continuation());
/// assert_eq!(request.href(), "items.xml");
/// request.provide_xml("a</item></items>")?;
///
/// assert!(session.next().is_none());
/// session.finish()?;
/// assert!(doc.to_xml_string()?.contains("<items><item>Tea</item></items>"));
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "readwrite-dom"))]
/// # fn main() {}
/// ```
///
/// Requests cannot be answered twice:
///
/// ```compile_fail,E0382
/// use exemel::dom::IncludeRequest;
/// fn twice(request: IncludeRequest<'_>) {
///     let first = request.unavailable();
///     let second = request.unavailable();
/// }
/// ```
///
/// Requests cannot be cloned:
///
/// ```compile_fail,E0599
/// use exemel::dom::IncludeRequest;
/// fn duplicate(request: IncludeRequest<'_>) {
///     let copy = request.clone();
/// }
/// ```
///
#[cfg_attr(
    feature = "readwrite-dom",
    doc = "[`XIncludeSession`]: crate::dom::XIncludeSession"
)]
#[cfg_attr(
    not(feature = "readwrite-dom"),
    doc = "[`XIncludeSession`]: crate#cargo-features"
)]
#[must_use = "answer the inclusion request before resuming the session"]
pub struct IncludeRequest<'a> {
    details: IncludeDetails,
    partial: bool,
    resource_uri: Option<String>,
    location: String,
    continuation: Box<dyn IncludeContinuation + 'a>,
}

impl fmt::Debug for IncludeRequest<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IncludeRequest")
            .field("location", &self.location())
            .field("parse_mode", &self.parse_mode())
            .field("is_continuation", &self.partial)
            .field("selection", &self.selection())
            .finish_non_exhaustive()
    }
}

#[cfg_attr(
    not(any(feature = "readwrite-dom", feature = "readonly-dom")),
    expect(
        clippy::elidable_lifetime_names,
        reason = "the constructors that name the lifetime need a document store"
    )
)]
impl<'a> IncludeRequest<'a> {
    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(super) fn new(
        details: IncludeDetails,
        partial: bool,
        continuation: impl for<'r, 'e> FnOnce(IncludeAnswer<'r, 'e>) -> Result<()> + Send + 'a,
    ) -> Self {
        Self {
            location: crate::uri::normalize_owned_location(details.resolved_uri()),
            continuation: Box::new(ResourceContinuation(continuation)),
            details,
            partial,
            resource_uri: None,
        }
    }

    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(super) fn selecting(
        details: IncludeDetails,
        context: impl IncludeContinuation + 'a,
    ) -> Self {
        Self {
            location: crate::uri::normalize_owned_location(details.resolved_uri()),
            continuation: Box::new(context),
            details,
            partial: false,
            resource_uri:
                // #[gamma::skip(option.none_to_some, tag = "equivalent", reason = "Dec13 f838121cc5d2: Selection continuations destructure only the selected nodes and ignore resource_uri; callers cannot redirect an already loaded selection.")]
                None,
        }
    }

    /// Returns the selection that the caller must evaluate.
    ///
    /// Returns `None` if the request asks for a resource instead.
    /// The selection borrows the request, so you cannot answer the request while you use the
    /// holder. The holder stays readable until you drop the request, even if the session ends.
    /// An answer after the end of the session still returns a cancellation error. See
    /// [`IncludeSelection`] for an example.
    ///
    /// # Examples
    ///
    /// This code does not compile, because it answers the request while the selection is in use:
    ///
    /// ```compile_fail,E0505
    /// use exemel::dom::IncludeRequest;
    /// fn answer_while_borrowed(request: IncludeRequest<'_>) {
    ///     let selection = request.selection().unwrap();
    ///     request.provide_selection(Vec::new()).unwrap();
    ///     println!("{:?}", selection.holder().kind());
    /// }
    /// ```
    #[must_use]
    pub fn selection(&self) -> Option<IncludeSelection<'_>> {
        self.continuation.selection()
    }

    /// Answers a selection request with the selected nodes of the holder.
    ///
    /// The nodes must be descendants of the holder, and not attributes or namespace nodes.
    /// Keep the handles while you read the holder, and pass them after that borrow ends. The
    /// session checks every handle before it moves any node. See [`IncludeSelection`] for an
    /// example.
    ///
    /// # Errors
    ///
    /// Returns an error if the request asks for a resource, or if the session was cancelled.
    /// If a handle is not valid, the session uses the `xi:fallback` child. If there is no
    /// fallback, this method returns an error.
    pub fn provide_selection(self, nodes: impl IntoIterator<Item = NodeHandle>) -> Result<()> {
        self.provide_content(IncludeContent::Selection(nodes.into_iter().collect()))
    }

    /// Returns the URI of the resource, resolved against the base URI of the inclusion.
    ///
    /// The document controls `xml:base`, so it can change the scheme, the host, or the path.
    /// Apply your access rules to this location, not only to [`href`](Self::href). The location
    /// is in a normal form:
    ///
    /// - The scheme and the host are lowercase.
    /// - Percent escapes of unreserved characters, such as `%7E` for `~`, are decoded.
    /// - Other percent escapes use uppercase hex digits.
    /// - The user information and the port stay as written.
    ///
    /// If the base URI is not known, the location is the `href` value in normal form.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::{Document, XIncludeOptions};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = concat!(
    ///     r#"<doc xmlns:xi="http://www.w3.org/2001/XInclude">"#,
    ///     r#"<xi:include href="../parts/%7eintro.xml"/></doc>"#,
    /// );
    /// let mut doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let mut session = doc.xinclude_session(&XIncludeOptions::new());
    /// session.set_base_uri("HTTPS://Example.TEST/docs/main.xml")?;
    /// let request = session.next().ok_or("missing request")??;
    /// assert_eq!(request.href(), "../parts/%7eintro.xml");
    /// assert_eq!(request.location(), "https://example.test/parts/~intro.xml");
    /// request.provide_xml("<intro/>")?;
    /// session.finish()?;
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn location(&self) -> &str {
        &self.location
    }

    /// Returns the `href` attribute as written in the document.
    #[must_use]
    pub fn href(&self) -> &str {
        &self.details.href
    }

    /// Returns the base URI at the inclusion, or `None` if it is not known.
    #[must_use]
    pub fn base_uri(&self) -> Option<&str> {
        self.details.base_uri.as_deref()
    }

    /// Returns the form in which you must supply the resource: XML or text.
    #[must_use]
    pub fn parse_mode(&self) -> IncludeParseMode {
        self.details.parse
    }

    /// Returns the expression that selects part of the resource, or `None` if there is none.
    ///
    /// The value comes from the `xpointer` attribute. If that attribute is missing, the value
    /// comes from the `fragid` attribute.
    #[must_use]
    pub fn xpointer(&self) -> Option<&str> {
        self.details.xpointer.as_deref()
    }

    /// Returns the `accept` attribute, or `None` if it is missing.
    ///
    /// If you load the resource over HTTP, you can send this value as the `Accept` header.
    #[must_use]
    pub fn accept(&self) -> Option<&str> {
        self.details.accept.as_deref()
    }

    /// Returns the `accept-language` attribute, or `None` if it is missing.
    ///
    /// If you load the resource over HTTP, you can send this value as the `Accept-Language`
    /// header.
    #[must_use]
    pub fn accept_language(&self) -> Option<&str> {
        self.details.accept_language.as_deref()
    }

    /// Returns `true` if this request asks for the next chunk of a resource.
    ///
    /// The session returns such a request after [`push_xml`](Self::push_xml) or
    /// [`push_text`](Self::push_text). Continue the same load, and do not open the resource
    /// again.
    #[must_use]
    // #[gamma::skip(fn_value.bool_false, tag="outofmem", reason="Dec10 2dae53e96bb5 makes callers reopen partial resources indefinitely.")]
    pub fn is_continuation(&self) -> bool {
        self.partial
    }

    /// Sets the final URI of an XML resource, for example after an HTTP redirect.
    ///
    /// Relative references inside the resource resolve against this URI, for example the
    /// `href` of a nested inclusion. Later chunks of the same resource keep this URI. If you
    /// pass an owned `String`, the request takes it without a copy.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::{Document, XIncludeOptions};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// const XI: &str = "http://www.w3.org/2001/XInclude";
    /// let xml = format!(r#"<doc xmlns:xi="{XI}"><xi:include href="a.xml"/></doc>"#);
    /// let mut doc = Document::parse(StringEventReader::from_str(&xml))?;
    /// let mut session = doc.xinclude_session(&XIncludeOptions::new());
    /// session.set_base_uri("https://example.test/main.xml")?;
    ///
    /// let mut request = session.next().ok_or("missing request")??;
    /// assert_eq!(request.location(), "https://example.test/a.xml");
    /// // The server sent the resource from another folder.
    /// request.set_resource_uri("https://cdn.example.test/v2/a.xml")?;
    /// request.provide_xml(format!(r#"<a xmlns:xi="{XI}"><xi:include href="b.xml"/></a>"#))?;
    ///
    /// let request = session.next().ok_or("missing request")??;
    /// assert_eq!(request.location(), "https://cdn.example.test/v2/b.xml");
    /// request.provide_xml("<b/>")?;
    /// session.finish()?;
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the request asks for text or for a selection.
    pub fn set_resource_uri(&mut self, uri: impl Into<String>) -> Result<()> {
        if self.parse_mode() != IncludeParseMode::Xml || self.selection().is_some() {
            return Err(xi_error(
                "only XML resource requests accept a resource base URI",
            ));
        }
        self.resource_uri = Some(uri.into());
        Ok(())
    }

    /// Answers the request with an XML resource that is already a parsed document.
    ///
    /// Any type that implements [`Navigator`] works, for example a `Document`. The session copies
    /// the content before this method returns.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::{Document, XIncludeOptions};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let part = Document::parse(StringEventReader::from_str("<part>Saved</part>"))?;
    /// let xml = r#"<doc xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="p"/></doc>"#;
    /// let mut doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let mut session = doc.xinclude_session(&XIncludeOptions::new());
    /// session.next().ok_or("missing request")??.provide(&part)?;
    /// session.finish()?;
    /// assert_eq!(doc.root().as_node().string_value(), "Saved");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the request does not ask for XML, if the session was cancelled, or
    /// if the inclusion fails with a fatal error.
    pub fn provide(self, doc: &(impl Navigator + ?Sized)) -> Result<()> {
        self.provide_content(IncludeContent::Document(doc.as_navigator()))
    }

    /// Answers the request with the events of a whole XML resource.
    ///
    /// The session reads all events from `reader` before this method returns.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::{Document, XIncludeOptions};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = r#"<doc xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="p"/></doc>"#;
    /// let mut doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let mut session = doc.xinclude_session(&XIncludeOptions::new());
    /// let request = session.next().ok_or("missing request")??;
    /// request.provide_events(&mut StringEventReader::from_str("<part>Read</part>"))?;
    /// session.finish()?;
    /// assert_eq!(doc.root().as_node().string_value(), "Read");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the request does not ask for XML, or if the inclusion fails with a
    /// fatal error. If the events are not well-formed XML, the session uses the `xi:fallback`
    /// child, if there is one.
    pub fn provide_events(self, reader: &mut dyn EventReader<'_>) -> Result<()> {
        self.provide_content(IncludeContent::Events(reader))
    }

    /// Answers the request with a whole XML resource, or with the last chunk of a resource.
    ///
    /// Use it for the last chunk after one or more calls to [`push_xml`](Self::push_xml). See
    /// [`XIncludeSession`] for an example.
    ///
    /// # Errors
    ///
    /// Returns an error if the request does not ask for XML, if the session was cancelled, or
    /// if the inclusion fails with a fatal error. If the XML is not well-formed, the session
    /// uses the `xi:fallback` child. If there is no fallback, this method returns the parse
    /// error.
    ///
    #[cfg_attr(
        feature = "readwrite-dom",
        doc = "[`XIncludeSession`]: crate::dom::XIncludeSession"
    )]
    #[cfg_attr(
        not(feature = "readwrite-dom"),
        doc = "[`XIncludeSession`]: crate#cargo-features"
    )]
    pub fn provide_xml(self, xml: impl AsRef<str>) -> Result<()> {
        self.provide_content(IncludeContent::Xml {
            chunk: xml.as_ref(),
            complete: true,
        })
    }

    /// Answers the request with a whole text resource, or with the last chunk of a resource.
    ///
    /// Use it for the last chunk after one or more calls to [`push_text`](Self::push_text). See
    /// [`IncludeParseMode`] for an example.
    ///
    /// # Errors
    ///
    /// Returns an error if the request does not ask for text, if the session was cancelled, or
    /// if the inclusion fails with a fatal error. A character that XML does not allow in the
    /// version of the including document is a fatal error.
    pub fn provide_text(self, text: impl AsRef<str>) -> Result<()> {
        self.provide_content(IncludeContent::Text {
            chunk: text.as_ref(),
            complete: true,
        })
    }

    /// Sends one chunk of an XML resource, when more chunks follow.
    ///
    /// The session then returns a continuation request for the same inclusion. Answer it with
    /// the next chunk. Send the last chunk with [`provide_xml`](Self::provide_xml). See the
    /// type documentation for an example.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`provide_xml`](Self::provide_xml).
    pub fn push_xml(self, chunk: impl AsRef<str>) -> Result<()> {
        self.provide_content(IncludeContent::Xml {
            chunk: chunk.as_ref(),
            complete: false,
        })
    }

    /// Sends one chunk of a text resource, when more chunks follow.
    ///
    /// The session then returns a continuation request for the same inclusion. Answer it with
    /// the next chunk. Send the last chunk with [`provide_text`](Self::provide_text).
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`provide_text`](Self::provide_text).
    pub fn push_text(self, chunk: impl AsRef<str>) -> Result<()> {
        self.provide_content(IncludeContent::Text {
            chunk: chunk.as_ref(),
            complete: false,
        })
    }

    /// Reports that the resource or the selection is not available.
    ///
    /// The session then uses the `xi:fallback` child of the inclusion. See [`XIncludeSession`]
    /// for an example.
    ///
    /// # Errors
    ///
    /// Returns an error if the inclusion has no `xi:fallback` child, or if the session was
    /// cancelled.
    ///
    #[cfg_attr(
        feature = "readwrite-dom",
        doc = "[`XIncludeSession`]: crate::dom::XIncludeSession"
    )]
    #[cfg_attr(
        not(feature = "readwrite-dom"),
        doc = "[`XIncludeSession`]: crate#cargo-features"
    )]
    pub fn unavailable(self) -> Result<()> {
        self.continuation.answer(Ok(None))
    }

    /// Stops the session with an error from your application.
    ///
    /// This answer does not use `xi:fallback`. The session keeps `error` and returns it at its
    /// next step. If a missing resource can use the fallback, use
    /// [`unavailable`](Self::unavailable) instead.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::{Document, XIncludeOptions};
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::{Error, Position};
    ///
    /// let xml = r#"<doc xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="p"/></doc>"#;
    /// let mut doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let mut session = doc.xinclude_session(&XIncludeOptions::new());
    /// let request = session.next().ok_or("missing request")??;
    /// let denied = Error::xinclude(Position::START).with_context("access denied");
    /// assert_eq!(request.fail(denied.clone()), Err(denied.clone()));
    /// assert_eq!(session.finish(), Err(denied));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns `error` unchanged. If the session already ended, returns a cancellation error
    /// instead.
    pub fn fail(self, error: Error) -> Result<()> {
        self.continuation.answer(Err(error))
    }

    fn provide_content(self, content: IncludeContent<'_, '_>) -> Result<()> {
        self.continuation.answer(Ok(Some(IncludeInput {
            content,
            resource_uri: self.resource_uri,
        })))
    }
}
