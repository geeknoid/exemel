/// A small set of classes that groups every kind of [`Error`](crate::Error).
///
/// [`Error::category`](crate::Error::category) returns the class of an error. Use it to decide
/// what to do with a failure, for example whether to retry, to report bad input, or to raise a
/// limit. Do not match on the message text, because the text can change.
///
/// The enum is `#[non_exhaustive]`, so later versions can add categories. A `match` on it must
/// have a wildcard arm.
///
/// Some operations finish and report invalid content without an error, for example a schema
/// validation or a signature check. For these operations, inspect the result as well as the
/// error.
///
/// # Examples
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::{Error, ErrorCategory};
/// use exemel::stream::ReaderOptions;
/// use exemel::stream::adapters::StringEventReader;
///
/// fn advice(error: &Error) -> &'static str {
///     match error.category() {
///         ErrorCategory::InvalidInput => "fix the document",
///         ErrorCategory::UnsupportedFeature => "change the configuration or reject the document",
///         ErrorCategory::ResourceLimit => "raise the limit or reject the document",
///         _ => "report a bug",
///     }
/// }
///
/// // The hardened configuration prohibits DTDs.
/// let options = ReaderOptions::hardened();
/// let xml = "<!DOCTYPE note><note/>";
/// let mut reader = StringEventReader::from_str_with_options(xml, &options);
/// let mut failure = None;
/// while let Some(event) = reader.next_event() {
///     failure = event.err().or(failure);
/// }
/// let error = failure.ok_or("the reader accepted the document")?;
/// assert!(error.is_dtd_prohibited());
/// assert_eq!(advice(&error), "change the configuration or reject the document");
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorCategory {
    /// The input is not well-formed, or an argument is not valid.
    InvalidInput,
    /// The input or the call needs a feature that the processing mode does not support.
    ///
    /// For example, a document has a `<!DOCTYPE>` but the reader configuration prohibits DTDs.
    UnsupportedFeature,
    /// The input exceeded a configured limit or the storage capacity of a document.
    ResourceLimit,
    /// The caller abandoned an unfinished operation, so the session cannot continue.
    Cancelled,
    /// The caller called a method that the object cannot accept in its current state.
    InvalidState,
    /// Input or output that the caller controls failed, such as a file read or a socket write.
    Io,
}
