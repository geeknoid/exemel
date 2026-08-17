//! Write XML into memory without performing input or output operations.

use alloc::vec::Vec;

use crate::Error;
use crate::model::Declaration;
#[cfg(all(test, feature = "std"))]
use crate::sink::PendingBytesError;
use crate::sink::{Sink, SinkAttr, SinkNs};
#[cfg(all(test, feature = "std"))]
use std::io::{self, Write};

use crate::writer::emit::Emitter;
use crate::writer::options::WriterOptions;
#[cfg(test)]
use crate::writer::validate::validate_content_position;

/// Writes XML into a memory buffer instead of an output destination.
///
/// Shares serialization and validation with [`crate::stream::EventWriter`].
/// It encodes events into an internal buffer without writing to a destination.
/// Your application must drain this buffer.
/// Borrow the bytes with [`pending`](Self::pending), then clear them with [`clear_pending`](Self::clear_pending) after writing them.
/// With `std`, you can use `drain_into` instead.
/// If you never drain the buffer, it keeps the bytes for the whole document.
///
/// This type works on `no_std` targets because it needs no I/O destination.
/// To limit memory use, clear the pending bytes after writing each event or chunk.
///
/// The public event writers share this type's emitter for escaping, namespaces, and indentation.
///
/// # Terminating a document
/// [`finish`](Self::finish) consumes the writer and returns its pending bytes.
/// It rejects output that still has open elements. Fragments are permitted.
/// Always call it to detect a missing [`end_element`](Self::end_element).
/// Otherwise, the output can be incomplete and malformed without an error.
#[derive(Debug)]
pub(crate) struct PushWriter {
    emit: Emitter,
}

impl Default for PushWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl PushWriter {
    /// Create a push writer with default options.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::with_options(&WriterOptions::default())
    }

    /// Create a push writer with custom options.
    #[must_use]
    pub(crate) fn with_options(options: &WriterOptions) -> Self {
        Self {
            emit: Emitter::new(options.clone()),
        }
    }

    /// Create a push writer with custom options and output capacity.
    #[must_use]
    #[cfg(feature = "readwrite-dom")]
    pub(crate) fn with_options_and_capacity(options: &WriterOptions, capacity: usize) -> Self {
        Self {
            emit: Emitter::with_capacity(options.clone(), capacity),
        }
    }

    /// The encoded bytes produced so far and not yet cleared.
    #[must_use]
    #[cfg(any(feature = "schematron", feature = "xsd", test))]
    pub(crate) fn pending(&self) -> &[u8] {
        self.emit.pending()
    }

    /// Discard all pending bytes after the caller has written them somewhere.
    /// For a partial write, use [`consume_pending`](Self::consume_pending) instead.
    #[cfg(any(feature = "schematron", feature = "xsd", all(test, feature = "std")))]
    pub(crate) fn clear_pending(&mut self) {
        self.emit.clear_pending();
    }

    /// Acknowledge a successfully written prefix of [`pending`](Self::pending).
    ///
    /// # Errors
    /// Returns an error if `bytes` exceeds the pending length.
    #[cfg(all(test, feature = "std"))]
    pub(super) fn consume_pending(&mut self, bytes: usize) -> Result<(), PendingBytesError> {
        self.emit.consume_pending(bytes)
    }

    /// Extract unacknowledged bytes without checking completion.
    #[must_use]
    pub(crate) fn into_pending(self) -> Vec<u8> {
        self.emit.into_pending()
    }

    /// Write the pending bytes into `sink` and clear them.
    ///
    /// If no bytes are pending, this writes nothing.
    /// You can call it after each event without an empty write.
    ///
    /// # Errors
    /// Returns the destination's [`io::Error`] on failure. Successfully written
    /// prefixes are consumed. Only unwritten bytes remain available for a retry.
    #[cfg(all(test, feature = "std"))]
    pub(super) fn drain_into(&mut self, sink: &mut impl Write) -> io::Result<()> {
        while !self.pending().is_empty() {
            match sink.write(self.pending()) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(written) => self
                    .consume_pending(written)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// The qualified names of the elements that are currently open, outermost first.
    #[cfg(all(test, feature = "std"))]
    pub(super) fn open_elements(&self) -> impl ExactSizeIterator<Item = &str> {
        self.emit.open_elements().iter().map(|e| e.name.as_str())
    }

    /// Emit the XML declaration.
    ///
    /// # Errors
    /// Returns an [`Error`] if the declaration's version or encoding is not well-formed.
    pub(crate) fn start_document(
        &mut self,
        declaration: Option<&Declaration>,
    ) -> Result<(), Error> {
        Sink::start_document(&mut self.emit, declaration)
    }

    /// Emit a document type declaration.
    ///
    /// # Errors
    /// Returns an [`Error`] if the name or identifiers are not well-formed.
    pub(crate) fn doctype(
        &mut self,
        name: impl AsRef<str>,
        public_id: Option<&str>,
        system_id: Option<&str>,
    ) -> Result<(), Error> {
        Sink::doctype(&mut self.emit, name.as_ref(), public_id, system_id)
    }

    /// Emit a start tag and open a new element scope.
    ///
    /// # Errors
    /// Returns an [`Error`] if a name is not a legal XML name, if a prefix is not in scope, or
    /// if an attribute value contains a character XML cannot represent.
    pub(crate) fn start_element(
        &mut self,
        prefix: Option<&str>,
        local: impl AsRef<str>,
        attributes: &[SinkAttr<'_>],
        namespaces: &[SinkNs<'_>],
    ) -> Result<(), Error> {
        Sink::start_element(
            &mut self.emit,
            prefix,
            local.as_ref(),
            attributes,
            namespaces,
        )
    }

    /// Emit an end tag and close the innermost element scope.
    ///
    /// # Errors
    /// Returns an [`Error`] if the name is not a legal XML name or the prefix is not in scope.
    pub(crate) fn end_element(
        &mut self,
        prefix: Option<&str>,
        local: impl AsRef<str>,
    ) -> Result<(), Error> {
        Sink::end_element(&mut self.emit, prefix, local.as_ref())
    }

    /// Emit escaped character data.
    ///
    /// # Errors
    /// Returns an [`Error`] if the text contains a character illegal in XML.
    pub(crate) fn text(&mut self, text: impl AsRef<str>) -> Result<(), Error> {
        Sink::text(&mut self.emit, text.as_ref())
    }

    /// Emit a CDATA section.
    ///
    /// # Errors
    /// Returns an [`Error`] if the text contains a character illegal in XML.
    pub(crate) fn cdata(&mut self, text: impl AsRef<str>) -> Result<(), Error> {
        Sink::cdata(&mut self.emit, text.as_ref())
    }

    /// Emit a comment.
    ///
    /// # Errors
    /// Returns an [`Error`] if the text contains a character illegal in XML, or content that
    /// cannot appear in a comment.
    pub(crate) fn comment(&mut self, text: impl AsRef<str>) -> Result<(), Error> {
        Sink::comment(&mut self.emit, text.as_ref())
    }

    /// Emit a processing instruction.
    ///
    /// # Errors
    /// Returns an [`Error`] if the target or data is not well-formed.
    pub(crate) fn processing_instruction(
        &mut self,
        target: impl AsRef<str>,
        data: impl AsRef<str>,
    ) -> Result<(), Error> {
        Sink::processing_instruction(&mut self.emit, target.as_ref(), data.as_ref())
    }

    /// Emit `value` as escaped text.
    ///
    /// # Errors
    /// Rejects text outside the permitted content position.
    #[cfg(test)]
    pub(super) fn text_i64(&mut self, value: i64) -> Result<(), Error> {
        validate_content_position(&self.emit)?;
        self.emit.text_i64(value);
        Ok(())
    }

    /// Emit `value` as escaped text.
    ///
    /// # Errors
    /// Rejects text outside the permitted content position.
    #[cfg(test)]
    pub(super) fn text_u64(&mut self, value: u64) -> Result<(), Error> {
        validate_content_position(&self.emit)?;
        self.emit.text_u64(value);
        Ok(())
    }

    /// Emit `value` as escaped text.
    ///
    /// # Errors
    /// Rejects text outside the permitted content position.
    #[cfg(test)]
    pub(super) fn text_f64(&mut self, value: f64) -> Result<(), Error> {
        validate_content_position(&self.emit)?;
        self.emit.text_f64(value);
        Ok(())
    }

    /// Check element balance without consuming the writer.
    ///
    /// This is the non-consuming `Sink` completion hook. Use `finish` to also
    /// take ownership of pending output. Both permit fragments.
    ///
    /// # Errors
    /// Returns an [`Error`] that names any elements left open.
    /// The pending bytes remain available, but they form an incomplete document.
    /// Do not use them as a complete document.
    pub(crate) fn end_document(&mut self) -> Result<(), Error> {
        Sink::end_document(&mut self.emit)
    }

    /// Consume the writer and return its unacknowledged encoded bytes.
    ///
    /// This checks that every element is closed. Fragment output is permitted.
    ///
    ///
    /// # Errors
    /// Rejects output with unclosed elements.
    pub(crate) fn finish(mut self) -> Result<Vec<u8>, Error> {
        self.end_document()?;
        Ok(self.into_pending())
    }
}

/// Any code that sends XML events to a [`Sink`] can use the push writer without an I/O trait.
/// This includes readers that forward events directly.
impl Sink for PushWriter {
    type Error = Error;

    fn start_document(&mut self, declaration: Option<&Declaration>) -> Result<(), Error> {
        Self::start_document(self, declaration)
    }

    fn doctype(
        &mut self,
        name: &str,
        public_id: Option<&str>,
        system_id: Option<&str>,
    ) -> Result<(), Error> {
        Self::doctype(self, name, public_id, system_id)
    }

    fn start_element(
        &mut self,
        prefix: Option<&str>,
        local: &str,
        attributes: &[SinkAttr<'_>],
        namespaces: &[SinkNs<'_>],
    ) -> Result<(), Error> {
        Self::start_element(self, prefix, local, attributes, namespaces)
    }

    fn end_element(&mut self, prefix: Option<&str>, local: &str) -> Result<(), Error> {
        Self::end_element(self, prefix, local)
    }

    fn text(&mut self, text: &str) -> Result<(), Error> {
        Self::text(self, text)
    }

    fn cdata(&mut self, text: &str) -> Result<(), Error> {
        Self::cdata(self, text)
    }

    fn comment(&mut self, text: &str) -> Result<(), Error> {
        Self::comment(self, text)
    }

    fn processing_instruction(&mut self, target: &str, data: &str) -> Result<(), Error> {
        Self::processing_instruction(self, target, data)
    }

    fn end_document(&mut self) -> Result<(), Error> {
        Self::end_document(self)
    }
}

#[cfg(test)]
mod prevalidated_tests {
    #![expect(clippy::unwrap_used, reason = "unit tests")]

    use crate::sink::{Sink, SinkAttr, SinkNs};
    use crate::stream::WriterOptions;
    use crate::{writer::PrevalidatedPushWriter, writer::PushWriter};
    use alloc::string::String;
    use core::fmt;
    use core::str;
    use std::panic;

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn push_writer_retains_requested_output_capacity() {
        let mut writer = PushWriter::with_options_and_capacity(
            &WriterOptions::default().with_write_declaration(false),
            257,
        );
        writer.start_element(None, "r", &[], &[]).unwrap();
        writer.text("value").unwrap();
        writer.end_element(None, "r").unwrap();
        let output = writer.finish().unwrap();
        assert_eq!(output, b"<r>value</r>");
        assert!(output.capacity() >= 257);
    }

    #[test]
    fn prevalidated_writer_with_zero_capacity_preserves_output() {
        let mut w = PrevalidatedPushWriter::with_options_and_capacity(
            &WriterOptions::default().with_write_declaration(false),
            0,
        );

        Sink::start_element(&mut w, None, "root", &[], &[]).unwrap();
        Sink::start_element(&mut w, Some("p"), "item", &[], &[]).unwrap();
        Sink::end_element(&mut w, Some("p"), "item").unwrap();
        Sink::end_element(&mut w, None, "root").unwrap();
        Sink::end_document(&mut w).unwrap();

        assert_eq!(
            String::from_utf8(w.into_pending()).unwrap(),
            "<root><p:item></p:item></root>"
        );
    }

    #[test]
    fn prevalidated_and_push_sink_facades_forward_every_remaining_event() {
        let mut prevalidated =
            PrevalidatedPushWriter::with_options_and_capacity(&WriterOptions::default(), 0);
        Sink::start_document(&mut prevalidated, None).unwrap();
        Sink::doctype(&mut prevalidated, "root", None, None).unwrap();
        Sink::start_element(&mut prevalidated, None, "root", &[], &[]).unwrap();
        Sink::cdata(&mut prevalidated, "raw").unwrap();
        Sink::comment(&mut prevalidated, "comment").unwrap();
        Sink::processing_instruction(&mut prevalidated, "pi", "data").unwrap();
        Sink::end_element(&mut prevalidated, None, "root").unwrap();
        Sink::end_document(&mut prevalidated).unwrap();
        assert_eq!(
        prevalidated.into_pending(),
        b"<?xml version=\"1.0\"?>\n<!DOCTYPE root><root><![CDATA[raw]]><!--comment--><?pi data?></root>"
    );

        let mut push =
            PushWriter::with_options(&WriterOptions::default().with_write_declaration(false));
        push.start_element(None, "root", &[], &[]).unwrap();
        push.end_element(None, "root").unwrap();
        assert_eq!(push.into_pending(), b"<root></root>");
    }

    #[test]
    fn prevalidated_writer_preserves_bom_indentation_namespaces_attributes_and_mixed_content() {
        let mut w = PrevalidatedPushWriter::with_options_and_capacity(
            &WriterOptions::default()
                .with_write_declaration(false)
                .with_write_bom(true)
                .with_indent(Some("  ".into())),
            0,
        );
        let namespaces = [SinkNs {
            prefix: Some("p"),
            uri: "urn:p",
        }];
        let attributes = [SinkAttr {
            prefix: Some("p"),
            local: "id",
            value: "a&b",
        }];

        Sink::start_element(&mut w, None, "root", &[], &[]).unwrap();
        Sink::start_element(&mut w, Some("p"), "child", &attributes, &namespaces).unwrap();
        Sink::text(&mut w, "x\r<&").unwrap();
        Sink::start_element(&mut w, None, "inline", &[], &[]).unwrap();
        Sink::end_element(&mut w, None, "inline").unwrap();
        Sink::end_element(&mut w, Some("p"), "child").unwrap();
        Sink::end_element(&mut w, None, "root").unwrap();
        Sink::end_document(&mut w).unwrap();

        assert_eq!(
        w.into_pending(),
        b"\xEF\xBB\xBF<root>\n  <p:child xmlns:p=\"urn:p\" p:id=\"a&amp;b\">x&#13;&lt;&amp;<inline></inline></p:child>\n</root>"
    );
    }

    #[test]
    fn every_first_event_writes_a_requested_bom() {
        let options = || {
            WriterOptions::default()
                .with_write_declaration(false)
                .with_write_bom(true)
        };

        let mut doctype = PushWriter::with_options(&options());
        doctype.doctype("root", None, None).unwrap();
        assert_eq!(doctype.pending(), b"\xEF\xBB\xBF\n<!DOCTYPE root>");

        let mut cdata = PushWriter::with_options(&options());
        cdata.cdata("x").unwrap();
        assert_eq!(cdata.pending(), b"\xEF\xBB\xBF<![CDATA[x]]>");

        let mut comment = PushWriter::with_options(&options());
        comment.comment("x").unwrap();
        assert_eq!(comment.pending(), b"\xEF\xBB\xBF<!--x-->");

        let mut pi = PushWriter::with_options(&options());
        pi.processing_instruction("p", "x").unwrap();
        assert_eq!(pi.pending(), b"\xEF\xBB\xBF<?p x?>");

        let mut signed = PushWriter::with_options(&options());
        signed.text_i64(-1).unwrap();
        assert_eq!(signed.pending(), b"\xEF\xBB\xBF-1");
        let mut unsigned = PushWriter::with_options(&options());
        unsigned.text_u64(2).unwrap();
        assert_eq!(unsigned.pending(), b"\xEF\xBB\xBF2");
        let mut float = PushWriter::with_options(&options());
        float.text_f64(1.5).unwrap();
        assert_eq!(float.pending(), b"\xEF\xBB\xBF1.5");

        let mut declaration = PushWriter::with_options(&options());
        declaration.start_document(None).unwrap();
        assert_eq!(declaration.pending(), b"\xEF\xBB\xBF");

        let mut text = PushWriter::with_options(&options());
        text.text("value").unwrap();
        assert_eq!(text.pending(), b"\xEF\xBB\xBFvalue");

        let mut unmatched_end = PrevalidatedPushWriter::with_options_and_capacity(&options(), 0);
        Sink::end_element(&mut unmatched_end, None, "root").unwrap();
        assert_eq!(unmatched_end.into_pending(), b"\xEF\xBB\xBF</root>");
    }

    #[test]
    fn prevalidated_end_document_checks_the_balanced_stream_contract() {
        let result = panic::catch_unwind(|| {
            let mut writer = PrevalidatedPushWriter::with_options_and_capacity(
                &WriterOptions::default().with_write_declaration(false),
                0,
            );
            Sink::start_element(&mut writer, None, "root", &[], &[]).unwrap();
            let _ = Sink::end_document(&mut writer);
        });
        assert_eq!(result.is_err(), cfg!(debug_assertions));
    }

    #[test]
    fn prevalidated_writer_matches_push_writer_when_omitting_duplicate_namespaces() {
        fn drive<S: Sink>(sink: &mut S)
        where
            S::Error: fmt::Debug,
        {
            let root_ns = [
                SinkNs {
                    prefix: None,
                    uri: "urn:a",
                },
                SinkNs {
                    prefix: Some("p"),
                    uri: "urn:p",
                },
            ];
            let dup_ns = [
                SinkNs {
                    prefix: None,
                    uri: "urn:a",
                },
                SinkNs {
                    prefix: Some("p"),
                    uri: "urn:p",
                },
            ];
            let rebind_ns = [
                SinkNs {
                    prefix: None,
                    uri: "",
                },
                SinkNs {
                    prefix: Some("p"),
                    uri: "urn:p2",
                },
            ];
            sink.start_element(None, "root", &[], &root_ns).unwrap();
            sink.start_element(None, "dup", &[], &dup_ns).unwrap();
            sink.start_element(None, "empty", &[], &[]).unwrap();
            sink.end_element(None, "empty").unwrap();
            sink.start_element(None, "rebound", &[], &rebind_ns)
                .unwrap();
            sink.start_element(None, "inner-dup", &[], &rebind_ns)
                .unwrap();
            sink.end_element(None, "inner-dup").unwrap();
            sink.end_element(None, "rebound").unwrap();
            sink.end_element(None, "dup").unwrap();
            sink.start_element(None, "after", &[], &dup_ns).unwrap();
            sink.end_element(None, "after").unwrap();
            sink.end_element(None, "root").unwrap();
        }

        let options = WriterOptions::default()
            .with_write_declaration(false)
            .with_omit_duplicate_namespaces(true);

        let mut standard = PushWriter::with_options(&options);
        let mut prevalidated = PrevalidatedPushWriter::with_options_and_capacity(&options, 0);
        drive(&mut standard);
        drive(&mut prevalidated);

        let expected = standard.into_pending();
        let actual = prevalidated.into_pending();
        assert_eq!(actual, expected);
        assert_eq!(
            str::from_utf8(&actual).unwrap(),
            r#"<root xmlns="urn:a" xmlns:p="urn:p"><dup><empty></empty><rebound xmlns="" xmlns:p="urn:p2"><inner-dup></inner-dup></rebound></dup><after></after></root>"#
        );
    }
}
