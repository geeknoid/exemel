use super::Limits;
use crate::stream::ReaderOptions;

/// The XML reader options and mapping limits for reading a Rust value from XML.
///
/// Pass it to the `_with_options` methods of [`FromXmlEvents`](super::FromXmlEvents) and to [`Records`](super::Records).
/// The mapping limits apply to the whole value. With [`Records`](super::Records), they apply to each record separately.
/// Unlike the projection options, `ReadOptions` has no separate limits for the document and for the selected values.
///
/// The reader options must resolve namespaces, expand entities, and disable recovery.
/// Otherwise the reading methods return an error.
/// The default reader options process the internal DTD declarations, but never fetch external resources.
///
/// # Examples
///
/// ```
/// use exemel::serialization::{self, Limits, ReadOptions};
/// use exemel::stream::ReaderOptions;
///
/// let options = ReadOptions::new()
///     .with_reader_options(ReaderOptions::hardened())
///     .with_limits(Limits::default().with_scalar_bytes(8));
/// assert_eq!(<u32 as serialization::FromXmlEvents>::from_xml_str_with_options("<n>42</n>", &options)?, 42);
/// # Ok::<(), serialization::Error>(())
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ReadOptions {
    reader: ReaderOptions,
    limits: Limits,
}

impl ReadOptions {
    /// Creates options with the default reader options and the default limits.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the XML reader options and keeps the mapping limits.
    #[must_use]
    pub const fn with_reader_options(mut self, options: ReaderOptions) -> Self {
        self.reader = options;
        self
    }

    /// Sets the mapping limits and keeps the XML reader options.
    #[must_use]
    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Returns the XML reader options.
    #[must_use]
    pub const fn reader_options(&self) -> &ReaderOptions {
        &self.reader
    }

    /// Returns the mapping limits.
    #[must_use]
    pub const fn limits(&self) -> &Limits {
        &self.limits
    }
}
