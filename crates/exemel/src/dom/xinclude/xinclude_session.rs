use super::inclusion_engine::InclusionEngine;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use core::fmt;
#[cfg(feature = "readwrite-dom")]
use core::iter::FusedIterator;
use core::marker::PhantomData;
use spin::Once;

#[cfg(feature = "readwrite-dom")]
use crate::dom::Document;
use crate::dom::Events;
use crate::dom::NodeHandle;
use crate::{Error, LockCell, Result};

#[cfg(feature = "readwrite-dom")]
use super::XIncludeOptions;
use super::include_request::{IncludeAnswer, IncludeContent, IncludeContinuation, IncludeInput};
#[cfg(feature = "readwrite-dom")]
use super::session::XIncludeEngine;
use super::{IncludeRequest, IncludeSelection, xi_error};

struct SessionState<D> {
    engine: Option<D>,
    pending: bool,
    active: bool,
    failure: Arc<Once<Error>>,
}

impl<D: InclusionEngine> SessionState<D> {
    /// Fail with the recorded failure, or as cancelled when the session ended without one.
    // #[gamma::skip(fn_value.ok, tag = "timeout", reason = "Accepting closed sessions lets callers repeatedly await progress that cannot occur.")]
    fn check_open(&self) -> Result<()> {
        if let Some(error) = self.failure.get() {
            return Err(error.clone());
        }
        if !self.active {
            return Err(cancelled());
        }
        Ok(())
    }

    fn run<T>(
        shared: &Arc<LockCell<Self>>,
        operation: impl FnOnce(&mut D) -> Result<T>,
    ) -> Result<T> {
        let mut engine = {
            let mut state = shared.borrow_mut();
            state.check_open()?;
            let Some(engine) = state.engine.take() else {
                let error = xi_error("XInclude operation is already running");
                state.failure.call_once(|| error.clone());
                state.active = false;
                return Err(error);
            };
            engine
        };
        // Caller-provided navigators and event readers run without a state borrow.
        let result = operation(&mut engine);
        let mut state = shared.borrow_mut();
        state.engine = Some(engine);
        state.check_open()?;
        if let Err(error) = &result {
            state.failure.call_once(|| error.clone());
            state.active = false;
        }
        result
    }

    fn supply(
        engine: &mut D,
        id: NodeHandle,
        partial: bool,
        input: IncludeInput<'_, '_>,
    ) -> Result<()> {
        if let Some(uri) = input.resource_uri {
            engine.set_resource_uri(id, uri)?;
        }
        match input.content {
            IncludeContent::Selection(_) => Err(xi_error(
                "XInclude request needs resource content, not a selection",
            )),
            IncludeContent::Document(doc) => {
                let mut reader = Events::new(doc.root());
                engine.supply_xml_events(id, &mut reader)
            }
            IncludeContent::Events(reader) => engine.supply_xml_events(id, reader),
            IncludeContent::Xml { chunk, complete } => {
                if !partial && complete {
                    return engine.supply_xml_str(id, chunk);
                }
                if !partial {
                    engine.start_xml(id)?;
                }
                engine.push_xml(id, chunk, complete)
            }
            IncludeContent::Text { chunk, complete } => {
                if !partial && complete {
                    return engine.supply_text(id, chunk);
                }
                if !partial {
                    engine.start_text(id)?;
                }
                engine.push_text(id, chunk, complete)
            }
        }
    }
}

struct PendingSelection<D> {
    engine: D,
    id: NodeHandle,
    state: Weak<LockCell<SessionState<D>>>,
}

impl<D: InclusionEngine> IncludeContinuation for PendingSelection<D> {
    fn selection(&self) -> Option<IncludeSelection<'_>> {
        self.engine.selection(self.id)
    }

    fn answer(self: Box<Self>, answer: IncludeAnswer<'_, '_>) -> Result<()> {
        let Self { engine, id, state } = *self;
        let shared = state.upgrade().ok_or_else(cancelled)?;
        {
            let mut state = shared.borrow_mut();
            if
            // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "The consuming PendingSelection continuation exclusively owns its engine; an active request cannot already have lost pending status.")]
            !state.active || !state.pending {
                return Err(cancelled());
            }
            state.pending = false;
            state.engine = Some(engine);
        };
        SessionState::run(&shared, |engine| match answer {
            Ok(Some(IncludeInput {
                content: IncludeContent::Selection(nodes),
                ..
            })) => engine.supply_selection(id, Some(nodes)),
            Ok(None) => engine.supply_selection(id, None),
            Ok(Some(_)) => Err(xi_error(
                "XInclude request needs a selection, not resource content",
            )),
            Err(error) => Err(error),
        })
    }
}

/// An `XInclude` expansion of an editable document, driven by the caller.
///
/// [`Document::xinclude_session`] creates a session. The session is an iterator of
/// [`IncludeRequest`] values, one for each `xi:include` element. The session does no I/O. You
/// load each resource, and you answer each request before you call `next` again.
///
/// The session also expands nested inclusions. Their requests appear after you supply the whole
/// parent resource. For a general `XPointer` expression, the session returns a selection request
/// after it expands the nested inclusions. So call [`IncludeRequest::selection`] before you
/// load anything.
///
/// If the session fails, the iterator returns the error once, and then it returns `None`.
/// [`finish`](Self::finish) checks that every inclusion is complete, and it returns the first
/// failure again.
///
/// The session borrows the document until you drop it or call `finish`. If you drop an
/// unfinished session, the document keeps the inclusions that are done, and the open requests
/// are cancelled. A request can stay alive across `.await`, but it does not keep a dropped
/// session alive. Sessions and requests are `Send`.
///
/// # Examples
///
/// Answer requests for XML, for text, and for a missing resource with a fallback:
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::dom::{Document, IncludeParseMode, XIncludeOptions};
/// use exemel::stream::adapters::StringEventReader;
///
/// let xml = r#"<doc xmlns:xi="http://www.w3.org/2001/XInclude">
///   <xi:include href="part.xml"/>
///   <xi:include href="note.txt" parse="text"/>
///   <xi:include href="missing.xml"><xi:fallback><missing/></xi:fallback></xi:include>
/// </doc>"#;
/// let mut doc = Document::parse(StringEventReader::from_str(xml))?;
/// let mut session = doc.xinclude_session(&XIncludeOptions::default());
/// session.set_base_uri("https://example.test/main.xml")?;
/// for request in session.by_ref() {
///     let request = request?;
///     assert!(request.selection().is_none());
///     match request.location() {
///         "https://example.test/part.xml" => request.provide_xml("<part/>")?,
///         "https://example.test/note.txt" => {
///             assert_eq!(request.parse_mode(), IncludeParseMode::Text);
///             request.provide_text("read & keep")?;
///         }
///         "https://example.test/missing.xml" => request.unavailable()?,
///         other => return Err(format!("unexpected resource: {other}").into()),
///     }
/// }
/// session.finish()?;
///
/// let root = doc.document_element().ok_or("missing root")?;
/// let names: Vec<_> = root.as_node().child_elements().map(|element| element.local_name()).collect();
/// assert_eq!(names, ["part", "missing"]);
/// assert!(root.direct_text().contains("read & keep"));
/// assert!(doc.to_xml_string()?.contains("read &amp; keep"));
/// # Ok(())
/// # }
/// ```
///
/// [`Document::xinclude_session`]: crate::dom::Document::xinclude_session
/// [`IncludeRequest`]: crate::dom::IncludeRequest
/// [`IncludeRequest::selection`]: crate::dom::IncludeRequest::selection
#[cfg(feature = "readwrite-dom")]
pub struct XIncludeSession<'a> {
    inner: SessionDriver<'a, XIncludeEngine<&'a mut Document>>,
}

pub(in crate::dom) struct SessionDriver<'a, D> {
    state: Arc<LockCell<SessionState<D>>>,
    failure: Arc<Once<Error>>,
    finished: bool,
    lifetime: PhantomData<&'a ()>,
}

#[cfg(feature = "readwrite-dom")]
impl fmt::Debug for XIncludeSession<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt(f)
    }
}

impl<D: fmt::Debug> fmt::Debug for SessionDriver<'_, D> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = f.debug_struct("XIncludeSession");
        if let Some(state) = self.state.try_borrow_mut() {
            debug
                .field("engine", &state.engine)
                .field("pending", &state.pending);
        } else {
            debug.field("state", &"<borrowed>");
        }
        debug
            .field("finished", &self.finished)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "readwrite-dom")]
impl<'a> XIncludeSession<'a> {
    pub(super) fn new(doc: &'a mut Document, options: XIncludeOptions) -> Self {
        Self {
            inner: SessionDriver::new(XIncludeEngine::new(doc, options)),
        }
    }

    /// Sets the URI of the document, before the session returns its first request.
    ///
    /// Relative `href` values resolve against this URI. The document also keeps it as its source
    /// URI. If you pass an owned `String`, the session takes it without a copy.
    ///
    /// # Errors
    ///
    /// Returns an error if you already called `next`, or if the session ended.
    pub fn set_base_uri(&mut self, uri: impl Into<String>) -> Result<()> {
        self.inner.set_base_uri(uri.into())
    }

    /// Ends the session, and checks that every inclusion is complete.
    ///
    /// # Errors
    ///
    /// Returns the first failure of the session again. Also returns an error if a resource still
    /// needs an answer. The document keeps the inclusions that are done.
    pub fn finish(self) -> Result<()> {
        self.inner.finish().map(|_| ())
    }
}

impl<'a, D: InclusionEngine + 'a> SessionDriver<'a, D> {
    pub(in crate::dom) fn new(engine: D) -> Self {
        let failure = Arc::new(Once::new());
        Self {
            state: Arc::new(LockCell::new(SessionState {
                engine: Some(engine),
                pending: false,
                active: true,
                failure: Arc::clone(&failure),
            })),
            failure,
            finished: false,
            lifetime: PhantomData,
        }
    }

    pub(in crate::dom) fn failure(&self) -> Option<&Error> {
        self.failure.get()
    }

    /// Set the source document URI before requesting resources.
    ///
    /// # Errors
    /// Returns an error after discovery starts or the session ends.
    #[expect(
        clippy::needless_pass_by_ref_mut,
        reason = "configuration requires exclusive session access"
    )]
    pub(in crate::dom) fn set_base_uri(&mut self, uri: impl Into<String>) -> Result<()> {
        let uri = uri.into();
        let mut state = self.state.borrow_mut();
        if !state.active {
            return Err(xi_error("XInclude session has ended"));
        }
        state
            .engine
            .as_mut()
            .ok_or_else(|| xi_error("XInclude operation is already running"))?
            .set_base_uri(uri)
    }

    /// Require every inclusion to be supplied and expanded.
    ///
    /// # Errors
    /// Returns the session's original failure, or an error if resources still need answers.
    pub(in crate::dom) fn finish(mut self) -> Result<D::Output> {
        if let Some(error) = self.failure() {
            return Err(error.clone());
        }
        match self.next() {
            Some(Ok(_request)) => Err(xi_error("XInclude resources are still needed")),
            Some(Err(error)) => Err(error),
            None => {
                let engine = self
                    .state
                    .borrow_mut()
                    .engine
                    .take()
                    .expect("a completed session owns its engine");
                engine.into_output()
            }
        }
    }
}

#[cfg(feature = "readwrite-dom")]
impl<'a> Iterator for XIncludeSession<'a> {
    type Item = Result<IncludeRequest<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        self.inner.next()
    }
}

impl<'a, D: InclusionEngine + 'a> Iterator for SessionDriver<'a, D> {
    type Item = Result<IncludeRequest<'a>>;

    #[expect(
        clippy::blocks_in_conditions,
        reason = "blocks isolate exact mutation-directive AST scopes"
    )]
    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }
        {
            let state = self.state.borrow_mut();
            if state.pending {
                // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "Without recording the unanswered-request failure the resumed operation remains suspended indefinitely.")]
                state
                    .failure
                    .call_once(|| xi_error("XInclude request was not answered before resuming"));
            }
        }
        let next = SessionState::run(&self.state, D::next_request);
        let mut state = self.state.borrow_mut();
        match next {
            Ok(Some((details, partial))) => {
                state.pending = true;
                let id = details.id;
                let weak = Arc::downgrade(&self.state);
                if state
                    .engine
                    .as_ref()
                    .is_some_and(|engine| engine.selection(id).is_some())
                {
                    let engine = state.engine.take().expect("selection owns its engine");
                    return Some(Ok(IncludeRequest::selecting(
                        details,
                        PendingSelection {
                            engine,
                            id,
                            state: weak,
                        },
                    )));
                }
                Some(Ok(IncludeRequest::new(details, partial, move |answer| {
                    let shared = weak.upgrade().ok_or_else(cancelled)?;
                    {
                        let mut state = shared.borrow_mut();
                        if {
                            // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "IncludeRequest consumes its owned FnOnce continuation when answered. A still-owned live callback is the sole pending request; resuming or ending the driver before it answers records failure or deactivates the session. Thus active implies pending at this callback gate.")]
                            !state.active || !state.pending
                        } {
                            return Err(cancelled());
                        }
                        state.pending = false;
                    };
                    SessionState::run(&shared, |engine| match answer {
                        Ok(Some(input)) => SessionState::supply(engine, id, partial, input),
                        Ok(None) => engine.fail_include(id),
                        Err(error) => Err(error),
                    })
                })))
            }
            Ok(None) => {
                state.active = false;
                self.finished = true;
                None
            }
            Err(error) => {
                // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "SessionState::run records every operation error before returning it; check_open errors already carry the stored failure, and an unanswered request is recorded before run. This call_once only repeats the same failure.")]
                state.failure.call_once(|| error.clone());
                state.active = false;
                self.finished = true;
                Some(Err(error))
            }
        }
    }
}

#[cfg(feature = "readwrite-dom")]
impl FusedIterator for XIncludeSession<'_> {}

impl<D> Drop for SessionDriver<'_, D> {
    fn drop(&mut self) {
        let engine = {
            let mut state = self.state.borrow_mut();
            state.active = false;
            state.engine.take()
        };
        drop(engine);
    }
}

fn cancelled() -> Error {
    xi_error("XInclude request was cancelled because its session ended")
}

#[cfg(all(test, feature = "std", feature = "readwrite-dom"))]
mod tests {
    use super::*;
    use crate::dom::campaign_work::{self, Work};
    use crate::stream::adapters::StringEventReader;
    use alloc::string::ToString;

    #[test]
    fn chunk_requests_continue_the_same_resource_without_restarting_it() {
        let mut document = Document::parse(StringEventReader::from_str(
            "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='part.xml'/></r>",
        ))
        .expect("document");
        let options = XIncludeOptions::default();
        let mut session = document.xinclude_session(&options);
        let first = session.next().expect("resource request").expect("request");
        assert!(!first.is_continuation());
        first.push_xml("<part>one").expect("first chunk");
        let second = session.next().expect("second chunk").expect("request");
        assert!(second.is_continuation());
        assert_eq!(second.href(), "part.xml");
        second.push_xml("two").expect("second chunk");
        let third = session.next().expect("third chunk").expect("request");
        assert!(third.is_continuation());
        assert_eq!(third.href(), "part.xml");
        third.provide_xml("three</part>").expect("last chunk");
        assert!(session.next().is_none());
        session.finish().expect("completed inclusion");
        let root = document.document_element().expect("root");
        let part = root
            .as_node()
            .child_elements()
            .next()
            .expect("included element");
        assert_eq!(part.local_name(), "part");
        assert_eq!(part.as_node().string_value(), "onetwothree");
        assert_eq!(root.as_node().child_elements().count(), 1);
    }

    #[test]
    fn a_reentrant_operation_preserves_the_busy_error_and_closes_configuration() {
        let mut document = Document::parse(StringEventReader::from_str("<r/>")).expect("document");
        let mut driver = SessionDriver::new(XIncludeEngine::new(
            &mut document,
            XIncludeOptions::default(),
        ));
        let shared = Arc::clone(&driver.state);
        let mut reentered = false;
        let error = SessionState::run(&shared, |_| {
            let nested = SessionState::run(&shared, |_| {
                reentered = true;
                Ok(())
            })
            .expect_err("the engine is already borrowed by the outer operation");
            assert_eq!(
                nested.context(),
                Some("XInclude operation is already running")
            );
            Ok(())
        })
        .expect_err("handling the nested error must not reopen the outer operation");
        assert!(!reentered);
        assert_eq!(
            error.context(),
            Some("XInclude operation is already running")
        );
        assert_eq!(
            driver
                .set_base_uri("different")
                .expect_err("closed session")
                .context(),
            Some("XInclude session has ended")
        );
        assert_eq!(
            driver
                .finish()
                .expect_err("original busy error")
                .to_string(),
            error.to_string()
        );
    }

    #[test]
    fn operation_failure_keeps_its_first_diagnostic_and_closes_configuration_immediately() {
        let mut document = Document::parse(StringEventReader::from_str(
            "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='resource'/></r>",
        ))
        .expect("document");
        let mut driver = SessionDriver::new(XIncludeEngine::new(
            &mut document,
            XIncludeOptions::default(),
        ));
        let request = driver.next().expect("request").expect("XML");
        let error = request
            .provide_xml("<unfinished>")
            .expect_err("malformed resource");
        assert_eq!(
            driver.failure().map(ToString::to_string),
            Some(error.to_string())
        );
        assert_eq!(
            driver
                .set_base_uri("other")
                .expect_err("closed immediately")
                .context(),
            Some("XInclude session has ended")
        );
        assert_eq!(
            driver
                .next()
                .expect("first error")
                .expect_err("failure")
                .to_string(),
            error.to_string()
        );
        assert!(driver.next().is_none());
        assert_eq!(
            driver.finish().expect_err("original failure").to_string(),
            error.to_string()
        );
    }

    #[test]
    fn resource_dispatch_propagates_redirect_and_chunk_start_errors() {
        for text in [false, true] {
            let xml = if text {
                "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='resource' parse='text'/></r>"
            } else {
                "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='resource'/></r>"
            };
            let mut document = Document::parse(StringEventReader::from_str(xml)).expect("document");
            document.limit_campaign_nodes(document.nodes.len());
            let mut engine = XIncludeEngine::new(&mut document, XIncludeOptions::default());
            let id = engine
                .next_request()
                .expect("request")
                .expect("resource")
                .0
                .id;
            if text {
                let result = SessionState::supply(
                    &mut engine,
                    id,
                    false,
                    IncludeInput {
                        content: IncludeContent::Text {
                            chunk: "text",
                            complete: true,
                        },
                        resource_uri: Some(String::from("redirect")),
                    },
                );
                assert_eq!(
                    result.expect_err("text has no XML base URI").context(),
                    Some("no XML include at this request")
                );
            }
            let content = if text {
                IncludeContent::Text {
                    chunk: "partial",
                    complete: false,
                }
            } else {
                IncludeContent::Xml {
                    chunk: "<partial",
                    complete: false,
                }
            };
            assert!(
                SessionState::supply(
                    &mut engine,
                    id,
                    false,
                    IncludeInput {
                        content,
                        resource_uri: None
                    }
                )
                .expect_err("holder cannot fit")
                .is_capacity_exceeded()
            );
        }
    }

    #[test]
    fn complete_resource_dispatch_avoids_chunk_copies_and_transient_text_holders() {
        for text in [false, true] {
            let xml = if text {
                "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='resource' parse='text'/></r>"
            } else {
                "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='resource'/></r>"
            };
            let mut document = Document::parse(StringEventReader::from_str(xml)).expect("document");
            let before = document.nodes.len();
            let mut driver = SessionDriver::new(XIncludeEngine::new(
                &mut document,
                XIncludeOptions::default(),
            ));
            let request = driver.next().expect("request").expect("resource");
            let ((), work) = campaign_work::observe(|| {
                if text {
                    request.provide_text("complete text").expect("text");
                } else {
                    request.provide_xml("<included/>").expect("XML");
                }
            });
            assert_eq!(work.get(&Work::XIncludeChunkCopy), None);
            driver.finish().expect("complete");
            if text {
                assert_eq!(document.nodes.len(), before + 1);
            }
        }
    }

    #[test]
    fn text_requests_reject_resource_base_uris_without_consuming_the_request() {
        let mut document = Document::parse(StringEventReader::from_str(
            "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='resource' parse='text'/></r>",
        )).expect("document");
        let mut driver = SessionDriver::new(XIncludeEngine::new(
            &mut document,
            XIncludeOptions::default(),
        ));
        let mut request = driver.next().expect("request").expect("text");
        assert_eq!(
            request
                .set_resource_uri("redirect")
                .expect_err("text request")
                .context(),
            Some("only XML resource requests accept a resource base URI")
        );
        request.provide_text("retained").expect("unchanged request");
        driver.finish().expect("complete");
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod debug_tests {
    use super::*;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;

    #[test]
    fn dropping_the_engine_releases_the_session_lock_first() {
        use core::sync::atomic::{AtomicBool, Ordering};

        struct DropProbe {
            state: Weak<LockCell<SessionState<Self>>>,
            dropped: Arc<AtomicBool>,
        }

        impl Drop for DropProbe {
            fn drop(&mut self) {
                let state = self.state.upgrade().expect("session still owns its state");
                let state = state
                    .try_borrow_mut()
                    .expect("engine destructors must run outside the session lock");
                assert!(!state.active);
                assert!(state.engine.is_none());
                self.dropped.store(true, Ordering::Relaxed);
            }
        }

        let failure = Arc::new(Once::new());
        let state = Arc::new(LockCell::new(SessionState {
            engine: None,
            pending: false,
            active: true,
            failure: Arc::clone(&failure),
        }));
        let dropped = Arc::new(AtomicBool::new(false));
        state.borrow_mut().engine = Some(DropProbe {
            state: Arc::downgrade(&state),
            dropped: Arc::clone(&dropped),
        });
        let driver = SessionDriver {
            state,
            failure,
            finished: false,
            lifetime: PhantomData,
        };
        drop(driver);
        assert!(dropped.load(Ordering::Relaxed));
    }

    #[test]
    fn debug_formats_borrowed_placeholder_without_panicking_while_state_is_held() {
        let mut document = Document::parse(StringEventReader::from_str("<r/>")).expect("document");
        let session = document.xinclude_session(&XIncludeOptions::default());

        let uncontended = format!("{session:?}");
        assert!(uncontended.contains("XIncludeSession"), "{uncontended}");
        assert!(uncontended.contains("engine"), "{uncontended}");

        let guard = session.inner.state.borrow_mut();
        let contended = format!("{session:?}");
        drop(guard);

        assert!(contended.contains("XIncludeSession"), "{contended}");
        assert!(contended.contains("state: \"<borrowed>\""), "{contended}");
    }
}
