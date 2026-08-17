//! Fallible canonical byte output.

use bytesbuf::BytesView;
use bytesbuf::mem::Memory;
use core::iter::FusedIterator;

use super::CanonicalizerError;
use super::chunk_driver::Driver;
use super::chunk_output::OwnedBuffer;
use super::single_event_chunks::SingleEventChunks;

#[derive(Debug)]
enum Producer<'a> {
    Driver(Driver<'a, OwnedBuffer, &'a (dyn Memory + Sync)>),
    Single(SingleEventChunks<'a>),
}

/// An iterator over the canonical output of one push, or of the end of byte input.
///
/// [`EventCanonicalizer::push`](super::EventCanonicalizer::push),
/// [`EventCanonicalizer::push_many`](super::EventCanonicalizer::push_many),
/// and the `push` and `finish` methods of a byte session return it.
/// It borrows the session and the input, so the next push must wait until you drop it.
/// The session does its work as you read the iterator.
///
/// Read the iterator until it returns `None`.
/// If you drop it earlier, the session is cancelled, even after you read the last output chunk.
/// An error ends both the iterator and the session.
/// The iterator returns the error once. Later session calls return the original error.
///
/// Each `BytesView` chunk owns its storage and can outlive the input and the session.
/// A chunk holds at most 65,536 bytes by default.
/// A chunk can hold more than one slice, so consume every slice.
/// See the output loop in [`CanonicalizationEngine::canonicalize_events`](super::CanonicalizationEngine::canonicalize_events).
///
/// # Examples
///
/// Dropping the iterator early cancels the session:
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use std::num::NonZeroUsize;
///
/// use bytesbuf::mem::GlobalPool;
/// use exemel::c14n::CanonicalizationEngine;
/// use exemel::model::{EventKind, XmlEvent, XmlName};
///
/// let engine = CanonicalizationEngine::builder()
///     .output_chunk_size(NonZeroUsize::new(4).ok_or("zero size")?)
///     .build();
/// let memory = GlobalPool::new();
/// let mut session = engine.canonicalize_events(&memory);
/// let start = XmlEvent::new(EventKind::StartDocument { declaration: None });
/// for chunk in session.push(&start)? {
///     chunk?;
/// }
/// let order = XmlEvent::start_element(XmlName::new("order"));
/// let mut chunks = session.push(&order)?;
/// let first = chunks.next().ok_or("missing chunk")??;
/// assert_eq!(first.to_vec(), b"<ord");
/// drop(chunks);
/// assert!(session.push(&XmlEvent::end_element(XmlName::new("order"))).is_err());
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
#[must_use = "drain through None or dropping this iterator cancels its session"]
pub struct CanonicalizationChunks<'a> {
    producer: Producer<'a>,
}

impl<'a> CanonicalizationChunks<'a> {
    pub(super) fn new(driver: Driver<'a, OwnedBuffer, &'a (dyn Memory + Sync)>) -> Self {
        Self {
            producer: Producer::Driver(driver),
        }
    }

    pub(super) fn single(producer: SingleEventChunks<'a>) -> Self {
        Self {
            producer: Producer::Single(producer),
        }
    }
}

impl Iterator for CanonicalizationChunks<'_> {
    type Item = Result<BytesView, CanonicalizerError>;

    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.producer {
            Producer::Driver(driver) => driver.next(),
            Producer::Single(producer) => producer.next(),
        }
    }
}

impl FusedIterator for CanonicalizationChunks<'_> {}
