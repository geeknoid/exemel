use crate::writer::output_chunk::DEFAULT_OUTPUT_CHUNK_SIZE;
use core::iter;

use alloc::boxed::Box;
use bytesbuf::mem::Memory;
use core::fmt;
use core::num::NonZeroUsize;

use super::svrl::{document_parts, needs_xml11};
use super::{SvrlChunks, ValidationMessage};
use crate::{Error, Position, Result};

pub(super) enum State {
    Ready,
    Failed(Error),
}

pub(super) fn cancelled() -> Error {
    Error::cancelled(Position::START)
        .with_context("SVRL serialization cancelled by an unfinished output iterator")
}

/// A session that writes findings as one SVRL document, in chunks.
///
/// SVRL (Schematron Validation Report Language) is the standard XML format for Schematron
/// results. Push each finding in report order with [`Self::push`]. Each push returns an
/// [`SvrlChunks`] operation that yields owned byte chunks. A chunk has at most 65,536 bytes by
/// default. The session keeps no earlier findings. A chunk can split a UTF-8 character or an
/// XML escape. Drain each operation through `None` before you push the next finding. If you
/// drop an operation before `None`, the session ends, even after the last chunk.
///
/// Call [`Self::finish`] only after the validation succeeds. Its chunks close the XML
/// document. If the validation fails, drop the session. The XML that you already received
/// then stays incomplete. A complete SVRL document can contain failed assertions, because
/// writing SVRL does not decide whether the instance is valid.
///
/// The first push writes the start tag of the document. A `finish` without a push writes an
/// empty document. The session performs no I/O and works without `std`. The chunks own their
/// storage, so they can outlive the finding, the operation, the session, and the memory
/// provider. You can await between chunks.
///
/// # Examples
///
/// ```
/// # #[cfg(feature = "std")]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use bytesbuf::mem::GlobalPool;
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::schematron::{Schematron, SvrlSerializer, ValidationItem};
/// use exemel::stream::adapters::StringEventReader;
///
/// let schema = Schematron::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<schema><pattern><rule context="item"><assert test="@id">No id.</assert></rule></pattern></schema>"#,
/// ))?)?
/// .into_result()?;
/// let instance = ReadOnlyDocument::parse(StringEventReader::from_str("<item/>"))?;
///
/// let memory = GlobalPool::new();
/// let mut serializer = SvrlSerializer::new(&memory);
/// let mut output = Vec::new();
/// for item in schema.validate(&instance) {
///     match item? {
///         ValidationItem::Document(request) => request.unavailable()?,
///         ValidationItem::Message(message) => {
///             for chunk in serializer.push(&message)? {
///                 chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
///             }
///         }
///     }
/// }
/// for chunk in serializer.finish()? {
///     chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
/// }
/// let svrl = String::from_utf8(output)?;
/// assert!(svrl.contains("<svrl:text>No id.</svrl:text>"));
/// assert!(svrl.ends_with("</svrl:schematron-output>"));
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "std"))]
/// # fn main() {}
/// ```
#[must_use = "finish serialization and exhaust its output iterator after successful validation"]
pub struct SvrlSerializer<'a> {
    memory: &'a (dyn Memory + Sync),
    state: State,
    started: bool,
    output_chunk_size: NonZeroUsize,
}

impl fmt::Debug for SvrlSerializer<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SvrlSerializer")
            .field("started", &self.started)
            .field("failed", &matches!(self.state, State::Failed(_)))
            .finish_non_exhaustive()
    }
}

impl<'m> SvrlSerializer<'m> {
    /// Creates a session that allocates the storage of its output chunks from `memory`.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "std")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::schematron::SvrlSerializer;
    ///
    /// let memory = GlobalPool::new();
    /// let serializer = SvrlSerializer::new(&memory);
    /// let mut output = Vec::new();
    /// for chunk in serializer.finish()? {
    ///     chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
    /// }
    /// // Without findings, the document is empty.
    /// assert_eq!(
    ///     String::from_utf8(output)?,
    ///     r#"<svrl:schematron-output xmlns:svrl="http://purl.oclc.org/dsdl/svrl"></svrl:schematron-output>"#,
    /// );
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "std"))]
    /// # fn main() {}
    /// ```
    pub fn new(memory: &'m (dyn Memory + Sync)) -> Self {
        Self {
            memory,
            state: State::Ready,
            started: false,
            output_chunk_size: DEFAULT_OUTPUT_CHUNK_SIZE,
        }
    }

    /// Returns the maximum number of bytes in one output chunk. The default is 65,536.
    #[must_use]
    pub const fn output_chunk_size(&self) -> NonZeroUsize {
        self.output_chunk_size
    }

    /// Returns the session with a new maximum number of bytes in one output chunk.
    ///
    /// The change does not reset the state of the session.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "std")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use bytesbuf::mem::GlobalPool;
    /// use core::num::NonZeroUsize;
    /// use exemel::schematron::SvrlSerializer;
    ///
    /// let memory = GlobalPool::new();
    /// let size = NonZeroUsize::new(16).ok_or("zero")?;
    /// let serializer = SvrlSerializer::new(&memory).with_output_chunk_size(size);
    /// assert_eq!(serializer.output_chunk_size(), size);
    /// let lengths: Vec<usize> = serializer.finish()?.map(|chunk| chunk.map(|c| c.len())).collect::<exemel::Result<_>>()?;
    /// assert!(lengths.iter().all(|&length| length <= 16));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "std"))]
    /// # fn main() {}
    /// ```
    pub const fn with_output_chunk_size(mut self, size: NonZeroUsize) -> Self {
        self.output_chunk_size = size;
        self
    }

    /// Returns an operation that writes one finding and yields its chunks.
    ///
    /// The operation borrows the finding until it ends. It copies and escapes no data before
    /// the first call to `next`. The [type documentation](Self) shows a full loop.
    ///
    /// # Errors
    ///
    /// Returns the earlier cancellation error if you dropped an operation before `None`.
    /// Returns an [`InvalidInput`](crate::ErrorCategory::InvalidInput) error, and writes
    /// nothing, for a finding with a control character that XML 1.0 does not allow. Only an
    /// XML 1.1 instance or schema can supply such a character. The output has no XML
    /// declaration, so it is XML 1.0 and cannot hold the character.
    /// [`ValidationReport::to_svrl`] writes such a report as XML 1.1.
    ///
    /// [`ValidationReport::to_svrl`]: super::ValidationReport::to_svrl
    pub fn push<'a>(&'a mut self, message: &'a ValidationMessage) -> Result<SvrlChunks<'a>> {
        if matches!(self.state, State::Ready) {
            super::svrl::validate_message(message)?;
        }
        if matches!(self.state, State::Ready) && needs_xml11(message) {
            return Err(Error::well_formedness(Position::START).with_context(
                "SVRL finding contains a control character that XML 1.0 does not allow",
            ));
        }
        self.operation(Some(message))
    }

    /// Returns an operation that closes the XML document, after a successful validation.
    ///
    /// Drain the operation through `None` to complete the document. The operation owns the
    /// remaining work and consumes the session, so you cannot finish twice:
    ///
    /// ```compile_fail,E0382
    /// # use exemel::schematron::SvrlSerializer;
    /// fn finish_twice(serializer: SvrlSerializer<'_>) {
    ///     let _ = serializer.finish();
    ///     let _ = serializer.finish();
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the earlier cancellation error if you dropped an operation before `None`.
    pub fn finish(self) -> Result<SvrlChunks<'m>> {
        if let State::Failed(error) = self.state {
            return Err(error);
        }
        Ok(SvrlChunks::new(
            None,
            self.memory,
            Box::new(document_parts(iter::empty(), !self.started, true)),
            true,
            self.output_chunk_size,
        ))
    }

    fn operation<'a>(
        &'a mut self,
        message: Option<&'a ValidationMessage>,
    ) -> Result<SvrlChunks<'a>> {
        match &self.state {
            State::Ready => {}
            State::Failed(error) => return Err(error.clone()),
        }
        let opening = !self.started;
        self.started = true;
        Ok(SvrlChunks::new(
            Some(&mut self.state),
            self.memory,
            Box::new(document_parts(message.into_iter(), opening, false)),
            false,
            self.output_chunk_size,
        ))
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use alloc::format;
    use alloc::string::String;
    use alloc::sync::Arc;
    use alloc::vec::Vec;
    use core::str;

    #[test]
    fn dec12_nonterminal_chunks_remain_cancellable_until_drained() {
        let memory = bytesbuf::mem::GlobalPool::new();
        let mut serializer = SvrlSerializer::new(&memory);
        let chunks = serializer.operation(None).expect("opening operation");
        assert!(format!("{chunks:?}").contains("finishing: false"));
        drop(chunks);
        assert_eq!(
            serializer
                .finish()
                .expect_err("unfinished nonterminal operation")
                .context(),
            Some("SVRL serialization cancelled by an unfinished output iterator")
        );
    }

    #[test]
    fn finishing_chunks_report_their_terminal_operation_and_emit_a_complete_empty_document() {
        let memory = bytesbuf::mem::GlobalPool::new();
        let mut chunks = SvrlSerializer::new(&memory).finish().expect("finish");
        let debug = format!("{chunks:?}");
        assert!(debug.contains("finishing: true"), "{debug}");
        let mut bytes = Vec::new();
        for chunk in chunks.by_ref() {
            chunk
                .expect("chunk")
                .consume_all_slices(|slice| bytes.extend_from_slice(slice));
        }
        let xml = str::from_utf8(&bytes).expect("UTF-8");
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str(xml),
        )
        .expect("complete SVRL XML");
        assert_eq!(
            document.document_element().expect("root").local_name(),
            "schematron-output"
        );
    }

    #[test]
    fn cancelled_svrl_serialization_keeps_its_error_ahead_of_new_control_character_validation() {
        let message = |text| {
            ValidationMessage::new(
                super::super::MessageKind::Report,
                None,
                None,
                Arc::from("true()"),
                String::from("/"),
                String::from(text),
                Vec::new(),
                Vec::new(),
            )
        };
        let memory = bytesbuf::mem::GlobalPool::new();
        let mut serializer = SvrlSerializer::new(&memory);
        let valid = message("valid");
        drop(serializer.push(&valid).expect("pending serialization"));
        for text in ["\u{1}", "\0"] {
            let invalid = message(text);
            let error = serializer
                .push(&invalid)
                .expect_err("earlier cancellation wins");
            assert_eq!(
                error.category(),
                Error::cancelled(Position::START).category()
            );
            assert_eq!(
                error.context(),
                Some("SVRL serialization cancelled by an unfinished output iterator")
            );
        }
    }
}
