//! Private collection adapters for report-based test and benchmark assertions.
#![expect(unused_imports, reason = "shared test and benchmark support")]
#![allow(
    dead_code,
    reason = "several targets compile this module, and not every target triggers the lint"
)]
extern crate alloc;
use alloc::format;
use alloc::vec::Vec;
use exemel::dom::{Navigator, NodeHandle};
use exemel::schematron::{
    DocValidator, Schematron, ValidationItem, ValidationMessage, ValidationOptions,
    ValidationReport,
};

pub(crate) fn ordered_messages(
    messages: impl Iterator<Item = ValidationMessage>,
) -> Vec<ValidationMessage> {
    let mut messages: Vec<_> = messages.collect();
    messages.sort_by_cached_key(|message| format!("{message:?}"));
    messages
}

pub(crate) fn collect_report(validator: DocValidator<'_>) -> exemel::Result<ValidationReport> {
    validator
        .map(|item| match item? {
            ValidationItem::Message(message) => Ok(message),
            ValidationItem::Document(request) => {
                request.unavailable()?;
                unreachable!("required documents cannot be unavailable")
            }
        })
        .collect()
}

pub(crate) trait CollectValidation {
    fn collect_validation(&self, doc: &dyn Navigator) -> exemel::Result<ValidationReport>;
    fn collect_validation_with_options(
        &self,
        doc: &dyn Navigator,
        options: &ValidationOptions,
    ) -> exemel::Result<ValidationReport>;
}

impl CollectValidation for Schematron {
    fn collect_validation(&self, doc: &dyn Navigator) -> exemel::Result<ValidationReport> {
        collect_report(self.validate(doc))
    }
    fn collect_validation_with_options(
        &self,
        doc: &dyn Navigator,
        options: &ValidationOptions,
    ) -> exemel::Result<ValidationReport> {
        collect_report(self.validate_with_options(doc, options.clone()))
    }
}

mod streaming {
    use super::*;
    use exemel::model::XmlEvent;
    #[cfg(feature = "std")]
    use exemel::schematron::ByteValidator;
    use exemel::schematron::{EventValidator, SchematronForStreaming};
    #[cfg(feature = "std")]
    use exemel::stream::ReaderOptions;
    use exemel::stream::adapters::EventReader;

    pub(crate) trait CollectStreamingValidation {
        fn collect_reader<'a>(
            &self,
            reader: &mut (impl EventReader<'a> + ?Sized),
        ) -> exemel::Result<ValidationReport> {
            let mut messages = Vec::new();
            self.collect_reader_with(reader, |message| messages.push(message))?;
            Ok(messages.into_iter().collect())
        }
        fn collect_reader_with<'a>(
            &self,
            reader: &mut (impl EventReader<'a> + ?Sized),
            sink: impl FnMut(ValidationMessage),
        ) -> exemel::Result<()>;
        fn collected_events(&self) -> CollectedEvents<'_>;
        #[cfg(feature = "std")]
        fn collected_bytes(&self) -> CollectedBytes<'_> {
            self.collected_bytes_with_options(&ReaderOptions::default())
        }
        #[cfg(feature = "std")]
        fn collected_bytes_with_options(&self, options: &ReaderOptions) -> CollectedBytes<'_>;
    }

    impl CollectStreamingValidation for SchematronForStreaming {
        fn collect_reader_with<'a>(
            &self,
            reader: &mut (impl EventReader<'a> + ?Sized),
            mut sink: impl FnMut(ValidationMessage),
        ) -> exemel::Result<()> {
            let mut session = self.validate_events();
            while let Some(event) = reader.next_event() {
                for message in session.push(&event?)? {
                    sink(message?);
                }
            }
            session.finish()
        }
        fn collected_events(&self) -> CollectedEvents<'_> {
            CollectedEvents {
                session: self.validate_events(),
                messages: Vec::new(),
            }
        }
        #[cfg(feature = "std")]
        fn collected_bytes_with_options(&self, options: &ReaderOptions) -> CollectedBytes<'_> {
            CollectedBytes {
                session: self
                    .byte_validator_with_options(options)
                    .expect("compatible reader options"),
                messages: Vec::new(),
            }
        }
    }

    pub(crate) struct CollectedEvents<'a> {
        session: EventValidator<'a>,
        messages: Vec<ValidationMessage>,
    }
    impl CollectedEvents<'_> {
        pub(crate) fn push(&mut self, event: &XmlEvent<'_, '_>) -> exemel::Result<()> {
            self.messages.extend(
                self.session
                    .push(event)?
                    .collect::<exemel::Result<Vec<_>>>()?,
            );
            Ok(())
        }
        pub(crate) fn finish(self) -> exemel::Result<ValidationReport> {
            self.session.finish()?;
            Ok(self.messages.into_iter().collect())
        }
    }
    #[cfg(feature = "std")]
    pub(crate) struct CollectedBytes<'a> {
        session: ByteValidator<'a>,
        messages: Vec<ValidationMessage>,
    }
    #[cfg(feature = "std")]
    impl CollectedBytes<'_> {
        pub(crate) fn push(&mut self, bytes: impl AsRef<[u8]>) -> exemel::Result<()> {
            self.messages.extend(
                self.session
                    .push(bytes.as_ref())?
                    .collect::<exemel::Result<Vec<_>>>()?,
            );
            Ok(())
        }
        pub(crate) fn finish(mut self) -> exemel::Result<ValidationReport> {
            self.messages
                .extend(self.session.finish()?.collect::<exemel::Result<Vec<_>>>()?);
            Ok(self.messages.into_iter().collect())
        }
    }
}
pub(crate) use streaming::*;
