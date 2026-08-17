use super::WriterOptions;
use super::emit::Emitter;
use crate::sink::{Sink, SinkAttr, SinkNs};
use crate::{Declaration, Error};
use alloc::vec::Vec;

/// A sans-I/O writer for event streams whose structure, names, and content were already validated.
#[derive(Debug)]
pub(crate) struct PrevalidatedPushWriter {
    emit: Emitter,
}

impl PrevalidatedPushWriter {
    /// Create a prevalidated writer with custom options and output capacity.
    #[must_use]
    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Dec10:cf5c7bb849e5 Default-shadowing the output capacity changes only initial allocation and the subsequent private growth strategy. Encoding/options and every append remain unchanged.")]
    pub(crate) fn with_options_and_capacity(options: &WriterOptions, capacity: usize) -> Self {
        Self {
            emit: Emitter::with_capacity(options.clone(), capacity),
        }
    }

    /// Consume the writer and return its encoded bytes.
    #[must_use]
    pub(crate) fn into_pending(self) -> Vec<u8> {
        self.emit.into_pending()
    }
}

impl Sink for PrevalidatedPushWriter {
    type Error = Error;

    fn start_document(&mut self, declaration: Option<&Declaration>) -> Result<(), Error> {
        self.emit.validate_configuration()?;
        self.emit.start_document(declaration);
        Ok(())
    }

    fn doctype(
        &mut self,
        name: &str,
        public_id: Option<&str>,
        system_id: Option<&str>,
    ) -> Result<(), Error> {
        self.emit.doctype(name, public_id, system_id);
        Ok(())
    }

    fn start_element(
        &mut self,
        prefix: Option<&str>,
        local: &str,
        attributes: &[SinkAttr<'_>],
        namespaces: &[SinkNs<'_>],
    ) -> Result<(), Error> {
        self.emit
            .start_element_prevalidated(prefix, local, attributes, namespaces);
        Ok(())
    }

    fn end_element(&mut self, prefix: Option<&str>, local: &str) -> Result<(), Error> {
        self.emit.end_element(prefix, local);
        Ok(())
    }

    fn text(&mut self, text: &str) -> Result<(), Error> {
        self.emit.text(text);
        Ok(())
    }

    fn cdata(&mut self, text: &str) -> Result<(), Error> {
        self.emit.cdata(text);
        Ok(())
    }

    fn comment(&mut self, text: &str) -> Result<(), Error> {
        self.emit.comment(text);
        Ok(())
    }

    fn processing_instruction(&mut self, target: &str, data: &str) -> Result<(), Error> {
        self.emit.processing_instruction(target, data);
        Ok(())
    }

    fn end_document(&mut self) -> Result<(), Error> {
        debug_assert!(
            self.emit.end_document().is_empty(),
            "prevalidated documents end with no buffered output"
        );
        Ok(())
    }
}
