//! Caller-fed record-stream XSLT transformation from encoded XML bytes.

use super::{MAX_EVENT_BYTES, OutputExchange, StreamMachine, TransformationItems};
use crate::reader::decode_buffer::DecodeBuffer;
use crate::reader::{PushReader, PushReaderStep};
use crate::{Error, Position, Result};
use alloc::boxed::Box;
use core::cell::OnceCell;
use core::num::NonZeroUsize;

/// A session that transforms chunks of encoded XML bytes with a [`StylesheetForStreaming`](super::StylesheetForStreaming).
///
/// Create a session with
/// [`StylesheetForStreaming::transform_bytes`](super::StylesheetForStreaming::transform_bytes).
/// The session does not read input or write output for you. It decodes the bytes in steps, in the
/// same way as [`IoEventReader`](crate::stream::adapters::IoEventReader). A chunk can end in the
/// middle of a character, a byte order mark (BOM), a declaration, or an XML token.
///
/// Each [`Self::push`] keeps its input until its iterator ends. An owned input moves into the
/// operation. A borrowed input stays borrowed until the operation ends. Read every item of the
/// iterator before you give more input. You can read output before the engine writes a complete
/// record.
///
/// At the real end of the input (EOF), call [`Self::finish`] and read every item of its iterator
/// to get the final output. If you drop an iterator before its end, the session is cancelled,
/// even after the last output chunk. The output chunks own their memory. They can outlive the
/// operation, the input, and the session. After a failure, the session ends, and later calls
/// return the original error. The output that you received before the failure can be partial.
///
/// # Examples
///
/// ```
/// use exemel::dom::Document;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xslt::{StylesheetForStreaming, TransformationItem};
///
/// let stylesheet = StylesheetForStreaming::compile(Document::parse(StringEventReader::from_str(r#"
///     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
///       <xsl:output method="xml" omit-xml-declaration="yes"/>
///       <xsl:template match="/"><out><xsl:apply-templates select="items/item"/></out></xsl:template>
///       <xsl:template match="item"><value><xsl:value-of select="@id"/></value></xsl:template>
///     </xsl:stylesheet>"#))?)?
/// .into_result()?;
/// let memory = bytesbuf::mem::GlobalPool::new();
/// let mut transform = stylesheet.transform_bytes(&memory)?;
///
/// let mut output = Vec::new();
/// for input in b"<items><item id='7'/></items>".chunks(5) {
///     for item in transform.push(input)? {
///         if let TransformationItem::Output(chunk) = item? {
///             output.extend(chunk.to_vec());
///         }
///     }
/// }
/// for item in transform.finish()? {
///     if let TransformationItem::Output(chunk) = item? {
///         output.extend(chunk.to_vec());
///     }
/// }
/// assert_eq!(output, b"<out><value>7</value></out>");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[must_use = "finish the byte session and exhaust its output iterator"]
#[derive(Debug)]
pub struct ByteTransformer<'a> {
    pub(super) machine: Option<Box<StreamMachine<'a>>>,
    pub(super) reader: PushReader,
    pub(super) decoder: DecodeBuffer,
    pub(super) failure: OnceCell<Error>,
    pub(super) exchange: Option<OutputExchange>,
    pub(super) output_chunk_size: NonZeroUsize,
}

impl<'s> ByteTransformer<'s> {
    /// Returns the maximum number of bytes in one output chunk. The default is 65,536.
    #[must_use]
    pub const fn output_chunk_size(&self) -> NonZeroUsize {
        self.output_chunk_size
    }

    /// Sets the maximum number of bytes in one output chunk and keeps the state of the session.
    pub fn with_output_chunk_size(mut self, size: NonZeroUsize) -> Self {
        self.output_chunk_size = size;
        if let Some(machine) = &mut self.machine {
            machine.renderer.writer.set_output_chunk_size(size);
        }
        self
    }

    /// Returns the first failure or cancellation of the session, if any.
    ///
    /// This method does not consume the session. It returns `None` before the first chunk and after
    /// each push whose iterator you read to the end. If you drop or forget an iterator before its
    /// end, this method returns a cancellation error. See
    /// [`EventTransformer::failure`](super::EventTransformer::failure) for an example.
    #[must_use]
    pub fn failure(&self) -> Option<&Error> {
        if self.machine.is_none() {
            Some(self.failure.get_or_init(|| {
                Error::cancelled(Position::START)
                    .with_context("transform cancelled by unfinished input operation")
            }))
        } else {
            self.failure.get()
        }
    }

    /// Gives the next chunk of encoded XML to the session and returns the items that it produces.
    ///
    /// A chunk can have any size. The session decodes it in pieces of limited size. The event,
    /// record, and document limits still apply. An empty chunk does not mean the end of the input.
    /// Always end the input with [`Self::finish`]. The output chunks do not borrow the input.
    ///
    /// # Errors
    ///
    /// Returns an earlier failure, a cancellation, or an error for input in the wrong order.
    /// Decoding errors, parser errors, and input shape errors come as items of the iterator.
    pub fn push<'a>(
        &'a mut self,
        chunk: impl AsRef<[u8]> + Send + 'a,
    ) -> Result<TransformationItems<'a>> {
        let mut machine = self.take_machine()?;
        let exchange = self.exchange.take().unwrap_or_default();
        let output = exchange.clone();
        let future = async move {
            let chunk: &[u8] = chunk.as_ref();
            let result = async {
                for part in chunk.chunks(8192) {
                    self.decoder.push_bytes(part)?;
                    self.drive(&mut machine, false, &output).await?;
                }
                Ok(())
            }
            .await;
            self.restore(machine, output, result)
        };
        Ok(TransformationItems::new(future, exchange))
    }

    /// Ends the input and returns the items of the final output.
    ///
    /// Read the iterator to the end. While you iterate, the session decodes the last bytes, makes
    /// sure that the XML is complete, and writes the closing output. The iterator owns the remaining
    /// work and consumes the session, so the session cannot be used again:
    ///
    /// ```compile_fail,E0382
    /// # use exemel::xslt::ByteTransformer;
    /// fn finish_twice(session: ByteTransformer<'_>) {
    ///     let _ = session.finish();
    ///     let _ = session.finish();
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an earlier failure or cancellation. Errors for incomplete encoded text or incomplete
    /// XML come as items of the iterator.
    pub fn finish(mut self) -> Result<TransformationItems<'s>> {
        let mut machine = self.take_machine()?;
        let exchange = self.exchange.take().unwrap_or_default();
        let output = exchange.clone();
        let future = async move {
            self.decoder.finish()?;
            self.drive(&mut machine, true, &output).await
        };
        Ok(TransformationItems::new(future, exchange))
    }

    fn restore(
        &mut self,
        machine: Box<StreamMachine<'s>>,
        exchange: OutputExchange,
        result: Result<()>,
    ) -> Result<()> {
        match result {
            Ok(()) => {
                self.machine = Some(machine);
                // #[gamma::skip(stmt.delete_assign, option.some_to_none, tag = "equivalent", reason = "OutputExchange only caches an empty Arc<SpinCell<Option<TransformationItem>>> allocation across push/finish; take().unwrap_or_default() allocates an equivalent empty exchange with identical outputs, errors, budgets and cancellation.")]
                self.exchange = Some(exchange);
                Ok(())
            }
            Err(error) => {
                self.failure.get_or_init(|| error.clone());
                Err(error)
            }
        }
    }

    /// Takes the machine for one input operation, or returns the failure or cancellation that
    /// ended the session.
    fn take_machine(&mut self) -> Result<Box<StreamMachine<'s>>> {
        if let Some(error) = self.failure() {
            return Err(error.clone());
        }
        Ok(self
            .machine
            .take()
            .expect("the session reports a cancellation whenever the machine is absent"))
    }

    fn release_consumed(&mut self) {
        let consumed = self.reader.consumed();
        self.reader.release_consumed(self.decoder.text(), consumed);
        self.decoder
            .drain_consumed(consumed, self.reader.line_base());
    }

    async fn drive(
        &mut self,
        machine: &mut StreamMachine<'_>,
        complete: bool,
        output: &OutputExchange,
    ) -> Result<()> {
        loop {
            match self.reader.next_event(self.decoder.text(), complete) {
                PushReaderStep::Event(event) => {
                    machine
                        .process(&event, self.reader.interner(), output)
                        .await?;
                }
                PushReaderStep::NeedMore
                    if
                    // #[gamma::skip(match_guard.always_true, tag = "equivalent", reason = "RawReader emits NeedMore only while complete is false; the forwarded complete flag instead produces an event or error for final input. This guard is therefore always true in the selected arm.")]
                    !complete =>
                {
                    self.release_consumed();
                    if self.decoder.buffered_len() > MAX_EVENT_BYTES {
                        return Err(Error::resource_limit(Position::START)
                            .with_context("streaming XSLT XML event exceeds 128 KiB"));
                    }
                    return Ok(());
                }
                PushReaderStep::Error(error) => return Err(error),
                // Complete input never needs more, and a reader without resource requests never
                // suspends for one, so the reader has ended after the machine accepted EndDocument.
                step => {
                    debug_assert!(
                        matches!(step, PushReaderStep::Eof) && machine.ended,
                        "the reader ends only after the machine accepts EndDocument"
                    );
                    // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "PushReaderStep::Eof is reached only with complete=true inside finish(mut self), which immediately returns machine.check_complete() and drops self along with self.reader and self.decoder; nothing observes the drained buffer.")]
                    self.release_consumed();
                    return machine.check_complete();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;
    use crate::xslt::{StylesheetForStreaming, TransformationItem};
    use alloc::format;
    use alloc::vec::Vec;

    #[test]
    fn byte_transformer_releases_consumed_input_across_chunks_past_event_limit() {
        let sheet = StylesheetForStreaming::compile(
            Document::parse(StringEventReader::from_str(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                  <xsl:output method="xml" omit-xml-declaration="yes"/>
                  <xsl:template match="/"><out><xsl:apply-templates select="root/item"/></out></xsl:template>
                  <xsl:template match="item"><row><xsl:value-of select="@id"/></row></xsl:template>
                </xsl:stylesheet>"#,
            ))
            .expect("valid stylesheet xml"),
        )
        .expect("compile step")
        .into_result()
        .expect("streamable stylesheet");
        let memory = bytesbuf::mem::GlobalPool::new();
        let mut transformer = sheet.transform_bytes(&memory).expect("byte transformer");
        let mut output = Vec::new();
        let mut drain = |items: crate::xslt::TransformationItems<'_>| {
            for item in items {
                if let TransformationItem::Output(chunk) = item.expect("transform chunk") {
                    output.extend(chunk.to_vec());
                }
            }
        };
        drain(transformer.push(b"<root>").expect("open root"));
        let record = format!("<item id=\"{}\"/>", "a".repeat(1000));
        for _ in 0..160 {
            drain(transformer.push(record.as_bytes()).expect("push record"));
        }
        drain(transformer.push(b"</root>").expect("close root"));
        drain(transformer.finish().expect("finish"));
        assert!(output.starts_with(b"<out><row>"));
        assert!(output.ends_with(b"</row></out>"));
        assert!(output.len() > 160_000);
    }
}
