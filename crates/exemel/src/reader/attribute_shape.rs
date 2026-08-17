//! Reader type `AttributeShape`.

use crate::Atom;
use alloc::string::String;
use alloc::vec::Vec;

/// The most names one shape records.
const MAX_NAMES: usize = 128;

/// The most name bytes one shape records.
const MAX_TEXT: usize = 4096;

/// Tags a declined shape sends straight to the general parser before the single-pass parser tries
/// that element name again.
pub(super) const DECLINED_SKIPS: u8 = 31;

/// The attribute names, in order, that the single-pass attribute parser last read for one element
/// name, or the fact that it declined that element.
#[derive(Debug, Default)]
pub(super) struct AttributeShape {
    /// The raw element name; empty when the entry holds nothing.
    element: String,
    /// The attribute names, concatenated.
    text: String,
    /// Each attribute atom and its end in `text`.
    names: Vec<(Atom, u32)>,
    /// Tags of a declined element that skipped the single-pass parser since it last declined.
    declined: Option<u8>,
}

impl AttributeShape {
    #[inline]
    pub(super) fn is_for(&self, raw_name: &str) -> bool {
        let stored = self.element.as_bytes();
        let needle = raw_name.as_bytes();
        let len = stored.len();
        if len == 0 || len != needle.len() {
            return false;
        }
        // #[gamma::skip(match_arm.never_matches, tag = "equivalent", reason = "Fixed-length byte-slice arms 1..=8 are specialization fast paths over the identical wildcard fallback stored == needle.")]
        match len {
            1 => stored[0] == needle[0],
            2 => stored[..2] == needle[..2],
            3 => stored[..3] == needle[..3],
            4 => stored[..4] == needle[..4],
            5 => stored[..5] == needle[..5],
            6 => stored[..6] == needle[..6],
            7 => stored[..7] == needle[..7],
            8 => stored[..8] == needle[..8],
            _ => stored == needle,
        }
    }

    /// Whether the next tag of this declined element should skip the single-pass parser.
    ///
    /// Every few tags one tries again, so an element whose later tags are simple takes the
    /// single-pass parser again.
    pub(super) fn skip_declined(&mut self) -> Option<bool> {
        let skipped = self.declined.as_mut()?;
        if *skipped >= DECLINED_SKIPS {
            *skipped = 0;
            return Some(false);
        }
        *skipped += 1;
        Some(true)
    }

    /// The recorded names in order, as atoms and text.
    pub(super) fn names(&self) -> impl ExactSizeIterator<Item = (Atom, &str)> {
        let mut start = 0;
        self.names.iter().map(move |&(lexical, end)| {
            let end = end as usize;
            let name = &self.text[start..end];
            start = end;
            (lexical, name)
        })
    }

    /// Record `names` as the shape of `raw_name`, or forget the entry when they exceed the bounds.
    pub(super) fn record<'a>(
        &mut self,
        raw_name: &str,
        names: impl ExactSizeIterator<Item = (Atom, &'a str)>,
    ) {
        self.forget();
        if names.len() > MAX_NAMES {
            return;
        }
        for (atom, name) in names {
            self.text.push_str(name);
            if self.text.len() > MAX_TEXT {
                self.forget();
                return;
            }
            let end = u32::try_from(self.text.len()).expect("MAX_TEXT fits in u32");
            self.names.push((atom, end));
        }
        self.element.push_str(raw_name);
    }

    /// Record that the single-pass parser declined a tag of `raw_name`.
    pub(super) fn record_decline(&mut self, raw_name: &str) {
        self.forget();
        self.element.push_str(raw_name);
        self.declined = Some(0);
    }

    /// Empty the entry, keeping its allocations.
    pub(super) fn forget(&mut self) {
        self.element.clear();
        self.text.clear();
        self.names.clear();
        self.declined = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use core::iter;

    #[test]
    fn interrupted_campaign_declines_retry_periodically_and_recording_clears_state() {
        let mut shape = AttributeShape::default();
        assert!(!shape.is_for(""));
        assert_eq!(shape.skip_declined(), None);
        shape.record_decline("r");
        assert!(shape.is_for("r"));
        assert!(!shape.is_for("s"));
        for _ in 0..3 {
            for _ in 0..DECLINED_SKIPS {
                assert_eq!(shape.skip_declined(), Some(true));
            }
            assert_eq!(shape.skip_declined(), Some(false));
        }
        shape.record("s", iter::once((Atom::XML, "a")));
        assert_eq!(shape.skip_declined(), None);
        assert!(!shape.is_for("r"));
        assert!(shape.is_for("s"));
        assert_eq!(shape.names().collect::<Vec<_>>(), [(Atom::XML, "a")]);
        shape.record_decline("t");
        assert_eq!(shape.names().len(), 0);
        shape.forget();
        assert!(!shape.is_for("t"));
        assert_eq!(shape.skip_declined(), None);
    }

    #[test]
    fn interrupted_campaign_oversized_shapes_are_forgotten_without_a_partial_entry() {
        let mut shape = AttributeShape::default();
        let at_limit = "x".repeat(MAX_TEXT);
        shape.record("r", iter::once((Atom::XML, at_limit.as_str())));
        assert!(shape.is_for("r"));
        assert_eq!(shape.names().next(), Some((Atom::XML, at_limit.as_str())));
        shape.record(
            "s",
            [(Atom::XML, at_limit.as_str()), (Atom::XMLNS, "x")].into_iter(),
        );
        assert!(!shape.is_for("s"));
        assert_eq!(shape.names().len(), 0);
        assert_eq!(shape.text, "");
        shape.record("r", iter::once((Atom::XML, "a")));
        let too_many = vec![(Atom::XMLNS, "b"); MAX_NAMES + 1];
        shape.record("s", too_many.into_iter());
        assert!(!shape.is_for("r"));
        assert!(!shape.is_for("s"));
        assert_eq!(shape.names().len(), 0);
    }

    #[test]
    fn is_for_matches_exact_bytes_across_every_fixed_and_general_length() {
        let mut shape = AttributeShape::default();
        for len in 1..=10 {
            let same = "a".repeat(len);
            let mut diff_last = "a".repeat(len - 1);
            diff_last.push('b');
            let mut diff_first = String::from("b");
            diff_first.push_str(&"a".repeat(len - 1));

            shape.record(&same, iter::once((Atom::XML, "x")));
            assert!(shape.is_for(&same), "len={len}");
            assert!(!shape.is_for(&diff_last), "len={len}");
            assert!(!shape.is_for(&diff_first), "len={len}");
        }
    }
}
