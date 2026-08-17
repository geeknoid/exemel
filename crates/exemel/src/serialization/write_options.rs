use super::{Error, Limits};
use crate::stream::WriterOptions;

/// The XML writer options and mapping limits for writing a Rust value as a complete document.
///
/// Pass it to the `_with_options` methods of [`ToXmlEvents`](super::ToXmlEvents).
/// Use the writer options to control the XML declaration, the indentation, and the output encoding.
/// The document methods reject writer options in fragment mode, before they start the encoder or write output.
/// To write a fragment, use an element encoder with an event writer in fragment mode.
///
/// # Examples
///
/// ```
/// use exemel::model::XmlName;
/// use exemel::serialization::{self, Limits, ToXmlEvents, WriteOptions};
/// use exemel::stream::WriterOptions;
///
/// let options = WriteOptions::new()
///     .with_writer_options(WriterOptions::new().with_write_declaration(false))
///     .with_limits(Limits::default().with_scalar_bytes(8));
/// let text = 42_u32.to_xml_string_with_options(XmlName::new("n"), &options)?;
/// assert_eq!(text, "<n>42</n>");
/// # Ok::<(), serialization::Error>(())
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct WriteOptions {
    writer: WriterOptions,
    limits: Limits,
}

impl WriteOptions {
    /// Creates options with the default writer options and the default limits.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the XML writer options and keeps the mapping limits.
    #[must_use]
    pub fn with_writer_options(mut self, options: WriterOptions) -> Self {
        self.writer = options;
        self
    }

    /// Sets the mapping limits and keeps the XML writer options.
    #[must_use]
    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Returns the XML writer options.
    #[must_use]
    pub const fn writer_options(&self) -> &WriterOptions {
        &self.writer
    }

    /// Returns the mapping limits.
    #[must_use]
    pub const fn limits(&self) -> &Limits {
        &self.limits
    }

    pub(super) fn check_document(&self) -> Result<(), Error> {
        if self.writer.fragments() {
            return Err(Error::mapping(
                "document output does not accept fragment mode",
            ));
        }
        Ok(())
    }
}
