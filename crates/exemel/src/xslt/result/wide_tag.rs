//! A pending start tag with enough attributes to find them through an index.

use super::pending::Pending;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use compact_str::CompactString;
use core::mem;

/// The attribute count at which a pending tag starts to keep an index. Below it, a scan costs less
/// than the index.
pub(super) const WIDE_ATTRIBUTES: usize = 16;

pub(super) struct WideTag {
    pub(super) tag: Pending,
    indexed: bool,
    /// First attribute position for each rendered attribute name.
    by_name: BTreeMap<CompactString, usize>,
    /// First attribute position for each expanded-name key `{uri}local`.
    by_key: BTreeMap<Box<str>, usize>,
    /// Number of attributes whose rendered name uses each prefix (`prefix:local`).
    prefix_counts: BTreeMap<CompactString, usize>,
    /// First attribute position for each `xmlns` / `xmlns:prefix` binding.
    ns_bindings: BTreeMap<Option<CompactString>, usize>,
}

impl WideTag {
    pub(super) fn new(tag: Pending) -> Self {
        let indexed = tag.attrs.is_empty();
        Self {
            tag,
            indexed,
            by_name: BTreeMap::new(),
            by_key: BTreeMap::new(),
            prefix_counts: BTreeMap::new(),
            ns_bindings: BTreeMap::new(),
        }
    }

    /// Discard the index after a change that renames or removes attributes.
    fn attributes_renamed(&mut self) {
        self.indexed = false;
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "attributes_renamed is only called immediately before ensure_indexed, which clears all four index maps before reading them.")]
        self.by_name.clear();
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "attributes_renamed is only called immediately before ensure_indexed, which clears all four index maps before reading them.")]
        self.by_key.clear();
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "attributes_renamed is only called immediately before ensure_indexed, which clears all four index maps before reading them.")]
        self.prefix_counts.clear();
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "attributes_renamed is only called immediately before ensure_indexed, which clears all four index maps before reading them.")]
        self.ns_bindings.clear();
    }

    fn ensure_indexed(&mut self) {
        if self.indexed {
            return;
        }
        #[cfg(all(test, feature = "std"))]
        crate::xslt::helpers::campaign_probe::record("wide-tag-reindex", self.tag.attrs.len());
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "When self.indexed is false, all four maps are already empty from WideTag::new or attributes_renamed.")]
        self.by_name.clear();
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "When self.indexed is false, all four maps are already empty from WideTag::new or attributes_renamed.")]
        self.by_key.clear();
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "When self.indexed is false, all four maps are already empty from WideTag::new or attributes_renamed.")]
        self.prefix_counts.clear();
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "When self.indexed is false, all four maps are already empty from WideTag::new or attributes_renamed.")]
        self.ns_bindings.clear();
        for (i, (name, _, key)) in self.tag.attrs.iter().enumerate() {
            self.by_name.entry(name.clone()).or_insert(i);
            if let Some(key) = key {
                self.by_key.entry(key.clone()).or_insert(i);
            }
            if let Some((pfx, _)) = name.split_once(':') {
                *self
                    .prefix_counts
                    .entry(CompactString::from(pfx))
                    .or_default() += 1;
            }
            if name == "xmlns" {
                self.ns_bindings.entry(None).or_insert(i);
            } else if let Some(pfx) = name.strip_prefix("xmlns:") {
                self.ns_bindings
                    .entry(Some(CompactString::from(pfx)))
                    .or_insert(i);
            }
        }
        // #[gamma::skip(literal.bool_flip, stmt.delete_assign, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        self.indexed = true;
    }

    pub(super) fn element_uses_prefix(&self, prefix: &str) -> bool {
        let uses = |n: &str| n.split_once(':').map(|(pfx, _)| pfx) == Some(prefix);
        if uses(&self.tag.name) {
            return true;
        }
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "prefix_counts maintains the exact count of attributes using each prefix when indexed, so falling back to the unindexed linear scan returns the identical boolean with no side effects or budget charges.")]
        self.indexed {
            self.prefix_counts.get(prefix).copied().unwrap_or(0) > 0
        } else {
            self.tag.attrs.iter().any(|(n, _, _)| uses(n))
        }
    }

    #[cfg(test)]
    pub(super) fn pending_namespace_uri(&self, prefix: Option<&str>) -> Option<&str> {
        if self.indexed {
            let key = prefix.map(CompactString::from);
            self.ns_bindings
                .get(&key)
                .and_then(|&idx| self.tag.attrs.get(idx))
                .map(|(_, value, _)| value.as_str())
        } else {
            self.tag.attrs.iter().find_map(|(name, value, _)| {
                let matches = match prefix {
                    Some(prefix) => name.strip_prefix("xmlns:") == Some(prefix),
                    None => name == "xmlns",
                };
                matches.then_some(value.as_str())
            })
        }
    }

    /// Set the value of the first attribute named `name`, or append the attribute.
    ///
    /// A `key` replaces the expanded-name key of an existing attribute. Without one, an existing
    /// attribute keeps its key.
    pub(super) fn set(&mut self, name: &str, value: &str, key: Option<&str>) {
        self.ensure_indexed();
        if let Some(&i) = self.by_name.get(name) {
            let existing = &mut self.tag.attrs[i];
            existing.1 = value.into();
            if let Some(new_key) = key {
                if let Some(old_key) = existing.2.as_ref()
                    && self.by_key.get(old_key.as_ref()) == Some(&i)
                {
                    self.by_key.remove(old_key.as_ref());
                }
                let boxed: Box<str> = new_key.into();
                self.by_key.entry(boxed.clone()).or_insert(i);
                existing.2 = Some(boxed);
            }
        } else {
            let idx = self.tag.attrs.len();
            let name_cs = CompactString::from(name);
            let key_box = key.map(Box::<str>::from);
            self.by_name.insert(name_cs.clone(), idx);
            if let Some(k) = &key_box {
                self.by_key.entry(k.clone()).or_insert(idx);
            }
            if let Some((pfx, _)) = name.split_once(':') {
                *self
                    .prefix_counts
                    .entry(CompactString::from(pfx))
                    .or_default() += 1;
            }
            if name == "xmlns" {
                self.ns_bindings.entry(None).or_insert(idx);
            } else if let Some(pfx) = name.strip_prefix("xmlns:") {
                self.ns_bindings
                    .entry(Some(CompactString::from(pfx)))
                    .or_insert(idx);
            }
            self.tag.attrs.push((name_cs, value.into(), key_box));
        }
    }

    /// Set a namespaced attribute by expanded-name `key`, returning any dropped `xmlns:` prefix
    /// and any linear work performed.
    pub(super) fn set_ns(
        &mut self,
        name: &str,
        value: &str,
        key: &str,
    ) -> (Option<CompactString>, usize) {
        self.ensure_indexed();
        let Some(&idx) = self.by_key.get(key) else {
            self.set(name, value, Some(key));
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "(None, 0) is identical to (Option<CompactString>, usize)::default().")]
            return (None, 0);
        };
        let old_name = mem::replace(&mut self.tag.attrs[idx].0, name.into());
        self.tag.attrs[idx].1 = value.into();
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "When old_name == name, the slow path decrements and re-increments the same prefix count by 1, sees old_prefix_is_unused == false, leaves by_name unchanged, and returns the identical (None, 0).")]
        old_name == name {
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "(None, 0) is identical to (Option<CompactString>, usize)::default().")]
            return (None, 0);
        }
        if let Some((old_pfx, _)) = old_name.split_once(':')
            && let Some(count) = self.prefix_counts.get_mut(old_pfx)
        {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.prefix_counts.remove(old_pfx);
            }
        }
        if let Some((new_pfx, _)) = name.split_once(':') {
            *self
                .prefix_counts
                .entry(CompactString::from(new_pfx))
                .or_default() += 1;
        }
        let old_prefix = old_name
            .split_once(':')
            .map(|(prefix, _)| CompactString::from(prefix));
        let old_prefix_is_unused = old_prefix
            .as_deref()
            .is_some_and(|old_prefix| !self.element_uses_prefix(old_prefix));
        if old_prefix_is_unused {
            let dropped = old_prefix.unwrap_or_default();
            let decl = format!("xmlns:{dropped}");
            let work = self.tag.attrs.len();
            self.tag.attrs.retain(|(n, _, _)| *n != decl);
            self.attributes_renamed();
            self.ensure_indexed();
            return (Some(dropped), work);
        }
        if self.by_name.get(&old_name) == Some(&idx) {
            self.by_name.remove(&old_name);
        }
        self.by_name.entry(CompactString::from(name)).or_insert(idx);
        (None, 0)
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use crate::xslt::helpers::campaign_probe::measure;
    use alloc::{format, vec};

    #[test]
    fn interrupted_campaign_wide_attribute_updates_keep_the_index_current() {
        let mut tag = WideTag::new(Pending::default());
        let ((), rebuilds) = measure("wide-tag-reindex", || {
            for i in 0..64 {
                tag.set(&format!("a{i}"), "original", None);
            }
            for i in 0..64 {
                tag.set(&format!("a{i}"), "updated", None);
            }
        });
        assert_eq!(rebuilds, [] as [usize; 0]);
        assert_eq!(tag.tag.attrs.len(), 64);
        assert!(tag.tag.attrs.iter().all(|(_, value, _)| value == "updated"));
    }

    #[test]
    fn wide_tag_tracks_default_xmlns_prefixes_key_replacements_and_renames() {
        let pending = Pending {
            name: "p:elem".into(),
            attrs: vec![
                ("xmlns".into(), "urn:default".into(), None),
                ("q:first".into(), "1".into(), None),
            ],
        };
        let mut tag = WideTag::new(pending);
        // Unindexed prefix checks match both the element name and pending attributes.
        assert!(tag.element_uses_prefix("p"));
        assert!(tag.element_uses_prefix("q"));
        assert!(!tag.element_uses_prefix("missing"));
        assert_eq!(tag.pending_namespace_uri(None), Some("urn:default"));
        // Indexing records the existing default `xmlns` binding.
        tag.set("k", "v1", Some("{urn:old}k"));
        assert_eq!(tag.pending_namespace_uri(None), Some("urn:default"));
        // Setting an expanded key on an attribute that previously had none records it cleanly.
        tag.set("q:first", "2", Some("{urn:q}first"));
        assert_eq!(tag.by_key.get("{urn:q}first"), Some(&1));
        // Replacing an attribute with a new expanded key clears the previous key mapping.
        tag.set("k", "v2", Some("{urn:new}k"));
        assert!(!tag.by_key.contains_key("{urn:old}k"));
        assert_eq!(tag.by_key.get("{urn:new}k"), Some(&2));
        // Updating a namespaced attribute with the same rendered name keeps it in place.
        assert_eq!(tag.set_ns("k", "v3", "{urn:new}k"), (None, 0));
        // Renaming from unprefixed to prefixed (`k` -> `p:k`) updates prefix counts.
        assert_eq!(tag.set_ns("p:k", "v4", "{urn:new}k"), (None, 0));
        // Renaming from prefixed to unprefixed while element still uses `p` keeps `p` alive
        // and removes the now-zero attribute prefix count entry.
        assert_eq!(tag.set_ns("k", "v5", "{urn:new}k"), (None, 0));
        assert!(tag.element_uses_prefix("p"));

        // `set` on an already-indexed tag also indexes a new default `xmlns` declaration.
        let mut fresh = WideTag::new(Pending::default());
        fresh.set("xmlns", "urn:fresh", None);
        assert_eq!(fresh.pending_namespace_uri(None), Some("urn:fresh"));

        // When a second keyed attribute is renamed onto an already-occupied rendered name,
        // `by_name` keeps pointing at the first slot; renaming the second slot again must leave
        // the first slot's `by_name` entry untouched.
        let mut dup = WideTag::new(Pending {
            name: "p:dup".into(),
            attrs: alloc::vec![],
        });
        assert_eq!(dup.set_ns("p:a", "first", "{urn:p}a"), (None, 0));
        assert_eq!(dup.set_ns("p:b", "second", "{urn:q}b"), (None, 0));
        assert_eq!(dup.set_ns("p:a", "second-renamed", "{urn:q}b"), (None, 0));
        assert_eq!(dup.by_name.get("p:a"), Some(&0));
        assert_eq!(dup.set_ns("r:a", "third", "{urn:q}b"), (None, 0));
        assert_eq!(dup.by_name.get("p:a"), Some(&0));
        assert_eq!(dup.by_name.get("r:a"), Some(&1));
    }

    #[test]
    fn wide_tag_indexing_prefix_counts_ns_bindings_and_set_ns_invariants_are_exact() {
        // 1. ensure_indexed from unindexed Pending: prefix counts (including 'x' prefix and ':' split),
        //    xmlns:p binding without default xmlns, and element_uses_prefix with count == 1.
        let mut from_pending = WideTag::new(Pending {
            name: "r".into(),
            attrs: vec![
                ("xmlns:p".into(), "urn:p".into(), None),
                ("p:a".into(), "1".into(), Some("{urn:p}a".into())),
                ("x:b".into(), "2".into(), Some("{urn:x}b".into())),
                ("plain".into(), "3".into(), None),
            ],
        });
        // Calling set_ns directly on an unindexed WideTag must index first and update in place.
        assert_eq!(
            from_pending.set_ns("q:b", "2b", "{urn:x}b"),
            (Some("x".into()), 4)
        );
        assert_eq!(from_pending.tag.attrs.len(), 4);
        assert!(from_pending.element_uses_prefix("p"));
        assert!(from_pending.element_uses_prefix("q"));
        assert!(!from_pending.element_uses_prefix("x"));
        assert!(!from_pending.element_uses_prefix("plain"));
        assert_eq!(from_pending.pending_namespace_uri(None), None);
        assert_eq!(from_pending.pending_namespace_uri(Some("p")), Some("urn:p"));

        // After a prefix-dropping set_ns, the tag must already be reindexed so a follow-up
        // set does not trigger a second reindex.
        let ((), rebuilds) = measure("wide-tag-reindex", || {
            from_pending.set("plain", "3b", None);
        });
        assert_eq!(rebuilds, [] as [usize; 0]);

        // 2. set() on already-indexed tag: triple key replacement checks existing.2 = Some(boxed),
        //    prefix counts (including exact += 1 and 'x' vs ':'), and xmlns:r without default xmlns.
        let mut indexed = WideTag::new(Pending::default());
        indexed.set("k", "1", Some("{urn:k1}k"));
        indexed.set("k", "2", Some("{urn:k2}k"));
        indexed.set("k", "3", Some("{urn:k3}k"));
        assert!(!indexed.by_key.contains_key("{urn:k1}k"));
        assert!(!indexed.by_key.contains_key("{urn:k2}k"));
        assert_eq!(indexed.by_key.get("{urn:k3}k"), Some(&0));
        assert_eq!(indexed.tag.attrs[0].2.as_deref(), Some("{urn:k3}k"));

        indexed.set("xmlns:r", "urn:r", None);
        assert_eq!(indexed.pending_namespace_uri(None), None);
        assert_eq!(indexed.pending_namespace_uri(Some("r")), Some("urn:r"));
        indexed.set("x:one", "1", Some("{urn:x}one"));
        indexed.set("p:one", "1", Some("{urn:p}one"));
        assert!(indexed.element_uses_prefix("x"));
        assert!(indexed.element_uses_prefix("p"));
        // Renaming the sole p: attribute drops p (fails if set() added 2 instead of 1).
        assert_eq!(
            indexed.set_ns("q:one", "2", "{urn:p}one"),
            (Some("p".into()), 4)
        );
        assert!(indexed.element_uses_prefix("q"));

        // 3. set_ns() without reindex (element name keeps old prefix 'e' alive):
        //    - saturating_sub(1) with 2 attributes using 'p' keeps 'p' alive (count 2 -> 1),
        //    - count 1 -> 0 removes 'e' from prefix_counts,
        //    - new prefix 'x' and 'q' get exact count == 1,
        //    - by_name removes old_name so a subsequent set(old_name, ...) appends instead of overwriting.
        let mut live = WideTag::new(Pending {
            name: "e:root".into(),
            attrs: vec![],
        });
        live.set("xmlns:p", "urn:p", None);
        live.set("p:first", "1", Some("{urn:p}first"));
        live.set("p:second", "2", Some("{urn:p}second"));
        assert_eq!(live.set_ns("x:first", "1b", "{urn:p}first"), (None, 0));
        assert!(live.element_uses_prefix("p"));
        assert_eq!(live.prefix_counts.get("p"), Some(&1));
        assert!(live.element_uses_prefix("x"));
        // Renaming x:first -> q:first must drop 'x' (fails if new prefix added 2 instead of 1).
        assert_eq!(
            live.set_ns("q:first", "1c", "{urn:p}first"),
            (Some("x".into()), 3)
        );
        assert!(live.element_uses_prefix("q"));

        // Element prefix 'e' stays used by e:root, so renaming the sole e:a attribute does NOT
        // reindex; prefix_counts must remove 'e' when it reaches 0 and by_name must remove 'e:a'.
        live.set("e:a", "old", Some("{urn:e}a"));
        assert_eq!(live.set_ns("z:a", "new", "{urn:e}a"), (None, 0));
        assert!(!live.prefix_counts.contains_key("e"));
        assert!(live.element_uses_prefix("z"));
        let before_len = live.tag.attrs.len();
        live.set("e:a", "fresh", None);
        assert_eq!(live.tag.attrs.len(), before_len + 1);
        assert!(
            live.tag
                .attrs
                .iter()
                .any(|(n, v, _)| n == "z:a" && v == "new")
        );
        assert!(
            live.tag
                .attrs
                .iter()
                .any(|(n, v, _)| n == "e:a" && v == "fresh")
        );
    }
}
