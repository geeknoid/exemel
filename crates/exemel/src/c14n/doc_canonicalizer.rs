//! Borrowed-document canonicalization output.

use bytesbuf::BytesView;
use bytesbuf::mem::Memory;
use core::iter::FusedIterator;

use super::chunk_driver::Driver;
use super::chunk_output::OwnedBuffer;
use super::{CanonicalizationChunks, CanonicalizerError};

/// An iterator over the canonical UTF-8 output of a document, a subtree, or a node set.
///
/// [`CanonicalizationEngine::canonicalize`](super::CanonicalizationEngine::canonicalize),
/// [`canonicalize_subtree`](super::CanonicalizationEngine::canonicalize_subtree), and
/// [`canonicalize_subset`](super::CanonicalizationEngine::canonicalize_subset) return it.
/// The iterator borrows the document. It does not borrow a node selection, because
/// `canonicalize_subset` copies the selection when it starts.
/// The iterator does its work as you read it. Dropping the iterator stops the work.
///
/// Each item is a `BytesView` chunk or an error.
/// A chunk owns its memory and can outlive the iterator and the document.
/// A chunk holds at most 65,536 bytes by default and can hold more than one slice.
/// The iterator returns an error once, and then it returns `None`.
///
/// # Examples
///
/// A handle from another document gives an error before any output:
///
/// ```
/// # #[cfg(feature = "readwrite-dom")]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use bytesbuf::mem::GlobalPool;
/// use exemel::c14n::CanonicalizationEngine;
/// use exemel::dom::Document;
/// use exemel::stream::adapters::StringEventReader;
///
/// let doc = Document::parse(StringEventReader::from_str("<a/>"))?;
/// let other = Document::parse(StringEventReader::from_str("<b/>"))?;
/// let foreign = other.document_element().ok_or("missing root element")?.as_node().handle();
/// let engine = CanonicalizationEngine::builder().build();
/// let memory = GlobalPool::new();
/// let mut chunks = engine.canonicalize_subset(&doc, [foreign], &memory);
/// assert!(matches!(chunks.next(), Some(Err(_))));
/// assert!(chunks.next().is_none());
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "readwrite-dom"))]
/// # fn main() {}
/// ```
#[derive(Debug)]
#[must_use = "consume the iterator to produce canonical output"]
pub struct DocCanonicalizer<'a> {
    chunks: CanonicalizationChunks<'a>,
}

impl<'a> DocCanonicalizer<'a> {
    pub(super) fn new(driver: Driver<'a, OwnedBuffer, &'a (dyn Memory + Sync)>) -> Self {
        Self {
            chunks: CanonicalizationChunks::new(driver),
        }
    }
}

impl Iterator for DocCanonicalizer<'_> {
    type Item = Result<BytesView, CanonicalizerError>;

    fn next(&mut self) -> Option<Self::Item> {
        self.chunks.next()
    }
}

impl FusedIterator for DocCanonicalizer<'_> {}
