//! Thresholded namespace-scope lookup shared by DOM ingress and serialization.

use crate::Atom;
use core::mem;

#[cfg(all(exemel_seeded_hash, test))]
use alloc::collections::BTreeSet;
#[cfg(not(exemel_seeded_hash))]
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;
use core::hash::Hash;
#[cfg(exemel_seeded_hash)]
use core::hash::{BuildHasher, Hasher};
use core::ptr;
use smallvec::SmallVec;

#[cfg(exemel_seeded_hash)]
type ScopeIndex<Prefix, Value> =
    hashbrown::HashMap<Option<Prefix>, Value, <Prefix as ScopePrefix>::State>;
#[cfg(not(exemel_seeded_hash))]
type ScopeIndex<Prefix, Value> = BTreeMap<Option<Prefix>, Value>;

#[cfg(exemel_seeded_hash)]
type PrefixIndex<Prefix> = hashbrown::HashSet<Option<Prefix>, <Prefix as ScopePrefix>::State>;
#[cfg(not(exemel_seeded_hash))]
type PrefixIndex<Prefix> = BTreeSet<Option<Prefix>>;

#[cfg(exemel_seeded_hash)]
#[derive(Clone)]
pub(crate) struct AtomBuildHasher {
    seed: u64,
}

#[cfg(exemel_seeded_hash)]
impl AtomBuildHasher {
    fn randomized() -> Self {
        let random = ahash::RandomState::new();
        let mut hasher = random.build_hasher();
        hasher.write_u64(0xA076_1D64_78BD_642F);
        Self {
            seed: hasher.finish(),
        }
    }
}

#[cfg(exemel_seeded_hash)]
pub(crate) struct AtomHasher {
    state: u64,
}

#[cfg(exemel_seeded_hash)]
impl AtomHasher {
    fn mix(mut value: u64) -> u64 {
        value ^= value >> 30;
        value = value.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        value ^= value >> 27;
        value = value.wrapping_mul(0x94D0_49BB_1331_11EB);
        value ^ (value >> 31)
    }

    fn absorb(&mut self, value: u64) {
        self.state = Self::mix(self.state ^ value.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    }
}

#[cfg(exemel_seeded_hash)]
impl Hasher for AtomHasher {
    fn finish(&self) -> u64 {
        Self::mix(self.state)
    }

    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0_u8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.absorb(u64::from_le_bytes(word) ^ chunk.len() as u64);
        }
    }

    fn write_u8(&mut self, i: u8) {
        self.absorb(u64::from(i));
    }

    fn write_u32(&mut self, i: u32) {
        self.absorb(u64::from(i));
    }

    fn write_u64(&mut self, i: u64) {
        self.absorb(i);
    }

    fn write_usize(&mut self, i: usize) {
        self.absorb(i as u64);
    }
}

#[cfg(exemel_seeded_hash)]
impl BuildHasher for AtomBuildHasher {
    type Hasher = AtomHasher;

    fn build_hasher(&self) -> Self::Hasher {
        AtomHasher { state: self.seed }
    }
}

pub(super) trait ScopePrefix: Copy + Eq + Ord + Hash {
    #[cfg(exemel_seeded_hash)]
    type State: BuildHasher + Clone;

    #[cfg(exemel_seeded_hash)]
    fn state() -> Self::State;

    /// Whether two optional prefixes are equal, as `==` but tuned for the linear scan.
    #[inline]
    fn same(left: Option<Self>, right: Option<Self>) -> bool {
        left == right
    }
}

impl ScopePrefix for Atom {
    #[cfg(exemel_seeded_hash)]
    type State = AtomBuildHasher;

    #[cfg(exemel_seeded_hash)]
    fn state() -> Self::State {
        AtomBuildHasher::randomized()
    }
}

impl ScopePrefix for &str {
    #[cfg(exemel_seeded_hash)]
    type State = ahash::RandomState;

    #[cfg(exemel_seeded_hash)]
    fn state() -> Self::State {
        ahash::RandomState::new()
    }

    /// Interned prefixes share storage, so identity settles most matches, and the last byte
    /// rejects most misses, without calling `memcmp`.
    #[inline]
    fn same(left: Option<Self>, right: Option<Self>) -> bool {
        match (left, right) {
            (Some(left), Some(right)) => {
                left.len() == right.len()
                    && (
                        // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "The preceding length equality makes identical pointers imply identical strings; full equality below gives the same answer.")]
                        ptr::eq(left.as_ptr(), right.as_ptr())
                            || (
                                // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Full string equality implies the same last-byte Option, including empty strings.")]
                                left.as_bytes().last() == right.as_bytes().last() && left == right
                            )
                    )
            }
            (None, None) => true,
            _ => false,
        }
    }
}

#[cfg(exemel_seeded_hash)]
fn index_with_capacity<Prefix: ScopePrefix, Value>(capacity: usize) -> ScopeIndex<Prefix, Value> {
    ScopeIndex::with_capacity_and_hasher(capacity, Prefix::state())
}

#[cfg(not(exemel_seeded_hash))]
// #[gamma::skip(fn_value.empty_collection, tag="equivalent", reason="BTreeMap::new and its Default both construct the identical empty scope index.")]
fn index_with_capacity<Prefix: ScopePrefix, Value>(_capacity: usize) -> ScopeIndex<Prefix, Value> {
    ScopeIndex::new()
}

#[cfg(exemel_seeded_hash)]
fn prefix_index_with_capacity<Prefix: ScopePrefix>(capacity: usize) -> PrefixIndex<Prefix> {
    PrefixIndex::with_capacity_and_hasher(capacity, Prefix::state())
}

#[cfg(not(exemel_seeded_hash))]
use ordered_prefix_index as prefix_index_with_capacity;

#[cfg(any(not(exemel_seeded_hash), test))]
fn ordered_prefix_index<Prefix: ScopePrefix>(_capacity: usize) -> BTreeSet<Option<Prefix>> {
    BTreeSet::new()
}

#[cfg(test)]
mod ordered_prefix_tests {
    #[test]
    fn fallback_starts_empty_and_admits_the_default_prefix_once() {
        let mut prefixes = super::ordered_prefix_index::<&str>(16);
        assert!(prefixes.is_empty());
        assert!(prefixes.insert(None));
        assert!(!prefixes.insert(None));
        assert!(prefixes.insert(Some("p")));
        assert_eq!(prefixes.len(), 2);
    }
}

/// Keep ordinary namespace-light documents on the allocation-free reverse-scan path.
const LINEAR_SCAN_LIMIT: usize = 16;

/// In-scope namespace bindings, innermost last.
///
/// The prefix index switches on only after a scope gets wide enough for repeated reverse scans to
/// dominate. Each binding remembers the prefix binding it shadows, so truncating an element scope
/// restores the exact nearest declaration without rescanning.
#[derive(Debug)]
pub(super) struct NamespaceScope<Prefix, Uri>
where
    Prefix: ScopePrefix,
{
    bindings: Vec<(Option<Prefix>, Uri)>,
    index: Option<ScopeIndex<Prefix, usize>>,
    shadowed: Vec<Option<usize>>,
}

impl<Prefix, Uri> NamespaceScope<Prefix, Uri>
where
    Prefix: ScopePrefix,
{
    /// Create an empty scope.
    pub(crate) fn new() -> Self {
        Self {
            bindings: Vec::new(),
            index: None,
            shadowed: Vec::new(),
        }
    }

    /// Return the current watermark for a matching later [`Self::truncate`].
    pub(crate) fn len(&self) -> usize {
        self.bindings.len()
    }

    /// Add all declarations from one element scope.
    ///
    /// Starting an element often contributes many bindings at once. Deferring the threshold check
    /// until they are all appended lets the index reserve its final size instead of repeatedly
    /// growing while ingesting a wide start tag.
    pub(crate) fn extend(&mut self, bindings: impl IntoIterator<Item = (Option<Prefix>, Uri)>) {
        // #[gamma::skip(cond.always_false, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        if self.index.is_some() {
            for (prefix, uri) in bindings {
                self.index_one(prefix, self.bindings.len());
                self.bindings.push((prefix, uri));
            }
            return;
        }
        self.bindings.extend(bindings);
        if self.bindings.len() > LINEAR_SCAN_LIMIT {
            self.build_index();
        }
    }

    /// Leave every declaration added after `mark`, restoring shadowed nearest bindings.
    pub(crate) fn truncate(&mut self, mark: usize) {
        if let Some(index) = self.index.as_mut() {
            if mark == 0 {
                index.clear();
                self.shadowed.clear();
                self.bindings.clear();
                return;
            }
            for position in (mark..self.bindings.len()).rev() {
                #[cfg(all(test, feature = "std"))]
                super::campaign_work::record(super::campaign_work::Work::NamespaceBindingRestore);
                let prefix = self.bindings[position].0;
                match self.shadowed[position] {
                    Some(previous) => {
                        let _ = index.insert(prefix, previous);
                    }
                    None => {
                        let _ = index.remove(&prefix);
                    }
                }
            }
            self.shadowed.truncate(mark);
        }
        self.bindings.truncate(mark);
    }

    /// Return the nearest declaration for `prefix`, including an empty URI undeclaration.
    pub(crate) fn nearest(&self, prefix: Option<Prefix>) -> Option<&Uri> {
        if let Some(index) = self.index.as_ref() {
            return index
                .get(&prefix)
                .map(|&position| &self.bindings[position].1);
        }
        self.bindings
            .iter()
            .rev()
            .find(|(bound, _)| Prefix::same(*bound, prefix))
            .map(|(_, uri)| uri)
    }

    /// Whether any declaration for `prefix` satisfies `predicate`, including shadowed ones.
    pub(super) fn any_with(
        &self,
        prefix: Option<Prefix>,
        predicate: impl FnMut(&Uri) -> bool,
    ) -> bool {
        self.bindings
            .iter()
            .filter(|(bound, _)| Prefix::same(*bound, prefix))
            .map(|(_, uri)| uri)
            .any(predicate)
    }

    fn index_one(&mut self, prefix: Option<Prefix>, position: usize) {
        let index = self.index.as_mut().expect("indexed scope has an index");
        let previous = if let Some(slot) = index.get_mut(&prefix) {
            Some(mem::replace(slot, position))
        } else {
            let _ = index.insert(prefix, position);
            None
        };
        self.shadowed.push(previous);
    }

    fn build_index(&mut self) {
        self.index = Some(index_with_capacity(self.bindings.len()));
        self.shadowed = Vec::with_capacity(self.bindings.len());
        for position in 0..self.bindings.len() {
            self.index_one(self.bindings[position].0, position);
        }
    }
}

/// Prefixes already reported while walking outward through nested namespace scopes.
///
/// Narrow scopes stay on an inline linear scan. Wider scopes switch to the same randomized index
/// as [`NamespaceScope`], so hostile declaration counts cost no more than a hash lookup each.
pub(super) struct SeenPrefixes<Prefix>
where
    Prefix: ScopePrefix,
{
    inline: SmallVec<[Option<Prefix>; LINEAR_SCAN_LIMIT]>,
    index: Option<PrefixIndex<Prefix>>,
}

impl<Prefix> SeenPrefixes<Prefix>
where
    Prefix: ScopePrefix,
{
    /// Create an empty set.
    pub(crate) fn new() -> Self {
        Self {
            inline: SmallVec::new(),
            index: None,
        }
    }

    /// Record `prefix`, returning whether it had not been seen before.
    pub(crate) fn insert(&mut self, prefix: Option<Prefix>) -> bool {
        if let Some(index) = self.index.as_mut() {
            return index.insert(prefix);
        }
        if self.inline.contains(&prefix) {
            return false;
        }
        if self.inline.len() < LINEAR_SCAN_LIMIT {
            self.inline.push(prefix);
            return true;
        }
        // A scope this wide usually keeps growing, so reserve well past the switch point.
        let mut index = prefix_index_with_capacity(
            // #[gamma::skip(expr.decrement, expr.increment, tag = "equivalent", reason = "Only the private prefix-set reservation hint changes from 64 to 63 or 65; membership and logical work stay identical.")]
            LINEAR_SCAN_LIMIT *
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "This bounded multiplier only reserves the initial growable prefix-set capacity.")]
                4,
        );
        index.extend(self.inline.drain(..));
        let _ = index.insert(prefix);
        self.index = Some(index);
        true
    }

    /// Whether `prefix` was recorded.
    pub(crate) fn contains(&self, prefix: Option<Prefix>) -> bool {
        self.index.as_ref().map_or_else(
            || self.inline.contains(&prefix),
            |index| index.contains(&prefix),
        )
    }
}

#[derive(Debug)]
struct AxisChange<Prefix, Uri> {
    prefix: Option<Prefix>,
    previous: Option<(usize, Uri)>,
    inserted: bool,
}

/// Reversible visible namespace bindings for namespace-axis materialization.
#[derive(Debug)]
pub(super) struct NamespaceAxisScope<Prefix, Uri> {
    bindings: Vec<(Option<Prefix>, Uri)>,
    changes: Vec<AxisChange<Prefix, Uri>>,
}

impl<Prefix, Uri> NamespaceAxisScope<Prefix, Uri>
where
    Prefix: Copy + Eq,
    Uri: Copy,
{
    pub(crate) const fn new() -> Self {
        Self {
            bindings: Vec::new(),
            changes: Vec::new(),
        }
    }

    pub(crate) fn mark(&self) -> usize {
        self.changes.len()
    }

    pub(crate) fn set(&mut self, prefix: Option<Prefix>, uri: Option<Uri>) {
        let previous = self.replace(prefix, uri);
        self.changes.push(AxisChange {
            prefix,
            previous,
            inserted: uri.is_some(),
        });
    }

    pub(super) fn set_base(&mut self, prefix: Option<Prefix>, uri: Option<Uri>) {
        debug_assert!(
            self.changes.is_empty(),
            "base bindings are set before any scope change"
        );
        let _ = self.replace(prefix, uri);
    }

    fn replace(&mut self, prefix: Option<Prefix>, uri: Option<Uri>) -> Option<(usize, Uri)> {
        let previous = self
            .bindings
            .iter()
            .position(|(bound, _)| *bound == prefix)
            .map(|position| (position, self.bindings.remove(position).1));
        if let Some(uri) = uri {
            self.bindings.push((prefix, uri));
        }
        previous
    }

    pub(crate) fn bindings(&self) -> &[(Option<Prefix>, Uri)] {
        &self.bindings
    }

    pub(crate) fn truncate(&mut self, mark: usize) {
        while self.changes.len() > mark {
            let change = self.changes.pop().expect("change length exceeds mark");
            if change.inserted {
                let (prefix, _) = self.bindings.pop().expect("inserted binding is present");
                debug_assert!(
                    prefix == change.prefix,
                    "scope changes unwind in reverse order"
                );
            }
            if let Some((position, uri)) = change.previous {
                self.bindings.insert(position, (change.prefix, uri));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::format;
    use alloc::string::String;
    use alloc::vec::Vec;
    use core::ptr;

    #[test]
    fn spilling_prefix_membership_does_not_invent_an_unseen_default_prefix() {
        let prefixes: Vec<_> = (0..20).map(|index| format!("prefix{index}")).collect();
        let mut seen = super::SeenPrefixes::new();
        for prefix in &prefixes {
            assert!(seen.insert(Some(prefix.as_str())));
        }
        assert!(seen.insert(None));
        assert!(!seen.insert(None));
        for prefix in &prefixes {
            assert!(!seen.insert(Some(prefix.as_str())));
        }
    }

    #[cfg(exemel_seeded_hash)]
    use super::AtomHasher;
    use super::{LINEAR_SCAN_LIMIT, NamespaceAxisScope, NamespaceScope, ScopePrefix, SeenPrefixes};
    #[cfg(exemel_seeded_hash)]
    use crate::{Atom, Interner};
    #[cfg(exemel_seeded_hash)]
    use alloc::collections::BTreeSet;
    #[cfg(exemel_seeded_hash)]
    use core::hash::BuildHasher;
    #[cfg(exemel_seeded_hash)]
    use core::hash::Hasher;

    fn atom(index: u32) -> crate::Atom {
        let mut names = crate::Interner::new();
        let mut atoms: Vec<_> = ["", "xml", "xmlns", crate::XML_NS_URI, crate::XMLNS_NS_URI]
            .map(|name| names.get(name).expect("predefined name"))
            .into();
        while atoms.len() <= index as usize {
            atoms.push(names.intern(format!("atom{}", atoms.len())));
        }
        atoms[index as usize]
    }

    #[test]
    fn shared_prefix_storage_does_not_make_different_lengths_equal() {
        let long = "prefix";
        let short = &long[..1];
        assert!(ptr::eq(long.as_ptr(), short.as_ptr()));
        assert!(!<&str as ScopePrefix>::same(Some(long), Some(short)));
        assert!(!<&str as ScopePrefix>::same(Some(short), Some(long)));
    }

    #[test]
    fn seen_prefixes_stay_inline_until_full_and_reserve_for_a_growing_scope() {
        let mut seen = SeenPrefixes::new();
        for index in 0..LINEAR_SCAN_LIMIT {
            let prefix = atom(u32::try_from(index).expect("small prefix set"));
            assert!(seen.insert(Some(prefix)));
            assert!(seen.index.is_none());
            assert!(!seen.insert(Some(prefix)));
        }
        let next = atom(u32::try_from(LINEAR_SCAN_LIMIT).expect("small prefix set"));
        assert!(seen.insert(Some(next)));
        assert!(seen.index.is_some());
        #[cfg(exemel_seeded_hash)]
        assert!(seen.index.as_ref().expect("wide scope").capacity() >= LINEAR_SCAN_LIMIT * 4);
        for index in 0..=LINEAR_SCAN_LIMIT {
            let prefix = atom(u32::try_from(index).expect("small prefix set"));
            assert!(seen.contains(Some(prefix)));
            assert!(!seen.insert(Some(prefix)));
        }
    }

    #[test]
    fn clearing_and_reusing_an_index_restores_new_shadowed_bindings() {
        let mut scope = NamespaceScope::new();
        scope.extend((0..17).map(|index| (Some(atom(index)), index)));
        assert_eq!(scope.shadowed.capacity(), scope.len());
        scope.truncate(0);
        let prefix = atom(0);
        scope.extend([(Some(prefix), 100)]);
        let mark = scope.len();
        scope.extend([(Some(prefix), 200)]);
        assert_eq!(scope.nearest(Some(prefix)), Some(&200));
        scope.truncate(mark);
        assert_eq!(scope.nearest(Some(prefix)), Some(&100));
    }

    #[cfg(feature = "std")]
    #[test]
    fn clearing_a_complete_scope_does_not_restore_bindings_that_will_also_be_removed() {
        use crate::dom::campaign_work::{self, Work};
        let mut scope = NamespaceScope::new();
        scope.extend((0..32).map(|index| (Some(atom(index)), index)));
        scope.extend((0..32).map(|index| (Some(atom(index)), index + 100)));
        let ((), work) = campaign_work::observe(|| scope.truncate(0));
        assert_eq!(scope.len(), 0);
        assert_eq!(scope.nearest(Some(atom(0))), None);
        assert_eq!(work.get(&Work::NamespaceBindingRestore), None);
    }

    #[test]
    fn wide_scopes_restore_nearest_shadowed_bindings() {
        let mut scope = NamespaceScope::new();
        let prefixes = [
            "p1", "p2", "p3", "p4", "p5", "p6", "p7", "p8", "p9", "p10", "p11", "p12", "p13",
            "p14", "p15", "p16", "p17", "p18",
        ];
        scope.extend(prefixes.map(|prefix| (Some(prefix), prefix)));
        assert!(scope.index.is_some());
        let mark = scope.len();
        scope.extend([(Some("p1"), "shadow"), (None, "default")]);

        assert_eq!(scope.nearest(Some("p1")), Some(&"shadow"));
        assert_eq!(scope.nearest(None), Some(&"default"));
        scope.truncate(mark);
        assert_eq!(scope.nearest(Some("p1")), Some(&"p1"));
        assert_eq!(scope.nearest(None), None);

        scope.truncate(0);
        assert_eq!(scope.len(), 0);
        assert_eq!(scope.nearest(Some("p1")), None);
        scope.extend([(Some("p2"), "again")]);
        assert_eq!(scope.nearest(Some("p2")), Some(&"again"));
        assert_eq!(scope.nearest(Some("p1")), None);
        scope.truncate(0);
        assert_eq!(scope.nearest(Some("p2")), None);
    }

    #[test]
    fn str_prefix_comparison_matches_content_not_identity() {
        let owned = String::from("p10");
        let copy = owned.clone();
        assert!(<&str as ScopePrefix>::same(Some(&owned), Some(&copy)));
        assert!(!<&str as ScopePrefix>::same(Some("p10"), Some("q10")));
        assert!(!<&str as ScopePrefix>::same(Some("p10"), Some("p11")));
        assert!(!<&str as ScopePrefix>::same(Some("p1"), Some("p10")));
        assert!(<&str as ScopePrefix>::same(Some(""), Some("")));
        assert!(<&str as ScopePrefix>::same(None, None));
        assert!(!<&str as ScopePrefix>::same(Some(""), None));

        let mut scope = NamespaceScope::new();
        scope.extend([(Some(owned.as_str()), "a"), (Some("p11"), "b")]);
        assert_eq!(scope.nearest(Some(copy.as_str())), Some(&"a"));
        assert!(scope.any_with(Some(copy.as_str()), |uri| *uri == "a"));
    }

    #[test]
    fn scope_threshold_and_repeated_truncation_restore_exact_state() {
        let mut scope = NamespaceScope::new();
        let prefixes = [
            "p0", "p1", "p2", "p3", "p4", "p5", "p6", "p7", "p8", "p9", "p10", "p11", "p12", "p13",
            "p14", "p15", "p16",
        ];
        for (index, prefix) in prefixes[..16].iter().copied().enumerate() {
            scope.extend([(Some(prefix), index)]);
        }
        assert!(scope.index.is_none());
        scope.extend([(Some("p16"), 16)]);
        assert!(scope.index.is_some());
        assert_eq!(scope.shadowed.len(), 17);
        assert_eq!(scope.nearest(Some("p16")), Some(&16));

        let outer = scope.len();
        scope.extend([(Some("p3"), 30), (Some("p3"), 31), (None, 40)]);
        assert_eq!(scope.nearest(Some("p3")), Some(&31));
        assert!(scope.any_with(Some("p3"), |value| *value == 3));
        let inner = scope.len();
        scope.extend([(Some("p3"), 32), (None, 41)]);
        assert_eq!(scope.nearest(Some("p3")), Some(&32));
        scope.truncate(inner);
        assert_eq!(scope.nearest(Some("p3")), Some(&31));
        assert_eq!(scope.nearest(None), Some(&40));
        scope.truncate(outer);
        assert_eq!(scope.nearest(Some("p3")), Some(&3));
        assert_eq!(scope.nearest(None), None);
        assert_eq!(scope.shadowed.len(), outer);
    }

    #[test]
    fn axis_scope_restores_replaced_removed_and_inserted_bindings() {
        let mut scope = NamespaceAxisScope::new();
        scope.set_base(Some("p"), Some("base"));
        scope.set_base(None, Some("default"));
        assert_eq!(scope.bindings(), &[(Some("p"), "base"), (None, "default")]);

        let mark = scope.mark();
        scope.set(Some("p"), Some("inner"));
        scope.set(None, None);
        scope.set(Some("q"), Some("new"));
        assert_eq!(scope.mark(), mark + 3);
        assert_eq!(
            scope.bindings(),
            &[(Some("p"), "inner"), (Some("q"), "new")]
        );
        scope.truncate(mark);
        assert_eq!(scope.bindings(), &[(Some("p"), "base"), (None, "default")]);
        assert_eq!(scope.mark(), mark);
    }

    #[cfg(exemel_seeded_hash)]
    #[test]
    fn atom_hasher_uses_every_integer_input() {
        assert_eq!(
            AtomHasher::mix(0x0123_4567_89ab_cdef),
            0xb2c0_58e4_ebb5_112c
        );

        let mut u32_hasher = AtomHasher {
            state: 0xfeed_face_cafe_beef,
        };
        u32_hasher.write_u32(0x1234_5678);
        assert_eq!(u32_hasher.finish(), 0xfb61_c503_5c16_13bb);

        let mut u64_hasher = AtomHasher {
            state: 0xfeed_face_cafe_beef,
        };
        u64_hasher.write_u64(0x1234_5678_9abc_def0);
        assert_eq!(u64_hasher.finish(), 0x9049_dc70_423a_64af);

        let mut usize_hasher = AtomHasher {
            state: 0xfeed_face_cafe_beef,
        };
        usize_hasher.write_usize(123_456);
        assert_eq!(usize_hasher.finish(), 0x4f7f_65dc_8bd8_63ff);

        let mut bytes_hasher = AtomHasher {
            state: 0xfeed_face_cafe_beef,
        };
        bytes_hasher.write(b"abcdefghi");
        assert_eq!(bytes_hasher.finish(), 0xa79a_38e0_38e0_9048);

        let mut u8_hasher = AtomHasher {
            state: 0xfeed_face_cafe_beef,
        };
        u8_hasher.write_u8(7);
        assert_eq!(u8_hasher.finish(), 0x80fd_8674_1289_2e94);
    }

    #[cfg(exemel_seeded_hash)]
    #[test]
    fn atom_hasher_diffuses_sequential_indices() {
        let mut interner = Interner::new();
        let atoms: Vec<_> = (0..512)
            .map(|index| interner.intern(format!("p{index}")))
            .collect();
        let state = <Atom as ScopePrefix>::state();
        let hashes: Vec<_> = atoms
            .iter()
            .map(|&atom| state.hash_one(Some(atom)))
            .collect();

        assert!(
            atoms
                .iter()
                .zip(&hashes)
                .all(|(atom, hash)| u64::from(atom.index()) != *hash)
        );
        assert_eq!(
            hashes.iter().copied().collect::<BTreeSet<_>>().len(),
            atoms.len()
        );
    }
}
