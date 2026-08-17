//! An expanded-name lookup key with inline storage for short names.

use alloc::string::String;
#[cfg(test)]
use core::cell::Cell;
use core::fmt;
use core::ops::Deref;
use core::str;

/// The separator between namespace and local name in an expanded-name key.
///
/// The local name cannot contain this separator. An XML 1.1 namespace can contain it through a
/// character reference, so split keys at the last separator to recover the namespace.
pub(super) const SEPARATOR: char = '\u{1f}';

/// How many bytes of key are held inline before spilling to the heap.
///
/// Holds the XML Schema namespace and builtin type names without allocating.
/// Longer expanded names use a heap buffer sized to the complete key.
const INLINE_CAPACITY: usize = 64;

#[cfg(test)]
std::thread_local! {
    pub(super) static KEY_SPILLS: Cell<usize> = const { Cell::new(0) };
}

/// The key under which an expanded name `(namespace, local)` is stored in the schema's tables.
///
/// Short lookup keys stay on the stack. Both variants expose a `&str` for borrowed
/// probes into `BTreeMap<String, _>` tables.
///
/// Use [`expanded_key`](super::schema::expanded_key) instead when the key is being *stored*.
pub(super) enum ExpandedKey {
    Inline {
        buffer: [u8; INLINE_CAPACITY],
        len: usize,
    },
    Spilled(String),
}

impl ExpandedKey {
    /// The lookup key for the expanded name `(ns, local)`, where `None` is the absent namespace.
    pub(super) fn new(ns: Option<&str>, local: &str) -> Self {
        let ns = ns.unwrap_or("");
        let len = ns.len() + SEPARATOR.len_utf8() + local.len();
        if len > INLINE_CAPACITY {
            #[cfg(test)]
            KEY_SPILLS.with(|count| count.set(count.get() + 1));
            let mut spilled = String::with_capacity(len);
            spilled.push_str(ns);
            spilled.push(SEPARATOR);
            spilled.push_str(local);
            return Self::Spilled(spilled);
        }
        let mut buffer = [
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Every observable byte in buffer[..len] is overwritten; the untouched suffix is never read or compared.")]
            0_u8; INLINE_CAPACITY
        ];
        let mut at = 0;
        for part in [ns.as_bytes(), &[SEPARATOR as u8], local.as_bytes()] {
            buffer[at..at + part.len()].copy_from_slice(part);
            at += part.len();
        }
        Self::Inline { buffer, len }
    }

    /// The key as a string slice, suitable for probing a `BTreeMap<String, _>`.
    pub(super) fn as_str(&self) -> &str {
        match self {
            // The buffer is the concatenation of two `&str`s and one ASCII byte, so it is valid
            // UTF-8 by construction; the crate forbids `unsafe`, so this is checked rather than
            // asserted, which is still far cheaper than the allocation it replaces.
            Self::Inline { buffer, len } => str::from_utf8(&buffer[..*len]).unwrap_or(
                // #[gamma::skip(literal.str_to_xyzzy, tag="equivalent", reason="Inline keys concatenate two valid str byte slices with one ASCII separator and retain that exact length; invalid UTF-8 cannot reach this fallback.")]
                "",
            ),
            Self::Spilled(s) => s,
        }
    }
}

/// Whether `key` is the expanded-name key of `(ns, local)`, compared without building that key.
pub(super) fn is_expanded_key(key: &str, ns: Option<&str>, local: &str) -> bool {
    key.strip_prefix(ns.unwrap_or(""))
        .and_then(|rest| rest.strip_prefix(SEPARATOR))
        == Some(local)
}

impl Deref for ExpandedKey {
    type Target = str;

    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Debug for ExpandedKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl PartialEq<str> for ExpandedKey {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<ExpandedKey> for str {
    fn eq(&self, other: &ExpandedKey) -> bool {
        self == other.as_str()
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::xsd::validate::schema::expanded_key;
    use alloc::format;

    /// The inline and spilled forms must be indistinguishable from the owned key they replace,
    /// including across the boundary, or a lookup would silently miss.
    #[test]
    fn agrees_with_the_owned_key_on_both_sides_of_the_spill() {
        let long = "x".repeat(INLINE_CAPACITY);
        let cases: [(Option<&str>, &str); 7] = [
            (None, ""),
            (None, "item"),
            (Some("urn:x"), "item"),
            (Some("http://www.w3.org/2001/XMLSchema"), "string"),
            // Exactly at the inline capacity, and one byte past it.
            (None, &long[..INLINE_CAPACITY - 1]),
            (None, &long),
            (Some(&long), &long),
        ];
        for (ns, local) in cases {
            let owned = expanded_key(ns, local);
            let key = ExpandedKey::new(ns, local);
            assert_eq!(key.as_str(), owned, "ns={ns:?} local={local:?}");
            assert_eq!(key, *owned.as_str());
        }
    }

    /// Comparing in place must agree with comparing against the built key, including when one
    /// name is a prefix of the other or the namespace moves between the halves.
    #[test]
    fn is_expanded_key_agrees_with_the_built_key() {
        let names: [(Option<&str>, &str); 6] = [
            (None, "item"),
            (None, "items"),
            (Some("urn:x"), "item"),
            (Some("urn:x"), "it"),
            (Some("urn:"), "x"),
            (Some(""), "item"),
        ];
        for (key_ns, key_local) in names {
            let key = expanded_key(key_ns, key_local);
            for (ns, local) in names {
                assert_eq!(
                    is_expanded_key(&key, ns, local),
                    key == expanded_key(ns, local),
                    "key={key:?} ns={ns:?} local={local:?}"
                );
            }
        }
    }

    /// The key must stay inline for names that fit, since avoiding that allocation is its whole
    /// purpose, and must spill rather than truncate for names that do not.
    #[test]
    fn spills_only_when_the_name_does_not_fit() {
        let fits = ExpandedKey::new(
            Some("http://www.w3.org/2001/XMLSchema"),
            "nonNegativeInteger",
        );
        assert!(matches!(fits, ExpandedKey::Inline { .. }));

        let local = "y".repeat(INLINE_CAPACITY);
        let spills = ExpandedKey::new(Some("urn:x"), &local);
        assert!(matches!(spills, ExpandedKey::Spilled(_)));
        assert_eq!(spills.as_str(), expanded_key(Some("urn:x"), &local));

        let exact = ExpandedKey::new(None, &local[..INLINE_CAPACITY - 1]);
        assert!(matches!(exact, ExpandedKey::Inline { .. }));
    }

    /// Distinct expanded names must not collide, which is what the separator is for.
    #[test]
    fn the_separator_keeps_distinct_names_apart() {
        assert_ne!(
            ExpandedKey::new(Some("urn:a"), "bc").as_str(),
            ExpandedKey::new(Some("urn:ab"), "c").as_str()
        );
    }

    #[test]
    fn debug_and_reverse_string_equality_expose_the_logical_key() {
        let key = ExpandedKey::new(Some("urn:inventory"), "item");
        assert_eq!(format!("{key:?}"), r#""urn:inventory\u{1f}item""#);
        assert_eq!(*"urn:inventory\u{1f}item", key);
        assert_ne!(*"urn:inventory\u{1f}other", key);
        assert_ne!(key, *"urn:inventory\u{1f}other");
    }
}
