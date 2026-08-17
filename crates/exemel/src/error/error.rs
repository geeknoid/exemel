use crate::error::{ErrorCategory, ErrorKind, Position};
use alloc::boxed::Box;
#[cfg(feature = "std")]
use alloc::string::ToString;
use alloc::sync::Arc;
#[cfg(any(feature = "xsd", feature = "schematron", feature = "xslt"))]
use alloc::vec;
#[cfg(any(feature = "xsd", feature = "schematron", feature = "xslt"))]
use alloc::vec::Vec;
use core::convert::Infallible;
use core::fmt::Write as _;
use core::hash;
use core::str::Utf8Error;
use core::{error, fmt, result};

#[cfg(feature = "std")]
use std::backtrace::Backtrace;
#[cfg(feature = "std")]
use std::io;

/// An XML processing failure with a kind, a [`Position`], and optional context.
///
/// Every fallible operation in this crate returns this type through [`Result`]. An error has
/// these parts:
///
/// - A kind, such as a malformed tag or an undefined entity. Each `is_*` method tests for one kind.
/// - A category from [`Self::category`]. Each [`ErrorCategory`] value groups several kinds.
/// - A position from [`Self::position`], with the line, column, and byte offset of the failure.
/// - Optional context from [`Self::context`], such as the name that caused the failure.
/// - An optional cause, which [`source`](core::error::Error::source) returns.
///
/// Branch on the category or on the `is_*` methods. Do not parse the message text, because the
/// text can change between versions. Your own code can use the named constructors, such as
/// [`Self::malformed_tag`], to report a failure in the same form as the crate.
///
/// The [`Display`](core::fmt::Display) output has the form
/// `{message} at line L, column C: {context}`. It escapes control characters and shows at
/// most 1,024 bytes of context, followed by `...`.
/// [`Self::context`] still returns the full text.
///
/// The display output never includes the cause. Every error in this crate follows one rule. It
/// either prints its inner error or returns it from `source`, but never both. So a report that
/// walks the `source` chain does not show the same text twice. The context is free text, so it
/// can still describe the cause in words. For example, `Error::io` (with the `std` feature)
/// puts the I/O message in the context, and [`Self::with_source`] keeps the original error for
/// `source`.
///
/// The type is one pointer wide, so a [`Result`] that carries it stays small. With the `std`
/// feature, each error can capture a backtrace (a record of the calls that led to the error).
/// The `RUST_BACKTRACE` environment variable controls the capture. Two errors are equal if
/// their kind, position, context, and I/O error kind are equal. The comparison ignores the
/// cause and the backtrace.
///
/// # Examples
///
/// Read a document and branch on the kind of failure:
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::ErrorCategory;
/// use exemel::stream::adapters::StringEventReader;
///
/// let mut reader = StringEventReader::from_str("<order>\n  <item></order>");
/// let error = loop {
///     match reader.next_event() {
///         Some(Ok(_)) => {}
///         Some(Err(error)) => break error,
///         None => return Err("the reader accepted the document".into()),
///     }
/// };
///
/// assert!(error.is_mismatched_end_tag());
/// assert_eq!(error.category(), ErrorCategory::InvalidInput);
/// assert_eq!(error.position().line, 2);
/// assert!(error.to_string().starts_with("mismatched end tag at line 2"));
/// # Ok(())
/// # }
/// ```
///
/// Create an error in your own code:
///
/// ```
/// use exemel::{Error, Position};
///
/// let error = Error::malformed_tag(Position::new(7, 2, 3))
///     .with_context("expected a closing bracket");
/// assert!(error.is_malformed_tag());
/// assert_eq!(error.position().byte_offset, 7);
/// assert_eq!(
///     error.to_string(),
///     "malformed tag at line 2, column 3: expected a closing bracket",
/// );
/// ```
pub struct Error {
    inner: Box<Inner>,
}

/// The error's fields, boxed so that [`Error`] is one pointer wide and does not widen the
/// `Result`s that carry it.
struct Inner {
    kind: ErrorKind,
    position: Position,
    context: Option<Box<str>>,
    source: Option<Arc<dyn error::Error + Send + Sync>>,
    #[cfg(feature = "std")]
    io_error_kind: Option<io::ErrorKind>,
    #[cfg(feature = "std")]
    backtrace: Backtrace,
}

const _: () = {
    assert!(
        size_of::<Error>() == size_of::<usize>(),
        "Error must stay one pointer wide"
    );
    assert!(
        size_of::<result::Result<(), Error>>() == size_of::<usize>(),
        "Result<(), Error> must stay one pointer wide"
    );
};

impl Error {
    /// Creates an error in the given category at `position`.
    ///
    /// Use this constructor when a failure fits a category but none of the specific kinds. The
    /// error gets a general kind for the category. For example, [`ErrorCategory::InvalidInput`]
    /// gives a well-formedness error.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::{Error, ErrorCategory, Position};
    ///
    /// let error = Error::from_category(ErrorCategory::Io, Position::START)
    ///     .with_context("the catalog server is offline");
    /// assert_eq!(error.category(), ErrorCategory::Io);
    /// assert_eq!(error.position(), Position::START);
    /// ```
    #[must_use]
    pub fn from_category(category: ErrorCategory, position: Position) -> Self {
        let kind = match category {
            ErrorCategory::InvalidInput => ErrorKind::WellFormedness,
            ErrorCategory::UnsupportedFeature => ErrorKind::UnsupportedFeature,
            ErrorCategory::ResourceLimit => ErrorKind::ResourceLimit,
            ErrorCategory::Cancelled => ErrorKind::Cancelled,
            ErrorCategory::InvalidState => ErrorKind::InvalidState,
            ErrorCategory::Io => ErrorKind::Io,
        };
        Self::new(kind, position)
    }

    /// Construct an error of the specified internal classification.
    #[must_use]
    pub(crate) fn new(kind: ErrorKind, position: Position) -> Self {
        Self {
            inner: Box::new(Inner {
                kind,
                position,
                context: None,
                source: None,
                #[cfg(feature = "std")]
                io_error_kind: None,
                #[cfg(feature = "std")]
                backtrace: Backtrace::capture(),
            }),
        }
    }

    /// Returns the error with `context` attached.
    ///
    /// The context is free text that explains the failure, such as the name that caused it. It
    /// replaces any earlier context. The display output shows at most 1,024 bytes of it, but
    /// [`Self::context`] returns the full text.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::{Error, Position};
    ///
    /// let error = Error::invalid_name(Position::new(5, 1, 6)).with_context("2nd-title");
    /// assert_eq!(error.context(), Some("2nd-title"));
    /// assert_eq!(error.to_string(), "invalid XML name at line 1, column 6: 2nd-title");
    ///
    /// let long = Error::invalid_name(Position::START).with_context("a".repeat(2000));
    /// assert!(long.to_string().ends_with("..."));
    /// assert_eq!(long.context().map(str::len), Some(2000));
    /// ```
    #[must_use]
    pub fn with_context(mut self, context: impl Into<Box<str>>) -> Self {
        self.inner.context = Some(context.into());
        self
    }

    /// Returns the error with `source` kept as its cause.
    ///
    /// [`source`](core::error::Error::source) returns the cause, so a caller can inspect or
    /// downcast it. The display output does not include the cause. Use this method when you
    /// turn another error into an [`Error`], for example the error of an application loader.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use std::error::Error as _;
    /// use std::num::ParseIntError;
    /// use exemel::{Error, ErrorCategory, Position};
    ///
    /// let cause = "12x".parse::<u32>().err().ok_or("the quantity parsed")?;
    /// let error = Error::from_category(ErrorCategory::InvalidInput, Position::new(14, 2, 9))
    ///     .with_context(format!("bad quantity: {cause}"))
    ///     .with_source(cause);
    ///
    /// assert!(error.to_string().ends_with("bad quantity: invalid digit found in string"));
    /// let source = error.source().ok_or("missing source")?;
    /// assert!(source.downcast_ref::<ParseIntError>().is_some());
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn with_source(mut self, source: impl error::Error + Send + Sync + 'static) -> Self {
        self.inner.source = Some(Arc::new(source));
        self
    }

    /// Returns this error as a list with one compilation diagnostic.
    ///
    /// The diagnostic copies the context (or the message), the category, and the position. It
    /// has no document location and no element path, because the error does not record them.
    /// This method needs the `xsd`, `schematron`, or `xslt` feature. See
    /// [`CompilationDiagnostic`](crate::compile::CompilationDiagnostic).
    #[cfg(any(feature = "xsd", feature = "schematron", feature = "xslt"))]
    #[must_use]
    pub fn diagnostics(&self) -> Vec<crate::CompilationDiagnostic> {
        vec![
            crate::CompilationDiagnostic::new(
                self.context().unwrap_or_else(|| self.inner.kind.message()),
            )
            .with_category(self.category())
            .with_position(self.position()),
        ]
    }

    /// Returns the processing category of the error.
    ///
    /// The category does not depend on the message text, so it is safe to branch on. See
    /// [`ErrorCategory`] for an example.
    #[must_use]
    pub const fn category(&self) -> ErrorCategory {
        match self.inner.kind {
            ErrorKind::UnsupportedFeature | ErrorKind::DtdProhibited => {
                ErrorCategory::UnsupportedFeature
            }
            ErrorKind::ResourceLimit
            | ErrorKind::EntityLimitExceeded
            | ErrorKind::DepthLimitExceeded
            | ErrorKind::CapacityExceeded => ErrorCategory::ResourceLimit,
            ErrorKind::Cancelled => ErrorCategory::Cancelled,
            ErrorKind::InvalidState => ErrorCategory::InvalidState,
            ErrorKind::Io => ErrorCategory::Io,
            _ => ErrorCategory::InvalidInput,
        }
    }

    /// Creates an error for a feature that the current processing mode does not support.
    #[must_use]
    pub fn unsupported_feature(position: Position) -> Self {
        Self::new(ErrorKind::UnsupportedFeature, position)
    }

    /// Creates an error for a processing limit that the input exceeded.
    #[must_use]
    pub fn resource_limit(position: Position) -> Self {
        Self::new(ErrorKind::ResourceLimit, position)
    }

    /// Creates an error for an unfinished operation that the caller abandoned.
    #[must_use]
    pub fn cancelled(position: Position) -> Self {
        Self::new(ErrorKind::Cancelled, position)
    }

    /// Creates an error for a call that the object cannot accept in its current state.
    #[must_use]
    pub fn invalid_state(position: Position) -> Self {
        Self::new(ErrorKind::InvalidState, position)
    }

    /// Creates an error for input that ended in the middle of a construct.
    #[must_use]
    pub fn unexpected_eof(position: Position) -> Self {
        Self::new(ErrorKind::UnexpectedEof, position)
    }

    /// Creates an error for a malformed tag.
    #[must_use]
    pub fn malformed_tag(position: Position) -> Self {
        Self::new(ErrorKind::MalformedTag, position)
    }

    /// Creates an error for an end tag that does not match the open element.
    #[must_use]
    pub fn mismatched_end_tag(position: Position) -> Self {
        Self::new(ErrorKind::MismatchedEndTag, position)
    }

    /// Creates an error for a namespace prefix that has no declaration.
    #[must_use]
    pub fn undeclared_prefix(position: Position) -> Self {
        Self::new(ErrorKind::UndeclaredPrefix, position)
    }

    /// Creates an error for an attribute that appears twice on one element.
    #[must_use]
    pub fn duplicate_attribute(position: Position) -> Self {
        Self::new(ErrorKind::DuplicateAttribute, position)
    }

    /// Creates an error for a character outside the legal XML character range.
    #[must_use]
    pub fn invalid_char(position: Position) -> Self {
        Self::new(ErrorKind::InvalidChar, position)
    }

    /// Creates an error for an encoding that is not valid or not supported.
    #[must_use]
    pub fn invalid_encoding(position: Position) -> Self {
        Self::new(ErrorKind::InvalidEncoding, position)
    }

    /// Creates an I/O error from `error`, with its message as the context.
    ///
    /// The error records the [`io::ErrorKind`], which [`Self::io_error_kind`] returns. It does not
    /// keep `error` itself. If you want `source` to return it, call [`Self::with_source`].
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use std::io;
    /// use exemel::{Error, ErrorCategory, Position};
    ///
    /// let cause = io::Error::new(io::ErrorKind::PermissionDenied, "catalog.xml is locked");
    /// let error = Error::io(Position::START, &cause).with_source(cause);
    /// assert_eq!(error.category(), ErrorCategory::Io);
    /// assert_eq!(error.io_error_kind(), Some(io::ErrorKind::PermissionDenied));
    /// assert_eq!(error.context(), Some("catalog.xml is locked"));
    /// # Ok(())
    /// # }
    /// ```
    #[cfg(feature = "std")]
    #[must_use]
    pub fn io(position: Position, error: &io::Error) -> Self {
        let mut result = Self::new(ErrorKind::Io, position).with_context(error.to_string());
        result.inner.io_error_kind = Some(error.kind());
        result
    }

    /// Creates an error for entity expansion that exceeded a configured limit.
    ///
    /// The limit stops input that expands a few small entities into a huge amount of text.
    #[must_use]
    pub fn entity_limit_exceeded(position: Position) -> Self {
        Self::new(ErrorKind::EntityLimitExceeded, position)
    }

    /// Creates an error for a malformed or undefined entity or character reference.
    #[must_use]
    pub fn invalid_entity_reference(position: Position) -> Self {
        Self::new(ErrorKind::InvalidEntityReference, position)
    }

    /// Creates an error for a malformed XML declaration.
    #[must_use]
    pub fn invalid_xml_declaration(position: Position) -> Self {
        Self::new(ErrorKind::InvalidXmlDeclaration, position)
    }

    /// Creates an error for a name that is not a legal XML name.
    #[must_use]
    pub fn invalid_name(position: Position) -> Self {
        Self::new(ErrorKind::InvalidName, position)
    }

    /// Creates an error for element nesting deeper than the configured maximum.
    #[must_use]
    pub fn depth_limit_exceeded(position: Position) -> Self {
        Self::new(ErrorKind::DepthLimitExceeded, position)
    }

    /// Creates an error for a second root element or for content outside the root.
    #[must_use]
    pub fn not_single_root(position: Position) -> Self {
        Self::new(ErrorKind::NotSingleRoot, position)
    }

    /// Creates an error for a malformed `<!DOCTYPE>` or internal subset.
    #[must_use]
    pub fn malformed_doctype(position: Position) -> Self {
        Self::new(ErrorKind::MalformedDoctype, position)
    }

    /// Creates an error for a `<!DOCTYPE>` in a document when DTD processing is prohibited.
    #[must_use]
    pub fn dtd_prohibited(position: Position) -> Self {
        Self::new(ErrorKind::DtdProhibited, position)
    }

    /// Creates an error for a broken well-formedness rule that has no specific kind.
    #[must_use]
    pub fn well_formedness(position: Position) -> Self {
        Self::new(ErrorKind::WellFormedness, position)
    }

    /// Creates an error for a failure while processing an `XInclude` element.
    #[must_use]
    pub fn xinclude(position: Position) -> Self {
        Self::new(ErrorKind::XInclude, position)
    }

    /// Creates an error for a document that exceeds the storage capacity of the document model.
    ///
    /// Node indices and text offsets use 32-bit integers. A document cannot hold more than about
    /// 4.29 billion nodes or 4 GiB of combined character data.
    #[must_use]
    pub fn capacity_exceeded(position: Position) -> Self {
        Self::new(ErrorKind::CapacityExceeded, position)
    }

    /// Returns the input position where the error occurred.
    ///
    /// An error that has no input location, such as a writer error, uses [`Position::START`].
    #[must_use]
    pub const fn position(&self) -> Position {
        self.inner.position
    }

    /// Change the position without changing the error's kind, context, or backtrace.
    ///
    /// Use this when you learn the line and column after creating an error from its byte offset.
    #[must_use]
    pub(crate) fn relocated(mut self, position: Position) -> Self {
        self.inner.position = position;
        self
    }

    /// Returns the extra context, such as the name that caused the failure.
    ///
    /// The result is `None` if no context is attached.
    #[must_use]
    pub fn context(&self) -> Option<&str> {
        self.inner.context.as_deref()
    }

    /// Returns the backtrace that this error captured when it was created.
    ///
    /// The backtrace is empty unless the `RUST_BACKTRACE` environment variable was set. See
    /// [`Backtrace::capture`].
    #[cfg(feature = "std")]
    #[must_use]
    pub const fn backtrace(&self) -> &Backtrace {
        &self.inner.backtrace
    }

    /// Returns `true` if this is an error for input that ended in the middle of a construct.
    #[must_use]
    pub fn is_unexpected_eof(&self) -> bool {
        self.inner.kind == ErrorKind::UnexpectedEof
    }

    /// Returns `true` if this is an error for a malformed tag.
    #[must_use]
    pub fn is_malformed_tag(&self) -> bool {
        self.inner.kind == ErrorKind::MalformedTag
    }

    /// Returns `true` if this is an error for an end tag that does not match the open element.
    #[must_use]
    pub fn is_mismatched_end_tag(&self) -> bool {
        self.inner.kind == ErrorKind::MismatchedEndTag
    }

    /// Returns `true` if this is an error for a namespace prefix that has no declaration.
    #[must_use]
    pub fn is_undeclared_prefix(&self) -> bool {
        self.inner.kind == ErrorKind::UndeclaredPrefix
    }

    /// Returns `true` if this is an error for an attribute that appears twice on one element.
    #[must_use]
    pub fn is_duplicate_attribute(&self) -> bool {
        self.inner.kind == ErrorKind::DuplicateAttribute
    }

    /// Returns `true` if this is an error for a character outside the legal XML character range.
    #[must_use]
    pub fn is_invalid_char(&self) -> bool {
        self.inner.kind == ErrorKind::InvalidChar
    }

    /// Returns `true` if this is an error for an encoding that is not valid or not supported.
    #[must_use]
    pub fn is_invalid_encoding(&self) -> bool {
        self.inner.kind == ErrorKind::InvalidEncoding
    }

    /// Returns `true` if caller-controlled input or output failed.
    ///
    /// For example, a read from the XML source or a write to the output failed.
    #[cfg(feature = "std")]
    #[must_use]
    pub fn is_io_error(&self) -> bool {
        self.inner.kind == ErrorKind::Io
    }

    /// Returns the [`io::ErrorKind`] of the I/O failure that caused this error.
    ///
    /// The result is `None` if the error does not come from an I/O failure.
    #[cfg(feature = "std")]
    #[must_use]
    pub const fn io_error_kind(&self) -> Option<io::ErrorKind> {
        self.inner.io_error_kind
    }

    /// Returns `true` if this is an error for entity expansion that exceeded a configured limit.
    #[must_use]
    pub fn is_entity_limit_exceeded(&self) -> bool {
        self.inner.kind == ErrorKind::EntityLimitExceeded
    }

    /// Returns `true` if this is an error for a malformed or undefined entity reference.
    #[must_use]
    pub fn is_invalid_entity_reference(&self) -> bool {
        self.inner.kind == ErrorKind::InvalidEntityReference
    }

    /// Returns `true` if this is an error for a malformed XML declaration.
    #[must_use]
    pub fn is_invalid_xml_declaration(&self) -> bool {
        self.inner.kind == ErrorKind::InvalidXmlDeclaration
    }

    /// Returns `true` if this is an error for a name that is not a legal XML name.
    #[must_use]
    pub fn is_invalid_name(&self) -> bool {
        self.inner.kind == ErrorKind::InvalidName
    }

    /// Returns `true` if this is an error for element nesting deeper than the configured maximum.
    #[must_use]
    pub fn is_depth_limit_exceeded(&self) -> bool {
        self.inner.kind == ErrorKind::DepthLimitExceeded
    }

    /// Returns `true` if this is an error for a second root element or content outside the root.
    #[must_use]
    pub fn is_not_single_root(&self) -> bool {
        self.inner.kind == ErrorKind::NotSingleRoot
    }

    /// Returns `true` if this is an error for a malformed `<!DOCTYPE>` or internal subset.
    #[must_use]
    pub fn is_malformed_doctype(&self) -> bool {
        self.inner.kind == ErrorKind::MalformedDoctype
    }

    /// Returns `true` if this is an error for a `<!DOCTYPE>` when DTD processing is prohibited.
    #[must_use]
    pub fn is_dtd_prohibited(&self) -> bool {
        self.inner.kind == ErrorKind::DtdProhibited
    }

    /// Returns `true` if this is an error for a broken well-formedness rule with no specific kind.
    #[must_use]
    pub fn is_well_formedness(&self) -> bool {
        self.inner.kind == ErrorKind::WellFormedness
    }

    /// Returns `true` if this is an error for a failure while processing an `XInclude` element.
    #[must_use]
    pub fn is_xinclude(&self) -> bool {
        self.inner.kind == ErrorKind::XInclude
    }

    /// Returns `true` if this is an error for a document that exceeds the storage capacity.
    #[must_use]
    pub fn is_capacity_exceeded(&self) -> bool {
        self.inner.kind == ErrorKind::CapacityExceeded
    }
}

/// Clones the error's kind, position, context, and cause.
///
/// With the `std` feature, the clone captures a new backtrace at the call to `clone`. It does
/// not copy the original backtrace.
impl Clone for Error {
    fn clone(&self) -> Self {
        Self {
            inner: Box::new(Inner {
                kind: self.inner.kind,
                position: self.inner.position,
                context: self.inner.context.clone(),
                source: self.inner.source.clone(),
                #[cfg(feature = "std")]
                io_error_kind: self.inner.io_error_kind,
                #[cfg(feature = "std")]
                backtrace: Backtrace::capture(),
            }),
        }
    }
}

/// Compares the kind, position, context, and I/O error kind, but not the cause or the backtrace.
///
/// A backtrace records where an error was created, not what it means. Errors that describe the
/// same fault are equal even if different code paths created them.
impl PartialEq for Error {
    fn eq(&self, other: &Self) -> bool {
        self.inner.kind == other.inner.kind
            && self.inner.position == other.inner.position
            && self.context() == other.context()
            && {
                #[cfg(feature = "std")]
                {
                    self.inner.io_error_kind == other.inner.io_error_kind
                }
                #[cfg(not(feature = "std"))]
                {
                    true
                }
            }
    }
}

impl Eq for Error {}

impl hash::Hash for Error {
    fn hash<H: hash::Hasher>(&self, state: &mut H) {
        self.inner.kind.hash(state);
        self.inner.position.hash(state);
        self.context().hash(state);
        #[cfg(feature = "std")]
        self.inner.io_error_kind.hash(state);
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut s = f.debug_struct("Error");
        _ = s
            .field("kind", &self.inner.kind)
            .field("position", &self.inner.position)
            .field("context", &self.context())
            .field("source", &error::Error::source(self));
        #[cfg(feature = "std")]
        let s = s.field("io_error_kind", &self.inner.io_error_kind);

        #[cfg(feature = "std")]
        let s = s.field("backtrace", &self.inner.backtrace.status());

        s.finish()
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at {}", self.inner.kind, self.inner.position)?;
        if let Some(ctx) = self.context() {
            f.write_str(": ")?;
            for (offset, ch) in ctx.char_indices() {
                if offset + ch.len_utf8() > 1024 {
                    f.write_str("...")?;
                    break;
                }
                match ch {
                    '\'' | '"' | '\\' => f.write_char(ch)?,
                    _ => write!(f, "{}", ch.escape_debug())?,
                }
            }
        }

        Ok(())
    }
}

impl error::Error for Error {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        self.inner.source.as_deref().map(|source| source as _)
    }
}

/// Converts invalid UTF-8 into an invalid-encoding error at the start of the input.
///
/// A [`Utf8Error`] gives a byte offset in the decoded buffer. That offset is not an XML document
/// position, so the error uses [`Position::START`]. The [`Utf8Error`] becomes the cause. Code
/// that reads bytes can use `?` to convert these errors.
impl From<Utf8Error> for Error {
    fn from(error: Utf8Error) -> Self {
        Self::invalid_encoding(Position::START).with_source(error)
    }
}

/// Converts the error type of a sink that cannot fail.
///
/// With this conversion, generic code with the bound `S::Error: Into<Error>` accepts sinks that
/// can fail and sinks that cannot.
impl From<Infallible> for Error {
    fn from(e: Infallible) -> Self {
        match e {}
    }
}

/// The result of an XML operation, with [`Error`] as the error type.
///
/// Use it as the return type of your own functions that call this crate, so `?` passes the
/// errors through unchanged.
///
/// # Examples
///
/// ```
/// use exemel::Result;
/// use exemel::model::EventKind;
/// use exemel::stream::adapters::StringEventReader;
///
/// fn count_elements(xml: &str) -> Result<usize> {
///     let mut reader = StringEventReader::from_str(xml);
///     let mut count = 0;
///     while let Some(event) = reader.next_event() {
///         if matches!(event?.kind(), EventKind::StartElement { .. }) {
///             count += 1;
///         }
///     }
///     Ok(count)
/// }
///
/// assert_eq!(count_elements("<order><item/><item/></order>")?, 3);
/// assert!(count_elements("<order><item></order>").is_err());
/// # Ok::<(), exemel::Error>(())
/// ```
pub type Result<T> = result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::{Error, Position};
    use alloc::vec::Vec;
    use core::hash::{Hash, Hasher};

    #[derive(Default)]
    struct RecordingHasher(Vec<u8>);

    impl Hasher for RecordingHasher {
        fn finish(&self) -> u64 {
            0
        }

        fn write(&mut self, bytes: &[u8]) {
            self.0.extend_from_slice(bytes);
        }
    }

    fn hash_bytes(error: &Error) -> Vec<u8> {
        let mut hasher = RecordingHasher::default();
        error.hash(&mut hasher);
        hasher.0
    }

    #[test]
    fn relocated_error_retains_context_and_uses_the_requested_position() {
        let original = Position::new(7, 2, 4);
        let relocated = Position::new(19, 5, 3);
        let error = Error::malformed_tag(original)
            .with_context("root")
            .relocated(relocated);

        assert_eq!(error.position(), relocated);
        assert_eq!(error.context(), Some("root"));
    }

    #[test]
    fn hash_distinguishes_position_and_context() {
        let base = Error::malformed_tag(Position::new(1, 1, 2)).with_context("first");
        let different_position = Error::malformed_tag(Position::new(9, 2, 4)).with_context("first");
        let different_context = Error::malformed_tag(Position::new(1, 1, 2)).with_context("second");

        assert_ne!(hash_bytes(&base), hash_bytes(&different_position));
        assert_ne!(hash_bytes(&base), hash_bytes(&different_context));
    }
}
