//! Memo of `xs:union` member matches, keyed by `(member identity, context element, value)`.
//!
//! Lookups borrow the value and member name, so a hit allocates nothing. Where the hasher can be
//! seeded from OS entropy, entries live in a hash table seeded per memo, because values come from
//! the instance document and must not be able to force collisions. Elsewhere, an ordered map is the
//! deterministic fallback.

use alloc::boxed::Box;
use alloc::sync::Arc;
use compact_str::CompactString;
use core::cell::RefCell;
use core::mem;

use crate::dom::NodeHandle;
use crate::xpath::SharedNamespaces;
use crate::xsd::validate::model::SimpleRef;
#[cfg(exemel_seeded_hash)]
use core::hash;

/// Borrowed identity of a union member: its type name, or the address of an anonymous type.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum MemberId<'a> {
    Named(&'a str),
    Inline(usize),
}

impl<'a> MemberId<'a> {
    fn of(member: &'a SimpleRef) -> Self {
        match member {
            SimpleRef::Named(name) => Self::Named(&name.name),
            SimpleRef::Inline(st) => Self::Inline(Arc::as_ptr(st).addr()),
        }
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum OwnedMemberId {
    Named(CompactString),
    Inline(usize),
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Key {
    member: OwnedMemberId,
    context: Option<NodeHandle>,
    namespaces: Option<SharedNamespaces>,
    value: Box<str>,
}

#[cfg(exemel_seeded_hash)]
#[derive(Hash, PartialEq)]
struct View<'a> {
    member: MemberId<'a>,
    context: Option<NodeHandle>,
    namespaces: Option<usize>,
    value: &'a str,
}

impl Key {
    #[cfg(exemel_seeded_hash)]
    fn view(&self) -> View<'_> {
        View {
            member: match &self.member {
                OwnedMemberId::Named(name) => MemberId::Named(name),
                OwnedMemberId::Inline(address) => MemberId::Inline(*address),
            },
            context: self.context,
            namespaces: self.namespaces.as_ref().map(|ns| Arc::as_ptr(ns).addr()),
            value: &self.value,
        }
    }

    fn new(
        member: MemberId<'_>,
        context: Option<NodeHandle>,
        value: &str,
        namespaces: Option<&SharedNamespaces>,
    ) -> Self {
        Self {
            member: match member {
                MemberId::Named(name) => OwnedMemberId::Named(CompactString::from(name)),
                MemberId::Inline(address) => OwnedMemberId::Inline(address),
            },
            context,
            namespaces: namespaces.cloned(),
            value: Box::from(value),
        }
    }
}

/// Member checks that run before the memo starts to record them.
///
/// A document with only a few union values gains nothing from the memo. Nested unions still do
/// linear work, because the warm-up adds at most this many unrecorded checks.
const UNRECORDED_CHECKS: u8 = 16;

/// The table capacity at the first recorded check, which already followed the warm-up checks.
#[cfg(exemel_seeded_hash)]
const RECORDED_CAPACITY: usize = 32;

/// The memo is cleared after a top-level union check once it holds more entries than this,
/// bounding memory on documents with many distinct union values.
const MAX_ENTRIES: usize = 16_384;
/// Retained key bytes that also trigger the clear; whichever limit is passed first clears the memo.
const MAX_RETAINED_BYTES: usize = 4 * 1024 * 1024;

pub(super) struct Memo<E: Entries> {
    unrecorded: u8,
    retained_bytes: usize,
    depth: usize,
    #[cfg(exemel_seeded_hash)]
    state: ahash::RandomState,
    entries: E,
}

#[cfg(exemel_seeded_hash)]
pub(super) type UnionMemo = Memo<hashbrown::HashTable<(Key, bool)>>;
#[cfg(not(exemel_seeded_hash))]
pub(super) type UnionMemo = Memo<alloc::collections::BTreeMap<Key, bool>>;
#[cfg(any(test, not(exemel_seeded_hash)))]
type OrderedMemo = Memo<alloc::collections::BTreeMap<Key, bool>>;

pub(super) trait Entries: Default {
    fn len(&self) -> usize;
}
#[cfg(exemel_seeded_hash)]
impl Entries for hashbrown::HashTable<(Key, bool)> {
    fn len(&self) -> usize {
        self.len()
    }
}
#[cfg(any(test, not(exemel_seeded_hash)))]
impl Entries for alloc::collections::BTreeMap<Key, bool> {
    fn len(&self) -> usize {
        self.len()
    }
}

impl<E: Entries> Memo<E> {
    pub(super) fn new() -> Self {
        Self {
            unrecorded: 0,
            retained_bytes: 0,
            depth: 0,
            #[cfg(exemel_seeded_hash)]
            state: ahash::RandomState::new(),
            entries: E::default(),
        }
    }

    pub(super) fn scope(memo: &RefCell<Self>) -> MemoScope<'_, E> {
        memo.borrow_mut().depth += 1;
        MemoScope { memo }
    }

    fn retained_after_insert(&self, member: &SimpleRef, value: &str) -> usize {
        let name_bytes = match member {
            SimpleRef::Named(name) => name.name.len(),
            SimpleRef::Inline(_) => 0,
        };
        self.retained_bytes
            .saturating_add(name_bytes)
            .saturating_add(value.len())
    }

    #[inline(never)]
    fn clear(&mut self) {
        drop(mem::take(&mut self.entries));
        self.retained_bytes = 0;
    }

    /// Count a member check, and report whether the memo looks it up and records it.
    pub(super) fn records(&mut self) -> bool {
        if self.unrecorded < UNRECORDED_CHECKS {
            self.unrecorded += 1;
            false
        } else {
            true
        }
    }
}
pub(super) struct MemoScope<'a, E: Entries> {
    memo: &'a RefCell<Memo<E>>,
}

impl<E: Entries> Drop for MemoScope<'_, E> {
    fn drop(&mut self) {
        let mut memo = self.memo.borrow_mut();
        memo.depth -= 1;
        // A recursive member DAG must finish before its partial verdicts can be discarded.
        if memo.depth == 0
            && (memo.entries.len() > MAX_ENTRIES || memo.retained_bytes > MAX_RETAINED_BYTES)
        {
            memo.clear();
        }
    }
}
#[cfg(exemel_seeded_hash)]
impl UnionMemo {
    pub(super) fn get(
        &self,
        member: &SimpleRef,
        context: Option<NodeHandle>,
        value: &str,
        namespaces: Option<&SharedNamespaces>,
    ) -> Option<bool> {
        if self.entries.is_empty() {
            return None;
        }
        let view = View {
            member: MemberId::of(member),
            context,
            namespaces: namespaces.map(|ns| Arc::as_ptr(ns).addr()),
            value,
        };
        let hash = hash::BuildHasher::hash_one(&self.state, &view);
        self.entries
            .find(hash, |(key, _)| key.view() == view)
            .map(|&(_, hit)| hit)
    }

    pub(super) fn insert(
        &mut self,
        member: &SimpleRef,
        context: Option<NodeHandle>,
        value: &str,
        matches: bool,
        namespaces: Option<&SharedNamespaces>,
    ) {
        let retained_bytes = self.retained_after_insert(member, value);
        let member = MemberId::of(member);
        let view = View {
            member,
            context,
            namespaces: namespaces.map(|ns| Arc::as_ptr(ns).addr()),
            value,
        };
        let hash = hash::BuildHasher::hash_one(&self.state, &view);
        let state = &self.state;
        let rehash = |(key, _): &(Key, bool)| hash::BuildHasher::hash_one(state, key.view());
        if self.entries.capacity() == 0 {
            self.entries.reserve(RECORDED_CAPACITY, rehash);
        }
        match self
            .entries
            .entry(hash, |(key, _)| key.view() == view, rehash)
        {
            hashbrown::hash_table::Entry::Occupied(mut entry) => entry.get_mut().1 = matches,
            hashbrown::hash_table::Entry::Vacant(entry) => {
                entry.insert((Key::new(member, context, value, namespaces), matches));
                self.retained_bytes = retained_bytes;
            }
        }
    }
}

#[cfg(any(test, not(exemel_seeded_hash)))]
impl OrderedMemo {
    pub(super) fn get(
        &self,
        member: &SimpleRef,
        context: Option<NodeHandle>,
        value: &str,
        namespaces: Option<&SharedNamespaces>,
    ) -> Option<bool> {
        self.entries
            .get(&Key::new(MemberId::of(member), context, value, namespaces))
            .copied()
    }

    pub(super) fn insert(
        &mut self,
        member: &SimpleRef,
        context: Option<NodeHandle>,
        value: &str,
        matches: bool,
        namespaces: Option<&SharedNamespaces>,
    ) {
        let retained_bytes = self.retained_after_insert(member, value);
        if self
            .entries
            .insert(
                Key::new(MemberId::of(member), context, value, namespaces),
                matches,
            )
            .is_none()
        {
            self.retained_bytes = retained_bytes;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_ENTRIES, MAX_RETAINED_BYTES, SimpleRef, UnionMemo};
    use alloc::format;
    use alloc::string::String;
    use alloc::sync::Arc;
    use alloc::vec::Vec;
    use core::cell::RefCell;
    use core::iter;

    #[test]
    fn zero_dec11_ordered_memo_preserves_keys_values_and_exact_retained_bytes() {
        use super::{OrderedMemo, UNRECORDED_CHECKS};
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        use alloc::collections::BTreeMap;
        use alloc::sync::Arc;
        let document =
            ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).expect("document");
        let context = document
            .document_element()
            .expect("root")
            .as_node()
            .handle();
        let namespaces = Arc::new(BTreeMap::from([("p".into(), "urn:p".into())]));
        let member = SimpleRef::Named("xs:int".into());
        let mut memo = OrderedMemo::new();
        assert_eq!(memo.retained_bytes, 0);
        for _ in 0..UNRECORDED_CHECKS {
            assert!(!memo.records());
        }
        assert!(memo.records());
        for (context, namespaces, value) in [
            (None, None, false),
            (Some(context), None, true),
            (None, Some(&namespaces), true),
            (Some(context), Some(&namespaces), false),
        ] {
            memo.insert(&member, context, "01", value, namespaces);
        }
        assert_eq!(memo.retained_bytes, 4 * ("xs:int".len() + "01".len()));
        for (context, namespaces, expected) in [
            (None, None, false),
            (Some(context), None, true),
            (None, Some(&namespaces), true),
            (Some(context), Some(&namespaces), false),
        ] {
            assert_eq!(memo.get(&member, context, "01", namespaces), Some(expected));
        }
        memo.insert(&member, Some(context), "01", true, Some(&namespaces));
        assert_eq!(
            memo.get(&member, Some(context), "01", Some(&namespaces)),
            Some(true)
        );
        assert_eq!(memo.retained_bytes, 4 * ("xs:int".len() + "01".len()));
        assert_eq!(memo.get(&member, None, "absent", None), None);
        memo.clear();
        assert_eq!(memo.retained_bytes, 0);
        assert!(memo.entries.is_empty());
        let memo = RefCell::new(memo);
        let scope = super::OrderedMemo::scope(&memo);
        let value = "x".repeat(MAX_RETAINED_BYTES);
        memo.borrow_mut().insert(&member, None, &value, false, None);
        drop(scope);
        assert!(memo.borrow().entries.is_empty());
    }

    #[test]
    fn zero_dec11_ordered_memo_entry_limit_is_enforced_only_at_the_outer_scope() {
        use super::OrderedMemo;
        use alloc::string::ToString as _;
        let member = SimpleRef::Named("xs:int".into());
        let memo = RefCell::new(OrderedMemo::new());
        let scope = OrderedMemo::scope(&memo);
        for i in 0..MAX_ENTRIES {
            memo.borrow_mut()
                .insert(&member, None, &i.to_string(), i == 0, None);
        }
        drop(scope);
        assert_eq!(memo.borrow().get(&member, None, "0", None), Some(true));
        let outer = OrderedMemo::scope(&memo);
        let inner = OrderedMemo::scope(&memo);
        memo.borrow_mut()
            .insert(&member, None, "overflow", false, None);
        drop(inner);
        assert_eq!(memo.borrow().get(&member, None, "0", None), Some(true));
        drop(outer);
        assert_eq!(memo.borrow().get(&member, None, "0", None), None);
        assert!(memo.borrow().entries.is_empty());
        assert_eq!(memo.borrow().retained_bytes, 0);
    }

    #[test]
    fn dec10_late_memo_distinguishes_absent_context_and_namespace_from_present_keys() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        use alloc::collections::BTreeMap;
        use alloc::sync::Arc;
        let document =
            ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).expect("document");
        let context = document
            .document_element()
            .expect("root")
            .as_node()
            .handle();
        let namespaces = Arc::new(BTreeMap::from([("p".into(), "urn:p".into())]));
        let member = SimpleRef::Named("xs:int".into());
        let mut memo = UnionMemo::new();
        memo.insert(&member, None, "01", false, None);
        memo.insert(&member, Some(context), "01", true, None);
        memo.insert(&member, None, "01", true, Some(&namespaces));
        memo.insert(&member, Some(context), "01", false, Some(&namespaces));
        for (context, namespaces, expected) in [
            (None, None, false),
            (Some(context), None, true),
            (None, Some(&namespaces), true),
            (Some(context), Some(&namespaces), false),
        ] {
            assert_eq!(memo.get(&member, context, "01", namespaces), Some(expected));
        }
        memo.insert(&member, Some(context), "01", true, Some(&namespaces));
        assert_eq!(
            memo.get(&member, Some(context), "01", Some(&namespaces)),
            Some(true)
        );
        assert_eq!(memo.get(&member, None, "missing", None), None);
    }

    #[test]
    fn dec10_late_memo_accounts_unique_bytes_and_clears_only_after_the_outer_scope() {
        let member = SimpleRef::Named("xs:int".into());
        let memo = RefCell::new(UnionMemo::new());
        let outer = UnionMemo::scope(&memo);
        let value = "x".repeat(MAX_RETAINED_BYTES - "xs:int".len());
        memo.borrow_mut().insert(&member, None, &value, true, None);
        let inner = UnionMemo::scope(&memo);
        memo.borrow_mut().insert(&member, None, &value, false, None);
        drop(inner);
        drop(outer);
        assert_eq!(memo.borrow().get(&member, None, &value, None), Some(false));
        let outer = UnionMemo::scope(&memo);
        let inner = UnionMemo::scope(&memo);
        memo.borrow_mut().insert(&member, None, "extra", true, None);
        drop(inner);
        assert_eq!(memo.borrow().get(&member, None, &value, None), Some(false));
        drop(outer);
        assert_eq!(memo.borrow().get(&member, None, &value, None), None);
        assert_eq!(memo.borrow().get(&member, None, "extra", None), None);
    }

    #[test]
    fn dec10_union_memo_preserves_context_namespaces_overwrites_and_clear_accounting() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        use alloc::collections::BTreeMap;
        use alloc::sync::Arc;
        let document = ReadOnlyDocument::parse(StringEventReader::from_str("<r><a/><b/></r>"))
            .expect("document");
        let root = document.document_element().expect("root");
        let handles: Vec<_> = root
            .as_node()
            .child_elements()
            .map(|node| node.as_node().handle())
            .collect();
        let maps = [
            Arc::new(BTreeMap::from([("p".into(), "urn:a".into())])),
            Arc::new(BTreeMap::from([("p".into(), "urn:b".into())])),
        ];
        let member = SimpleRef::Named("xs:string".into());
        let memo = RefCell::new(UnionMemo::new());
        let scope = UnionMemo::scope(&memo);
        for (i, &context) in handles.iter().enumerate() {
            for (j, namespaces) in maps.iter().enumerate() {
                memo.borrow_mut().insert(
                    &member,
                    Some(context),
                    "same lexical value",
                    i == j,
                    Some(namespaces),
                );
            }
        }
        for (i, &context) in handles.iter().enumerate() {
            for (j, namespaces) in maps.iter().enumerate() {
                assert_eq!(
                    memo.borrow().get(
                        &member,
                        Some(context),
                        "same lexical value",
                        Some(namespaces)
                    ),
                    Some(i == j)
                );
            }
        }
        let value = "x".repeat(4096);
        for index in 0..1100 {
            memo.borrow_mut()
                .insert(&member, Some(handles[0]), &value, index == 1099, None);
        }
        drop(scope);
        assert_eq!(
            memo.borrow().get(&member, Some(handles[0]), &value, None),
            Some(true),
            "overwriting one entry must not charge its bytes repeatedly"
        );
        memo.borrow_mut().clear();
        assert_eq!(
            memo.borrow().get(&member, Some(handles[0]), &value, None),
            None
        );
        let scope = UnionMemo::scope(&memo);
        let large = "z".repeat(MAX_RETAINED_BYTES - "xs:string".len());
        memo.borrow_mut().insert(&member, None, &large, true, None);
        drop(scope);
        assert_eq!(
            memo.borrow().get(&member, None, &large, None),
            Some(true),
            "clear must release the byte accounting, including at the exact limit"
        );
        let fresh = RefCell::new(UnionMemo::new());
        let scope = UnionMemo::scope(&fresh);
        fresh.borrow_mut().insert(&member, None, &large, true, None);
        drop(scope);
        assert_eq!(fresh.borrow().get(&member, None, &large, None), Some(true));
        let scope = UnionMemo::scope(&fresh);
        fresh
            .borrow_mut()
            .insert(&member, None, "extra", false, None);
        drop(scope);
        assert_eq!(
            fresh.borrow().get(&member, None, &large, None),
            None,
            "the outer scope must enforce the memory limit"
        );
    }

    #[test]
    fn campaign_union_memo_preserves_exact_byte_limit_and_clears_after_exceeding_it() {
        let member = SimpleRef::Inline(Arc::new(super::super::super::model::SimpleType::atomic(
            super::super::super::built_in::BuiltIn::String,
        )));
        let memo = RefCell::new(UnionMemo::new());
        let scope = UnionMemo::scope(&memo);
        memo.borrow_mut().insert(&member, None, "", false, None);
        assert_eq!(memo.borrow().get(&member, None, "", None), Some(false));
        let value = "x".repeat(MAX_RETAINED_BYTES);
        memo.borrow_mut().insert(&member, None, &value, true, None);
        drop(scope);
        assert_eq!(memo.borrow().get(&member, None, &value, None), Some(true));
        let scope = UnionMemo::scope(&memo);
        memo.borrow_mut().insert(&member, None, "x", false, None);
        drop(scope);
        assert_eq!(memo.borrow().get(&member, None, &value, None), None);
    }

    #[test]
    fn campaign_union_memo_keeps_the_exact_entry_limit() {
        let member = SimpleRef::Named("xs:string".into());
        let memo = RefCell::new(UnionMemo::new());
        let scope = UnionMemo::scope(&memo);
        for index in 0..MAX_ENTRIES {
            memo.borrow_mut()
                .insert(&member, None, &format!("v{index}"), true, None);
        }
        drop(scope);
        assert_eq!(memo.borrow().get(&member, None, "v0", None), Some(true));
        let scope = UnionMemo::scope(&memo);
        memo.borrow_mut().insert(&member, None, "extra", true, None);
        drop(scope);
        assert_eq!(memo.borrow().get(&member, None, "v0", None), None);
    }

    #[test]
    fn union_memo_clears_oversized_values_after_the_outer_check() {
        let member = SimpleRef::Named("xs:string".into());
        let memo = RefCell::new(UnionMemo::new());
        let scope = UnionMemo::scope(&memo);
        let mut active = memo.borrow_mut();
        active.insert(&member, None, "saved", true, None);
        let oversized = String::from_iter(iter::repeat_n('x', MAX_RETAINED_BYTES));
        active.insert(&member, None, &oversized, false, None);
        assert_eq!(active.get(&member, None, &oversized, None), Some(false));
        assert_eq!(active.get(&member, None, "saved", None), Some(true));
        drop(active);
        drop(scope);
        assert_eq!(memo.borrow().get(&member, None, "saved", None), None);
        assert_eq!(memo.borrow().get(&member, None, &oversized, None), None);
    }

    #[test]
    fn union_memo_keeps_recursive_verdicts_past_the_entry_limit_until_the_outer_check_finishes() {
        let member = SimpleRef::Named("xs:string".into());
        let memo = RefCell::new(UnionMemo::new());
        let outer = UnionMemo::scope(&memo);
        let inner = UnionMemo::scope(&memo);
        let mut active = memo.borrow_mut();
        active.insert(&member, None, "saved", true, None);
        for index in 0..MAX_ENTRIES {
            active.insert(&member, None, &format!("value{index}"), true, None);
        }
        assert_eq!(active.get(&member, None, "saved", None), Some(true));
        assert_eq!(
            active.get(&member, None, &format!("value{}", MAX_ENTRIES - 1), None),
            Some(true),
        );
        drop(active);
        drop(inner);
        assert_eq!(memo.borrow().get(&member, None, "saved", None), Some(true));
        drop(outer);
        assert_eq!(memo.borrow().get(&member, None, "saved", None), None);
    }

    #[test]
    fn union_memo_keeps_small_completed_checks() {
        let member = SimpleRef::Named("xs:string".into());
        let memo = RefCell::new(UnionMemo::new());
        let scope = UnionMemo::scope(&memo);
        memo.borrow_mut().insert(&member, None, "saved", true, None);
        drop(scope);
        assert_eq!(memo.borrow().get(&member, None, "saved", None), Some(true));
    }

    #[test]
    fn union_memo_replaces_existing_results_without_aliasing_member_names_or_values() {
        let member = SimpleRef::Named("xs:string".into());
        let other = SimpleRef::Named("xs:int".into());
        let mut memo = UnionMemo::new();
        assert_eq!(memo.get(&member, None, "1", None), None);
        memo.insert(&member, None, "1", false, None);
        assert_eq!(memo.get(&member, None, "1", None), Some(false));
        memo.insert(&member, None, "1", true, None);
        assert_eq!(memo.get(&member, None, "1", None), Some(true));
        assert_eq!(memo.get(&member, None, "2", None), None);
        assert_eq!(memo.get(&other, None, "1", None), None);
        memo.insert(&other, None, "1", false, None);
        assert_eq!(memo.get(&other, None, "1", None), Some(false));
        assert_eq!(memo.get(&member, None, "1", None), Some(true));
    }
}
#[test]
fn campaign_union_memo_starts_recording_at_the_warmup_boundary() {
    let mut memo = UnionMemo::new();
    for _ in 0..UNRECORDED_CHECKS {
        assert!(!memo.records());
    }
    assert!(memo.records());
    assert!(memo.records());
}
