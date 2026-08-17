//! The writer's stack of in-scope namespace bindings.

#[cfg(not(exemel_seeded_hash))]
use alloc::collections::BTreeMap as SecureMap;
use alloc::vec::Vec;
use compact_str::CompactString;
use core::mem;
#[cfg(exemel_seeded_hash)]
type SecureMap<K, V> = hashbrown::HashMap<K, V, ahash::RandomState>;

use super::namespace_binding::NamespaceBinding;

/// While at most this many bindings are open, lookups use the reverse linear scan and the index is
/// never built, so a document with one or two bindings open allocates nothing for it.
///
/// Below this size the scan beats an indexed lookup, and the writer supports `no_std` targets where
/// an unconditional map would be a per-document allocation nobody asked for. Above it the index is
/// cheaper: the `serialize_deep_binding_stack` bench costs less with the index from three open
/// bindings up, and the namespace-heaviest shape in the benchmark corpus, which keeps four bindings
/// open, serializes at the same cost either way.
const LINEAR_SCAN_LIMIT: usize = 2;

/// The index key standing for the default namespace (`xmlns="…"`), which has no prefix.
///
/// A declared prefix can never be empty, so the empty string cannot collide with one. This lets the
/// index be keyed by `CompactString` and probed with a plain `&str`, which an
/// `Option<CompactString>` key could not be.
const DEFAULT_NS_KEY: &str = "";

/// The index key for `prefix`, mapping the default namespace onto [`DEFAULT_NS_KEY`].
fn key_of(prefix: Option<&str>) -> &str {
    prefix.unwrap_or(DEFAULT_NS_KEY)
}

/// Record the binding for `key` that is about to occupy `position`, remembering in `shadowed` which
/// binding of the same prefix it hides so that leaving the scope can put it back.
fn index_one(
    index: &mut SecureMap<CompactString, usize>,
    shadowed: &mut Vec<Option<usize>>,
    key: &str,
    position: usize,
) {
    let previous = if let Some(slot) = index.get_mut(key) {
        Some(mem::replace(slot, position))
    } else {
        let _ = index.insert(CompactString::from(key), position);
        None
    };
    shadowed.push(previous);
}

/// The bindings currently in scope, innermost last, with a prefix index that switches on only for
/// documents large enough to need it.
///
/// Scoping is a watermark discipline: a start tag records the current length and its end tag
/// truncates back to it, so the stack always holds exactly the bindings declared by the open
/// element and its ancestors. Lookups want the *nearest* binding for a prefix, which is the last
/// matching entry.
///
/// A plain reverse scan answers that in time proportional to the number of open bindings. That is
/// free for real documents but quadratic in the pathological one — several hundred prefixes
/// declared on a single element and then referenced by its children, which is reachable from
/// untrusted input by re-serializing a hostile document. The index removes the quadratic without
/// taxing the common case.
#[derive(Debug, Default)]
pub(super) struct BindingStack {
    bindings: Vec<NamespaceBinding>,
    /// The position of the nearest binding for each prefix. Empty and unused until [`Self::indexed`]
    /// turns on.
    index: SecureMap<CompactString, usize>,
    /// For each binding, the position of the previously nearest binding of the same prefix, so
    /// leaving a scope can restore the index in O(1) without rescanning. Parallel to `bindings`
    /// while indexing is on, and empty before that.
    ///
    /// This is why the index holds one position per prefix rather than a stack of them: a
    /// per-prefix `Vec` would allocate once per distinct prefix, which on the very documents the
    /// index exists for is hundreds of allocations. The shadowed position lives in the entry it
    /// shadows instead.
    shadowed: Vec<Option<usize>>,
    /// Whether the index is live and being maintained. Latches on the first time the stack grows
    /// past [`LINEAR_SCAN_LIMIT`] and stays on: a document that has once been deep is likely to be
    /// deep again, and rebuilding at the threshold would thrash on a stack oscillating across it.
    indexed: bool,
}

impl BindingStack {
    /// The number of bindings currently in scope, which a start tag records as its watermark.
    pub(super) fn len(&self) -> usize {
        self.bindings.len()
    }

    /// Declare `binding` in the innermost scope.
    pub(super) fn push(&mut self, binding: NamespaceBinding) {
        if self.indexed {
            let key = key_of(binding.prefix.as_deref());
            index_one(
                &mut self.index,
                &mut self.shadowed,
                key,
                self.bindings.len(),
            );
            self.bindings.push(binding);
            return;
        }
        self.bindings.push(binding);
        if self.bindings.len() > LINEAR_SCAN_LIMIT {
            self.build_index();
        }
    }

    /// Drop every binding declared past `mark`, which an end tag uses to leave its element's scope.
    pub(super) fn truncate(&mut self, mark: usize) {
        if self.indexed {
            // Innermost first, so that when a prefix was shadowed several times within the removed
            // range the outermost restore is the one that lands.
            for position in (mark..self.bindings.len()).rev() {
                let key = key_of(self.bindings[position].prefix.as_deref());
                match self.shadowed[position] {
                    Some(previous) => {
                        let _ = self.index.insert(CompactString::from(key), previous);
                    }
                    None => {
                        let _ = self.index.remove(key);
                    }
                }
            }
            self.shadowed.truncate(mark);
        }
        self.bindings.truncate(mark);
    }

    /// The nearest in-scope binding for `prefix` (`None` for the default namespace), or `None` if
    /// the prefix is not bound.
    pub(super) fn nearest(&self, prefix: Option<&str>) -> Option<&NamespaceBinding> {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Bypassing the index uses the unchanged reverse linear scan over precisely the same binding stack, preserving nearest-prefix precedence. Campaign: 7971ad7d2750.")]
        self.indexed {
            return self
                .index
                .get(key_of(prefix))
                .map(|&position| &self.bindings[position]);
        }
        if let Some(prefix) = prefix
            && prefix.len() == 1
        {
            let byte = prefix.as_bytes()[0];
            return self.bindings.iter().rev().find(|binding| {
                binding.prefix.as_ref().is_some_and(|candidate| {
                    candidate.len() == 1 && candidate.as_bytes()[0] == byte
                })
            });
        }
        self.bindings
            .iter()
            .rev()
            .find(|binding| binding.prefix.as_deref() == prefix)
    }

    fn build_index(&mut self) {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "The private builder runs only on the first transition to indexed=true. Both index and shadowed are empty before this transition, so their initial clear calls do nothing. Campaign: 97b2b89db449.")]
        self.index.clear();
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "The private builder runs only on the first transition to indexed=true. Both index and shadowed are empty before this transition, so their initial clear calls do nothing. Campaign: ba56c39b930d.")]
        self.shadowed.clear();
        for position in 0..self.bindings.len() {
            let key = key_of(self.bindings[position].prefix.as_deref());
            index_one(&mut self.index, &mut self.shadowed, key, position);
        }
        self.indexed = true;
    }
}

#[cfg(test)]
mod tests {
    use alloc::format;
    use alloc::string::{String, ToString};
    use alloc::vec::Vec;
    use compact_str::CompactString;

    use super::{BindingStack, LINEAR_SCAN_LIMIT, NamespaceBinding};

    fn binding(prefix: Option<&str>, uri: &str) -> NamespaceBinding {
        NamespaceBinding {
            prefix: prefix.map(CompactString::from),
            uri: CompactString::from(uri),
        }
    }

    #[test]
    fn interrupted_campaign_shadowed_bindings_unwind_as_one_scope() {
        let mut stack = BindingStack::default();
        stack.push(binding(Some("p"), "outer"));
        stack.push(binding(Some("p"), "middle"));
        stack.push(binding(Some("p"), "inner"));
        stack.truncate(1);
        assert_eq!(
            stack
                .nearest(Some("p"))
                .expect("campaign fixture must succeed")
                .uri
                .as_str(),
            "outer"
        );
        stack.truncate(0);
        assert!(stack.nearest(Some("p")).is_none());
    }

    #[test]
    fn interrupted_campaign_linear_lookup_compares_complete_prefixes_and_nearest_defaults() {
        let mut stack = BindingStack::default();
        stack.push(binding(Some("prefix"), "long"));
        assert!(stack.nearest(Some("p")).is_none());
        stack.push(binding(Some("p"), "short"));
        assert_eq!(
            stack
                .nearest(Some("p"))
                .expect("campaign fixture must succeed")
                .uri
                .as_str(),
            "short"
        );
        let mut stack = BindingStack::default();
        stack.push(binding(None, "outer"));
        stack.push(binding(None, "inner"));
        assert_eq!(
            stack
                .nearest(None)
                .expect("campaign fixture must succeed")
                .uri
                .as_str(),
            "inner"
        );
    }

    /// The linear scan is the oracle for the indexed path: both must answer identically for every
    /// prefix at every point in a push/truncate history that crosses the threshold repeatedly.
    ///
    /// This is the property that matters, because the index is only ever an accelerator — and it is
    /// the one a hand-written expectation would get wrong in the same direction as the code.
    #[test]
    fn the_index_answers_exactly_as_the_linear_scan_would() {
        // A reference stack that never indexes, kept in lockstep with the real one.
        let mut reference: Vec<NamespaceBinding> = Vec::new();
        let mut stack = BindingStack::default();
        let mut marks: Vec<usize> = Vec::new();

        let prefixes: Vec<Option<String>> = (0..8)
            .map(|i| Some(format!("p{i}")))
            .chain([None])
            .collect();

        // Open scopes well past the threshold, redeclaring prefixes so several positions per prefix
        // are live at once, then unwind them one at a time.
        for round in 0..6 {
            for (i, prefix) in prefixes.iter().enumerate() {
                marks.push(stack.len());
                let uri = format!("urn:{round}:{i}");
                stack.push(binding(prefix.as_deref(), &uri));
                reference.push(binding(prefix.as_deref(), &uri));

                for probe in &prefixes {
                    let expected = reference
                        .iter()
                        .rev()
                        .find(|b| b.prefix.as_deref() == probe.as_deref())
                        .map(|b| b.uri.to_string());
                    let got = stack.nearest(probe.as_deref()).map(|b| b.uri.to_string());
                    assert_eq!(got, expected, "diverged on {probe:?} after {round}:{i}");
                }
            }
        }
        assert!(stack.len() > LINEAR_SCAN_LIMIT, "the index never turned on");

        while let Some(mark) = marks.pop() {
            stack.truncate(mark);
            reference.truncate(mark);
            for probe in &prefixes {
                let expected = reference
                    .iter()
                    .rev()
                    .find(|b| b.prefix.as_deref() == probe.as_deref())
                    .map(|b| b.uri.to_string());
                let got = stack.nearest(probe.as_deref()).map(|b| b.uri.to_string());
                assert_eq!(
                    got, expected,
                    "diverged on {probe:?} after truncate to {mark}"
                );
            }
        }
        assert_eq!(stack.len(), 0);

        // The shadow stack must be truncated alongside bindings: after a deep scope unwinds, a
        // new declaration occupies the same slot and its restoration record cannot be stale.
        stack.push(binding(Some("p"), "urn:replacement"));
        stack.push(binding(Some("p"), "urn:temporary"));
        stack.truncate(1);
        assert_eq!(
            stack.nearest(Some("p")).map(|b| b.uri.as_str()),
            Some("urn:replacement")
        );
    }

    /// The default namespace shares the index with prefixed bindings and must not be confused with
    /// one, which is the whole reason for the empty-string key.
    #[test]
    fn the_default_namespace_is_not_confused_with_a_prefix() {
        let mut stack = BindingStack::default();
        for i in 0..LINEAR_SCAN_LIMIT + 4 {
            stack.push(binding(Some(&format!("p{i}")), "urn:prefixed"));
        }
        stack.push(binding(None, "urn:default"));

        assert_eq!(
            stack.nearest(None).map(|b| b.uri.to_string()),
            Some("urn:default".to_string())
        );
        assert_eq!(
            stack.nearest(Some("p0")).map(|b| b.uri.to_string()),
            Some("urn:prefixed".to_string())
        );
        assert!(stack.nearest(Some("absent")).is_none());
    }

    /// Below the threshold nothing is indexed, which is the property that keeps a document with few
    /// bindings allocation-free.
    #[test]
    fn a_small_stack_never_builds_the_index() {
        let mut stack = BindingStack::default();
        for i in 0..LINEAR_SCAN_LIMIT {
            stack.push(binding(Some(&format!("p{i}")), "urn:x"));
        }
        assert!(
            !stack.indexed,
            "the index was built for a stack within the linear-scan limit"
        );
        stack.push(binding(Some("one-too-many"), "urn:x"));
        assert!(
            stack.indexed,
            "the index did not turn on past the linear-scan limit"
        );
    }
}
