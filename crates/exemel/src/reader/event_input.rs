use super::decode_buffer::DecodeBuffer;
use core::fmt;

use super::{PushReader, ReaderOptions};
use crate::{Error, Interner, XmlEvent};

/// Incremental encoded input, with bounded copies and prompt prefix reclamation.
pub(crate) struct EventInput {
    pub(crate) reader: PushReader,
    decoder: DecodeBuffer,
}

impl fmt::Debug for EventInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventInput")
            .field("buffered_bytes", &self.decoder.buffered_len())
            .finish_non_exhaustive()
    }
}

impl EventInput {
    pub(crate) fn new(options: ReaderOptions) -> Self {
        Self {
            reader: PushReader::with_options(&options).with_source_size_checked_externally(),
            decoder: DecodeBuffer::new(options.max_document_size())
                .with_max_declaration_len(options.declaration_limit()),
        }
    }

    pub(crate) fn push<E: From<Error>>(
        &mut self,
        chunk: &[u8],
        mut consume: impl FnMut(&XmlEvent<'_>, &Interner) -> Result<(), E>,
    ) -> Result<(), E> {
        for part in chunk.chunks(8192) {
            self.decoder.push_bytes(part)?;
            self.drive(false, &mut consume)?;
        }
        Ok(())
    }

    pub(crate) fn finish<E: From<Error>>(
        &mut self,
        mut consume: impl FnMut(&XmlEvent<'_>, &Interner) -> Result<(), E>,
    ) -> Result<(), E> {
        self.decoder.finish()?;
        self.drive(true, &mut consume)
    }

    fn drive<E: From<Error>>(
        &mut self,
        complete: bool,
        consume: &mut impl FnMut(&XmlEvent<'_>, &Interner) -> Result<(), E>,
    ) -> Result<(), E> {
        while let Some(event) = self
            .reader
            .next_event_without_resources(self.decoder.text(), complete)?
        {
            consume(&event, self.reader.interner())?;
        }
        let consumed = self.reader.consumed();
        self.reader.release_consumed(self.decoder.text(), consumed);
        self.decoder
            .drain_consumed(consumed, self.reader.line_base());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;
    use alloc::string::String;
    use alloc::vec;

    #[test]
    fn interrupted_campaign_decode_errors_do_not_forward_events_from_the_rejected_admission_step() {
        for invalid_offset in [8191, 8192] {
            let mut input = EventInput::new(ReaderOptions::default());
            let mut bytes = vec![b' '; invalid_offset];
            bytes[..3].copy_from_slice(b"<r>");
            bytes.push(0xff);
            let mut forwarded = 0;
            let error = input
                .push(&bytes, |_, _| {
                    forwarded += 1;
                    Ok::<_, Error>(())
                })
                .expect_err("invalid UTF-8 must reject its admission step");
            assert!(error.is_invalid_encoding());
            assert_eq!(forwarded, if invalid_offset == 8191 { 0 } else { 2 });
        }
    }

    #[test]
    fn interrupted_campaign_debug_identifies_incremental_input_and_buffered_bytes() {
        let mut input = EventInput::new(ReaderOptions::default());
        input
            .decoder
            .push_bytes(b"<incomplete")
            .expect("the partial UTF-8 input is valid");
        assert_eq!(
            format!("{input:?}"),
            "EventInput { buffered_bytes: 11, .. }"
        );
    }

    #[test]
    fn encoded_source_limit_does_not_limit_decoded_utf8() {
        let bytes = b"<?xml version='1.0' encoding='iso-8859-1'?><r>\xe9\xe9</r>";
        for size in [1, bytes.len()] {
            for limit in [bytes.len(), bytes.len() - 1] {
                let mut input =
                    EventInput::new(ReaderOptions::default().with_max_document_size(limit));
                let mut text = String::new();
                let mut consume = |event: &XmlEvent<'_>, _: &Interner| -> Result<(), Error> {
                    if let XmlEvent::Text(value) = event {
                        text.push_str(value.as_str());
                    }
                    Ok(())
                };
                let result = bytes
                    .chunks(size)
                    .try_for_each(|chunk| input.push(chunk, &mut consume))
                    .and_then(|()| input.finish(&mut consume));
                if limit == bytes.len() {
                    assert!(matches!(result, Ok(())));
                    assert_eq!(text, "éé");
                } else {
                    assert!(result.is_err_and(
                        |error| error.category() == crate::ErrorCategory::ResourceLimit
                    ));
                }
            }
        }
    }
}
