use super::Options;
use crate::stream::ReaderOptions;

/// The reader options and the mapping limits for the `project_*_with_options` methods of a projection.
///
/// These methods keep all selected values until the whole input is read without error.
/// The reader options must resolve namespaces, expand entities, and disable recovery.
/// The methods never load external resources on their own.
///
/// # Examples
///
/// ```
/// use exemel::serialization::projection::LoadOptions;
/// use exemel::stream::ReaderOptions;
///
/// let options = LoadOptions::new().with_reader_options(ReaderOptions::new().with_max_depth(32));
/// assert_eq!(options.reader_options().max_depth(), 32);
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct LoadOptions {
    reader: ReaderOptions,
    projection: Options,
}

impl LoadOptions {
    /// Creates options with the default reader options, document limits, and value limits.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the reader options, and keeps the mapping limits.
    #[must_use]
    pub fn with_reader_options(mut self, options: ReaderOptions) -> Self {
        self.reader = options;
        self
    }

    /// Sets the document limits and the value limits.
    #[must_use]
    pub fn with_projection_options(mut self, options: Options) -> Self {
        self.projection = options;
        self
    }

    /// Returns the reader options.
    #[must_use]
    pub const fn reader_options(&self) -> &ReaderOptions {
        &self.reader
    }

    /// Returns the document limits and the value limits.
    #[must_use]
    pub const fn projection_options(&self) -> &Options {
        &self.projection
    }
}
