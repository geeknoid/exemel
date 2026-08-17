use core::{error, fmt};

use super::IoEventWriter;
use crate::Error;

/// A reportable error that retains an unfinished blocking XML writer.
///
/// Call [`Self::into_writer`] to recover the writer and retry a destination failure.
/// A permanent XML failure cannot be retried. This error does not finish or flush the writer.
///
/// If you request the destination before you call `finish`, recover the writer and finish it once.
/// Do not write the document again.
///
/// ```
/// use exemel::model::XmlName;
/// use exemel::stream::adapters::IoEventWriter;
///
/// let memory = bytesbuf::mem::GlobalPool::new();
/// let mut writer = IoEventWriter::new(Vec::new(), &memory);
/// writer.document(XmlName::new("r"), |_| Ok(()))?;
/// let Err(error) = writer.into_inner_reportable() else {
///     return Err("the writer returned its destination before finish".into());
/// };
/// let mut writer = error.into_writer();
/// writer.finish()?;
/// let output = writer.into_inner_reportable().map_err(|error| error.error().clone())?;
/// assert_eq!(output, b"<?xml version=\"1.0\"?><r></r>");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct IoEventWriterIntoInnerError<'m, W> {
    writer: IoEventWriter<'m, W>,
    error: Error,
}

impl<'m, W> IoEventWriterIntoInnerError<'m, W> {
    pub(super) fn new(writer: IoEventWriter<'m, W>, error: Error) -> Self {
        Self { writer, error }
    }

    /// Returns the writer unchanged, including its pending output.
    pub fn into_writer(self) -> IoEventWriter<'m, W> {
        self.writer
    }

    /// Returns the failure, or the error that says finalization did not succeed.
    #[must_use]
    pub fn error(&self) -> &Error {
        &self.error
    }
}

impl<W> fmt::Debug for IoEventWriterIntoInnerError<'_, W> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IoEventWriterIntoInnerError")
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl<W> fmt::Display for IoEventWriterIntoInnerError<'_, W> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(f)
    }
}

impl<W> error::Error for IoEventWriterIntoInnerError<'_, W> {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        self.error.source()
    }
}
