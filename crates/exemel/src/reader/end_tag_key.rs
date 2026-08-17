//! Reader type `EndTagKey`.

use crate::interner::pack_short;

/// The raw qualified name of an open element packed into one word, so its end tag is matched
/// with a masked compare instead of resolving and comparing the interned prefix and local name.
///
/// The packed word is stored as bytes so the key has byte alignment and fits the padding of
/// `OpenElem` beside its other fields.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct EndTagKey {
    head: [u8; 8],
    len: u8,
}

impl EndTagKey {
    /// No key: end tags of names longer than eight bytes are matched through the interner.
    pub(super) const NONE: Self = Self {
        head: [0; 8],
        len: 0,
    };

    #[inline]
    pub(super) fn new(raw_name: &[u8]) -> Self {
        match u8::try_from(raw_name.len()) {
            Ok(len @ 1..=8) => Self {
                head: pack_short(raw_name).to_le_bytes(),
                len,
            },
            _ => Self::NONE,
        }
    }

    pub(super) const fn is_none(self) -> bool {
        self.len == 0
    }

    /// The name length when `rest` starts with the keyed name followed by `>`.
    #[expect(
        clippy::inline_always,
        reason = "measured end-tag fast path in the pull-reader loop"
    )]
    #[inline(always)]
    pub(super) fn match_len(self, rest: &[u8]) -> Option<usize> {
        let len = usize::from(self.len);
        if len == 0 {
            return None;
        }

        let head = match rest.first_chunk::<8>() {
            Some(word) => u64::from_le_bytes(*word) & (u64::MAX >> ((8 - len) * 8)),
            None => pack_short(rest.get(..len)?),
        };
        (head == u64::from_le_bytes(self.head) && rest.get(len) == Some(&b'>')).then_some(len)
    }
}

#[cfg(test)]
mod tests {
    use super::EndTagKey;
    use alloc::format;

    #[test]
    fn campaign_packed_end_tag_masks_every_short_name_lane() {
        for len in 1..=8 {
            let name = &b"abcdefgh"[..len];
            let key = EndTagKey::new(name);
            let mut rest = name.to_vec();
            rest.extend_from_slice(b">0123456789");
            assert_eq!(key.match_len(&rest), Some(len));
            for lane in 0..len {
                let saved = rest[lane];
                rest[lane] = b'x';
                assert_eq!(key.match_len(&rest), None, "length {len}, lane {lane}");
                rest[lane] = saved;
            }
        }
        assert_eq!(EndTagKey::NONE.match_len(b"long_name>"), None);
    }

    #[test]
    fn absent_and_packed_keys_require_an_exact_terminated_name() {
        for name in ["r", "abcdefgh", "\u{e9}"] {
            let key = EndTagKey::new(name.as_bytes());
            assert!(!key.is_none());
            assert_eq!(
                key.match_len(format!("{name}>").as_bytes()),
                Some(name.len())
            );
            assert_eq!(key.match_len(name.as_bytes()), None);
            assert_eq!(key.match_len(format!("{name}extra>").as_bytes()), None);
        }
        for name in ["", "abcdefghi"] {
            let key = EndTagKey::new(name.as_bytes());
            assert!(key.is_none());
            assert_eq!(key.match_len(b"r>"), None);
        }
    }
}
