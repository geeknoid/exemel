//! Caller-owned external-resource loading.

use alloc::boxed::Box;

use super::PushReader;
use crate::{Error, Result};

/// A request from a reader for the text of an external DTD subset or external entity.
///
/// The reader never loads a resource on its own. It returns this request instead, and waits for
/// the caller to answer it. Answer the request with exactly one of these methods:
///
/// - [`provide`](Self::provide) gives the decoded text of the resource.
/// - [`unavailable`](Self::unavailable) lets the reader continue without the resource.
/// - [`fail`](Self::fail) stops the read with your error.
///
/// Each method takes the request by value, so a request gets one answer only. The request
/// borrows its operation, so the answer cannot go to a different request. If you drop or forget
/// a request without an answer, the reader stops with a
/// [`Cancelled`](crate::ErrorCategory::Cancelled) error.
///
/// The identifiers come from the document. Treat them as untrusted input. The caller must
/// decide which resources to load and must limit their size.
///
/// # Examples
///
/// Load only resources from an allow list:
///
/// ```
/// use exemel::model::EventKind;
/// use exemel::stream::{ByteReader, ReaderItem, ReaderOptions};
///
/// let xml = r#"<!DOCTYPE note SYSTEM "note.dtd"><note>&greeting;, &name;</note>"#;
/// let mut reader = ByteReader::with_resource_requests(&ReaderOptions::default());
/// let mut operation = reader.push(xml)?;
/// let mut text = String::new();
/// while let Some(item) = operation.next_item() {
///     match item? {
///         ReaderItem::Resource(request) => match request.system_id() {
///             "note.dtd" => request.provide(r#"<!ENTITY greeting "Hello"><!ENTITY name "Ann">"#),
///             _ => request.unavailable(),
///         },
///         ReaderItem::Event(event) => {
///             if let EventKind::Text(part) = event.kind() {
///                 text.push_str(part);
///             }
///         }
///     }
/// }
/// assert_eq!(text, "Hello, Ann");
/// # Ok::<(), exemel::Error>(())
/// ```
///
/// A task can hold the request across an `.await` while it loads the resource:
///
/// ```
/// use exemel::stream::ResourceRequest;
/// async fn answer(
///     request: ResourceRequest<'_>,
///     loading: impl Future<Output = exemel::Result<String>>,
/// ) -> exemel::Result<()> {
///     match loading.await {
///         Ok(text) => { request.provide(text); Ok(()) }
///         Err(error) => request.fail(error),
///     }
/// }
/// ```
///
/// A request accepts only one answer:
///
/// ```compile_fail,E0382
/// use exemel::stream::ResourceRequest;
/// fn answer_twice(request: ResourceRequest<'_>) {
///     request.unavailable();
///     request.provide("late answer");
/// }
/// ```
#[derive(Debug)]
#[must_use = "provide the resource, mark it unavailable, or report its failure"]
pub struct ResourceRequest<'a> {
    reader: &'a mut PushReader,
    public_id: Option<Box<str>>,
    system_id: Box<str>,
}

impl<'a> ResourceRequest<'a> {
    pub(crate) fn new(
        reader: &'a mut PushReader,
        public_id: Option<Box<str>>,
        system_id: Box<str>,
    ) -> Self {
        // An answer clears this provisional failure. No Drop implementation is needed,
        // so event variants do not keep the reader borrowed during name resolution.
        reader.cancel_pending_resource();
        Self {
            reader,
            public_id,
            system_id,
        }
    }

    /// Returns the public identifier of the resource, or `None` if the document gives none.
    ///
    /// A public identifier is a name for a well-known resource, such as
    /// `-//W3C//DTD XHTML 1.0 Strict//EN`. A catalog can map it to a local copy.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::stream::{ByteReader, ReaderItem, ReaderOptions};
    ///
    /// let xml = r#"<!DOCTYPE note PUBLIC "-//Example//DTD Note//EN" "note.dtd"><note/>"#;
    /// let mut reader = ByteReader::with_resource_requests(&ReaderOptions::default());
    /// let mut operation = reader.push(xml)?;
    /// let mut ids = Vec::new();
    /// while let Some(item) = operation.next_item() {
    ///     if let ReaderItem::Resource(request) = item? {
    ///         ids.push(request.public_id().map(str::to_owned));
    ///         request.unavailable();
    ///     }
    /// }
    /// assert_eq!(ids, [Some("-//Example//DTD Note//EN".to_owned())]);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    #[must_use]
    pub fn public_id(&self) -> Option<&str> {
        self.public_id.as_deref()
    }

    /// Returns the system identifier, the URI that locates the resource.
    ///
    /// The document constructors in `exemel::dom` resolve the identifier against the URI of
    /// the resource that declares it. A lower-level reader without a source URI returns the
    /// identifier as the document writes it. The identifier is also normalized:
    ///
    /// - The scheme and the host are lowercase.
    /// - Percent-encoded unreserved characters, such as `%41` for `A`, are decoded.
    /// - Other percent escapes use uppercase hexadecimal digits.
    /// - The user information and the port stay as the document writes them.
    ///
    /// Treat the identifier as untrusted input. Apply your access rules before you load it.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::stream::{ByteReader, ReaderItem, ReaderOptions};
    ///
    /// let xml = r#"<!DOCTYPE note SYSTEM "HTTPS://Example.ORG/%7Edocs/note.dtd"><note/>"#;
    /// let mut reader = ByteReader::with_resource_requests(&ReaderOptions::default());
    /// let mut operation = reader.push(xml)?;
    /// let mut ids = Vec::new();
    /// while let Some(item) = operation.next_item() {
    ///     if let ReaderItem::Resource(request) = item? {
    ///         ids.push(request.system_id().to_owned());
    ///         request.unavailable();
    ///     }
    /// }
    /// assert_eq!(ids, ["https://example.org/~docs/note.dtd"]);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    #[must_use]
    pub fn system_id(&self) -> &str {
        &self.system_id
    }

    /// Gives the reader the decoded text of the resource, so that the read can continue.
    ///
    /// Decode the resource to a string first. If the resource starts with a byte-order mark,
    /// keep the mark in `text` as a leading U+FEFF. The reader removes one leading U+FEFF as
    /// the encoding signature and keeps any later U+FEFF as content. Text without the mark is
    /// also accepted. But then an entity that starts with two marks loses the mark that is
    /// content.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::EventKind;
    /// use exemel::stream::{ByteReader, ReaderItem, ReaderOptions};
    ///
    /// let xml = r#"<!DOCTYPE r [<!ENTITY part SYSTEM "part.xml">]><r>&part;</r>"#;
    /// let mut reader = ByteReader::with_resource_requests(&ReaderOptions::default());
    /// let mut operation = reader.push(xml)?;
    /// let mut names = Vec::new();
    /// while let Some(item) = operation.next_item() {
    ///     match item? {
    ///         ReaderItem::Resource(request) => request.provide("\u{FEFF}<chapter/>"),
    ///         ReaderItem::Event(event) => {
    ///             if let EventKind::StartElement { name, .. } = event.kind() {
    ///                 names.push(name.local.to_owned());
    ///             }
    ///         }
    ///     }
    /// }
    /// assert_eq!(names, ["r", "chapter"]);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    pub fn provide(self, text: impl AsRef<str>) {
        self.reader
            .answer_resource(&self.system_id, Some(text.as_ref()));
    }

    /// Tells the reader that the resource is not available, so that the read continues without it.
    ///
    /// The reader remembers this answer for the rest of the document and does not ask for the
    /// same resource again. A reference to an unavailable external entity produces no events.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::EventKind;
    /// use exemel::stream::{ByteReader, ReaderItem, ReaderOptions};
    ///
    /// let xml = r#"<!DOCTYPE r [<!ENTITY part SYSTEM "part.xml">]><r>&part;&part;</r>"#;
    /// let mut reader = ByteReader::with_resource_requests(&ReaderOptions::default());
    /// let mut operation = reader.push(xml)?;
    /// let (mut requests, mut texts) = (0, 0);
    /// while let Some(item) = operation.next_item() {
    ///     match item? {
    ///         ReaderItem::Resource(request) => {
    ///             requests += 1;
    ///             request.unavailable();
    ///         }
    ///         ReaderItem::Event(event) => {
    ///             texts += usize::from(matches!(event.kind(), EventKind::Text(_)));
    ///         }
    ///     }
    /// }
    /// assert_eq!((requests, texts), (1, 0));
    /// # Ok::<(), exemel::Error>(())
    /// ```
    pub fn unavailable(self) {
        self.reader.answer_resource(&self.system_id, None);
    }

    /// Stops the read with your error.
    ///
    /// Use this method when the resource is forbidden or when loading it fails. The reader keeps
    /// the error as its first failure. The next call to `next_item` returns the same error once,
    /// and later calls on the reader return it too. With `?`, the error goes straight to your
    /// caller.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::{Error, ErrorCategory, Position};
    /// use exemel::stream::{ByteReader, ReaderItem, ReaderOptions};
    ///
    /// fn read(xml: &str) -> exemel::Result<()> {
    ///     let mut reader = ByteReader::with_resource_requests(&ReaderOptions::default());
    ///     let mut operation = reader.push(xml)?;
    ///     while let Some(item) = operation.next_item() {
    ///         if let ReaderItem::Resource(request) = item? {
    ///             let category = ErrorCategory::UnsupportedFeature;
    ///             let denied = Error::from_category(category, Position::START);
    ///             request.fail(denied.with_context("only https resources are allowed"))?;
    ///         }
    ///     }
    ///     Ok(())
    /// }
    ///
    /// let error = read(r#"<!DOCTYPE note SYSTEM "file:///etc/passwd"><note/>"#)
    ///     .err()
    ///     .ok_or("the request was not denied")?;
    /// assert_eq!(error.context(), Some("only https resources are allowed"));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Always returns `Err` with the error that you pass, unchanged.
    pub fn fail(self, error: Error) -> Result<()> {
        self.reader.fail_resource(error.clone());
        Err(error)
    }

    /// Transfer identifiers to a DOM operation that immediately rebinds the request.
    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(crate) fn detach(self) -> (Option<Box<str>>, Box<str>) {
        self.reader.defer_resource();
        (self.public_id, self.system_id)
    }
}

#[cfg(all(test, any(feature = "readwrite-dom", feature = "readonly-dom")))]
mod tests {
    use super::*;

    #[test]
    fn interrupted_campaign_detaching_transfers_identifiers_without_cancelling_the_reader() {
        let mut reader = PushReader::with_options(&super::super::ReaderOptions::default());
        let request = ResourceRequest::new(&mut reader, Some("public".into()), "doc.dtd".into());
        let (public, system) = request.detach();
        assert_eq!(public.as_deref(), Some("public"));
        assert_eq!(&*system, "doc.dtd");
        assert!(
            reader
                .next_event_without_resources("<r/>", true)
                .expect("detaching a resource request must not cancel the reader")
                .is_some()
        );
    }
}
