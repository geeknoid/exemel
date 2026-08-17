use super::EventProjector;

use crate::Position;
use crate::serialization::{BorrowedElementState, Error};
use crate::stream::{ByteReader, ReaderItem, ReaderItems};
use alloc::boxed::Box;
use core::fmt;
use core::iter::FusedIterator;

/// A session that reads the selected values from chunks of encoded XML.
///
/// [`Projection::bytes`](super::Projection::bytes) creates it.
/// Each call to [`Self::push`] keeps its chunk until you read the returned iterator to `None`.
/// The session does not read ahead, and an empty chunk does not end the document.
/// [`Self::finish`] consumes the session and returns a last iterator. Read that iterator to `None` too.
/// The parser limits and the document limits apply to all chunks and all selected values together.
/// Each request for an external resource fails. To supply external resources, use an event session.
///
/// # Examples
///
/// ```
/// use exemel::serialization::projection::{Options, Projection};
/// use exemel::{model::XmlName, stream::ByteReader};
///
/// let path = [XmlName::new("feed"), XmlName::new("title")];
/// let mut session = Projection::<String>::new(&path).bytes(ByteReader::new(), &Options::default())?;
/// let mut titles = Vec::new();
/// for chunk in ["<feed><title>Ne", "ws</title><title>Sport</title></feed>"] {
///     for title in session.push(chunk)? {
///         titles.push(title?);
///     }
/// }
/// for title in session.finish()? {
///     titles.push(title?);
/// }
/// assert_eq!(titles, ["News", "Sport"]);
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[derive(Debug)]
#[must_use = "drain each push and the consuming finish operation"]
pub struct ByteProjector<T, S> {
    reader: ByteReader,
    session: EventProjector<T, S>,
}

impl<T, S: for<'de> BorrowedElementState<'de, T>> ByteProjector<T, S> {
    pub(super) const fn new(reader: ByteReader, session: EventProjector<T, S>) -> Self {
        Self { reader, session }
    }

    /// Returns the first error or cancellation of the session, if there is one.
    ///
    /// The session cannot continue after an error.
    #[must_use]
    pub fn failure(&self) -> Option<&Error> {
        self.session.failure()
    }

    /// Gives a chunk of encoded input to the session, and returns an iterator of the values that it completes.
    ///
    /// The iterator keeps the chunk, and parses it only when you advance the iterator.
    ///
    /// # Errors
    ///
    /// Returns an earlier error or a cancellation. A new error comes as an item of the iterator.
    pub fn push<B: AsRef<[u8]>>(
        &mut self,
        bytes: B,
    ) -> Result<ByteProjectionItems<'_, T, S, B>, Error> {
        self.session.check_ready()?;
        let input = match self.reader.push(bytes) {
            Ok(input) => input,
            Err(error) => return Err(self.session.record(error.into())),
        };
        self.session.active = true;
        Ok(ByteProjectionItems {
            session: Session::Borrowed(&mut self.session),
            input,
            done: false,
        })
    }

    /// Ends the input, consumes the session, and returns an iterator of the last values.
    ///
    /// Read the iterator until it returns `None` to get the last values and errors.
    ///
    /// # Errors
    ///
    /// Returns an earlier error or a cancellation.
    /// An error for a truncated document or a bad encoding comes as an item of the iterator.
    pub fn finish<'a>(mut self) -> Result<ByteProjectionItems<'a, T, S, [u8; 0]>, Error>
    where
        T: 'a,
        S: 'a,
    {
        self.session.check_ready()?;
        let input = self.reader.finish()?;
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "finish consumes the projector into private Session::Owned. Its iterator never reads active, only writes false on exhaustion/error; dropping it drops the inaccessible session.")]
        self.session.active =
            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "The consumed owned session is inaccessible; its iterator calls accept_event/record, not readiness/failure, and only overwrites this flag with false.")]
            true;
        Ok(ByteProjectionItems {
            session: Session::Owned(Box::new(self.session)),
            input,
            done: false,
        })
    }
}

enum Session<'a, T, S> {
    Borrowed(&'a mut EventProjector<T, S>),
    Owned(Box<EventProjector<T, S>>),
}

impl<T, S> Session<'_, T, S> {
    fn get_mut(&mut self) -> &mut EventProjector<T, S> {
        match self {
            Self::Borrowed(session) => session,
            Self::Owned(session) => session,
        }
    }
}

/// An iterator of the values that one call to [`ByteProjector::push`] or [`ByteProjector::finish`] completes.
///
/// The values own their text.
/// Read the iterator until it returns `None`, even after its last value.
/// If you drop an iterator from `push` early, the session is cancelled.
/// If you drop the iterator from `finish` early, you lose the last values and errors.
///
/// # Examples
///
/// ```
/// use exemel::serialization::projection::{Options, Projection};
/// use exemel::{model::XmlName, stream::ByteReader};
///
/// let path = [XmlName::new("a"), XmlName::new("b")];
/// let mut session = Projection::<u8>::new(&path).bytes(ByteReader::new(), &Options::default())?;
/// let first = session.push("<a><b>1</b><b>2</b>")?.collect::<Result<Vec<_>, _>>()?;
/// assert_eq!(first, [1, 2]);
/// let rest = session.push("</a>")?.collect::<Result<Vec<_>, _>>()?;
/// assert!(rest.is_empty());
/// assert!(session.finish()?.next().is_none());
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[must_use = "exhaust the iterator, including after its last value"]
pub struct ByteProjectionItems<'a, T, S, B> {
    session: Session<'a, T, S>,
    input: ReaderItems<'a, B>,
    done: bool,
}

impl<T, S: for<'de> BorrowedElementState<'de, T>, B: AsRef<[u8]>> Iterator
    for ByteProjectionItems<'_, T, S, B>
{
    type Item = Result<T, Error>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let session = self.session.get_mut();
        loop {
            let result = match self.input.next_item() {
                Some(Ok(ReaderItem::Event(event))) => session.accept_event(&event),
                Some(Ok(ReaderItem::Resource(request))) => {
                    let error = crate::Error::invalid_state(Position::START).with_context(
                        "resource requests require an event projection and caller handler",
                    );
                    let _ = request.fail(error.clone());
                    Err(error.into())
                }
                Some(Err(error)) => Err(error.into()),
                None => {
                    self.done = true;
                    session.active = false;
                    return None;
                }
            };
            match result {
                Ok(Some(value)) => return Some(Ok(value)),
                Ok(None) => {}
                Err(error) => {
                    self.done = true;
                    return Some(Err(session.record(error)));
                }
            }
        }
    }
}

impl<T, S: for<'de> BorrowedElementState<'de, T>, B: AsRef<[u8]>> FusedIterator
    for ByteProjectionItems<'_, T, S, B>
{
}

impl<T, S, B: AsRef<[u8]>> fmt::Debug for ByteProjectionItems<'_, T, S, B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ByteProjectionItems")
            .field("done", &self.done)
            .finish_non_exhaustive()
    }
}
