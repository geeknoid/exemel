use crate::{Error, Result};

use super::ParserItem;
#[cfg(all(
    feature = "xinclude",
    any(feature = "readwrite-dom", feature = "readonly-dom")
))]
use super::xinclude::{InclusionEngine, SessionDriver};
#[cfg(feature = "xinclude")]
use core::fmt;
#[cfg(feature = "xinclude")]
use {
    super::IncludeRequest,
    alloc::{boxed::Box, string::String},
};

#[cfg(feature = "xinclude")]
pub(super) trait InclusionFinalizer<D>: fmt::Debug + Send {
    fn next(&mut self) -> Option<Result<IncludeRequest<'static>>>;
    fn failure(&self) -> Option<&Error>;
    fn set_base_uri(&mut self, uri: String) -> Result<()>;
    fn finish(self: Box<Self>) -> Result<D>;
}

#[cfg(all(
    feature = "xinclude",
    any(feature = "readwrite-dom", feature = "readonly-dom")
))]
impl<E: InclusionEngine + 'static> InclusionFinalizer<E::Output> for SessionDriver<'static, E> {
    fn next(&mut self) -> Option<Result<IncludeRequest<'static>>> {
        Iterator::next(self)
    }

    fn failure(&self) -> Option<&Error> {
        Self::failure(self)
    }

    fn set_base_uri(&mut self, uri: String) -> Result<()> {
        Self::set_base_uri(self, uri)
    }

    fn finish(self: Box<Self>) -> Result<E::Output> {
        (*self).finish()
    }
}

/// An item of [`DocumentFinish`]: finalization asks only for inclusions, never for resources.
#[cfg_attr(
    all(
        feature = "xinclude",
        any(feature = "readwrite-dom", feature = "readonly-dom")
    ),
    expect(
        clippy::large_enum_variant,
        reason = "a step is matched as soon as it is returned, like the `ParserItem` it narrows"
    )
)]
pub(super) enum FinishStep<D> {
    #[cfg(feature = "xinclude")]
    Include(IncludeRequest<'static>),
    Complete(D),
}

impl<D> FinishStep<D> {
    fn into_item(self) -> ParserItem<'static, D> {
        match self {
            #[cfg(feature = "xinclude")]
            Self::Include(request) => ParserItem::Include(request),
            Self::Complete(document) => ParserItem::Complete(document),
        }
    }
}

/// The operation that finishes a document after an event parser has all of its input.
///
/// [`EventParser::finish`] and [`ReadOnlyEventParser::finish`] return this operation. Call
/// [`next_item`](Self::next_item) until it returns [`ParserItem::Complete`] with the document.
/// If inclusion loading is off, the first item is the document.
///
/// If inclusion loading is on, the operation first returns a `ParserItem::Include` request for
/// each `XInclude` inclusion. These requests appear only after the parser accepts the whole
/// main document. Answer each request before you advance the operation. The operation returns
/// the document only after all inclusions finish. If you drop the operation, the requests that
/// are still open are cancelled.
///
/// # Examples
///
/// ```
/// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # #[cfg(feature = "readwrite-dom")]
/// use exemel::dom::EventParser;
/// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
/// # use exemel::dom::ReadOnlyEventParser as EventParser;
/// use exemel::dom::ParserItem;
/// use exemel::stream::adapters::StringEventReader;
///
/// let mut parser = EventParser::new()?;
/// let mut reader = StringEventReader::from_str("<r/>");
/// while let Some(event) = reader.next_event() {
///     parser.push(&event?)?;
/// }
///
/// let mut completion = parser.finish()?;
/// let item = completion.next_item().ok_or("missing document")??;
/// assert!(matches!(item, ParserItem::Complete(_)));
/// assert!(completion.next_item().is_none());
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
///
/// [`ParserItem::Complete`]: crate::dom::ParserItem::Complete
#[cfg_attr(
    feature = "readwrite-dom",
    doc = "[`EventParser::finish`]: crate::dom::EventParser::finish"
)]
#[cfg_attr(
    not(feature = "readwrite-dom"),
    doc = "[`EventParser::finish`]: crate#cargo-features"
)]
#[cfg_attr(
    feature = "readonly-dom",
    doc = "[`ReadOnlyEventParser::finish`]: crate::dom::ReadOnlyEventParser::finish"
)]
#[cfg_attr(
    not(feature = "readonly-dom"),
    doc = "[`ReadOnlyEventParser::finish`]: crate#cargo-features"
)]
#[derive(Debug)]
#[must_use = "advance finalization until the complete document is returned"]
pub struct DocumentFinish<D> {
    ready: Option<D>,
    #[cfg(feature = "xinclude")]
    inclusion: Option<Box<dyn InclusionFinalizer<D>>>,
    failure: Option<Error>,
    started: bool,
}

#[cfg(all(test, feature = "xinclude"))]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test assertions")]

    use super::*;

    #[test]
    fn ready_completion_is_consumed_once_without_a_second_terminal_flag() {
        let mut completion = DocumentFinish::ready(());
        assert!(matches!(
            completion.next_item().unwrap().unwrap(),
            ParserItem::Complete(())
        ));
        assert!(completion.next_item().is_none());
        assert!(completion.next_item().is_none());
        assert_eq!(completion.failure(), None);
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    #[expect(
        clippy::panic,
        reason = "assert the fixture returns the required inclusion request"
    )]
    fn cancelled_real_inclusion_is_reported_once_and_retains_its_original_failure() {
        let options = crate::dom::DocumentOptions::default()
            .with_xinclude(crate::dom::XIncludeOptions::new());
        let mut parser = crate::dom::EventParser::with_options(&options).unwrap();
        let mut reader = crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='part'/></r>",
        );
        while let Some(event) = reader.next_event() {
            parser.push(&event.unwrap()).unwrap();
        }
        let mut completion = parser.finish().unwrap();
        let ParserItem::Include(request) = completion.next_item().unwrap().unwrap() else {
            panic!("inclusion request")
        };
        drop(request);
        let error = completion.next_item().unwrap().unwrap_err();
        assert_eq!(completion.failure(), Some(&error));
        assert!(completion.next_item().is_none());
        assert!(completion.next_item().is_none());
    }

    #[test]
    fn final_store_capacity_error_is_terminal_and_preserved() {
        #[derive(Debug)]
        struct FailingFinalizer;
        impl InclusionFinalizer<()> for FailingFinalizer {
            fn next(&mut self) -> Option<Result<IncludeRequest<'static>>> {
                None
            }
            fn failure(&self) -> Option<&Error> {
                None
            }
            fn set_base_uri(&mut self, _: String) -> Result<()> {
                Ok(())
            }
            fn finish(self: Box<Self>) -> Result<()> {
                Err(Error::capacity_exceeded(crate::Position::START)
                    .with_context("final store capacity"))
            }
        }
        let error =
            Error::capacity_exceeded(crate::Position::START).with_context("final store capacity");
        let mut completion = DocumentFinish::<()>::expanding(Box::new(FailingFinalizer));
        assert_eq!(completion.next_item().unwrap().unwrap_err(), error);
        assert_eq!(completion.failure(), Some(&error));
        assert!(completion.next_item().is_none());
        assert!(completion.next_item().is_none());
    }
}

impl<D> DocumentFinish<D> {
    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(crate) fn ready(document: D) -> Self {
        Self {
            ready: Some(document),
            #[cfg(feature = "xinclude")]
            inclusion: None,
            failure: None,
            started: false,
        }
    }

    #[cfg(all(
        feature = "xinclude",
        any(test, feature = "readwrite-dom", feature = "readonly-dom")
    ))]
    pub(super) fn expanding(inclusion: Box<dyn InclusionFinalizer<D>>) -> Self {
        Self {
            ready: None,
            inclusion: Some(inclusion),
            failure: None,
            started: false,
        }
    }

    /// Sets the source URI of the main document before the operation starts.
    ///
    /// The finished document keeps this URI. The parser also resolves relative `href` values of
    /// inclusions against it. An inclusion request can set a different final URI for its own
    /// resource, for example after a redirect. Call this method before the first call to
    /// [`next_item`](Self::next_item). If you pass a `String`, the method keeps it without a copy.
    ///
    /// # Errors
    ///
    /// Returns an error if inclusion loading is off, or if `next_item` was already called on this
    /// operation.
    #[cfg(feature = "xinclude")]
    pub fn set_base_uri(&mut self, uri: impl Into<String>) -> Result<()> {
        if self.started {
            return Err(Error::xinclude(crate::Position::START)
                .with_context("set the source URI before advancing finalization"));
        }
        self.inclusion
            .as_mut()
            .ok_or_else(|| {
                Error::xinclude(crate::Position::START).with_context("XInclude loading is disabled")
            })?
            .set_base_uri(uri.into())
    }

    /// Returns the first error of the operation, or `None` if no error occurred.
    ///
    /// An error that a caller gives to an inclusion request also counts.
    #[must_use]
    pub fn failure(&self) -> Option<&Error> {
        #[cfg(feature = "xinclude")]
        if let Some(error) = self
            .inclusion
            .as_ref()
            .and_then(|inclusion| inclusion.failure())
        {
            return Some(error);
        }
        self.failure.as_ref()
    }

    /// Advances the operation to the next inclusion request or to the finished document.
    ///
    /// An inclusion request owns its state, so an async task can keep it across an `.await`. If you
    /// drop a request without an answer, the next call returns an error. After the document or an
    /// error, the method returns `None`.
    ///
    /// # Errors
    ///
    /// Returns an error if an inclusion fails or is cancelled, if the filter fails, or if the
    /// document store is full. Each error comes back one time.
    pub fn next_item(&mut self) -> Option<Result<ParserItem<'static, D>>> {
        self.next_step().map(|step| step.map(FinishStep::into_item))
    }

    /// [`Self::next_item`] without the resource item, which finalization never returns.
    pub(super) fn next_step(&mut self) -> Option<Result<FinishStep<D>>> {
        if self.failure.is_some() {
            return None;
        }
        self.started = true;
        #[cfg(feature = "xinclude")]
        if let Some(inclusion) = &mut self.inclusion {
            match inclusion.next() {
                Some(Ok(request)) => return Some(Ok(FinishStep::Include(request))),
                Some(Err(error)) => {
                    self.failure = Some(error.clone());
                    return Some(Err(error));
                }
                None => {}
            }
            let result = self.finish_inclusion();
            return Some(match result {
                Ok(doc) => Ok(FinishStep::Complete(doc)),
                Err(error) => {
                    self.failure = Some(error.clone());
                    Err(error)
                }
            });
        }
        self.ready.take().map(|doc| Ok(FinishStep::Complete(doc)))
    }

    #[cfg(feature = "xinclude")]
    fn finish_inclusion(&mut self) -> Result<D> {
        self.inclusion
            .take()
            .expect("expansion owns its session")
            .finish()
    }
}
