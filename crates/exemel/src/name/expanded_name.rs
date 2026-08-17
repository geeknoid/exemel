use crate::interner::Atom;
#[cfg(any(test, feature = "internal-bench"))]
use crate::interner::Interner;

/// An element or attribute name after namespace resolution.
///
/// It contains an optional namespace URI and a local name.
/// Equality and hashing use both parts.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(crate) struct ExpandedName {
    /// The namespace URI atom, or `None` for no namespace.
    pub namespace: Option<Atom>,
    /// The local name atom.
    pub local: Atom,
}

impl ExpandedName {
    /// A name in a (possibly absent) namespace.
    #[must_use]
    pub(crate) const fn new(namespace: Option<Atom>, local: Atom) -> Self {
        Self { namespace, local }
    }

    /// A name with no namespace.
    #[must_use]
    pub(crate) const fn no_namespace(local: Atom) -> Self {
        Self {
            namespace: None,
            local,
        }
    }

    #[cfg(any(test, feature = "internal-bench"))]
    pub(crate) fn equals_across(
        self,
        self_interner: &Interner,
        other: Self,
        other_interner: &Interner,
    ) -> bool {
        let namespace_matches = match (self.namespace, other.namespace) {
            (None, None) => true,
            (Some(left), Some(right)) => {
                same_text(self_interner.resolve(left), other_interner.resolve(right))
            }
            _ => false,
        };
        namespace_matches
            && same_text(
                self_interner.resolve(self.local),
                other_interner.resolve(other.local),
            )
    }
}

/// String equality that compares names of 4 to 16 bytes as two overlapping words instead of
/// calling `memcmp`.
#[cfg(any(test, feature = "internal-bench"))]
fn same_text(left: &str, right: &str) -> bool {
    let (left, right) = (left.as_bytes(), right.as_bytes());
    if left.len() != right.len() {
        return false;
    }
    // #[gamma::skip(match_arm.never_matches, tag = "equivalent", reason = "Equal lengths are checked first. Each overlapping-word path then compares every byte, so omitting it uses the identical full-slice equality fallback. Campaign IDs: 7fef5fba8e90 5d2c87aeeb3b.")]
    match left.len() {
        8..=16 => {
            left.first_chunk::<8>() == right.first_chunk::<8>()
                && left.last_chunk::<8>() == right.last_chunk::<8>()
        }
        4..=7 => {
            left.first_chunk::<4>() == right.first_chunk::<4>()
                && left.last_chunk::<4>() == right.last_chunk::<4>()
        }
        _ => left == right,
    }
}

#[cfg(test)]
mod tests {
    use alloc::{borrow::ToOwned, format, string::String};

    use super::same_text;

    #[test]
    fn interrupted_campaign_matching_prefixes_and_suffixes_still_require_equal_lengths() {
        for text in ["abcd", "abcdefg", "abcdefgh", "abcdefghijklmnop"] {
            let repeated = text.repeat(2);
            assert!(!same_text(text, &repeated), "{text} vs {repeated}");
            assert!(!same_text(&repeated, text), "{repeated} vs {text}");
        }
    }

    #[test]
    fn same_text_compares_every_byte_at_each_length() {
        for len in 0..=20 {
            let text = "abcdefghijklmnopqrstuvwxyz"[..len].to_owned();
            assert!(same_text(&text, &text.clone()), "{text}");
            assert!(!same_text(&text, &format!("{text}x")), "{text}");
            for index in 0..len {
                let mut other = text.clone().into_bytes();
                other[index] = b'_';
                let other = String::from_utf8(other).expect("ASCII");
                assert!(!same_text(&text, &other), "{text} vs {other}");
            }
        }
    }
}
