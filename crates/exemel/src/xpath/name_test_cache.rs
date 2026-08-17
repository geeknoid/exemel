use crate::{Atom, Interner, XML_NS_URI};
use alloc::collections::BTreeMap;
use compact_str::CompactString;
use core::mem;
use core::num::NonZeroUsize;

#[derive(Debug)]
struct Entry {
    prefix: CompactString,
    local: Option<CompactString>,
    source: NonZeroUsize,
    names: usize,
    local_atom: Option<Atom>,
    namespace_atom: Option<Atom>,
}

#[derive(Debug, Default)]
pub(super) struct NameTestCache {
    entries: [Option<Entry>; 4],
    next: usize,
}

impl NameTestCache {
    pub(super) fn resolve(
        &mut self,
        prefix: &str,
        local: Option<&str>,
        names: &Interner,
        namespaces: &BTreeMap<CompactString, CompactString>,
    ) -> Option<(Option<Atom>, Option<Atom>)> {
        let source = names.identity()?;
        let inline = mem::size_of::<usize>() * 2;
        if prefix.len() > inline || local.is_some_and(|name| name.len() > inline) {
            return None;
        }
        let index = self.entries.iter().position(|entry| {
            entry
                .as_ref()
                .is_some_and(|entry| entry.prefix == prefix && entry.local.as_deref() == local)
        });
        if let Some(entry) = index.and_then(|index| self.entries[index].as_ref())
            && entry.source == source
            && entry.names == names.len()
        {
            return Some((entry.local_atom, entry.namespace_atom));
        }
        #[cfg(all(test, feature = "std"))]
        crate::xpath::Context::record_campaign_work("name-test-resolution", 1);
        let local_atom = local.and_then(|name| names.get(name));
        let namespace_atom = if local.is_some() && local_atom.is_none() {
            None
        } else {
            let uri = if prefix == "xml" {
                Some(XML_NS_URI)
            } else {
                namespaces.get(prefix).map(CompactString::as_str)
            };
            uri.and_then(|uri| names.get(uri))
        };
        let index = index.unwrap_or_else(|| {
            let index = self
                .entries
                .iter()
                .position(Option::is_none)
                .unwrap_or(self.next);
            self.next = (index + 1) % self.entries.len();
            index
        });
        self.entries[index] = Some(Entry {
            prefix: prefix.into(),
            local: local.map(CompactString::from),
            source,
            names: names.len(),
            local_atom,
            namespace_atom,
        });
        Some((local_atom, namespace_atom))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "std")]
    use alloc::format;

    #[cfg(feature = "std")]
    #[test]
    fn interrupted_campaign_reused_names_do_not_hash_long_namespace_uris_again() {
        let uri = format!("urn:{}", "n".repeat(16_384));
        let namespaces = BTreeMap::from([("p".into(), uri.as_str().into())]);
        let mut names = Interner::new();
        let local = names.intern("item");
        let namespace = names.intern(&uri);
        let mut cache = NameTestCache::default();
        let ((), resolutions) =
            crate::xpath::Context::measure_campaign_work("name-test-resolution", || {
                for _ in 0..8 {
                    assert_eq!(
                        cache.resolve("p", Some("item"), &names, &namespaces),
                        Some((Some(local), Some(namespace)))
                    );
                }
            });
        assert_eq!(resolutions.len(), 1);
        names.intern("new-name");
        let ((), resolutions) =
            crate::xpath::Context::measure_campaign_work("name-test-resolution", || {
                assert_eq!(
                    cache.resolve("p", Some("item"), &names, &namespaces),
                    Some((Some(local), Some(namespace)))
                );
            });
        assert_eq!(resolutions.len(), 1);
    }

    #[test]
    fn an_unidentified_interner_does_not_populate_the_name_cache() {
        let names = Interner::new().without_identity();
        let mut cache = NameTestCache::default();
        assert_eq!(
            cache.resolve("xml", Some("lang"), &names, &BTreeMap::new()),
            None
        );
        assert!(cache.entries.iter().all(Option::is_none));
    }

    #[test]
    fn cache_admission_keeps_prefixes_and_locals_within_two_words() {
        let words = size_of::<usize>();
        for length in [words + 3, 2 * words, 2 * words + 1] {
            let text = "a".repeat(length);
            let mut names = Interner::new();
            names.intern(&text);
            names.intern("child");
            names.intern("urn:p");
            let namespaces = BTreeMap::from([
                (text.as_str().into(), "urn:p".into()),
                ("p".into(), "urn:p".into()),
            ]);
            for (prefix, local) in [(text.as_str(), "child"), ("p", text.as_str())] {
                let mut cache = NameTestCache::default();
                let result = cache.resolve(prefix, Some(local), &names, &namespaces);
                assert_eq!(result.is_some(), length <= 2 * words, "length {length}");
                assert_eq!(
                    cache.entries.iter().any(Option::is_some),
                    length <= 2 * words
                );
            }
        }
    }

    #[test]
    fn missing_names_refresh_when_the_same_interner_grows() {
        let mut cache = NameTestCache::default();
        let namespaces = BTreeMap::from([("p".into(), "urn:p".into())]);
        let mut names = Interner::new();
        assert_eq!(
            cache.resolve("p", Some("child"), &names, &namespaces),
            Some((None, None))
        );
        let child = names.intern("child");
        let uri = names.intern("urn:p");
        assert_eq!(
            cache.resolve("p", Some("child"), &names, &namespaces),
            Some((Some(child), Some(uri)))
        );
    }

    #[test]
    fn interrupted_campaign_cached_names_do_not_leak_between_prefixes_or_locals() {
        let mut names = Interner::new();
        let first = names.intern("first");
        let second = names.intern("second");
        let p_uri = names.intern("urn:p");
        let q_uri = names.intern("urn:q");
        let namespaces =
            BTreeMap::from([("p".into(), "urn:p".into()), ("q".into(), "urn:q".into())]);
        for (prefix, local, expected) in [
            ("q", Some("first"), (Some(first), Some(q_uri))),
            ("p", Some("second"), (Some(second), Some(p_uri))),
            ("q", None, (None, Some(q_uri))),
        ] {
            let mut cache = NameTestCache::default();
            assert_eq!(
                cache.resolve("p", Some("first"), &names, &namespaces),
                Some((Some(first), Some(p_uri)))
            );
            assert_eq!(
                cache.resolve(prefix, local, &names, &namespaces),
                Some(expected)
            );
            assert_eq!(
                cache.resolve("p", Some("first"), &names, &namespaces),
                Some((Some(first), Some(p_uri)))
            );
        }
        let mut cache = NameTestCache::default();
        assert_eq!(
            cache.resolve("q", Some("second"), &names, &namespaces),
            Some((Some(second), Some(q_uri)))
        );
    }

    #[test]
    fn interrupted_campaign_xml_prefix_uses_implicit_namespace_and_missing_locals_short_circuit() {
        let mut names = Interner::new();
        let lang = names.intern("lang");
        let xml = names.intern(XML_NS_URI);
        assert_eq!(
            NameTestCache::default().resolve("xml", Some("lang"), &names, &BTreeMap::new()),
            Some((Some(lang), Some(xml)))
        );
        let namespaces = BTreeMap::from([("p".into(), XML_NS_URI.into())]);
        assert_eq!(
            NameTestCache::default().resolve("p", Some("absent"), &names, &namespaces),
            Some((None, None))
        );
    }

    #[test]
    fn equal_source_indices_do_not_cross_interner_identities() {
        let mut cache = NameTestCache::default();
        let namespaces = BTreeMap::from([("p".into(), "urn:p".into())]);
        let mut first = Interner::new();
        first.intern("child");
        first.intern("urn:p");
        first.intern("unused");
        cache.resolve("p", Some("child"), &first, &namespaces);
        let mut second = Interner::new();
        second.intern("other");
        let child = second.intern("child");
        let uri = second.intern("urn:p");
        assert_eq!(
            cache.resolve("p", Some("child"), &second, &namespaces),
            Some((Some(child), Some(uri)))
        );
    }

    #[test]
    fn names_too_long_to_store_inline_are_not_cached() {
        let mut cache = NameTestCache::default();
        let long = "a_name_longer_than_two_words";
        let namespaces = BTreeMap::from([(long.into(), "urn:p".into())]);
        let mut names = Interner::new();
        names.intern("child");
        names.intern("urn:p");
        assert_eq!(
            cache.resolve(long, Some("child"), &names, &namespaces),
            None
        );
        assert_eq!(cache.resolve("p", Some(long), &names, &namespaces), None);
        assert!(cache.entries.iter().all(Option::is_none));
    }

    #[cfg(feature = "std")]
    #[test]
    fn alternating_names_hit_until_bounded_eviction_and_evicted_names_are_readmitted() {
        let mut names = Interner::new();
        let uri = names.intern("urn:p");
        let namespaces = BTreeMap::from([("p".into(), "urn:p".into())]);
        let locals = ["first", "second", "third", "fourth", "fifth"];
        let atoms = locals.map(|local| names.intern(local));
        let mut cache = NameTestCache::default();
        let ((), resolutions) =
            crate::xpath::Context::measure_campaign_work("name-test-resolution", || {
                for _ in 0..8 {
                    for (&local, &atom) in locals[..4].iter().zip(&atoms) {
                        assert_eq!(
                            cache.resolve("p", Some(local), &names, &namespaces),
                            Some((Some(atom), Some(uri)))
                        );
                    }
                }
            });
        assert_eq!(resolutions.len(), 4);
        for index in [4, 0, 1, 2, 3, 4, 0] {
            assert_eq!(
                cache.resolve("p", Some(locals[index]), &names, &namespaces),
                Some((Some(atoms[index]), Some(uri)))
            );
        }
    }

    #[test]
    fn round_robin_eviction_advances_slot_pointer_mod_capacity() {
        let mut names = Interner::new();
        let uri = names.intern("urn:p");
        let namespaces = BTreeMap::from([("p".into(), "urn:p".into())]);
        let locals = ["n0", "n1", "n2", "n3", "n4", "n5", "n6"];
        let atoms = locals.map(|local| names.intern(local));
        let mut cache = NameTestCache::default();

        // Fill all 4 slots: indices 0, 1, 2, 3; next wraps to 0.
        for i in 0..4 {
            assert_eq!(
                cache.resolve("p", Some(locals[i]), &names, &namespaces),
                Some((Some(atoms[i]), Some(uri)))
            );
            assert_eq!(cache.next, (i + 1) % 4);
        }
        // Evict slots 0, 1, 2 in exact round-robin order.
        for (step, &local_idx) in [4usize, 5, 6].iter().enumerate() {
            assert_eq!(
                cache.resolve("p", Some(locals[local_idx]), &names, &namespaces),
                Some((Some(atoms[local_idx]), Some(uri)))
            );
            assert_eq!(cache.next, (step + 1) % 4);
            assert_eq!(
                cache.entries[step]
                    .as_ref()
                    .and_then(|entry| entry.local.as_deref()),
                Some(locals[local_idx])
            );
        }
        // Slot 3 still holds "n3" untouched.
        assert_eq!(
            cache.entries[3]
                .as_ref()
                .and_then(|entry| entry.local.as_deref()),
            Some("n3")
        );
    }
}
