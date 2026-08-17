use core::fmt;

/// The kind of resource that a [`Limits`](super::Limits) value controls.
///
/// [`Error::LimitExceeded`](super::Error::LimitExceeded) tells you which limit a mapping exceeded.
/// The `Display` text is a short lowercase name, such as "mapping depth".
///
/// # Examples
///
/// ```
/// use exemel::serialization::{Error, Limit, Limits};
///
/// let limits = Limits::default().with_depth(2);
/// assert!(limits.check(Limit::Depth, 2).is_ok());
/// let error = limits.check(Limit::Depth, 3).err().ok_or("expected an error")?;
/// assert!(matches!(error, Error::LimitExceeded { limit: Limit::Depth, maximum: 2 }));
/// assert_eq!(Limit::Depth.to_string(), "mapping depth");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Limit {
    /// The number of nested element levels.
    Depth,
    /// The number of UTF-8 bytes in one scalar value.
    ScalarBytes,
    /// The number of entries in one collection.
    CollectionEntries,
    /// The number of decoded bytes in one binary value.
    BinaryBytes,
    /// The number of bytes that the library keeps in one buffer.
    ///
    /// Examples are a captured subtree, the entries of a sorted collection, and the input of an untagged enum.
    BufferedBytes,
    /// Cumulative untagged enum candidates attempted in one operation.
    VariantTrials,
    /// Cumulative events captured or replayed in one operation.
    ReplayEvents,
    /// Distinct non-predefined strings in a mapping name table.
    NameEntries,
    /// UTF-8 bytes of non-predefined strings in a mapping name table.
    NameBytes,
}

impl fmt::Display for Limit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Depth => "mapping depth",
            Self::ScalarBytes => "scalar bytes",
            Self::CollectionEntries => "collection entries",
            Self::BinaryBytes => "decoded binary bytes",
            Self::BufferedBytes => "buffered bytes",
            Self::VariantTrials => "variant trials",
            Self::ReplayEvents => "replay events",
            Self::NameEntries => "name entries",
            Self::NameBytes => "name bytes",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::Limit;
    use alloc::string::ToString;

    #[test]
    fn name_limits_display_their_expected_labels() {
        assert_eq!(Limit::NameEntries.to_string(), "name entries");
        assert_eq!(Limit::NameBytes.to_string(), "name bytes");
    }
}
