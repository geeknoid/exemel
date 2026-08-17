use super::Options;
use core::iter;

use crate::serialization::borrowed::NativeBorrowedState as _;
use crate::serialization::{BorrowedElementState, Context, Error};
use crate::stream::Framing;
use crate::{Interner, Position, XmlEvent};
use alloc::sync::Arc;
use core::{borrow::Borrow, cell::OnceCell, fmt, marker::PhantomData};

fn copy_error(error: &Arc<Error>) -> Error {
    Error::shared(error)
}

/// A session that reads the selected values from events that you supply.
///
/// [`Projection::events`](super::Projection::events) and [`Projection::borrowed_events`](super::Projection::borrowed_events) create it.
/// The values can own their text, or borrow text from stable input.
/// A call to [`Self::push`] does no work until you advance the iterator that it returns.
/// Each step of the iterator stops at the end tag of the next selected element.
/// Read every iterator until it returns `None`, even if it gives no values.
/// The values do not borrow the session or the events.
///
/// After the first error, the iterators and later calls return errors with the same message and category.
/// [`Self::failure`] returns the original error.
///
/// # Examples
///
/// ```
/// use exemel::model::XmlName;
/// use exemel::serialization::projection::{Options, Projection};
/// use exemel::stream::adapters::StringEventReader;
///
/// let path = [XmlName::new("orders"), XmlName::new("order"), XmlName::new("id")];
/// let mut projector = Projection::<u32>::new(&path).events(&Options::default());
/// let mut reader = StringEventReader::from_str(
///     "<orders><order><id>4</id></order><order><id>5</id></order></orders>",
/// );
/// let mut ids = Vec::new();
/// while let Some(event) = reader.next_event() {
///     let event = event?;
///     for id in projector.push(&event)? {
///         ids.push(id?);
///     }
/// }
/// projector.finish()?;
/// assert_eq!(ids, [4, 5]);
/// # Ok::<(), Box<dyn core::error::Error>>(())
/// ```
#[derive(Debug)]
#[must_use = "drain every operation and finish the projection"]
pub struct EventProjector<T, S> {
    state: S,
    framing: Framing,
    context: Context,
    error: OnceCell<Arc<Error>>,
    pub(super) active: bool,
    marker: PhantomData<fn() -> T>,
}

impl<T, S> EventProjector<T, S> {
    pub(super) fn new(state: S, options: &Options) -> Self {
        Self {
            state,
            framing: Framing::new(true),
            context: Context::new(options.document),
            error: OnceCell::new(),
            active: false,
            marker: PhantomData,
        }
    }

    /// Returns the first error of the session, if there is one.
    ///
    /// An iterator that you dropped or forgot before it returned `None` counts as a cancellation error.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::{EventKind, XmlEvent, XmlName};
    /// use exemel::serialization::projection::{Options, Projection};
    ///
    /// let path = [XmlName::new("value")];
    /// let mut session = Projection::<u32>::new(&path).events(&Options::default());
    /// assert!(session.failure().is_none());
    /// let start = XmlEvent::new(EventKind::StartDocument { declaration: None });
    /// drop(session.push(&start)?);
    /// assert!(session.failure().is_some());
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    #[must_use]
    pub fn failure(&self) -> Option<&Error> {
        if self.active {
            self.error.get_or_init(|| {
                Arc::new(Error::Parse(
                    crate::Error::cancelled(Position::START)
                        .with_context("projection operation was abandoned"),
                ))
            });
        }
        self.error.get().map(AsRef::as_ref)
    }

    /// Stores an error from your parser or your application, and stops the session.
    ///
    /// If the session already has an error, it keeps the first error.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::XmlName;
    /// use exemel::serialization::{Error, projection::{Options, Projection}};
    ///
    /// let path = [XmlName::new("value")];
    /// let mut session = Projection::<u32>::new(&path).events(&Options::default());
    /// session.fail(Error::mapping("network closed"));
    /// let error = session.finish().err().ok_or("expected an error")?;
    /// assert_eq!(error.to_string(), "network closed");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn fail(&mut self, error: impl Into<Error>) {
        let _ = self.failure();
        self.error.get_or_init(|| Arc::new(error.into()));
    }

    pub(super) fn check_ready(&self) -> Result<(), Error> {
        let _ = self.failure();
        self.error
            .get()
            .map_or(Ok(()), |error| Err(copy_error(error)))
    }

    pub(super) fn record(&mut self, error: Error) -> Error {
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "record always installs an error; every subsequent session operation observes that first error whether active remains set or not.")]
        // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "record installs the first failure before returning; active only controls lazy insertion of a cancellation, which cannot replace that stored failure.")]
        self.active = false;
        copy_error(self.error.get_or_init(|| Arc::new(error)))
    }

    pub(super) fn accept<'de>(
        &mut self,
        event: &XmlEvent<'de>,
        names: &Interner,
    ) -> Result<Option<T>, Error>
    where
        S: BorrowedElementState<'de, T>,
    {
        self.context.observe(event)?;
        self.framing.push(event, names)?;
        self.state.push_raw(event, names, &mut self.context)
    }

    pub(super) fn accept_event<'de>(
        &mut self,
        event: &crate::model::XmlEvent<'_, 'de>,
    ) -> Result<Option<T>, Error>
    where
        S: BorrowedElementState<'de, T>,
    {
        if let Some((event, names)) = event.raw_parts() {
            return self.accept(event, names);
        }
        let mut names = self
            .context
            .foreign_names
            .take()
            .unwrap_or_else(|| self.context.limits().name_interner());
        let result = event
            .to_input_raw(&mut names)
            .map_err(|error| self.context.limits().name_error(error))
            .and_then(|event| self.accept(&event, &names));
        self.context.foreign_names = Some(names);
        result
    }

    /// Gives one event to the session, and returns an iterator of the values that the event completes.
    ///
    /// Read the iterator until it returns `None` before the next push.
    /// The iterator borrows the session, so the compiler stops a second push while the iterator is in use:
    ///
    /// ```compile_fail,E0499
    /// use exemel::serialization::projection::{Options, Projection};
    /// use exemel::model::{EventKind, XmlName, XmlEvent};
    /// let path = [XmlName::new("value")];
    /// let mut session = Projection::<u32>::new(&path).events(&Options::default());
    /// let event = XmlEvent::new(EventKind::EndDocument);
    /// let mut output = session.push(&event).unwrap();
    /// let _ = session.push(&event);
    /// let _ = output.next();
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an earlier error or a cancellation, or an error if the document already ended.
    /// An error from this event comes once, as an item of the iterator.
    pub fn push<'a, 'de: 'a>(
        &'a mut self,
        event: &'a crate::model::XmlEvent<'a, 'de>,
    ) -> Result<
        ProjectionItems<'a, 'de, T, S, iter::Once<&'a crate::model::XmlEvent<'a, 'de>>>,
        Error,
    >
    where
        S: BorrowedElementState<'de, T>,
    {
        self.push_many(iter::once(event))
    }

    /// Gives an iterator of events to the session, and returns an iterator of the values that they complete.
    ///
    /// The events can be owned or borrowed.
    /// The returned iterator keeps only the event iterator, not a list of completed values.
    /// It takes the next event only when it needs it, and it stops taking events at the first error.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::push`].
    pub fn push_many<'a, 'de: 'a, I, E>(
        &'a mut self,
        events: I,
    ) -> Result<ProjectionItems<'a, 'de, T, S, I::IntoIter>, Error>
    where
        S: BorrowedElementState<'de, T>,
        I: IntoIterator<Item = E>,
        E: Borrow<crate::model::XmlEvent<'a, 'de>>,
    {
        self.check_ready()?;
        if self.framing.complete() {
            return Err(self.record(Error::mapping("projection already finished")));
        }
        self.active = true;
        Ok(ProjectionItems {
            session: self,
            events: events.into_iter(),
            done: false,
            marker: PhantomData,
        })
    }

    /// Consumes the session and checks that it received the end of the document.
    ///
    /// The session gives no more values.
    /// If this check fails, the values that the session already gave you stay valid Rust values.
    /// But the document as a whole is not valid.
    ///
    /// The method consumes the session, so a second call does not compile:
    ///
    /// ```compile_fail,E0382
    /// use exemel::serialization::projection::{Options, Projection};
    /// use exemel::model::XmlName;
    /// let path = [XmlName::new("value")];
    /// let session = Projection::<u32>::new(&path).events(&Options::default());
    /// let _ = session.finish();
    /// let _ = session.finish();
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the first error of the session, a cancellation error, or an error if the document is not complete.
    pub fn finish(self) -> Result<(), Error> {
        let _ = self.failure();
        if let Some(error) = self.error.into_inner() {
            return Err(Arc::try_unwrap(error).unwrap_or_else(|error| copy_error(&error)));
        }
        if self.framing.complete() {
            Ok(())
        } else {
            Err(Error::mapping("incomplete XML event stream"))
        }
    }
}

/// An iterator of the values that one call to [`EventProjector::push`] or [`EventProjector::push_many`] completes.
///
/// The iterator processes the events only when you advance it.
/// Read it until it returns `None`.
/// If you drop it before `None`, the session is cancelled, even if the iterator already gave its last value.
///
/// # Examples
///
/// ```
/// use exemel::serialization::projection::{Options, Projection};
/// use exemel::{model::XmlName, stream::adapters::StringEventReader};
///
/// let path = [XmlName::new("a"), XmlName::new("b")];
/// let mut session = Projection::<u8>::new(&path).events(&Options::default());
/// let mut reader = StringEventReader::from_str("<a><b>1</b><b>2</b></a>");
/// let mut count = 0;
/// while let Some(event) = reader.next_event() {
///     let event = event?;
///     let items = session.push(&event)?;
///     for value in items {
///         value?;
///         count += 1;
///     }
/// }
/// session.finish()?;
/// assert_eq!(count, 2);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[must_use = "exhaust the iterator to avoid cancelling the session"]
pub struct ProjectionItems<'a, 'de, T, S, I> {
    session: &'a mut EventProjector<T, S>,
    events: I,
    done: bool,
    marker: PhantomData<&'de str>,
}

impl<'a, 'de: 'a, T, S, I, E> Iterator for ProjectionItems<'a, 'de, T, S, I>
where
    S: BorrowedElementState<'de, T>,
    I: Iterator<Item = E>,
    E: Borrow<crate::model::XmlEvent<'a, 'de>>,
{
    type Item = Result<T, Error>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        for event in self.events.by_ref() {
            match self.session.accept_event(event.borrow()) {
                Ok(Some(value)) => return Some(Ok(value)),
                Ok(None) => {}
                Err(error) => {
                    self.done = true;
                    return Some(Err(self.session.record(error)));
                }
            }
        }
        self.done = true;
        self.session.active = false;
        None
    }
}

impl<'a, 'de: 'a, T, S, I, E> iter::FusedIterator for ProjectionItems<'a, 'de, T, S, I>
where
    S: BorrowedElementState<'de, T>,
    I: Iterator<Item = E>,
    E: Borrow<crate::model::XmlEvent<'a, 'de>>,
{
}

impl<T, S, I> fmt::Debug for ProjectionItems<'_, '_, T, S, I> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProjectionItems")
            .field("done", &self.done)
            .finish_non_exhaustive()
    }
}

impl<T, S, I> Drop for ProjectionItems<'_, '_, T, S, I> {
    // #[gamma::skip(fn_value.unit, tag = "equivalent", reason = "Early drop leaves active=true. Every observable session method calls failure first, creating the same lazy cancellation before doing anything else; eagerly filling that private cache here is unobservable.")]
    fn drop(&mut self) {
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "A fully drained iterator already cleared active; calling failure then is inert. An unfinished iterator still records the same lazy cancellation.")]
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Skipping eager cancellation is unobservable: every session observation calls failure and records it lazily while active remains set.")]
        // #[gamma::skip(cond.negate, tag = "equivalent", reason = "Drained operations have active=false; unfinished operations record the same cancellation on the next session observation.")]
        // #[gamma::skip(unary.remove_not, tag = "equivalent", reason = "Drained operations have active=false; unfinished operations record the same cancellation on the next session observation.")]
        if !self.done {
            let _ = self.session.failure();
        }
    }
}
