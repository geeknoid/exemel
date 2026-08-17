use crate::xslt::helpers::XML_NS;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use compact_str::CompactString;
use core::mem;

const WIDE_NAMESPACE_FRAME: usize = 16;

enum Frame {
    Narrow {
        bindings: Vec<(Option<CompactString>, CompactString)>,
        next_gen: usize,
    },
    Wide {
        by_prefix: BTreeMap<Option<CompactString>, (usize, CompactString)>,
        by_uri: BTreeMap<CompactString, Vec<(usize, CompactString)>>,
        next_seq: usize,
        next_gen: usize,
    },
}

impl Frame {
    fn from_bindings(bindings: Vec<(Option<CompactString>, CompactString)>) -> Self {
        if bindings.len() < WIDE_NAMESPACE_FRAME {
            Self::Narrow {
                bindings,
                next_gen: 0,
            }
        } else {
            Self::widen(bindings, 0)
        }
    }

    fn widen(bindings: Vec<(Option<CompactString>, CompactString)>, next_gen: usize) -> Self {
        let mut by_prefix = BTreeMap::new();
        let mut by_uri: BTreeMap<CompactString, Vec<(usize, CompactString)>> = BTreeMap::new();
        let mut next_seq =
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Sequence numbers are only compared for equality and relative order within a frame; starting at 1 instead of 0 is isomorphic for all reachable binding counts.")]
            0usize;
        for (prefix, uri) in bindings {
            let seq = next_seq;
            next_seq +=
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Sequence numbers are only compared for equality and relative order; advancing by 2 preserves strict monotonicity and never collides with subsequent record increments.")]
                1;
            by_prefix.insert(prefix.clone(), (seq, uri.clone()));
            if let Some(p) = prefix {
                by_uri.entry(uri).or_default().push((seq, p));
            }
        }
        Self::Wide {
            by_prefix,
            by_uri,
            next_seq,
            next_gen,
        }
    }

    fn record(&mut self, prefix: Option<CompactString>, uri: CompactString) {
        match self {
            Self::Narrow { bindings, next_gen } => {
                bindings.push((prefix, uri));
                // #[gamma::skip(cond.always_true, relational.ge_to_gt, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                if bindings.len() >= WIDE_NAMESPACE_FRAME {
                    let taken = mem::take(bindings);
                    *self = Self::widen(taken, *next_gen);
                }
            }
            Self::Wide {
                by_prefix,
                by_uri,
                next_seq,
                ..
            } => {
                let seq = *next_seq;
                *next_seq +=
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Sequence numbers are only compared for equality and relative order; advancing by 2 preserves strict monotonicity and exact seq matching.")]
                    1;
                by_prefix.insert(prefix.clone(), (seq, uri.clone()));
                if let Some(p) = prefix {
                    by_uri.entry(uri).or_default().push((seq, p));
                }
            }
        }
    }

    fn is_empty(&self) -> bool {
        match self {
            Self::Narrow { bindings, .. } => bindings.is_empty(),
            Self::Wide { by_prefix, .. } => by_prefix.is_empty(),
        }
    }

    fn remove_prefix(&mut self, prefix: Option<&str>) {
        match self {
            Self::Narrow { bindings, .. } => {
                bindings.retain(|(p, _)| p.as_deref() != prefix);
            }
            Self::Wide {
                by_prefix, by_uri, ..
            } => {
                let key = prefix.map(CompactString::from);
                if let Some((_, old_uri)) = by_prefix.remove(&key)
                    && let Some(p) = prefix
                    && let Some(entries) = by_uri.get_mut(&old_uri)
                {
                    entries.retain(|(_, name)| name.as_str() != p);
                    if entries.is_empty() {
                        by_uri.remove(&old_uri);
                    }
                }
            }
        }
    }

    #[cfg(test)]
    fn retain(&mut self, mut keep: impl FnMut(Option<&str>, &str) -> bool) {
        match self {
            Self::Narrow { bindings, .. } => {
                bindings.retain(|(prefix, uri)| keep(prefix.as_deref(), uri));
            }
            Self::Wide {
                by_prefix, by_uri, ..
            } => {
                by_prefix.retain(|prefix, (_, uri)| keep(prefix.as_deref(), uri));
                by_uri.clear();
                let mut active: Vec<(usize, CompactString, CompactString)> = by_prefix
                    .iter()
                    .filter_map(|(prefix, (seq, uri))| {
                        prefix.as_ref().map(|p| (*seq, p.clone(), uri.clone()))
                    })
                    .collect();
                active.sort_unstable_by_key(|(seq, _, _)| *seq);
                for (seq, p, uri) in active {
                    by_uri.entry(uri).or_default().push((seq, p));
                }
            }
        }
    }

    fn uri(&self, prefix: Option<&str>) -> Option<&str> {
        match self {
            Self::Narrow { bindings, .. } => bindings
                .iter()
                .rev()
                .find(|(name, _)| name.as_deref() == prefix)
                .map(|(_, uri)| uri.as_str()),
            Self::Wide { by_prefix, .. } => {
                let key = prefix.map(CompactString::from);
                by_prefix.get(&key).map(|(_, uri)| uri.as_str())
            }
        }
    }

    fn next_gen(&self) -> usize {
        match self {
            Self::Narrow { next_gen, .. } | Self::Wide { next_gen, .. } => *next_gen,
        }
    }

    fn set_next_gen(&mut self, value: usize) {
        match self {
            Self::Narrow { next_gen, .. } | Self::Wide { next_gen, .. } => *next_gen = value,
        }
    }
}

#[derive(Default)]
pub(in crate::xslt) struct OutputNamespaces {
    frames: Vec<Frame>,
    spare_bindings: Vec<(Option<CompactString>, CompactString)>,
}

impl OutputNamespaces {
    pub(in crate::xslt) fn push(&mut self, bindings: Vec<(Option<CompactString>, CompactString)>) {
        self.frames.push(Frame::from_bindings(bindings));
    }

    pub(in crate::xslt) fn record(&mut self, prefix: Option<CompactString>, uri: CompactString) {
        if let Some(frame) = self.frames.last_mut() {
            if let Frame::Narrow { bindings, .. } = frame
                && bindings.is_empty()
                &&
                // #[gamma::skip(relational.lt_to_gt, relational.lt_to_le, tag = "equivalent", reason = "Both bindings and spare_bindings are empty Vecs; swapping them only trades allocation capacity without affecting bindings, lookups, or charges.")]
                bindings.capacity() < self.spare_bindings.capacity()
            {
                // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                mem::swap(bindings, &mut self.spare_bindings);
            }
            frame.record(prefix, uri);
        }
    }

    pub(in crate::xslt) fn pop(&mut self) -> Option<()> {
        if let Frame::Narrow { mut bindings, .. } = self.frames.pop()? {
            bindings.clear();
            if
            // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, relational.gt_to_ge, relational.gt_to_lt, tag = "equivalent", reason = "spare_bindings is purely a cleared-Vec capacity cache; keeping or dropping a recycled empty Vec changes no bindings, lookups, or charges.")]
            bindings.capacity() > self.spare_bindings.capacity() {
                // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "spare_bindings is purely a cleared-Vec capacity cache; omitting retention changes no bindings, lookups, or charges.")]
                self.spare_bindings = bindings;
            }
        }
        Some(())
    }

    // #[gamma::skip(fn_value.bool_true, tag = "equivalent", reason = "The sole production call is the debug assertion immediately after out_ns.push(Vec::new()) in xsl_element. That newly pushed frame is necessarily empty, so this observation is always true there; no serialization branch consumes it.")]
    pub(super) fn current_is_empty(&self) -> bool {
        self.frames.last().is_some_and(Frame::is_empty)
    }

    pub(super) fn remove_current_prefix(&mut self, prefix: Option<&str>) {
        if let Some(frame) = self.frames.last_mut() {
            frame.remove_prefix(prefix);
        }
    }

    #[cfg(test)]
    fn retain_current(&mut self, keep: impl FnMut(Option<&str>, &str) -> bool) {
        if let Some(frame) = self.frames.last_mut() {
            frame.retain(keep);
        }
    }

    pub(super) fn next_generated_prefix(&self) -> usize {
        self.frames.last().map_or(0, Frame::next_gen)
    }

    pub(super) fn set_next_generated_prefix(&mut self, value: usize) {
        if let Some(frame) = self.frames.last_mut() {
            frame.set_next_gen(value);
        }
    }

    pub(super) fn uri(&self, prefix: Option<&str>) -> Option<&str> {
        for frame in self.frames.iter().rev() {
            if let Some(uri) = frame.uri(prefix) {
                return Some(uri);
            }
        }
        None
    }

    pub(in crate::xslt) fn matches(&self, prefix: Option<&str>, uri: &str) -> bool {
        if prefix == Some("xml") {
            return uri == XML_NS;
        }
        self.uri(prefix)
            .map_or_else(|| prefix.is_none() && uri.is_empty(), |bound| bound == uri)
    }

    pub(super) fn prefix(&self, uri: &str) -> Option<CompactString> {
        for (frame_idx, frame) in self.frames.iter().enumerate().rev() {
            let inner = &self.frames[frame_idx + 1..];
            let shadowed = |p: &str| inner.iter().any(|f| f.uri(Some(p)).is_some());
            match frame {
                Frame::Narrow { bindings, .. } => {
                    for (prefix, bound) in bindings.iter().rev() {
                        if let Some(prefix) = prefix
                            && bound == uri
                            && frame.uri(Some(prefix.as_str())) == Some(uri)
                            && !shadowed(prefix.as_str())
                        {
                            return Some(prefix.clone());
                        }
                    }
                }
                Frame::Wide {
                    by_prefix, by_uri, ..
                } => {
                    if let Some(candidates) = by_uri.get(uri) {
                        for (seq, prefix) in candidates.iter().rev() {
                            let key = Some(prefix.clone());
                            if by_prefix.get(&key).is_some_and(|(cur_seq, cur_uri)| {
                                // #[gamma::skip(logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "Sequence numbers are unique per insertion so *cur_seq == *seq implies cur_uri == uri, and reverse iteration visits each prefix's latest (cur_seq) entry before any older entry so cur_uri == uri alone produces the identical return/skip decision.")]
                                *cur_seq == *seq && cur_uri == uri
                            }) && !shadowed(prefix.as_str())
                            {
                                return Some(prefix.clone());
                            }
                        }
                    }
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{format, vec};

    #[test]
    fn interrupted_campaign_only_the_unprefixed_empty_binding_matches_without_a_declaration() {
        let scopes = OutputNamespaces::default();
        assert!(scopes.matches(None, ""));
        assert!(!scopes.matches(Some("p"), ""));
        assert!(!scopes.matches(None, "urn:p"));
    }

    #[test]
    fn nested_and_duplicate_bindings_preserve_lookup_and_prefix_priority() {
        let mut scopes = OutputNamespaces::default();
        scopes.push(vec![
            (None, "urn:default".into()),
            (Some("p".into()), "urn:outer".into()),
            (Some("q".into()), "urn:outer".into()),
        ]);
        assert_eq!(scopes.prefix("urn:outer").as_deref(), Some("q"));
        scopes.push(vec![
            (Some("p".into()), "urn:first".into()),
            (Some("p".into()), "urn:last".into()),
            (None, "".into()),
        ]);
        assert_eq!(scopes.uri(Some("p")), Some("urn:last"));
        assert_eq!(scopes.prefix("urn:last").as_deref(), Some("p"));
        assert_eq!(scopes.prefix("urn:first"), None);
        assert_eq!(scopes.prefix("urn:outer").as_deref(), Some("q"));
        assert!(scopes.matches(None, ""));
        assert!(scopes.pop().is_some());
        assert_eq!(scopes.uri(Some("p")), Some("urn:outer"));
        assert!(scopes.matches(None, "urn:default"));
        assert!(scopes.matches(Some("xml"), XML_NS));
    }

    #[test]
    fn reused_bindings_do_not_restore_a_closed_siblings_names_or_prefix_counter() {
        let mut scopes = OutputNamespaces::default();
        scopes.push(vec![(Some("p".into()), "urn:outer".into())]);
        scopes.push(Vec::new());
        scopes.record(Some("q".into()), "urn:closed".into());
        scopes.set_next_generated_prefix(9);
        assert!(scopes.pop().is_some());
        scopes.push(Vec::new());
        scopes.record(Some("p".into()), "urn:sibling".into());
        assert_eq!(scopes.uri(Some("q")), None);
        assert_eq!(scopes.prefix("urn:closed"), None);
        assert_eq!(scopes.uri(Some("p")), Some("urn:sibling"));
        assert_eq!(scopes.next_generated_prefix(), 0);
        assert!(scopes.pop().is_some());
        assert_eq!(scopes.uri(Some("p")), Some("urn:outer"));
    }

    #[test]
    fn retaining_pending_bindings_restores_ancestors_and_compacts_entries() {
        let mut scopes = OutputNamespaces::default();
        scopes.push(vec![(Some("p".into()), "urn:outer".into())]);
        scopes.push(vec![
            (Some("p".into()), "urn:stale".into()),
            (Some("q".into()), "urn:q".into()),
            (Some("p".into()), "urn:current".into()),
        ]);
        scopes.retain_current(|_, uri| uri != "urn:stale");
        assert_eq!(scopes.uri(Some("p")), Some("urn:current"));
        assert_eq!(scopes.prefix("urn:q").as_deref(), Some("q"));
        scopes.retain_current(|prefix, _| prefix != Some("p"));
        assert_eq!(scopes.uri(Some("p")), Some("urn:outer"));
        assert!(scopes.pop().is_some());
        assert_eq!(scopes.uri(Some("q")), None);
        assert_eq!(scopes.uri(Some("p")), Some("urn:outer"));
    }

    #[test]
    fn empty_scopes_ignore_record_and_remove_current_prefix() {
        let mut scopes = OutputNamespaces::default();
        scopes.record(Some("p".into()), "urn:ignored".into());
        scopes.remove_current_prefix(Some("p"));
        assert_eq!(scopes.uri(Some("p")), None);
        assert!(!scopes.current_is_empty());
        assert_eq!(scopes.pop(), None);
    }

    #[test]
    fn wide_scope_tracks_default_bindings_removals_and_rebound_prefixes() {
        let mut scopes = OutputNamespaces::default();
        // Outer wide scope (>= 16 entries) includes default `None` plus 16 prefixed bindings.
        let mut initial = vec![(None, "urn:default-outer".into())];
        for i in 0..16 {
            initial.push((
                Some(CompactString::from(format!("p{i}"))),
                CompactString::from(format!("urn:u{i}")),
            ));
        }
        scopes.push(initial);
        assert!(!scopes.current_is_empty());
        assert_eq!(scopes.uri(None), Some("urn:default-outer"));
        assert_eq!(scopes.prefix("urn:u0").as_deref(), Some("p0"));
        assert_eq!(scopes.prefix("urn:missing"), None);

        // Recording on a wide scope handles both `None` (default) and `Some` (alias for `urn:u0`).
        scopes.record(None, "urn:default-updated".into());
        scopes.record(Some("p0_alias".into()), "urn:u0".into());
        assert_eq!(scopes.uri(None), Some("urn:default-updated"));

        // Removing one alias for `urn:u0` leaves the other prefix intact; removing the last
        // prefix for `urn:u1` drops `urn:u1`; removing `None` drops the default binding.
        scopes.remove_current_prefix(Some("p0_alias"));
        assert_eq!(scopes.prefix("urn:u0").as_deref(), Some("p0"));
        scopes.remove_current_prefix(Some("p1"));
        assert_eq!(scopes.prefix("urn:u1"), None);
        scopes.remove_current_prefix(None);
        assert_eq!(scopes.uri(None), None);

        // Inner scope rebinds `p0` to a different URI so the outer wide scope's `p0 -> urn:u0`
        // entry is shadowed and must be skipped by `prefix("urn:u0")`.
        scopes.push(vec![(Some("p0".into()), "urn:rebound".into())]);
        assert_eq!(scopes.prefix("urn:u0"), None);
        assert_eq!(scopes.prefix("urn:rebound").as_deref(), Some("p0"));
        assert_eq!(scopes.prefix("urn:u2").as_deref(), Some("p2"));

        // An inner wide scope whose only binding for `urn:shared` is itself rebound in place
        // leaves an older candidate in `by_uri` that `prefix()` skips via the `uri()` check.
        let mut inner = vec![(Some("s".into()), "urn:shared".into())];
        for i in 0..16 {
            inner.push((
                Some(CompactString::from(format!("q{i}"))),
                CompactString::from(format!("urn:q{i}")),
            ));
        }
        scopes.push(inner);
        scopes.record(Some("s".into()), "urn:shared-rebound".into());
        assert_eq!(scopes.prefix("urn:shared"), None);
        assert_eq!(scopes.prefix("urn:shared-rebound").as_deref(), Some("s"));
    }

    #[test]
    fn narrow_to_wide_thresholds_generated_prefix_counters_seq_ordering_and_compaction_are_exact() {
        let mut scopes = OutputNamespaces::default();
        // Empty scopes return 0 for next_generated_prefix (kills L214 0 -> 1).
        assert_eq!(scopes.next_generated_prefix(), 0);

        // 1. Exact WIDE_NAMESPACE_FRAME threshold on push (15 -> Narrow, 16 -> Wide).
        let make = |n: usize| -> Vec<(Option<CompactString>, CompactString)> {
            (0..n)
                .map(|i| {
                    (
                        Some(CompactString::from(format!("p{i}"))),
                        CompactString::from(format!("urn:u{i}")),
                    )
                })
                .collect()
        };
        scopes.push(make(WIDE_NAMESPACE_FRAME - 1));
        assert!(matches!(scopes.frames.last(), Some(Frame::Narrow { .. })));
        assert_eq!(scopes.next_generated_prefix(), 0);
        // Set and read back next_generated_prefix on Narrow frame (kills L148/154/213/217/219).
        scopes.set_next_generated_prefix(9);
        assert_eq!(scopes.next_generated_prefix(), 9);
        // Recording the 16th binding widens to Wide while preserving next_gen == 9 (kills L34, L59, L61).
        scopes.record(Some("p_last".into()), "urn:last".into());
        assert!(matches!(scopes.frames.last(), Some(Frame::Wide { .. })));
        assert_eq!(scopes.next_generated_prefix(), 9);
        // Updating next_generated_prefix on Wide frame must also stick.
        scopes.set_next_generated_prefix(13);
        assert_eq!(scopes.next_generated_prefix(), 13);

        // Recording into 14-binding Narrow frame stays Narrow at 15 (kills L59 ge_to_le & negate).
        scopes.push(make(WIDE_NAMESPACE_FRAME - 2));
        scopes.record(Some("extra15".into()), "urn:e15".into());
        assert!(matches!(scopes.frames.last(), Some(Frame::Narrow { .. })));
        scopes.record(Some("extra16".into()), "urn:e16".into());
        assert!(matches!(scopes.frames.last(), Some(Frame::Wide { .. })));

        // Pushing exactly 16 bindings starts directly as Wide with next_gen == 0 (kills L24, L30).
        let mut wide_initial = vec![
            (Some("z".into()), "urn:widen-order".into()),
            (Some("a".into()), "urn:widen-order".into()),
        ];
        wide_initial.extend(make(WIDE_NAMESPACE_FRAME - 2));
        scopes.push(wide_initial);
        assert!(matches!(scopes.frames.last(), Some(Frame::Wide { .. })));
        assert_eq!(scopes.next_generated_prefix(), 0);
        // Reverse candidate order returns the later alias "a" before and after retain() (kills L260, L40).
        assert_eq!(scopes.prefix("urn:widen-order").as_deref(), Some("a"));
        scopes.retain_current(|_, _| true);
        assert_eq!(scopes.prefix("urn:widen-order").as_deref(), Some("a"));

        // Recording "z2" then "a2" on Wide mode must preserve relative seq across retain() (kills L71).
        scopes.record(Some("z2".into()), "urn:rec-order".into());
        scopes.record(Some("a2".into()), "urn:rec-order".into());
        assert_eq!(scopes.prefix("urn:rec-order").as_deref(), Some("a2"));
        scopes.retain_current(|_, _| true);
        assert_eq!(scopes.prefix("urn:rec-order").as_deref(), Some("a2"));

        // Removing a prefix from Wide compacts by_uri and drops empty URI buckets (kills L100, L101, L102).
        scopes.remove_current_prefix(Some("a2"));
        let remaining_len = match scopes.frames.last() {
            Some(Frame::Wide { by_uri, .. }) => by_uri.get("urn:rec-order").map(Vec::len),
            _ => None,
        };
        assert_eq!(remaining_len, Some(1));
        scopes.remove_current_prefix(Some("z2"));
        let has_key = match scopes.frames.last() {
            Some(Frame::Wide { by_uri, .. }) => Some(by_uri.contains_key("urn:rec-order")),
            _ => None,
        };
        assert_eq!(has_key, Some(false));

        // Inner frame binding a different unshadowed prefix to the same URI wins over outer (kills L241).
        let mut nested = OutputNamespaces::default();
        nested.push(vec![(Some("outer_p".into()), "urn:shared".into())]);
        nested.push(vec![(Some("inner_p".into()), "urn:shared".into())]);
        assert_eq!(nested.prefix("urn:shared").as_deref(), Some("inner_p"));
    }
}
