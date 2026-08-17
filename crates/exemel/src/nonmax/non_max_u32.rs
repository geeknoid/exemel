use core::cmp::Ordering;
use core::fmt::{Debug, Formatter, Result};
use core::num::NonZeroU32;

/// A `u32` index that reserves [`u32::MAX`] so `Option<NonMaxU32>` has the same size.
///
/// The index plus one is stored in a [`NonZeroU32`], leaving `0` representable without
/// `unsafe`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct NonMaxU32(NonZeroU32);

impl NonMaxU32 {
    /// Create a handle from `value`, or `None` if `value == u32::MAX` (the reserved niche).
    #[must_use]
    pub(crate) const fn new(value: u32) -> Option<Self> {
        match NonZeroU32::new(value.wrapping_add(1)) {
            Some(nz) => Some(Self(nz)),
            None => None,
        }
    }

    /// Create a handle from a known-valid index.
    ///
    /// # Panics
    /// Panics if `value == u32::MAX`.
    #[must_use]
    #[expect(
        clippy::panic,
        reason = "const constructor for known-valid indices; documents the u32::MAX niche"
    )]
    pub(crate) const fn from_index(value: u32) -> Self {
        match Self::new(value) {
            Some(v) => v,
            None => panic!("NonMaxU32 cannot represent u32::MAX"),
        }
    }

    /// The underlying value.
    #[must_use]
    pub(crate) const fn get(self) -> u32 {
        self.0.get() - 1
    }
}

impl Ord for NonMaxU32 {
    fn cmp(&self, other: &Self) -> Ordering {
        self.get().cmp(&other.get())
    }
}

impl PartialOrd for NonMaxU32 {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Debug for NonMaxU32 {
    fn fmt(&self, f: &mut Formatter<'_>) -> Result {
        self.get().fmt(f)
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use alloc::format;
    use core::cmp::Ordering;

    use super::NonMaxU32;

    #[test]
    fn nonmax_option_is_niche_packed() {
        assert_eq!(size_of::<Option<NonMaxU32>>(), size_of::<NonMaxU32>());
        assert_eq!(size_of::<NonMaxU32>(), size_of::<u32>());
    }

    #[test]
    fn nonmax_round_trips_including_zero() {
        for v in [0u32, 1, 42, u32::MAX - 1] {
            assert_eq!(NonMaxU32::new(v).unwrap().get(), v);
        }
        assert!(NonMaxU32::new(u32::MAX).is_none());
    }

    #[test]
    fn nonmax_ordering_is_logical() {
        assert!(NonMaxU32::from_index(1) < NonMaxU32::from_index(2));
        assert!(NonMaxU32::from_index(0) < NonMaxU32::from_index(u32::MAX - 1));
    }

    #[test]
    fn nonmax_boundaries_debug_and_ordering() {
        assert_eq!(NonMaxU32::new(0).unwrap().get(), 0);
        assert_eq!(NonMaxU32::new(u32::MAX - 1).unwrap().get(), u32::MAX - 1);
        assert_eq!(NonMaxU32::new(u32::MAX), None);
        assert_eq!(format!("{:?}", NonMaxU32::from_index(42)), "42");
        assert_eq!(
            NonMaxU32::from_index(1).partial_cmp(&NonMaxU32::from_index(2)),
            Some(Ordering::Less)
        );
    }

    #[test]
    #[should_panic(expected = "NonMaxU32 cannot represent u32::MAX")]
    fn nonmax_from_index_rejects_reserved_value() {
        let _ = NonMaxU32::from_index(u32::MAX);
    }
}
