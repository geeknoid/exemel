use super::Catalog;
use alloc::vec;
use alloc::{string::String, vec::Vec};
use core::hash;
use core::iter::FusedIterator;
use core::slice;

/// One catalog rule. String values are resolved identifiers or URI references.
///
/// The default parameters own the rule. Borrowed iteration uses `&str` and `&Catalog`.
///
/// ```
/// use exemel::{Catalog, CatalogEntry};
///
/// let xml = "<catalog><uri name='urn:doc' uri='file:///doc.xml'/></catalog>";
/// let catalog = Catalog::parse(xml, |_| Ok(None))?;
/// let mut rules = catalog.iter();
/// assert!(matches!(rules.next(), Some(CatalogEntry::Uri("urn:doc", "file:///doc.xml"))));
/// assert_eq!(rules.next(), None);
/// # Ok::<(), exemel::Error>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CatalogEntry<S = String, C = Catalog> {
    /// An exact system identifier and its replacement URI.
    System(S, S),
    /// An exact public identifier and its replacement URI.
    Public(S, S),
    /// An exact URI name and its replacement URI.
    Uri(S, S),
    /// A system identifier prefix and its replacement prefix.
    RewriteSystem(S, S),
    /// A URI prefix and its replacement prefix.
    RewriteUri(S, S),
    /// A system identifier suffix and its replacement URI.
    SystemSuffix(S, S),
    /// A URI suffix and its replacement URI.
    UriSuffix(S, S),
    /// A system identifier prefix and its delegated catalog.
    DelegateSystem(S, C),
    /// A public identifier prefix and its delegated catalog.
    DelegatePublic(S, C),
    /// A URI prefix and its delegated catalog.
    DelegateUri(S, C),
    /// A fallback catalog.
    Next(C),
}

/// Borrows catalog rules, grouped by rule kind in resolution order.
///
/// See [`CatalogEntry`] for an example that matches a borrowed rule.
#[derive(Clone, Debug)]
pub struct CatalogIter<'a> {
    pairs: [slice::Iter<'a, (String, String)>; 7],
    delegates: [slice::Iter<'a, (String, Catalog)>; 3],
    next: slice::Iter<'a, Catalog>,
    kind: usize,
}

impl<'a> Iterator for CatalogIter<'a> {
    type Item = CatalogEntry<&'a str, &'a Catalog>;

    fn next(&mut self) -> Option<Self::Item> {
        while self.kind < 7 {
            if let Some((key, value)) = self.pairs[self.kind].next() {
                let pair = (key.as_str(), value.as_str());
                return Some(match self.kind {
                    0 => CatalogEntry::System(pair.0, pair.1),
                    1 => CatalogEntry::Public(pair.0, pair.1),
                    2 => CatalogEntry::Uri(pair.0, pair.1),
                    3 => CatalogEntry::RewriteSystem(pair.0, pair.1),
                    4 => CatalogEntry::RewriteUri(pair.0, pair.1),
                    5 => CatalogEntry::SystemSuffix(pair.0, pair.1),
                    _ => CatalogEntry::UriSuffix(pair.0, pair.1),
                });
            }
            // #[gamma::skip(literal.int_decrement, stmt.delete_assign, tag = "timeout", reason = "The iterator must move past each exhausted entry kind.")]
            self.kind += 1;
        }
        while self.kind < 10 {
            if let Some((key, catalog)) = self.delegates[self.kind - 7].next() {
                return Some(match self.kind {
                    7 => CatalogEntry::DelegateSystem(key, catalog),
                    8 => CatalogEntry::DelegatePublic(key, catalog),
                    _ => CatalogEntry::DelegateUri(key, catalog),
                });
            }
            // #[gamma::skip(literal.int_decrement, stmt.delete_assign, tag = "timeout", reason = "The iterator must move past each exhausted entry kind.")]
            self.kind += 1;
        }
        self.next.next().map(CatalogEntry::Next)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.pairs.iter().map(ExactSizeIterator::len).sum::<usize>()
            + self
                .delegates
                .iter()
                .map(ExactSizeIterator::len)
                .sum::<usize>()
            + self.next.len();
        (len, Some(len))
    }
}

impl ExactSizeIterator for CatalogIter<'_> {}
impl FusedIterator for CatalogIter<'_> {}

impl PartialEq for Catalog {
    fn eq(&self, other: &Self) -> bool {
        self.iter().eq(other.iter())
    }
}
impl Eq for Catalog {}

impl hash::Hash for Catalog {
    fn hash<H: hash::Hasher>(&self, state: &mut H) {
        self.len().hash(state);
        for entry in self {
            entry.hash(state);
        }
    }
}

impl Catalog {
    /// Creates an empty catalog.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Borrows all rules, grouped by kind. Delegates and fallbacks remain nested catalogs.
    ///
    /// The order within each kind is the resolution order. Iteration does not expand rules.
    #[must_use]
    pub fn iter(&self) -> CatalogIter<'_> {
        CatalogIter {
            pairs: [
                self.systems.iter(),
                self.publics.iter(),
                self.uris.iter(),
                self.rewrite_systems.iter(),
                self.rewrite_uris.iter(),
                self.system_suffixes.iter(),
                self.uri_suffixes.iter(),
            ],
            delegates: [
                self.delegate_systems.iter(),
                self.delegate_publics.iter(),
                self.delegate_uris.iter(),
            ],
            next: self.next.iter(),
            kind: 0,
        }
    }

    /// Returns the number of rules, counting each nested catalog as one rule.
    #[must_use]
    pub fn len(&self) -> usize {
        self.iter().len()
    }

    /// Returns whether this catalog has no rules.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl<'a> IntoIterator for &'a Catalog {
    type Item = CatalogEntry<&'a str, &'a Catalog>;
    type IntoIter = CatalogIter<'a>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl IntoIterator for Catalog {
    type Item = CatalogEntry;
    type IntoIter = vec::IntoIter<CatalogEntry>;

    fn into_iter(self) -> Self::IntoIter {
        let mut entries = Vec::with_capacity(self.len());
        macro_rules! pairs {
            ($field:ident, $variant:ident) => {
                entries.extend(
                    self.$field
                        .into_iter()
                        .map(|(key, value)| CatalogEntry::$variant(key, value)),
                );
            };
        }
        pairs!(systems, System);
        pairs!(publics, Public);
        pairs!(uris, Uri);
        pairs!(rewrite_systems, RewriteSystem);
        pairs!(rewrite_uris, RewriteUri);
        pairs!(system_suffixes, SystemSuffix);
        pairs!(uri_suffixes, UriSuffix);
        pairs!(delegate_systems, DelegateSystem);
        pairs!(delegate_publics, DelegatePublic);
        pairs!(delegate_uris, DelegateUri);
        entries.extend(self.next.into_iter().map(CatalogEntry::Next));
        entries.into_iter()
    }
}

impl FromIterator<CatalogEntry> for Catalog {
    fn from_iter<I: IntoIterator<Item = CatalogEntry>>(iter: I) -> Self {
        let mut catalog = Self::new();
        catalog.extend(iter);
        catalog
    }
}

impl Extend<CatalogEntry> for Catalog {
    fn extend<I: IntoIterator<Item = CatalogEntry>>(&mut self, iter: I) {
        for entry in iter {
            match entry {
                CatalogEntry::System(key, value) => self.systems.push((key, value)),
                CatalogEntry::Public(key, value) => self.publics.push((key, value)),
                CatalogEntry::Uri(key, value) => self.uris.push((key, value)),
                CatalogEntry::RewriteSystem(key, value) => self.rewrite_systems.push((key, value)),
                CatalogEntry::RewriteUri(key, value) => self.rewrite_uris.push((key, value)),
                CatalogEntry::SystemSuffix(key, value) => self.system_suffixes.push((key, value)),
                CatalogEntry::UriSuffix(key, value) => self.uri_suffixes.push((key, value)),
                CatalogEntry::DelegateSystem(key, value) => {
                    self.delegate_systems.push((key, value));
                }
                CatalogEntry::DelegatePublic(key, value) => {
                    self.delegate_publics.push((key, value));
                }
                CatalogEntry::DelegateUri(key, value) => self.delegate_uris.push((key, value)),
                CatalogEntry::Next(value) => self.next.push(value),
            }
        }
        self.prepare();
    }
}

#[cfg(test)]
mod tests {
    use super::{Catalog, CatalogEntry};
    use alloc::string::ToString;
    use alloc::vec::Vec;
    use core::hash::{Hash, Hasher};

    #[derive(Default)]
    struct RecordingHasher(Vec<u8>);

    impl Hasher for RecordingHasher {
        fn finish(&self) -> u64 {
            0
        }

        fn write(&mut self, bytes: &[u8]) {
            self.0.extend_from_slice(bytes);
        }
    }

    fn hash_bytes<T: Hash>(value: &T) -> Vec<u8> {
        let mut hasher = RecordingHasher::default();
        value.hash(&mut hasher);
        hasher.0
    }

    #[test]
    fn catalog_hash_commits_to_entry_count_and_contents() {
        let first = Catalog::from_iter([CatalogEntry::Uri("a".to_string(), "1".to_string())]);
        let second = Catalog::from_iter([CatalogEntry::Uri("b".to_string(), "2".to_string())]);
        let combined = Catalog::from_iter([
            CatalogEntry::Uri("a".to_string(), "1".to_string()),
            CatalogEntry::Uri("b".to_string(), "2".to_string()),
        ]);
        let empty = Catalog::new();

        assert_ne!(hash_bytes(&first), hash_bytes(&second));
        assert_ne!(
            hash_bytes(&(&first, &second)),
            hash_bytes(&(&combined, &empty))
        );
    }
}
