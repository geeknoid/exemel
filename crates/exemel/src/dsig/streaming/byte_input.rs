use super::session::Session;
use crate::dsig::SignatureStep;
use crate::reader::decode_buffer::DecodeBuffer;
use crate::{Error, Position, Result};
use crate::{
    reader::PushReader,
    stream::{DtdPolicy, ReaderOptions},
};

#[derive(Debug)]
pub(super) struct ByteInput {
    reader: PushReader,
    decoder: DecodeBuffer,
    ready: bool,
    failure: Option<Error>,
}

impl ByteInput {
    pub(super) fn default_options() -> ReaderOptions {
        ReaderOptions::default().with_dtd(DtdPolicy::Prohibit)
    }

    pub(super) fn new(options: &ReaderOptions) -> Result<Self> {
        options.check_normalized()?;
        if options.dtd() != DtdPolicy::Prohibit {
            return Err(Error::unsupported_feature(Position::START)
                .with_context("incompatible signature XML reader options"));
        }
        Ok(Self {
            // DecodeBuffer limits source bytes; decoded UTF-8 can be larger.
            reader: PushReader::with_options(options).with_source_size_checked_externally(),
            decoder: DecodeBuffer::new(options.max_document_size())
                .with_max_declaration_len(options.declaration_limit()),
            ready: true,
            failure: None,
        })
    }

    pub(super) fn push<'s>(
        &'s mut self,
        session: &'s mut Session<'_>,
        bytes: impl AsRef<[u8]> + Send + 's,
    ) -> Result<SignatureStep<'s, ()>> {
        session.check_failure()?;
        self.check_active()?;
        self.ready = false;
        session.crypto.clone().run(async move {
            let bytes: &[u8] = bytes.as_ref();
            let result: Result<()> = async {
                for chunk in bytes.chunks(8192) {
                    #[cfg(all(test, feature = "std"))]
                    crate::dom::campaign_work::record(
                        crate::dom::campaign_work::Work::SignatureByteFeed,
                    );
                    self.decoder.push_bytes(chunk)?;
                    self.drain(session, false).await?;
                }

                Ok(())
            }
            .await;
            match result {
                Ok(()) => {
                    self.ready = true;
                    Ok(())
                }
                Err(error) => {
                    self.failure = Some(error.clone());
                    Err(error)
                }
            }
        })
    }

    pub(super) fn finish(
        mut self,
        mut session: Session<'_>,
    ) -> Result<SignatureStep<'_, Session<'_>>> {
        session.check_failure()?;
        self.check_active()?;
        session.crypto.clone().run(async move {
            self.decoder.finish()?;
            self.drain(&mut session, true).await?;
            Ok(session)
        })
    }

    fn check_active(&self) -> Result<()> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        if !self.ready {
            return Err(Error::cancelled(Position::START)
                .with_context("byte signature session is cancelled"));
        }
        Ok(())
    }

    async fn drain(&mut self, session: &mut Session<'_>, complete: bool) -> Result<()> {
        while let Some(event) = self
            .reader
            .next_event_without_resources(self.decoder.text(), complete)?
        {
            session.push_event(&event, self.reader.interner()).await?;
            let consumed = self.reader.consumed();
            self.reader.release_consumed(self.decoder.text(), consumed);
            self.decoder
                .drain_consumed(consumed, self.reader.line_base());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "std")]
    use alloc::format;
    #[cfg(feature = "std")]
    use alloc::vec::Vec;

    #[test]
    fn incompatible_reader_options_explain_the_signature_profile_constraint() {
        let error = ByteInput::new(&ReaderOptions::default().with_dtd(DtdPolicy::Parse))
            .expect_err("DTD parsing is outside the signature byte profile");
        assert_eq!(
            error.context(),
            Some("incompatible signature XML reader options")
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn byte_feeds_keep_bounded_decoder_work_at_exact_and_one_over_chunk_boundaries() {
        use crate::dom::campaign_work::{self, Work};
        for (length, feeds) in [(8192, 1), (8193, 2)] {
            let memory = bytesbuf::mem::GlobalPool::new();
            let mut session = Session::new(Vec::new(), &memory);
            let mut input = ByteInput::new(&ByteInput::default_options()).expect("byte input");
            let xml = format!("<r>{}</r>", "x".repeat(length - 7));
            let ((), work) = campaign_work::observe(|| {
                assert!(matches!(
                    input.push(&mut session, xml.as_bytes()).expect("feed"),
                    SignatureStep::Complete(())
                ));
            });
            assert_eq!(work.get(&Work::SignatureByteFeed), Some(&feeds));
            let SignatureStep::Complete(session) = input.finish(session).expect("finish input")
            else {
                unreachable!("no references request crypto");
            };
            assert!(matches!(
                session.finish().expect("finish session"),
                SignatureStep::Complete(_)
            ));
        }
    }
}
