use super::{Error, Limit};
use core::fmt;
use core::mem;

/// The resource limits for one mapping operation.
///
/// Limits protect your program from input that uses too much memory or is nested too deeply.
/// They apply to the mapping, not to the XML reader. The reader has its own limits in [`ReaderOptions`](crate::stream::ReaderOptions).
/// When a mapping exceeds a limit, it returns [`Error::LimitExceeded`] with the [`Limit`] and its maximum.
///
/// The default limits are:
///
/// - Depth: 256 nested element levels.
/// - Scalar bytes: 1 MiB in one scalar value.
/// - Collection entries: one million entries in one collection.
/// - Binary bytes: 16 MiB in one decoded binary value.
/// - Buffered bytes: 1 MiB in one buffer.
/// - Variant trials: 4096 attempts across the whole mapping.
/// - Replay events: one million events captured or replayed across the whole mapping.
/// - Name entries: 65,536 distinct non-predefined strings in each mapping name table.
/// - Name bytes: 1 MiB of non-predefined strings in each mapping name table.
///
/// A limit of zero forbids that resource.
/// Each record of a [`Records`](super::Records) stream starts a new mapping operation, so the limits apply to each record separately.
/// Pass limits with [`ReadOptions`](super::ReadOptions), [`WriteOptions`](super::WriteOptions), or the `_with_limits` methods.
///
/// # Examples
///
/// ```
/// use exemel::serialization::{Error, FromXmlEvents, Limit, Limits, ReadOptions};
///
/// let limits = Limits::default().with_depth(16).with_scalar_bytes(4096);
/// assert_eq!(limits.depth(), 16);
/// assert_eq!(limits.scalar_bytes(), 4096);
///
/// let options = ReadOptions::new().with_limits(Limits::default().with_scalar_bytes(3));
/// let error = String::from_xml_str_with_options("<code>ABCD</code>", &options)
///     .err()
///     .ok_or("expected an error")?;
/// assert!(matches!(error.cause(), Error::LimitExceeded { limit: Limit::ScalarBytes, maximum: 3 }));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Limits {
    depth: usize,
    scalar_bytes: usize,
    collection_entries: usize,
    binary_bytes: usize,
    buffered_bytes: usize,
    variant_trials: usize,
    replay_events: usize,
    name_entries: usize,
    name_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            depth: 256,
            scalar_bytes: 1_048_576,
            collection_entries: 1_000_000,
            binary_bytes: 16_777_216,
            buffered_bytes: 1_048_576,
            variant_trials: 4096,
            replay_events: 1_000_000,
            name_entries: 65_536,
            name_bytes: 1_048_576,
        }
    }
}

impl Limits {
    /// Creates the default resource limits.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
    /// Returns the cumulative untagged enum candidate limit (4096 by default).
    #[must_use]
    pub const fn variant_trials(&self) -> usize {
        self.variant_trials
    }

    /// Sets the cumulative untagged enum candidate limit.
    #[must_use]
    pub const fn with_variant_trials(mut self, maximum: usize) -> Self {
        self.variant_trials = maximum;
        self
    }

    /// Returns the cumulative captured and replayed event limit (one million by default).
    #[must_use]
    pub const fn replay_events(&self) -> usize {
        self.replay_events
    }

    /// Sets the cumulative captured and replayed event limit.
    #[must_use]
    pub const fn with_replay_events(mut self, maximum: usize) -> Self {
        self.replay_events = maximum;
        self
    }

    /// Returns the distinct non-predefined name-string limit (65,536 by default).
    #[must_use]
    pub const fn name_entries(&self) -> usize {
        self.name_entries
    }

    /// Sets the distinct non-predefined name-string limit.
    #[must_use]
    pub const fn with_name_entries(mut self, maximum: usize) -> Self {
        self.name_entries = maximum;
        self
    }

    /// Returns the total non-predefined name-string byte limit (1 MiB by default).
    #[must_use]
    pub const fn name_bytes(&self) -> usize {
        self.name_bytes
    }

    /// Sets the total non-predefined name-string byte limit.
    #[must_use]
    pub const fn with_name_bytes(mut self, maximum: usize) -> Self {
        self.name_bytes = maximum;
        self
    }

    pub(crate) fn name_interner(&self) -> crate::Interner {
        let mut names = crate::Interner::new();
        names.set_name_limits(self.name_entries, self.name_bytes);
        names
    }

    pub(super) fn name_error(&self, error: crate::Error) -> Error {
        let limit = match error.context() {
            Some(crate::interner::DISTINCT_NAME_LIMIT) => Limit::NameEntries,
            Some(crate::interner::DISTINCT_NAME_BYTE_LIMIT) => Limit::NameBytes,
            _ => return Error::Parse(error),
        };
        Error::LimitExceeded {
            limit,
            maximum: if limit == Limit::NameEntries {
                self.name_entries
            } else {
                self.name_bytes
            },
        }
    }

    pub(super) fn mapping_name_error(&self, mut error: Error) -> Error {
        let mut cause = &mut error;
        while let Error::Context { source, .. } = cause {
            cause = source;
        }
        let source = mem::replace(cause, Error::Format(fmt::Error));
        *cause = match source {
            Error::Parse(source) => self.name_error(source),
            source => source,
        };
        error
    }

    /// Returns the maximum number of nested element levels.
    #[must_use]
    pub const fn depth(&self) -> usize {
        self.depth
    }

    /// Sets the maximum number of nested element levels.
    #[must_use]
    pub const fn with_depth(mut self, maximum: usize) -> Self {
        self.depth = maximum;
        self
    }

    /// Returns the maximum number of UTF-8 bytes in one scalar value.
    #[must_use]
    pub const fn scalar_bytes(&self) -> usize {
        self.scalar_bytes
    }

    /// Sets the maximum number of UTF-8 bytes in one scalar value.
    #[must_use]
    pub const fn with_scalar_bytes(mut self, maximum: usize) -> Self {
        self.scalar_bytes = maximum;
        self
    }

    /// Returns the maximum number of entries in one collection.
    #[must_use]
    pub const fn collection_entries(&self) -> usize {
        self.collection_entries
    }

    /// Sets the maximum number of entries in one collection.
    #[must_use]
    pub const fn with_collection_entries(mut self, maximum: usize) -> Self {
        self.collection_entries = maximum;
        self
    }

    /// Returns the maximum number of decoded bytes in one binary value.
    #[must_use]
    pub const fn binary_bytes(&self) -> usize {
        self.binary_bytes
    }

    /// Sets the maximum number of decoded bytes in one binary value.
    #[must_use]
    pub const fn with_binary_bytes(mut self, maximum: usize) -> Self {
        self.binary_bytes = maximum;
        self
    }

    /// Returns the maximum number of counted bytes in one buffer, such as a captured subtree or an adapter buffer.
    #[must_use]
    pub const fn buffered_bytes(&self) -> usize {
        self.buffered_bytes
    }

    /// Sets the maximum number of counted bytes in one buffer, such as a captured subtree or an adapter buffer.
    #[must_use]
    pub const fn with_buffered_bytes(mut self, maximum: usize) -> Self {
        self.buffered_bytes = maximum;
        self
    }

    pub(super) fn add_scalar_bytes(
        &self,
        previous: usize,
        additional: usize,
    ) -> Result<usize, Error> {
        let next = previous
            .checked_add(additional)
            .ok_or(Error::LimitExceeded {
                limit: Limit::ScalarBytes,
                maximum: self.scalar_bytes,
            })?;
        self.check(Limit::ScalarBytes, next)?;
        Ok(next)
    }

    /// Returns an error if `count` is more than the maximum of `limit`.
    ///
    /// Use it in a custom mapping to apply the same limits as the library.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::serialization::{Limit, Limits};
    ///
    /// let limits = Limits::default().with_collection_entries(10);
    /// assert!(limits.check(Limit::CollectionEntries, 10).is_ok());
    /// assert!(limits.check(Limit::CollectionEntries, 11).is_err());
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`Error::LimitExceeded`] with the limit and its maximum.
    pub fn check(&self, limit: Limit, count: usize) -> Result<(), Error> {
        let maximum = match limit {
            Limit::Depth => self.depth,
            Limit::ScalarBytes => self.scalar_bytes,
            Limit::CollectionEntries => self.collection_entries,
            Limit::BinaryBytes => self.binary_bytes,
            Limit::BufferedBytes => self.buffered_bytes,
            Limit::VariantTrials => self.variant_trials,
            Limit::ReplayEvents => self.replay_events,
            Limit::NameEntries => self.name_entries,
            Limit::NameBytes => self.name_bytes,
        };
        if count > maximum {
            Err(Error::LimitExceeded { limit, maximum })
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Limit, Limits};
    use crate::serialization::Error;

    #[test]
    fn name_tables_reject_insertions_before_growing_storage() {
        let limits = Limits::default().with_name_entries(2).with_name_bytes(6);
        let mut names = limits.name_interner();
        let baseline = (names.len(), names.stored_bytes());
        names.try_intern("aaa").expect("first name");
        names.try_intern("bbb").expect("second name");
        assert_eq!(
            (names.len(), names.stored_bytes()),
            (baseline.0 + 2, baseline.1 + 6)
        );
        names
            .try_intern("ccc")
            .expect_err("a third name exceeds the two-name limit");
        assert_eq!(
            (names.len(), names.stored_bytes()),
            (baseline.0 + 2, baseline.1 + 6)
        );
        let limits = Limits::default().with_name_bytes(2);
        let mut names = limits.name_interner();
        let baseline = (names.len(), names.stored_bytes());
        let error = names.try_intern("oversized_name").expect_err("byte limit");
        let error = limits.mapping_name_error(Error::Parse(error).at_field("fixture"));
        assert!(matches!(
            error.cause(),
            Error::LimitExceeded {
                limit: Limit::NameBytes,
                maximum: 2
            }
        ));
        assert_eq!(error.path().count(), 1);
        assert_eq!((names.len(), names.stored_bytes()), baseline);
    }

    #[test]
    fn default_limits_match_documented_work_and_name_bounds() {
        let limits = Limits::default();
        assert_eq!(limits.variant_trials(), 4096);
        assert_eq!(limits.replay_events(), 1_000_000);
        assert_eq!(limits.name_entries(), 65_536);
        assert_eq!(limits.name_bytes(), 1_048_576);
    }

    #[test]
    fn scalar_byte_sums_reject_overflow_and_the_maximum() {
        let limits = Limits::default().with_scalar_bytes(usize::MAX);
        assert!(matches!(
            limits.add_scalar_bytes(usize::MAX - 1, 1),
            Ok(usize::MAX)
        ));
        assert!(matches!(
            limits.add_scalar_bytes(usize::MAX, 1),
            Err(Error::LimitExceeded {
                limit: Limit::ScalarBytes,
                maximum: usize::MAX,
            })
        ));
        let limits = Limits::default().with_scalar_bytes(4);
        assert!(matches!(limits.add_scalar_bytes(2, 2), Ok(4)));
        assert!(matches!(
            limits.add_scalar_bytes(2, 3),
            Err(Error::LimitExceeded {
                limit: Limit::ScalarBytes,
                maximum: 4,
            })
        ));
    }
}
