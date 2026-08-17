use crate::stream::ReaderOptions;

/// Parser settings and shared limits for a catalog and every catalog that it loads.
///
/// Defaults prohibit DTDs, allow 100,000 XML elements, and allow 32 MiB of charged bytes.
/// The byte budget counts source XML and conservative reservations for copied, resolved, and
/// normalized entry strings and inherited base URIs. It is not a measurement of allocator usage.
///
/// The two catalogs below each contain two elements. Together they exceed the limit of three.
///
/// ```
/// use exemel::{Catalog, CatalogOptions};
///
/// let root = "<catalog><nextCatalog catalog='child'/></catalog>";
/// let child = "<catalog><uri name='x' uri='local'/></catalog>";
/// let options = CatalogOptions::new().with_max_entries(3);
/// Catalog::parse_with_options(child, &options, |_| Ok(None))?;
/// let error = Catalog::parse_with_options(root, &options, |_| Ok(Some(child.into()))).unwrap_err();
/// assert_eq!(error.context(), Some("catalog entry budget exhausted"));
/// # Ok::<(), exemel::Error>(())
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[must_use]
pub struct CatalogOptions {
    reader: ReaderOptions,
    max_total_bytes: usize,
    max_entries: usize,
}

impl Default for CatalogOptions {
    fn default() -> Self {
        Self {
            reader: ReaderOptions::hardened(),
            max_total_bytes: 32 * 1024 * 1024,
            max_entries: 100_000,
        }
    }
}

impl CatalogOptions {
    /// Creates hardened parser settings and bounded aggregate limits.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the parser settings used for every catalog document.
    #[must_use]
    pub const fn reader_options(&self) -> &ReaderOptions {
        &self.reader
    }

    /// Sets the parser settings used for the root and all referenced catalogs.
    pub const fn with_reader_options(mut self, reader: ReaderOptions) -> Self {
        self.reader = reader;
        self
    }

    /// Returns the shared byte allowance for source XML and entry construction.
    #[must_use]
    pub const fn max_total_bytes(&self) -> usize {
        self.max_total_bytes
    }

    /// Sets the shared byte allowance for source XML and entry construction.
    pub const fn with_max_total_bytes(mut self, limit: usize) -> Self {
        self.max_total_bytes = limit;
        self
    }

    /// Returns the shared limit on XML elements, including containers and catalog references.
    #[must_use]
    pub const fn max_entries(&self) -> usize {
        self.max_entries
    }

    /// Sets the shared limit on XML elements, including containers and catalog references.
    pub const fn with_max_entries(mut self, limit: usize) -> Self {
        self.max_entries = limit;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::CatalogOptions;

    #[test]
    fn default_limits_match_documented_constants() {
        let options = CatalogOptions::default();
        assert_eq!(options.max_total_bytes(), 33_554_432);
        assert_eq!(options.max_entries(), 100_000);
    }
}
