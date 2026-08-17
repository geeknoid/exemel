#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
use crate::dom::NodeSource;
use bytesbuf::BytesView;
use bytesbuf::mem::Memory;
use core::fmt;
use core::iter::FusedIterator;

use crate::sink::{Sink, forward_event};
use crate::stream::WriterOptions;
use crate::writer::{ChunkBuffer, Emitter};
use crate::{Error, NodeKind, Position, Result, XmlEvent};

use super::{Events, Navigator, NodeRef};

/// An iterator that writes a document or a subtree as XML, one chunk of bytes at a time.
///
/// Get a `WriterChunks` from the `to_chunks` methods of a document, or from
/// [`NodeRef::to_chunks`](super::NodeRef::to_chunks). Use it to send large output to a socket or a
/// file without one large buffer.
///
/// - Each `Ok` item is a [`BytesView`] that owns its bytes. The chunk stays valid after the
///   iterator moves on or ends.
/// - By default, a chunk holds at most 65,536 bytes. Set another size with
///   [`WriterOptions::with_output_chunk_size`].
/// - A chunk can end in the middle of an encoded character. Join the chunks before you decode
///   them as text.
/// - The writer puts the encoded bytes directly into the memory that you give. Its buffer grows
///   only to the size of the largest event, not to the size of the whole document.
/// - The iterator keeps track of the namespaces in scope. If it must create namespace prefixes, it
///   can copy the name table of the source.
/// - The document and the memory stay borrowed while the iterator exists.
///
/// If an error occurs, the iterator returns it once and then stops. [`Self::failure`] returns the
/// error again later. To stop early, drop the iterator. This does not change the source document,
/// and you can write the document again later.
///
/// # Examples
///
/// ```
/// # #[cfg(all(feature = "std", any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # #[cfg(feature = "readwrite-dom")]
/// use exemel::dom::Document;
/// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
/// # use exemel::dom::ReadOnlyDocument as Document;
/// use std::num::NonZeroUsize;
///
/// use bytesbuf::mem::GlobalPool;
/// use exemel::stream::WriterOptions;
/// use exemel::stream::adapters::StringEventReader;
///
/// let xml = "<list><item>one</item><item>two</item></list>";
/// let doc = Document::parse(StringEventReader::from_str(xml))?;
/// let options = WriterOptions::new()
///     .with_write_declaration(false)
///     .with_output_chunk_size(NonZeroUsize::new(16).ok_or("zero size")?);
/// let memory = GlobalPool::new();
///
/// let mut output = Vec::new();
/// let mut chunk_count = 0;
/// for chunk in doc.to_chunks_with_options(options, &memory) {
///     chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
///     chunk_count += 1;
/// }
/// assert_eq!(output, xml.as_bytes());
/// assert!(chunk_count > 1);
/// # Ok(())
/// # }
/// # #[cfg(not(all(
/// #     feature = "std",
/// #     any(feature = "readwrite-dom", feature = "readonly-dom"),
/// # )))]
/// # fn main() {}
/// ```
#[must_use = "exhaust the iterator to establish successful serialization"]
pub struct WriterChunks<'a, S: ?Sized = dyn Navigator + 'a> {
    reader: Option<Events<'a, S>>,
    leaf: Option<NodeRef<'a, S>>,
    writer: Emitter<ChunkBuffer<'a>>,
    failure: Option<Error>,
    fragments: bool,
    finished: bool,
    done: bool,
}

impl<'a, S: Navigator + ?Sized> WriterChunks<'a, S> {
    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(super) fn new(doc: &'a S, options: WriterOptions, memory: &'a (dyn Memory + Sync)) -> Self {
        Self::new_subtree(
            NodeRef::from_position(doc, doc.storage_root()),
            options,
            memory,
        )
    }

    pub(super) fn new_subtree(
        node: NodeRef<'a, S>,
        options: WriterOptions,
        memory: &'a (dyn Memory + Sync),
    ) -> Self {
        let has_events = matches!(node.kind(), NodeKind::Document | NodeKind::Element);
        let output = ChunkBuffer::new(memory, options.output_chunk_size());
        let fragments = options.fragments();
        let failure = if node.kind() == NodeKind::Document {
            super::serialization::validate_document(node, &options).err()
        } else {
            None
        };
        Self {
            reader: has_events.then(|| Events::new(node)),
            leaf: (!has_events).then_some(node),
            writer: Emitter::with_output(options, output),
            failure,
            fragments,
            finished: false,
            done: false,
        }
    }

    /// Returns a structural error detected at construction or an error that stopped iteration.
    /// Returns `None` if no error has been detected.
    ///
    /// The iterator returns an error only once. Use this method to get the error again later.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(all(feature = "std", feature = "readwrite-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use bytesbuf::mem::GlobalPool;
    ///
    /// let mut doc = Document::new()?;
    /// // The writer rejects a comment that contains "--".
    /// let comment = doc.create_comment("a -- b")?.into_handle();
    /// doc.root_mut().append_child(comment)?;
    ///
    /// let memory = GlobalPool::new();
    /// let mut chunks = doc.to_chunks(&memory);
    /// assert!(chunks.by_ref().any(|chunk| chunk.is_err()));
    /// assert!(chunks.failure().is_some());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(all(feature = "std", feature = "readwrite-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn failure(&self) -> Option<&Error> {
        self.failure.as_ref()
    }

    fn advance(&mut self) -> Result<Option<BytesView>> {
        loop {
            if (self.finished || self.writer.pending_len() >= self.writer.output_chunk_size().get())
                && let Some(chunk) = self.writer.take_chunk()
            {
                return Ok(Some(chunk));
            }
            if
            // #[gamma::skip(cond.always_false, tag = "timeout", reason = "A completed writer must stop requesting input.")]
            self.finished {
                return Ok(None);
            }
            if let Some(node) = self.leaf.take() {
                emit_leaf(&mut self.writer, node)?;
            } else if let Some(reader) = self.reader.as_mut()
                && let Some(event) = reader.next_raw_event()
            {
                #[cfg(all(test, feature = "std"))]
                super::campaign_work::record(super::campaign_work::Work::WriterInputEvent);
                match event? {
                    XmlEvent::StartDocument { declaration } => {
                        if !self.fragments {
                            Sink::start_document(&mut self.writer, declaration.as_ref())?;
                        }
                    }
                    XmlEvent::EndDocument
                        if
                        // #[gamma::skip(match_guard.always_false, match_guard.always_true, match_guard.negate, tag = "equivalent", reason = "EndDocument is the final event from Events; the following loop iteration unconditionally calls Sink::end_document, which is idempotent at depth zero.")]
                        self.fragments => {}
                    event => forward_event(&event, reader.interner(), &mut self.writer)?,
                }
            } else {
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Events emits every scheduled element close before exhaustion; leaf output opens no elements, so final depth is zero and end_document returns Ok.")]
                Sink::end_document(&mut self.writer)?;
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The completed writer must record its termination.")]
                self.finished =
                    // #[gamma::skip(literal.bool_flip, tag = "timeout", reason = "Recording false leaves the completed writer running.")]
                    true;
            }
        }
    }
}

pub(super) fn emit_leaf<N: Navigator + ?Sized>(
    writer: &mut impl Sink<Error = Error>,
    node: NodeRef<'_, N>,
) -> Result<()> {
    debug_assert!(
        !matches!(node.kind(), NodeKind::Document | NodeKind::Element),
        "tree nodes use event traversal"
    );
    match node.kind() {
        NodeKind::Text => Sink::text(writer, &node.string_value()),
        NodeKind::CData => Sink::cdata(writer, &node.string_value()),
        NodeKind::Comment => Sink::comment(writer, &node.string_value()),
        NodeKind::ProcessingInstruction => Sink::processing_instruction(
            writer,
            node.pi_target()
                .expect("processing instruction has a target"),
            &node.string_value(),
        ),
        NodeKind::DocumentType => {
            let (name, public, system) = node.doctype_info().ok_or_else(|| {
                Error::malformed_tag(Position::START)
                    .with_context("navigator has a doctype node without doctype details")
            })?;
            Sink::doctype(writer, name, public, system)
        }
        NodeKind::Attribute | NodeKind::Namespace | NodeKind::Document | NodeKind::Element => {
            Ok(())
        }
    }
}

impl<S: Navigator + ?Sized> Iterator for WriterChunks<'_, S> {
    type Item = Result<BytesView>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        if let Some(error) = &self.failure {
            self.done = true;
            return Some(Err(error.clone()));
        }
        match self.advance() {
            Ok(Some(chunk)) => Some(Ok(chunk)),
            Ok(None) => {
                self.done = true;
                None
            }
            Err(error) => {
                self.done = true;
                self.failure = Some(error.clone());
                Some(Err(error))
            }
        }
    }
}

impl<S: Navigator + ?Sized> FusedIterator for WriterChunks<'_, S> {}

impl<S: Navigator + ?Sized> fmt::Debug for WriterChunks<'_, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WriterChunks")
            .field("done", &self.done)
            .field("failure", &self.failure)
            .finish_non_exhaustive()
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;
    use bytesbuf::mem::GlobalPool;

    #[test]
    fn writer_chunks_sets_done_when_exhausted_normally() {
        let doc = Document::parse(StringEventReader::from_str("<a/>")).expect("parse");
        let pool = GlobalPool::new();
        let mut chunks = doc.root().as_node().to_chunks(&pool);
        assert!(!chunks.done);
        for chunk in chunks.by_ref() {
            chunk.expect("chunk");
        }
        assert!(chunks.done);
        assert!(chunks.next().is_none());

        // Pre-failed construction emits its stored error once and then stops.
        let empty = Document::new().expect("empty document");
        let mut failed = empty.to_chunks(&pool);
        assert!(failed.failure().is_some());
        failed
            .next()
            .expect("initial failure item")
            .expect_err("empty document fails validation");
        assert!(failed.done);
        assert!(failed.next().is_none());
    }
}
