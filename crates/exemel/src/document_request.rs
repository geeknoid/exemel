use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use core::fmt;

use crate::Error;
use crate::dom::Navigator;
use crate::request_continuation::RequestContinuation;

pub(crate) type DocumentAnswer = Result<Option<Arc<dyn Navigator + Send + Sync>>, Error>;
#[cfg(feature = "xslt")]
pub(crate) type DocumentContinuation<'a, Step, E> =
    Box<dyn FnOnce(DocumentAnswer) -> Result<Step, E> + Send + Sync + 'a>;

/// A request for one document that an operation needs before it can continue.
///
/// The compilers in the `xsd`, `schematron`, and `xslt` modules make these requests for
/// included and imported documents. Schematron validation and XSLT transformation also make
/// them for documents that a rule or the `document()` function reads.
///
/// Read [`Self::location`] and load the document. Then answer with [`Self::provide`],
/// [`Self::unavailable`], or [`Self::fail`]. Each answer consumes the request and returns the
/// next result. If you drop the request, the pending operation stops.
///
/// `Step` is the result that an answer returns. `E` is the error type of the operation. When
/// you match a request, let Rust infer the default `C` parameter.
///
/// A request is `Send + Sync`, so you can hold it across an `.await`. The [`Debug`] output
/// shows only the location.
///
/// A request does not read or parse documents. The operation computes the location under its
/// own resolution rules. A location does not give permission to load a resource. Apply your
/// own catalog, access policy, parser configuration, and entity limits.
///
/// # Examples
///
/// This loader refuses network locations with its own error:
///
/// ```
/// # #[cfg(feature = "schematron")]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::compile::CompilationStep;
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::schematron::{CompilationError, Schematron};
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::{Error, ErrorCategory, Position};
///
/// let source = ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<schema><include href="HTTPS://Example.COM/rules.sch"/></schema>"#,
/// ))?;
/// let CompilationStep::Document(request) = Schematron::compile(source)? else {
///     return Err("the include needs an answer".into());
/// };
/// assert_eq!(request.location(), "https://example.com/rules.sch");
///
/// let refusal = Error::from_category(ErrorCategory::Io, Position::START)
///     .with_context("network access is not allowed");
/// let error = request.fail(refusal).err().ok_or("fail stops the compilation")?;
/// assert!(matches!(error, CompilationError::Loading { location: Some(_), .. }));
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "schematron"))]
/// # fn main() {}
/// ```
///
/// A request cannot be answered twice:
///
/// ```compile_fail,E0382
/// use exemel::Error;
/// use exemel::compile::DocumentRequest;
///
/// fn twice(request: DocumentRequest<'_, (), Error>) {
///     let answer = request.unavailable();
///     let second = request.unavailable(); // The request was consumed.
/// }
/// ```
///
/// Requests cannot be cloned:
///
/// ```compile_fail,E0599
/// use exemel::Error;
/// use exemel::compile::DocumentRequest;
///
/// fn duplicate(request: DocumentRequest<'_, (), Error>) {
///     let second = request.clone();
/// }
/// ```
///
/// Only library operations can construct requests:
///
/// ```compile_fail,E0624
/// use exemel::Error;
/// use exemel::compile::DocumentRequest;
///
/// let request: DocumentRequest<'static, (), Error> =
///     DocumentRequest::new("doc.xml".into(), Box::new(|_| Ok(())));
/// ```
#[must_use = "answer the document request to continue the operation"]
pub struct DocumentRequest<
    'a,
    Step,
    E,
    C = Box<dyn FnOnce(DocumentAnswer) -> Result<Step, E> + Send + Sync + 'a>,
> {
    continuation: RequestContinuation<'a, Step, E, C>,
    base_uri: Option<String>,
}

impl<Step, E, C> fmt::Debug for DocumentRequest<'_, Step, E, C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DocumentRequest")
            .field("location", &self.location())
            .finish_non_exhaustive()
    }
}

impl<Step, E, C> DocumentRequest<'_, Step, E, C> {
    /// Returns the location of the requested document. Reading it loads nothing.
    ///
    /// The library normalizes the location. The scheme and the host are lowercase.
    /// Percent escapes of unreserved characters (letters, digits, `-`, `.`, `_`, and `~`) are
    /// decoded. Other percent escapes use uppercase hex digits. The user information and the
    /// port stay as written. Therefore, parse the location before an allow-list check that
    /// depends on them.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "schematron")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::compile::CompilationStep;
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::schematron::Schematron;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(
    ///     r#"<schema><include href="HTTP://Example.ORG/%7Erules/a%2fb.sch"/></schema>"#,
    /// ))?;
    /// let CompilationStep::Document(request) = Schematron::compile(source)? else {
    ///     return Err("the include needs an answer".into());
    /// };
    /// assert_eq!(request.location(), "http://example.org/~rules/a%2Fb.sch");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "schematron"))]
    /// # fn main() {}
    /// ```
    pub fn location(&self) -> &str {
        self.continuation.location()
    }

    /// Returns the base URI that applies at the reference, when the operation knows it.
    ///
    /// XSD and Schematron requests include the inherited `xml:base` here. The
    /// [`Self::location`] value is already resolved against this base URI. Other operations
    /// define their own resolution rules. This value never gives permission to load a resource.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "schematron")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::compile::CompilationStep;
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::schematron::Schematron;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(
    ///     r#"<schema xml:base="https://example.com/schemas/"><include href="rules.sch"/></schema>"#,
    /// ))?;
    /// let CompilationStep::Document(request) = Schematron::compile(source)? else {
    ///     return Err("the include needs an answer".into());
    /// };
    /// assert_eq!(request.base_uri(), Some("https://example.com/schemas/"));
    /// assert_eq!(request.location(), "https://example.com/schemas/rules.sch");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "schematron"))]
    /// # fn main() {}
    /// ```
    pub fn base_uri(&self) -> Option<&str> {
        self.base_uri.as_deref()
    }

    pub(crate) fn with_base_uri(mut self, base_uri: Option<String>) -> Self {
        self.base_uri = base_uri;
        self
    }
}

impl<'a, Step, E, C> DocumentRequest<'a, Step, E, C>
where
    C: FnOnce(DocumentAnswer) -> Result<Step, E> + 'a,
{
    pub(crate) fn new(location: String, continuation: C) -> Self {
        Self {
            continuation: RequestContinuation::new(
                crate::uri::normalize_owned_location(location),
                continuation,
            ),
            base_uri: None,
        }
    }

    /// Gives the parsed document to the operation and returns the next result.
    ///
    /// The document can be any [`Navigator`], for example a `ReadOnlyDocument` or a
    /// `Document` from [`dom`](crate::dom). Each answer can use a different navigator type.
    /// The operation keeps the document, so it must be `Send` and `'static`.
    /// Your application parses the XML and resolves entities. If loading or parsing fails, use
    /// [`Self::fail`] instead.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "schematron")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::compile::CompilationStep;
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::schematron::Schematron;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(
    ///     r#"<schema><include href="rules.sch"/></schema>"#,
    /// ))?;
    /// let CompilationStep::Document(request) = Schematron::compile(source)? else {
    ///     return Err("the include needs an answer".into());
    /// };
    /// let rules = ReadOnlyDocument::parse(StringEventReader::from_str(
    ///     r#"<pattern><rule context="item"><assert test="@id">No id.</assert></rule></pattern>"#,
    /// ))?;
    /// let schema = request.provide(rules)?.into_result()?;
    /// let item = ReadOnlyDocument::parse(StringEventReader::from_str("<item/>"))?;
    /// assert_eq!(schema.validate(&item).count(), 1);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "schematron"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the validation, compile, or resource-limit error of the operation. An XSLT
    /// document transformer resumes only when you call `next` on its iterator. It can report
    /// errors in the supplied document at that point, not when you supply it.
    pub fn provide(self, doc: impl Navigator + Send + 'static) -> Result<Step, E> {
        self.answer(Ok(Some(Arc::new(doc))))
    }

    /// Tells the operation that the document does not exist, and returns the next result.
    ///
    /// The operation decides what a missing document means. XSD compilation can continue.
    /// Required stylesheet and Schematron documents cause an error. The XSLT `document()`
    /// function returns an empty node-set.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "schematron")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::compile::CompilationStep;
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::schematron::{CompilationError, Schematron};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(
    ///     r#"<schema><include href="missing.sch"/></schema>"#,
    /// ))?;
    /// let CompilationStep::Document(request) = Schematron::compile(source)? else {
    ///     return Err("the include needs an answer".into());
    /// };
    /// let error = request.unavailable().err().ok_or("a Schematron include is required")?;
    /// assert!(matches!(error, CompilationError::Schema(_)));
    /// assert_eq!(error.diagnostics()[0].location(), Some("missing.sch"));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "schematron"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the missing-document error of the operation, or a later processing error.
    pub fn unavailable(self) -> Result<Step, E> {
        self.answer(Ok(None))
    }

    /// Stops the operation with your own loading or parse error.
    ///
    /// The operation keeps the kind, position, context, and backtrace of your error. XSD,
    /// Schematron, and XSLT compile errors also keep the requested location in a separate
    /// field. When an operation returns your [`Error`] directly, the error does not hold the
    /// location. If you need the location in that case, copy [`Self::location`] before you
    /// answer. A caller-driven XSLT output transformer also keeps a copy of the error for its
    /// next iteration.
    ///
    /// # Examples
    ///
    /// See the [type documentation](Self) for an example.
    ///
    /// # Errors
    ///
    /// Returns your error, wrapped in the error type of the operation when that type is not
    /// [`Error`].
    pub fn fail(self, error: Error) -> Result<Step, E> {
        self.answer(Err(error))
    }

    pub(crate) fn answer(self, answer: DocumentAnswer) -> Result<Step, E> {
        self.continuation.answer(answer)
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]

    use core::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::Position;
    #[cfg(not(feature = "readonly-dom"))]
    use crate::dom::Document;
    use crate::dom::NavigatorExt;
    #[cfg(feature = "readonly-dom")]
    use crate::dom::ReadOnlyDocument as Document;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;

    #[test]
    fn interrupted_campaign_debug_names_the_requested_location() {
        let request = DocumentRequest::new("doc.xml".into(), |_| Ok::<_, Error>(()));
        assert_eq!(
            format!("{request:?}"),
            "DocumentRequest { location: \"doc.xml\", .. }"
        );
    }

    #[test]
    fn provide_delivers_the_owned_navigator_once() {
        let calls = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&calls);
        let request: DocumentRequest<'_, String, Error> = DocumentRequest::new(
            "doc.xml".into(),
            Box::new(move |answer| {
                observed.fetch_add(1, Ordering::Relaxed);
                let doc = answer?.expect("provided document");
                let root = doc.document_element().expect("document element");
                Ok(root.attribute("id").expect("id attribute").into_owned())
            }),
        );
        assert_eq!(request.location(), "doc.xml");
        assert_eq!(request.base_uri(), None);
        assert_eq!(
            request
                .provide(Document::parse(StringEventReader::from_str("<r id='yes'/>")).unwrap())
                .unwrap(),
            "yes"
        );
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn unavailable_invokes_the_continuation_once() {
        let calls = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&calls);
        let request: DocumentRequest<'_, (), Error> = DocumentRequest::new(
            "doc.xml".into(),
            Box::new(move |answer| {
                observed.fetch_add(1, Ordering::Relaxed);
                assert!(answer?.is_none());
                Ok(())
            }),
        );
        request.unavailable().unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn fail_passes_the_original_error_to_the_continuation_once() {
        let calls = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&calls);
        let request: DocumentRequest<'_, (), Error> = DocumentRequest::new(
            "doc.xml".into(),
            Box::new(move |answer| {
                observed.fetch_add(1, Ordering::Relaxed);
                answer.map(|_| ())
            }),
        );
        let error = Error::invalid_encoding(Position::new(17, 3, 5)).with_context("loader failure");
        let expected = error.clone();
        assert_eq!(request.fail(error).unwrap_err(), expected);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn dropping_a_request_releases_the_continuation_without_running_it() {
        let retained = Arc::new(());
        let captured = Arc::clone(&retained);
        let request: DocumentRequest<'_, (), Error> = DocumentRequest::new(
            "doc.xml".into(),
            Box::new(move |_| {
                drop(captured);
                panic!("abandoned continuation ran")
            }),
        );
        assert_eq!(Arc::strong_count(&retained), 2);
        drop(request);
        assert_eq!(Arc::strong_count(&retained), 1);
    }

    #[test]
    fn default_storage_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<DocumentRequest<'static, (), Error>>();
    }
}
