#[cfg(all(
    exemel_seeded_hash,
    any(
        feature = "readonly-dom",
        all(feature = "xinclude", feature = "readwrite-dom")
    )
))]
use super::imported_names::ImportedNames;
use crate::interner::atom::{Atom, XML_NS_URI, XMLNS_NS_URI};
use crate::sync::next_identity;
use crate::{Error, Position};
use alloc::boxed::Box;
#[cfg(any(test, not(exemel_seeded_hash)))]
use alloc::sync::Arc;
use alloc::vec;
#[cfg(any(test, feature = "dom", not(exemel_seeded_hash)))]
use alloc::vec::Vec;
use core::{fmt, mem};
use core::{num::NonZeroUsize, sync::atomic::AtomicUsize};
#[cfg(exemel_seeded_hash)]
use internity::{LocalLexicon, LocalReader, Reader, Sym};
#[cfg(any(test, feature = "readwrite-dom", feature = "readonly-dom"))]
use smallvec::SmallVec;

#[cfg(exemel_seeded_hash)]
use ahash::RandomState;
#[cfg(any(test, not(exemel_seeded_hash)))]
use alloc::collections::BTreeMap;

#[cfg(exemel_seeded_hash)]
type NameHasher = RandomState;

const BUILTIN_NAMES: [&str; 5] = ["", "xml", "xmlns", XML_NS_URI, XMLNS_NS_URI];
/// Byte length of `BUILTIN_NAMES`: "" (0), "xml" (3), "xmlns" (5), and the two namespace URIs.
const BUILTIN_BYTES: usize = 3 + 5 + XML_NS_URI.len() + XMLNS_NS_URI.len();

/// The error context when a new name exceeds `ReaderOptions::max_distinct_names`.
pub(crate) const DISTINCT_NAME_LIMIT: &str = "distinct name limit exceeded";
/// The error context when a new name exceeds `ReaderOptions::max_distinct_name_bytes`.
pub(crate) const DISTINCT_NAME_BYTE_LIMIT: &str = "distinct name byte limit exceeded";

fn clamp_to_u32(limit: usize) -> u32 {
    u32::try_from(limit).unwrap_or(u32::MAX)
}

#[expect(
    clippy::inline_always,
    reason = "fold predefined-name checks into interning"
)]
#[inline(always)]
fn builtin_atom(name: &str) -> Option<Atom> {
    match name {
        "" => Some(Atom::EMPTY),
        "xml" => Some(Atom::XML),
        "xmlns" => Some(Atom::XMLNS),
        XML_NS_URI => Some(Atom::XML_NS_URI),
        XMLNS_NS_URI => Some(Atom::XMLNS_NS_URI),
        _ => None,
    }
}

// Exhaustion disables atom comparisons instead of reusing an identity.
static NEXT_IDENTITY: AtomicUsize = AtomicUsize::new(1);

/// Number of index bits selecting a *set* in the short-name cache (256 sets).
///
/// A vocabulary cycled in order thrashes every set that holds more names than it has ways, so
/// each of those names misses on every pass. 256 sets keep vocabularies of a few hundred short
/// names resident for 8 KiB per live table, which freezing and trimming release.
const CACHE_BITS: u32 = 8;

/// Slots per set.
///
/// A directly-mapped cache (one way) thrashes whenever two names used by the same element land in
/// the same slot: each evicts the other, so both miss on every element and the cache does strictly
/// negative work. That is not a rare accident. On a 500-element document with ten attributes each,
/// two of the twelve distinct names collided pairwise with the one-way layout, costing four
/// lexicon lookups per element that a second way removes entirely.
const CACHE_WAYS: usize = 2;

/// Number of sets in the short-name cache.
const CACHE_SETS: usize = 1 << CACHE_BITS;

/// Repeated short names a live table sees before it builds its short-name cache.
///
/// Building and later freeing the 8 KiB cache costs about as much as a few dozen table lookups, so
/// a short-lived table that converts a handful of events must not pay for it. A table that keeps
/// reading reaches this count within its first few elements.
const CACHE_ENABLE_REPEATS: u8 = 8;

/// A cached atom and name length. Short keys contain every byte.
/// A zero length marks an empty slot.
#[derive(Clone, Copy, Debug)]
struct Slot {
    key: u64,
    /// The cached name's byte length; `u8` keeps the slot compact.
    len: u8,
    atom: Atom,
}

impl Default for Slot {
    fn default() -> Self {
        Self {
            key:
                // #[gamma::skip(literal.int_increment, tag="equivalent", reason="An empty cache slot has len zero; every lookup requires a nonzero matching length, and insertion replaces the complete slot before its key can matter.")]
                0,
            len: 0,
            atom: Atom::EMPTY,
        }
    }
}

/// A frozen string table: resolve-only, with the mutable lookup index dropped.
struct Frozen {
    reader: FrozenReader,
    #[cfg(any(test, feature = "dom"))]
    by_name: Box<[Atom]>,
}

impl Frozen {
    /// Look up an atom by string in O(log n).
    #[cfg(any(test, feature = "dom"))]
    fn get(&self, s: &str) -> Option<Atom> {
        if let Some(atom) = builtin_atom(s) {
            return Some(atom);
        }
        let found = self
            .by_name
            .binary_search_by(|&atom| self.resolve(atom).cmp(s));
        found.ok().map(|i| self.by_name[i])
    }

    fn resolve(&self, atom: Atom) -> &str {
        self.reader.resolve(atom)
    }
}

/// The backing string table, which becomes resolve-only once frozen.
enum Table {
    Live(Live),
    #[cfg_attr(
        all(
            not(any(
                any(
                    feature = "readonly-dom",
                    all(feature = "xinclude", feature = "readwrite-dom")
                ),
                feature = "schematron"
            )),
            not(test)
        ),
        expect(dead_code, reason = "frozen by read-only models")
    )]
    Frozen(Frozen),
}

/// Stores each distinct string once and assigns it an [`Atom`] identifier.
///
/// Use the same interner to create and resolve an atom.
/// Different interners can assign the same atom value to different strings.
/// Reserved names, such as [`Atom::EMPTY`], have the same values in every interner.
///
/// Use [`Self::intern`] to store a name and [`Self::resolve`] to retrieve it.
/// If input can exceed the name capacity, use [`Self::try_intern`] to receive an error instead of a panic.
pub(crate) struct Interner {
    table: Table,
    #[cfg(all(
        exemel_seeded_hash,
        any(
            feature = "readonly-dom",
            all(feature = "xinclude", feature = "readwrite-dom")
        )
    ))]
    // Keep document-only imports outside the live parser table's representation.
    imported_names: Option<Box<ImportedNames>>,
    identity: Option<NonZeroUsize>,
    cache: Option<Box<[[Slot; CACHE_WAYS]; CACHE_SETS]>>,
    short_repeats: u8,
    stored_bytes: u32,
    stored_names: u32,
    /// The most strings that the table can hold, including the predefined names.
    max_names: u32,
    /// The most UTF-8 bytes that the table can hold, including the predefined names.
    max_bytes: u32,
    /// Whether [`Interner::set_name_limits`] set the limits, so that exceeding a limit below the
    /// representation limit is a resource-limit error and not a capacity error.
    limits_from_options: bool,
}

impl fmt::Debug for Interner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Interner")
            .field("len", &self.len())
            .field("frozen", &self.frozen())
            .finish_non_exhaustive()
    }
}

impl Default for Interner {
    fn default() -> Self {
        Self::new()
    }
}

impl Clone for Interner {
    fn clone(&self) -> Self {
        let mut cloned = Self::with_capacity(self.len(), self.stored_bytes());
        for index in
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "The extra builtin lookup or changed initial name allocation preserves every builtin/dynamic atom and resource limit; backing insertion recognizes the already-interned builtin. Campaign: fb8a55ff544f.")]
            // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Dec10:fffe5f7c62df The changed cache provisioning/bucket hint only causes extra full-table lookups. Buckets remain in range, every hit checks the packed key and its length, and misses use the same limit-checked backing table. Clone's extra builtin lookups return the already present static atoms and do not change resource counters or limits.")]
            // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Dec10:b76c9c547218 The changed cache provisioning/bucket hint only causes extra full-table lookups. Buckets remain in range, every hit checks the packed key and its length, and misses use the same limit-checked backing table. Clone's extra builtin lookups return the already present static atoms and do not change resource counters or limits.")]
            5..self.len()
        {
            let atom =
                Atom::from_index(u32::try_from(index).expect("interner indices must fit in u32"));
            let cloned_atom = cloned.intern(self.resolve(atom));
            debug_assert_eq!(cloned_atom, atom, "a cloned interner must keep every atom");
        }
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:bcf2cd9027e8 The changed cache provisioning/bucket hint only causes extra full-table lookups. Buckets remain in range, every hit checks the packed key and its length, and misses use the same limit-checked backing table. Clone's extra builtin lookups return the already present static atoms and do not change resource counters or limits.")]
        self.cache.is_some() {
            cloned.enable_short_cache();
        }
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Dec10:571b978af6cf The changed cache provisioning/bucket hint only causes extra full-table lookups. Buckets remain in range, every hit checks the packed key and its length, and misses use the same limit-checked backing table. Clone's extra builtin lookups return the already present static atoms and do not change resource counters or limits.")]
        cloned.short_repeats = self.short_repeats;
        cloned.max_names = self.max_names;
        cloned.max_bytes = self.max_bytes;
        cloned.limits_from_options = self.limits_from_options;
        cloned
    }
}

#[cfg(any(feature = "xslt", feature = "schematron", test))]
impl Interner {
    /// Check whether every name in `other` can be merged without changing either interner.
    #[cfg(any(feature = "xslt", test))]
    pub(crate) fn check_merge_capacity(&self, other: &Self) -> crate::Result<()> {
        self.check_capacity(
            (
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:a1a8b797430a The omitted first source entry is the empty builtin name. Every destination interner already contains that same static name, so it never consumes merge capacity.")]
                0..other.len()
            )
                .map(|index| {
                    let atom =
                        Atom::from_index(u32::try_from(index).expect("interner index fits u32"));
                    other.resolve(atom)
                }),
        )
    }

    /// Map every atom in another interner into this interner, preserving its dense index order.
    ///
    /// A capacity error leaves this interner unchanged.
    pub(crate) fn merge_atoms(&mut self, other: &Self) -> crate::Result<Vec<Atom>> {
        let mut translations = Vec::new();
        self.extend_atom_translations(other, &mut translations)?;
        Ok(translations)
    }

    /// Extend a mapping previously built for these same append-only interners.
    ///
    /// A capacity error leaves this interner and the translations unchanged.
    pub(crate) fn extend_atom_translations(
        &mut self,
        other: &Self,
        translations: &mut Vec<Atom>,
    ) -> crate::Result<()> {
        assert!(
            translations.len() <= other.len(),
            "atom translation prefix must fit its source interner"
        );
        self.check_capacity((translations.len()..other.len()).map(|index| {
            let atom = Atom::from_index(u32::try_from(index).expect("interner index fits u32"));
            other.resolve(atom)
        }))?;
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Only translations.reserve's capacity hint changes or disappears; the unchanged loop still appends every missing atom translation. Campaign: fbb069594a40.")]
        translations.reserve(
            // #[gamma::skip(arith.sub_to_add, tag = "equivalent", reason = "Only translations.reserve's capacity hint changes or disappears; the unchanged loop still appends every missing atom translation. Campaign: c83a434573c2.")]
            other.len() - translations.len(),
        );
        for index in translations.len()..other.len() {
            let atom = Atom::from_index(u32::try_from(index).expect("interner index fits u32"));

            translations.push(
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The preceding check_capacity preflights every missing atom using the same effective limits; inserting exactly those atoms without intervening state changes cannot subsequently fail its capacity check. Campaign: f9bb57bc040a.")]
                self.try_intern(other.resolve(atom))?,
            );
        }
        Ok(())
    }
}

/// Convert an internity symbol to an [`Atom`] after the static well-known prefix.
///
/// `LocalLexicon` symbols use dense, one-based indices.
#[inline]
#[cfg(exemel_seeded_hash)]
fn atom_of(sym: Sym) -> Atom {
    Atom::from_index(sym.as_u32() - 1 + 5)
}

/// Convert an [`Atom`] back to an internity symbol.
#[inline]
#[cfg(exemel_seeded_hash)]
fn key_of(atom: Atom) -> Sym {
    Sym::from_u32(atom.index() - 5 + 1).expect("atom is not from this interner")
}

#[cfg(exemel_seeded_hash)]
struct Live(LocalLexicon<NameHasher>);

#[cfg(exemel_seeded_hash)]
#[cfg_attr(
    all(
        not(any(
            any(
                feature = "readonly-dom",
                all(feature = "xinclude", feature = "readwrite-dom")
            ),
            feature = "schematron"
        )),
        not(test)
    ),
    expect(dead_code, reason = "used by interner freezing")
)]
impl Live {
    fn new() -> Self {
        Self(LocalLexicon::with_hasher(NameHasher::default()))
    }

    fn with_capacity(strings: usize, bytes: usize) -> Self {
        Self(LocalLexicon::with_capacity_and_hasher(
            strings,
            bytes,
            NameHasher::default(),
        ))
    }

    #[expect(
        clippy::inline_always,
        reason = "reuse insertion checks in short-name consumers"
    )]
    #[inline(always)]
    fn intern(&mut self, s: &str) -> Atom {
        if let Some(atom) = builtin_atom(s) {
            return atom;
        }
        atom_of(self.0.intern(s))
    }

    fn get(&self, s: &str) -> Option<Atom> {
        builtin_atom(s).or_else(|| self.0.get(s).map(atom_of))
    }

    #[expect(
        clippy::inline_always,
        reason = "reuse atom bounds in live-name consumers"
    )]
    #[inline(always)]
    fn resolve(&self, atom: Atom) -> &str {
        if let Some(name) = BUILTIN_NAMES.get(atom.index() as usize) {
            return name;
        }
        self.0.resolve(key_of(atom))
    }

    fn len(&self) -> usize {
        self.0.len() + BUILTIN_NAMES.len()
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[cfg(any(test, feature = "dom"))]
    fn atom_at(&self, index: usize) -> Atom {
        assert!(
            index < self.len(),
            "interner indices below len must have strings"
        );
        Atom::from_index(u32::try_from(index).expect("interner index must fit in u32"))
    }

    fn freeze(self) -> FrozenReader {
        FrozenReader(Some(self.0.freeze()))
    }
}

#[cfg(not(exemel_seeded_hash))]
type Live = OrderedLive;

#[cfg(any(test, not(exemel_seeded_hash)))]
struct OrderedLive {
    by_name: BTreeMap<Arc<str>, Atom>,
    strings: Vec<Arc<str>>,
}

#[cfg(any(test, not(exemel_seeded_hash)))]
impl OrderedLive {
    fn new() -> Self {
        Self {
            by_name: BTreeMap::new(),
            strings: Vec::new(),
        }
    }

    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Dec10:1563e3c6741e These arguments affect only initial allocation hints, not stored_names, stored_bytes, capacity limits, builtin atoms, or insertion. with_table installs the same builtin count and representation limits independently; the backing table/vector grows for actual names.")]
    fn with_capacity(strings: usize, _bytes: usize) -> Self {
        Self {
            by_name: BTreeMap::new(),
            strings: Vec::with_capacity(strings),
        }
    }

    fn intern(&mut self, s: &str) -> Atom {
        if let Some(atom) = builtin_atom(s) {
            return atom;
        }
        if let Some(&atom) = self.by_name.get(s) {
            return atom;
        }
        let index = u32::try_from(self.len()).expect("interner exceeds u32::MAX strings");
        let atom = Atom::from_index(index);
        let string = Arc::<str>::from(s);
        let _ = self.by_name.insert(Arc::clone(&string), atom);
        self.strings.push(string);
        atom
    }

    fn get(&self, s: &str) -> Option<Atom> {
        builtin_atom(s).or_else(|| self.by_name.get(s).copied())
    }

    fn resolve(&self, atom: Atom) -> &str {
        if let Some(name) = BUILTIN_NAMES.get(atom.index() as usize) {
            return name;
        }
        &self.strings[atom.index() as usize - BUILTIN_NAMES.len()]
    }

    fn len(&self) -> usize {
        self.strings.len() + BUILTIN_NAMES.len()
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[cfg(any(test, feature = "dom"))]
    fn atom_at(&self, index: usize) -> Atom {
        assert!(
            index < self.len(),
            "interner indices below len must have strings"
        );
        Atom::from_index(u32::try_from(index).expect("interner index must fit in u32"))
    }

    fn freeze(self) -> OrderedFrozenReader {
        OrderedFrozenReader(self.strings.into_boxed_slice())
    }
}

#[cfg(exemel_seeded_hash)]
struct FrozenReader(Option<LocalReader>);

#[cfg(exemel_seeded_hash)]
impl FrozenReader {
    fn resolve(&self, atom: Atom) -> &str {
        if let Some(name) = BUILTIN_NAMES.get(atom.index() as usize) {
            return name;
        }
        self.0
            .as_ref()
            .expect("dynamic frozen names have backing storage")
            .resolve(key_of(atom))
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.0.as_ref().map_or(0, Reader::len) + BUILTIN_NAMES.len()
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(not(exemel_seeded_hash))]
type FrozenReader = OrderedFrozenReader;

#[cfg(any(test, not(exemel_seeded_hash)))]
struct OrderedFrozenReader(Box<[Arc<str>]>);

#[cfg(any(test, not(exemel_seeded_hash)))]
impl OrderedFrozenReader {
    fn resolve(&self, atom: Atom) -> &str {
        if let Some(name) = BUILTIN_NAMES.get(atom.index() as usize) {
            return name;
        }
        &self.0[atom.index() as usize - BUILTIN_NAMES.len()]
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.0.len() + BUILTIN_NAMES.len()
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Pack a short byte slice (`len <= 8`) into a zero-padded little-endian `u64`.
#[expect(
    clippy::inline_always,
    reason = "specialize short-name packing at cache lookups"
)]
#[inline(always)]
pub(crate) fn pack_short(bytes: &[u8]) -> u64 {
    assert!(bytes.len() <= 8, "short names pack at most eight bytes");
    if let Some(first) = bytes.first_chunk::<4>() {
        let last = bytes.last_chunk::<4>().expect("at least four bytes");
        // The overlapping bytes occupy the same lanes after the shift.
        return u64::from(u32::from_le_bytes(*first))
            | (u64::from(u32::from_le_bytes(*last)) << ((bytes.len() - 4) * 8));
    }
    if let Some(first) = bytes.first_chunk::<2>() {
        return u64::from(u16::from_le_bytes(*first))
            | (u64::from(bytes[bytes.len() - 1]) << ((bytes.len() - 1) * 8));
    }
    // #[gamma::skip(iter.first_to_last, tag = "equivalent", reason = "The two-byte and four-byte branches already returned; only empty or one-byte slices reach this call.")]
    bytes.first().copied().map_or(0, u64::from)
}

/// The dynamic atoms of `lexicon`, sorted by name.
#[cfg(any(test, feature = "dom"))]
fn names_in_order(lexicon: &Live) -> Vec<Atom> {
    let mut ordered: Vec<_> = (BUILTIN_NAMES.len()..lexicon.len())
        .map(|i| {
            let atom = lexicon.atom_at(i);
            let name = lexicon.resolve(atom).as_bytes();
            let mut prefix = [0; 8];
            let len = name.len().min(prefix.len());
            // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Zeroing every sorting prefix makes all names one tied group; the unchanged full-string tie sort then sorts precisely the same dynamic atoms. Campaign: 28bbf1c2967b.")]
            prefix[..len].copy_from_slice(&name[..len]);
            (u64::from_be_bytes(prefix), atom)
        })
        .collect();
    ordered.sort_unstable_by_key(|&(prefix, _)| prefix);
    for tied in ordered.chunk_by_mut(|a, b| a.0 == b.0) {
        tied.sort_unstable_by(|&(_, a), &(_, b)| lexicon.resolve(a).cmp(lexicon.resolve(b)));
    }
    ordered.into_iter().map(|(_, atom)| atom).collect()
}

/// The short-name cache set that holds the name packed as `key`.
#[expect(
    clippy::inline_always,
    reason = "specialize the set index at cache lookups"
)]
#[inline(always)]
// #[gamma::skip(fn_value.one, tag = "equivalent", reason = "Only the short-name cache probe range/set or its provisioning changes. Every hit checks packed bytes and length, and every miss falls back to the full interner lookup. Campaign: c0d5e66e83e0.")]
// #[gamma::skip(fn_value.zero, tag = "equivalent", reason = "Dec10:22cce238e140 The changed cache provisioning/bucket hint only causes extra full-table lookups. Buckets remain in range, every hit checks the packed key and its length, and misses use the same limit-checked backing table. Clone's extra builtin lookups return the already present static atoms and do not change resource counters or limits.")]
// #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Dec10:253de0060b55 The changed cache provisioning/bucket hint only causes extra full-table lookups. Buckets remain in range, every hit checks the packed key and its length, and misses use the same limit-checked backing table. Clone's extra builtin lookups return the already present static atoms and do not change resource counters or limits.")]
fn cache_set(key: u64) -> usize {
    (key.wrapping_mul(
        // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Dec10:e7e7502593bd The changed cache provisioning/bucket hint only causes extra full-table lookups. Buckets remain in range, every hit checks the packed key and its length, and misses use the same limit-checked backing table. Clone's extra builtin lookups return the already present static atoms and do not change resource counters or limits.")]
        // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Dec10:b3c3eec44081 The changed cache provisioning/bucket hint only causes extra full-table lookups. Buckets remain in range, every hit checks the packed key and its length, and misses use the same limit-checked backing table. Clone's extra builtin lookups return the already present static atoms and do not change resource counters or limits.")]
        0x9E37_79B9_7F4A_7C15,
    ) >> (
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:5a87e33603db The changed cache provisioning/bucket hint only causes extra full-table lookups. Buckets remain in range, every hit checks the packed key and its length, and misses use the same limit-checked backing table. Clone's extra builtin lookups return the already present static atoms and do not change resource counters or limits.")]
        64 - CACHE_BITS
    )) as usize
}

impl Interner {
    /// Create a new interner with the well-known atoms pre-interned.
    #[must_use]
    pub(crate) fn new() -> Self {
        // The smallest hash table that holds 64 names has 128 buckets and holds 112, so the
        // offsets reserve matches it instead of growing first.
        Self::with_capacity(
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "The mutated argument supplies an initial table/allocation capacity, not a name or resource limit; insertion and stored-name accounting grow independently. Campaign: ade2b68460c0.")]
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:4d8cc085ef8a These arguments affect only initial allocation hints, not stored_names, stored_bytes, capacity limits, builtin atoms, or insertion. with_table installs the same builtin count and representation limits independently; the backing table/vector grows for actual names.")]
            // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Dec10:8aec7b4e5dc6 These arguments affect only initial allocation hints, not stored_names, stored_bytes, capacity limits, builtin atoms, or insertion. with_table installs the same builtin count and representation limits independently; the backing table/vector grows for actual names.")]
            // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Dec10:7274d31c3f52 These arguments affect only initial allocation hints, not stored_names, stored_bytes, capacity limits, builtin atoms, or insertion. with_table installs the same builtin count and representation limits independently; the backing table/vector grows for actual names.")]
            112,
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec10:d4e987768505 These arguments affect only initial allocation hints, not stored_names, stored_bytes, capacity limits, builtin atoms, or insertion. with_table installs the same builtin count and representation limits independently; the backing table/vector grows for actual names.")]
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:ca66a75518a2 These arguments affect only initial allocation hints, not stored_names, stored_bytes, capacity limits, builtin atoms, or insertion. with_table installs the same builtin count and representation limits independently; the backing table/vector grows for actual names.")]
            // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Dec10:f41a247bd5d5 These arguments affect only initial allocation hints, not stored_names, stored_bytes, capacity limits, builtin atoms, or insertion. with_table installs the same builtin count and representation limits independently; the backing table/vector grows for actual names.")]
            // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Dec10:e8ddc63fd393 These arguments affect only initial allocation hints, not stored_names, stored_bytes, capacity limits, builtin atoms, or insertion. with_table installs the same builtin count and representation limits independently; the backing table/vector grows for actual names.")]
            1024,
        )
    }

    /// Create an interner with capacity for approximately `strings` distinct strings and `bytes`
    /// bytes of string data.
    ///
    /// The short-name cache starts disabled and turns on after a few repeated short names, so a
    /// table whose names are all distinct, or that converts only a few events, never pays for it.
    #[must_use]
    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Dec10:1b4c4b86f2b7 These arguments affect only initial allocation hints, not stored_names, stored_bytes, capacity limits, builtin atoms, or insertion. with_table installs the same builtin count and representation limits independently; the backing table/vector grows for actual names.")]
    pub(crate) fn with_capacity(strings: usize, bytes: usize) -> Self {
        Self::with_table(Table::Live(Live::with_capacity(
            // #[gamma::skip(iter.max_to_min, tag = "equivalent", reason = "Dec10:2b705c7f4800 These arguments affect only initial allocation hints, not stored_names, stored_bytes, capacity limits, builtin atoms, or insertion. with_table installs the same builtin count and representation limits independently; the backing table/vector grows for actual names.")]
            strings.max(
                // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec10:60dd1bea59cc These arguments affect only initial allocation hints, not stored_names, stored_bytes, capacity limits, builtin atoms, or insertion. with_table installs the same builtin count and representation limits independently; the backing table/vector grows for actual names.")]
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:9e4dc92be17b These arguments affect only initial allocation hints, not stored_names, stored_bytes, capacity limits, builtin atoms, or insertion. with_table installs the same builtin count and representation limits independently; the backing table/vector grows for actual names.")]
                // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Dec10:9ae66e8e106d These arguments affect only initial allocation hints, not stored_names, stored_bytes, capacity limits, builtin atoms, or insertion. with_table installs the same builtin count and representation limits independently; the backing table/vector grows for actual names.")]
                // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Dec10:a6436e445ac2 These arguments affect only initial allocation hints, not stored_names, stored_bytes, capacity limits, builtin atoms, or insertion. with_table installs the same builtin count and representation limits independently; the backing table/vector grows for actual names.")]
                5,
            ),
            bytes,
        )))
    }

    /// Build the short-name cache on the second repeated short name. A parser's table reads a
    /// whole document, so the cache soon pays for itself, but a tiny document that repeats one
    /// name once does not.
    #[must_use]
    pub(crate) fn with_eager_short_cache(mut self) -> Self {
        self.short_repeats = CACHE_ENABLE_REPEATS - 2;
        self
    }

    #[cfg(any(
        feature = "readonly-dom",
        all(feature = "xinclude", feature = "readwrite-dom")
    ))]
    pub(crate) fn for_atom_imports() -> Self {
        #[cfg(exemel_seeded_hash)]
        {
            let mut interner = Self::with_table(Table::Frozen(Frozen {
                reader: FrozenReader(None),
                by_name: Box::new([]),
            }));
            interner.imported_names = Some(Box::new(ImportedNames::new()));
            interner
        }
        #[cfg(not(exemel_seeded_hash))]
        {
            Self::new()
        }
    }

    fn with_table(table: Table) -> Self {
        Self {
            table,
            #[cfg(all(
                exemel_seeded_hash,
                any(
                    feature = "readonly-dom",
                    all(feature = "xinclude", feature = "readwrite-dom")
                )
            ))]
            imported_names: None,
            cache: None,
            short_repeats: 0,
            identity: next_identity(&NEXT_IDENTITY),
            stored_bytes: u32::try_from(BUILTIN_BYTES).expect("predefined names fit in u32"),
            stored_names: u32::try_from(BUILTIN_NAMES.len()).expect("predefined names fit in u32"),
            max_names: u32::MAX,
            max_bytes: u32::MAX,
            limits_from_options: false,
        }
    }

    fn frozen(&self) -> bool {
        #[cfg(all(
            exemel_seeded_hash,
            any(
                feature = "readonly-dom",
                all(feature = "xinclude", feature = "readwrite-dom")
            )
        ))]
        if let Some(names) = &self.imported_names {
            return names.is_frozen();
        }
        matches!(&self.table, Table::Frozen(_))
    }

    #[cfg(any(
        feature = "readonly-dom",
        all(feature = "xinclude", feature = "readwrite-dom")
    ))]
    pub(crate) fn try_import_unique(&mut self, name: &str) -> crate::Result<Atom> {
        #[cfg(exemel_seeded_hash)]
        let (max_names, max_bytes) = self.capacity_limits();
        #[cfg(exemel_seeded_hash)]
        if let Some(names) = &mut self.imported_names {
            assert!(!names.is_frozen(), "cannot intern into a frozen interner");
            let (count, bytes) = Self::check_addition(
                self.stored_names as usize,
                self.stored_bytes as usize,
                name.len(),
                max_names,
                max_bytes,
                self.limits_from_options,
            )?;
            let atom = Atom::from_index(self.stored_names);
            names.insert_unique(name, atom);
            self.stored_names = u32::try_from(count).expect("preflighted name count fits u32");
            self.stored_bytes = u32::try_from(bytes).expect("preflighted byte count fits u32");
            return Ok(atom);
        }
        self.try_intern(name)
    }

    pub(crate) fn identity(&self) -> Option<NonZeroUsize> {
        self.identity
    }

    /// This table as it would be after the identity counter ran out.
    #[cfg(test)]
    pub(crate) fn without_identity(mut self) -> Self {
        self.identity = None;
        self
    }

    /// Store `s` and return its atom.
    /// If the table already contains the string, this returns its atom without allocating memory.
    ///
    /// # Panics
    /// Panics if adding the string exceeds `u32::MAX` distinct strings or `u32::MAX` total bytes of string data.
    /// Also panics if the interner is frozen and no longer accepts strings.
    pub(crate) fn intern(&mut self, s: impl AsRef<str>) -> Atom {
        self.try_intern(s)
            .expect("interner exceeds its string or byte capacity")
    }

    /// Store `s` and return its atom without allocating for an existing string.
    ///
    /// # Errors
    /// Returns a capacity error if adding a string exceeds `u32::MAX` distinct
    /// strings or `u32::MAX` total stored UTF-8 bytes, including the well-known names.
    /// Returns a resource-limit error if adding a string exceeds a limit that
    /// [`Self::set_name_limits`] set. A failed insertion leaves the interner unchanged.
    /// Allocation failures are not converted into capacity errors.
    ///
    /// # Panics
    /// Panics if the interner is frozen.
    #[expect(
        clippy::inline_always,
        reason = "reuse name-cache checks in the consuming parser and builder"
    )]
    #[inline(always)]
    pub(crate) fn try_intern(&mut self, s: impl AsRef<str>) -> crate::Result<Atom> {
        let (max_names, max_bytes) = self.capacity_limits();
        self.try_intern_with_limits(s.as_ref(), max_names, max_bytes)
    }

    #[inline]
    fn capacity_limits(&self) -> (usize, usize) {
        (self.max_names as usize, self.max_bytes as usize)
    }

    /// Limit future insertions without removing existing strings, including the seeds.
    ///
    /// Panics if either limit is below current usage. Values above the representation
    /// limits are clamped to those limits. Exceeding a limit is a capacity error.
    #[cfg(test)]
    pub(crate) fn set_capacity_limits(&mut self, max_names: usize, max_bytes: usize) {
        assert!(max_names >= self.len(), "name limit is below current usage");
        assert!(
            max_bytes >= self.stored_bytes(),
            "byte limit is below current usage"
        );
        self.max_names = clamp_to_u32(max_names);
        self.max_bytes = clamp_to_u32(max_bytes);
        self.limits_from_options = false;
    }

    /// Limit the distinct strings and their total UTF-8 bytes, not counting the predefined names.
    ///
    /// A reader sets these limits from its options. Exceeding one of them is a resource-limit
    /// error whose context names the limit. A limit at or above the representation limit keeps
    /// the capacity error of the representation. Existing strings stay in the table.
    pub(crate) fn set_name_limits(&mut self, max_names: usize, max_bytes: usize) {
        self.max_names = clamp_to_u32(BUILTIN_NAMES.len().saturating_add(max_names));
        self.max_bytes = clamp_to_u32(BUILTIN_BYTES.saturating_add(max_bytes));
        self.limits_from_options = true;
    }

    /// Remove the limits that [`Self::set_name_limits`] set, so that only the representation
    /// limits apply.
    #[cfg(any(feature = "readwrite-dom", feature = "internal-bench", test))]
    pub(crate) fn clear_name_limits(&mut self) {
        if self.limits_from_options {
            self.max_names = u32::MAX;
            self.max_bytes = u32::MAX;
            self.limits_from_options = false;
        }
    }

    /// Total stored UTF-8 bytes, including the well-known names.
    pub(crate) fn stored_bytes(&self) -> usize {
        self.stored_bytes as usize
    }

    #[expect(
        clippy::inline_always,
        reason = "fold the short-name cache into name consumers"
    )]
    #[inline(always)]
    fn try_intern_with_limits(
        &mut self,
        s: &str,
        max_names: usize,
        max_bytes: usize,
    ) -> crate::Result<Atom> {
        let bytes = s.as_bytes();
        let len = bytes.len();
        // Fast path for short names (the vast majority): a direct-mapped cache keyed on the
        // name's packed bytes avoids a backing-table lookup on a repeat.
        #[expect(
            clippy::needless_parens_on_range_literals,
            reason = "Keep the cache range's lower literal isolated from its range mutation scope"
        )]
        if let Some(cache) = &mut self.cache
            && (
                // #[gamma::skip(range.inclusive_to_exclusive, tag = "equivalent", reason = "Excluding eight-byte names only uses the same backing-table lookup instead of the optional cache.")]
                (
                    // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "Excluding one-byte names only bypasses the cache; including empty names returns the same reserved EMPTY atom.")]
                    1
                )..=
                // #[gamma::skip(literal.int_decrement, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "The short-name admission cache may be bypassed or probe a different set, but hits validate name bytes/length and misses use the unchanged limit-checked backing table. Campaign: 19626bc74761 5ef4df7bbe24 c60ca06e3777.")]
                8
            )
                .contains(&len)
        {
            let key = pack_short(bytes);
            #[expect(
                clippy::cast_possible_truncation,
                reason = "len is guarded to 1..=8 by the enclosing check"
            )]
            let len8 = len as u8;
            let set =
            // #[gamma::skip(call.replace_with_default, call_result.default, tag = "equivalent", reason = "The short-name admission cache may be bypassed or probe a different set, but hits validate name bytes/length and misses use the unchanged limit-checked backing table. Campaign: dd36f753fab0 5aaeaa0e72d1.")]
            cache_set(
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Dec10:f29d40320d26 This increment affects only cache_set's argument, not the stored key. A packed valid UTF-8 name of at most eight bytes has a final byte at most 0xBF (or zero padding), so this u64 increment cannot overflow. The alternate bucket remains bounded and misses use the backing table.")]
            key);
            let ways = &mut cache[set];
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Dec10:76ebaed67b55 Only cache filling, promotion, or a cache-hit shortcut changes. Every retained slot still pairs the correct atom with its full packed key and length. Misses return the unchanged backing table's atom without allocating for an existing string or relaxing admission limits.")]
            ways[0].len == len8 && ways[0].key == key {
                return Ok(ways[0].atom);
            }
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Dec10:6db7d196c68e Only cache filling, promotion, or a cache-hit shortcut changes. Every retained slot still pairs the correct atom with its full packed key and length. Misses return the unchanged backing table's atom without allocating for an existing string or relaxing admission limits.")]
            ways[1].len == len8 && ways[1].key == key {
                // Promote, so a set holding one hot and one cold name behaves like a direct hit.
                ways.swap(0, 1);
                return Ok(ways[0].atom);
            }
            let atom = self.intern_uncached(s, max_names, max_bytes)?;
            let ways = &mut self.cache.as_mut().expect("live short-name cache")[set];
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Dec10:737317d9b5dc Only cache filling, promotion, or a cache-hit shortcut changes. Every retained slot still pairs the correct atom with its full packed key and length. Misses return the unchanged backing table's atom without allocating for an existing string or relaxing admission limits.")]
            ways[
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec10:c806f0b49c04 Only cache filling, promotion, or a cache-hit shortcut changes. Every retained slot still pairs the correct atom with its full packed key and length. Misses return the unchanged backing table's atom without allocating for an existing string or relaxing admission limits.")]
            1] = ways[
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:91efed7a2cea Only cache filling, promotion, or a cache-hit shortcut changes. Every retained slot still pairs the correct atom with its full packed key and length. Misses return the unchanged backing table's atom without allocating for an existing string or relaxing admission limits.")]
            0];
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Dec10:4035d07b958b Only cache filling, promotion, or a cache-hit shortcut changes. Every retained slot still pairs the correct atom with its full packed key and length. Misses return the unchanged backing table's atom without allocating for an existing string or relaxing admission limits.")]
            ways[
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:59f9b97429c8 Only cache filling, promotion, or a cache-hit shortcut changes. Every retained slot still pairs the correct atom with its full packed key and length. Misses return the unchanged backing table's atom without allocating for an existing string or relaxing admission limits.")]
            0] = Slot {
                key,
                len: len8,
                atom,
            };
            return Ok(atom);
        }
        self.intern_uncached(s, max_names, max_bytes)
    }

    /// Check the capacity needed to intern all names, without changing the table.
    ///
    /// Existing names and duplicates in the batch consume no additional capacity.
    /// This also works on frozen tables, but does not authorize mutating them.
    #[cfg(any(test, feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(crate) fn check_capacity<'a>(
        &self,
        names: impl IntoIterator<Item = &'a str>,
    ) -> crate::Result<()> {
        let (max_names, max_bytes) = self.capacity_limits();
        self.check_capacity_with_limits(names, max_names, max_bytes)
    }

    /// [`Self::check_capacity`] for names already collected in a slice.
    /// Counting every name as new gives a safe upper bound, so a batch within it needs no lookups.
    #[cfg(feature = "xslt")]
    pub(crate) fn check_capacity_of(&self, names: &[&str]) -> crate::Result<()> {
        let bytes = names.iter().fold(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec13 4c344c51a41d: A larger conservative bound or bypassed shortcut only selects the exact deduplicating admission check, with identical capacity decisions.")]
            0_usize,
            |bytes, name| bytes.saturating_add(name.len()),
        );
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Dec13 6346da25dac3: A larger conservative bound or bypassed shortcut only selects the exact deduplicating admission check, with identical capacity decisions.")]
        self.fits_new_names(
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Dec13 725b0a24fb5e: A larger conservative bound or bypassed shortcut only selects the exact deduplicating admission check, with identical capacity decisions.")]
            names.len(),
            bytes,
        ) {
            return Ok(());
        }
        let (max_names, max_bytes) = self.capacity_limits();
        self.check_capacity_with_limits(names.iter().copied(), max_names, max_bytes)
    }

    /// Whether `names` more strings totalling `bytes` bytes fit even if every one is new.
    ///
    /// Counting shared names twice gives a conservative bound that needs no table lookups.
    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(crate) fn fits_new_names(&self, names: usize, bytes: usize) -> bool {
        let (max_names, max_bytes) = self.capacity_limits();
        self.len()
            .checked_add(names)
            .is_some_and(|count| count <= max_names)
            && self
                .stored_bytes()
                .checked_add(bytes)
                .is_some_and(|total| total <= max_bytes)
    }

    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// Admit every source name using a conservative bound that counts shared names twice.
    pub(crate) fn can_merge_without_lookup(&self, other: &Self) -> bool {
        self.fits_new_names(other.len(), other.stored_bytes())
    }

    #[cfg(any(test, feature = "readwrite-dom", feature = "readonly-dom"))]
    fn check_capacity_with_limits<'a>(
        &self,
        names: impl IntoIterator<Item = &'a str>,
        max_names: usize,
        max_bytes: usize,
    ) -> crate::Result<()> {
        let mut batch: SmallVec<[&str; 8]> = SmallVec::new();
        let mut bytes =
            // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Disabling the conservative byte upper bound reaches the same deduplicated missing-name capacity checks.")]
            Some(self.stored_bytes());
        let mut checked_existing =
            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Checking existing names from the first insertion yields the same deduplicated missing-name batch as the later fallback.")]
            false;
        names.into_iter().for_each(|name| {
            // Large batches retain only missing names, not an unbounded copy of the input.
            if
            // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, tag = "equivalent", reason = "Earlier, later, or repeated removal of existing names produces the same deduplicated batch of missing names; the conservative shortcut and exact fallback enforce identical capacity limits. Campaign: 70c3745454d9 247d0107b66b a5dff8497586.")]
            // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Dec10:353ec4578600 The first predicate only schedules removal of already interned names. Filtering earlier, later, or repeatedly preserves all missing names. A conservative upper bound can only accept a fitting batch; tighter/bypassed upper bounds reach the same sorted, deduplicated check_addition fallback. The distinct stale-byte early-guard weakening is NOT in this group.")]
            // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Dec10:452975b30f7c The first predicate only schedules removal of already interned names. Filtering earlier, later, or repeatedly preserves all missing names. A conservative upper bound can only accept a fitting batch; tighter/bypassed upper bounds reach the same sorted, deduplicated check_addition fallback. The distinct stale-byte early-guard weakening is NOT in this group.")]
            // #[gamma::skip(logical.and_to_or, tag = "equivalent", reason = "Dec10:6d46cf917f7f The first predicate only schedules removal of already interned names. Filtering earlier, later, or repeatedly preserves all missing names. A conservative upper bound can only accept a fitting batch; tighter/bypassed upper bounds reach the same sorted, deduplicated check_addition fallback. The distinct stale-byte early-guard weakening is NOT in this group.")]
            // #[gamma::skip(unary.remove_not, tag = "equivalent", reason = "Dec10:95d1198c08c4 The first predicate only schedules removal of already interned names. Filtering earlier, later, or repeatedly preserves all missing names. A conservative upper bound can only accept a fitting batch; tighter/bypassed upper bounds reach the same sorted, deduplicated check_addition fallback. The distinct stale-byte early-guard weakening is NOT in this group.")]
            !checked_existing &&
            // #[gamma::skip(relational.eq_to_ne, tag = "equivalent", reason = "Dec10:415edefe5157 The first predicate only schedules removal of already interned names. Filtering earlier, later, or repeatedly preserves all missing names. A conservative upper bound can only accept a fitting batch; tighter/bypassed upper bounds reach the same sorted, deduplicated check_addition fallback. The distinct stale-byte early-guard weakening is NOT in this group.")]
            batch.len() ==
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec10:68f8faf76765 The first predicate only schedules removal of already interned names. Filtering earlier, later, or repeatedly preserves all missing names. A conservative upper bound can only accept a fitting batch; tighter/bypassed upper bounds reach the same sorted, deduplicated check_addition fallback. The distinct stale-byte early-guard weakening is NOT in this group.")]
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:d935675da560 The first predicate only schedules removal of already interned names. Filtering earlier, later, or repeatedly preserves all missing names. A conservative upper bound can only accept a fitting batch; tighter/bypassed upper bounds reach the same sorted, deduplicated check_addition fallback. The distinct stale-byte early-guard weakening is NOT in this group.")]
            // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Dec10:9973bb0ae750 The first predicate only schedules removal of already interned names. Filtering earlier, later, or repeatedly preserves all missing names. A conservative upper bound can only accept a fitting batch; tighter/bypassed upper bounds reach the same sorted, deduplicated check_addition fallback. The distinct stale-byte early-guard weakening is NOT in this group.")]
            // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Dec10:59d51f02d6c5 The first predicate only schedules removal of already interned names. Filtering earlier, later, or repeatedly preserves all missing names. A conservative upper bound can only accept a fitting batch; tighter/bypassed upper bounds reach the same sorted, deduplicated check_addition fallback. The distinct stale-byte early-guard weakening is NOT in this group.")]
            8
            {
                batch.retain(|name| self.get(name).is_none());
                // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Dec10:1f977c844e0c The first predicate only schedules removal of already interned names. Filtering earlier, later, or repeatedly preserves all missing names. A conservative upper bound can only accept a fitting batch; tighter/bypassed upper bounds reach the same sorted, deduplicated check_addition fallback. The distinct stale-byte early-guard weakening is NOT in this group.")]
                checked_existing =
                // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "Dec10:219eb17b6e37 The first predicate only schedules removal of already interned names. Filtering earlier, later, or repeatedly preserves all missing names. A conservative upper bound can only accept a fitting batch; tighter/bypassed upper bounds reach the same sorted, deduplicated check_addition fallback. The distinct stale-byte early-guard weakening is NOT in this group.")]
                // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Dec10:60fa57b9ddaf The first predicate only schedules removal of already interned names. Filtering earlier, later, or repeatedly preserves all missing names. A conservative upper bound can only accept a fitting batch; tighter/bypassed upper bounds reach the same sorted, deduplicated check_addition fallback. The distinct stale-byte early-guard weakening is NOT in this group.")]
                true;
            }
            if checked_existing {
                if self.get(name).is_none() {
                    batch.push(name);
                }
            } else {
                bytes = bytes.and_then(|bytes| bytes.checked_add(name.len()));
                batch.push(name);
            }
        });
        // Counting every occurrence as new gives a safe upper bound without table lookups.
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Dec10:a3c51d72419d The first predicate only schedules removal of already interned names. Filtering earlier, later, or repeatedly preserves all missing names. A conservative upper bound can only accept a fitting batch; tighter/bypassed upper bounds reach the same sorted, deduplicated check_addition fallback. The distinct stale-byte early-guard weakening is NOT in this group.")]
        !checked_existing
            && self.len().checked_add(batch.len()).is_some_and(|count|
                // #[gamma::skip(relational.le_to_lt, tag = "equivalent", reason = "Dec10:178a893bf359 The first predicate only schedules removal of already interned names. Filtering earlier, later, or repeatedly preserves all missing names. A conservative upper bound can only accept a fitting batch; tighter/bypassed upper bounds reach the same sorted, deduplicated check_addition fallback. The distinct stale-byte early-guard weakening is NOT in this group.")]
                count <= max_names)
            && bytes.is_some_and(|bytes|
            // #[gamma::skip(relational.le_to_lt, tag = "equivalent", reason = "Dec10:03863e3882e0 The first predicate only schedules removal of already interned names. Filtering earlier, later, or repeatedly preserves all missing names. A conservative upper bound can only accept a fitting batch; tighter/bypassed upper bounds reach the same sorted, deduplicated check_addition fallback. The distinct stale-byte early-guard weakening is NOT in this group.")]
            bytes <= max_bytes)
        {
            return Ok(());
        }
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:4bbbb4376959 The first predicate only schedules removal of already interned names. Filtering earlier, later, or repeatedly preserves all missing names. A conservative upper bound can only accept a fitting batch; tighter/bypassed upper bounds reach the same sorted, deduplicated check_addition fallback. The distinct stale-byte early-guard weakening is NOT in this group.")]
        !checked_existing {
            batch.retain(|name| self.get(name).is_none());
        }
        batch.sort_unstable();
        batch.dedup();
        let mut count = self.len();
        let mut bytes = self.stored_bytes();
        for name in batch {
            (count, bytes) = Self::check_addition(
                count,
                bytes,
                name.len(),
                max_names,
                max_bytes,
                self.limits_from_options,
            )?;
        }
        Ok(())
    }

    /// The name count and byte total after adding one name of `added_bytes` bytes, or the limit
    /// error. Every new name passes through here, so the error is built out of line.
    ///
    /// `from_options` tells whether reader options set the limits.
    #[inline]
    fn check_addition(
        count: usize,
        bytes: usize,
        added_bytes: usize,
        max_names: usize,
        max_bytes: usize,
        from_options: bool,
    ) -> crate::Result<(usize, usize)> {
        let Some(count) = count.checked_add(1).filter(|&total| total <= max_names) else {
            return Err(Self::addition_error(true, max_names, from_options));
        };
        let Some(bytes) = bytes
            .checked_add(added_bytes)
            .filter(|&total| total <= max_bytes)
        else {
            return Err(Self::addition_error(false, max_bytes, from_options));
        };
        Ok((count, bytes))
    }

    /// The error for a name that exceeds `limit`, which limits the name count if `names` is
    /// `true` and the stored bytes otherwise.
    #[cold]
    #[inline(never)]
    fn addition_error(names: bool, limit: usize, from_options: bool) -> Error {
        if from_options && limit < u32::MAX as usize {
            let context = if names {
                DISTINCT_NAME_LIMIT
            } else {
                DISTINCT_NAME_BYTE_LIMIT
            };
            return Error::resource_limit(Position::START).with_context(context);
        }
        let context = if names {
            "interner distinct-name limit exceeded"
        } else {
            "interner stored UTF-8 byte limit exceeded"
        };
        Error::capacity_exceeded(Position::START).with_context(context)
    }

    /// Intern `s` through the backing table, bypassing the short-name cache.
    ///
    /// # Panics
    /// Panics if the interner is frozen.
    #[expect(
        clippy::panic,
        reason = "interning into a frozen table is a caller bug, not a runtime condition"
    )]
    #[expect(
        clippy::inline_always,
        reason = "specialize name insertion and capacity checks"
    )]
    #[inline(always)]
    fn intern_uncached(
        &mut self,
        s: &str,
        max_names: usize,
        max_bytes: usize,
    ) -> crate::Result<Atom> {
        let count = self.stored_names as usize;
        let bytes = self.stored_bytes();
        let from_options = self.limits_from_options;
        match &mut self.table {
            Table::Live(lexicon) => {
                if let Err(error) =
                    Self::check_addition(count, bytes, s.len(), max_names, max_bytes, from_options)
                {
                    if let Some(atom) = lexicon.get(s) {
                        return Ok(atom);
                    }
                    return Err(error);
                }
                let atom = lexicon.intern(s);
                #[expect(
                    clippy::needless_parens_on_range_literals,
                    reason = "Keep the repeat-cache range's lower literal isolated from its range mutation scope"
                )]
                if atom.index() as usize == count {
                    self.stored_bytes +=
                        u32::try_from(s.len()).expect("preflighted name length fits in u32");
                    self.stored_names += 1;
                } else if
                // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "This predicate only enables an optional cache sooner; atoms and capacity checks still come from the same backing lookup.")]
                (
                    // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Counting builtin repeats only enables the optional cache sooner without changing any backing-table result.")]
                    self.cache.is_none() && atom.index() as usize >= BUILTIN_NAMES.len()
                ) && (
                    // #[gamma::skip(range.inclusive_to_exclusive, tag = "equivalent", reason = "Excluding eight-byte repeat counters only delays optional cache creation.")]
                    (
                            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Counting empty-name repeats only enables the optional cache sooner.")]
                            1
                        )..=
                            // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "Changing the repeat-length boundary only changes when the optional cache is enabled.")]
                            8
                )
                    .contains(&s.len())
                {
                    // Repeated short names mean atom-import caching missed useful reuse.
                    self.short_repeats += 1;
                    if self.short_repeats >= CACHE_ENABLE_REPEATS {
                        self.enable_short_cache();
                    }
                }
                Ok(atom)
            }
            Table::Frozen(_) => {
                #[cfg(all(
                    exemel_seeded_hash,
                    any(
                        feature = "readonly-dom",
                        all(feature = "xinclude", feature = "readwrite-dom")
                    )
                ))]
                if self.imported_names.is_some() {
                    return self.intern_imported(s, max_names, max_bytes);
                }
                panic!("cannot intern into a frozen interner")
            }
        }
    }

    #[cfg(all(
        exemel_seeded_hash,
        any(
            feature = "readonly-dom",
            all(feature = "xinclude", feature = "readwrite-dom")
        )
    ))]
    #[inline(never)]
    fn intern_imported(
        &mut self,
        s: &str,
        max_names: usize,
        max_bytes: usize,
    ) -> crate::Result<Atom> {
        let names = self
            .imported_names
            .as_mut()
            .expect("only called for atom-import tables");
        assert!(!names.is_frozen(), "cannot intern into a frozen interner");
        if let Some(atom) = builtin_atom(s) {
            return Ok(atom);
        }
        names.prepare_insertion();
        if let Some(atom) = names.get(s) {
            return Ok(atom);
        }
        let (count, bytes) = Self::check_addition(
            self.stored_names as usize,
            self.stored_bytes as usize,
            s.len(),
            max_names,
            max_bytes,
            self.limits_from_options,
        )?;
        let atom = Atom::from_index(self.stored_names);
        names.insert_unique(s, atom);
        self.stored_names = u32::try_from(count).expect("preflighted name count fits u32");
        self.stored_bytes = u32::try_from(bytes).expect("preflighted byte count fits u32");
        Ok(atom)
    }

    /// Turn on the short-name cache, seeded with the most recent short names so that names first
    /// seen before the first repeat also hit.
    #[cold]
    fn enable_short_cache(&mut self) {
        // Filling a vector writes the empty sets in place, unlike `Box::new`, which first builds
        // them on the stack and then copies them.
        let mut cache: Box<[[Slot; CACHE_WAYS]; CACHE_SETS]> =
            vec![[Slot::default(); CACHE_WAYS]; CACHE_SETS]
                .into_boxed_slice()
                .try_into()
                .expect("the vector holds CACHE_SETS sets");
        let end = self.len();
        for index in (end.saturating_sub(
        // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Only the short-name cache probe range/set or its provisioning changes. Every hit checks packed bytes and length, and every miss falls back to the full interner lookup. Campaign: f3af8ac2a9e5.")]
        CACHE_SETS * CACHE_WAYS)..
        // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Only the short-name cache probe range/set or its provisioning changes. Every hit checks packed bytes and length, and every miss falls back to the full interner lookup. Campaign: dfb5579600c3.")]
        end)
            .rev()
        {
            let atom = Atom::from_index(u32::try_from(index).expect("interner indices fit in u32"));
            let name = self.resolve(atom).as_bytes();
            let Ok(len @ 1..=8) = u8::try_from(name.len()) else {
                continue;
            };
            let key = pack_short(name);
            // Newer names take the earlier, most-recently-used way.
            if let Some(slot) = cache[cache_set(key)].iter_mut().find(|slot| slot.len == 0) {
                *slot = Slot { key, len, atom };
            }
        }
        self.cache = Some(cache);
    }

    /// Remove the storage needed to add strings, but keep name lookups.
    ///
    /// Ordinary tables remove the index used to find duplicate strings and shrink string storage to the exact size needed.
    /// It roughly halves the table's memory use.
    /// A new index sorts atoms by name and keeps string lookup available.
    /// It uses 4 bytes per atom instead of the map's approximately 18 bytes.
    /// [`get`](Self::get) takes O(log n) time instead of O(1).
    /// Atom-import tables build their hash index lazily, then use O(1) lookup.
    ///
    /// Use this for tables that you build once and then only read.
    /// After freezing, [`intern`](Self::intern) panics.
    /// Freezing an already-frozen interner does nothing.
    ///
    ///
    #[cfg_attr(
        all(
            not(any(
                any(
                    feature = "readonly-dom",
                    all(feature = "xinclude", feature = "readwrite-dom")
                ),
                feature = "schematron"
            )),
            not(test)
        ),
        expect(dead_code, reason = "used by read-only models")
    )]
    pub(crate) fn freeze(&mut self) {
        #[cfg(all(
            exemel_seeded_hash,
            any(
                feature = "readonly-dom",
                all(feature = "xinclude", feature = "readwrite-dom")
            )
        ))]
        if let Some(names) = &mut self.imported_names {
            names.freeze();
            self.cache = None;
            return;
        }
        let Table::Live(live) = &mut self.table else {
            return;
        };
        let lexicon = mem::replace(live, Live::new());
        self.table = Table::Frozen(Frozen {
            // Sorted by name so `get` can binary-search; built before `freeze` consumes the table.
            #[cfg(any(test, feature = "dom"))]
            by_name: names_in_order(&lexicon).into_boxed_slice(),
            reader: lexicon.freeze(),
        });

        // Release mutable-only storage and reject interning even for cached short names.
        self.cache = None;
    }

    /// Whether this interner is read-only and cannot add names.
    #[must_use]
    #[cfg(test)]
    pub(crate) fn is_frozen(&self) -> bool {
        self.frozen()
    }

    /// Look up an already-interned string without inserting.
    #[must_use]
    #[expect(
        clippy::needless_parens_on_range_literals,
        reason = "parentheses isolate the lower-bound gamma directive from the upper bound"
    )]
    pub(crate) fn get(&self, s: impl AsRef<str>) -> Option<Atom> {
        let s = s.as_ref();
        let bytes = s.as_bytes();
        let len = bytes.len();
        // Read-only fast path: `pack_short` is injective for `len <= 8`, so a `(key, len)` hit in
        // the short-name cache (populated by `intern`) uniquely identifies an already-interned
        // string — returning its atom without a backing-table lookup. A miss falls back to the
        // authoritative lookup (which also correctly returns `None` for unknown names). Unlike
        // `intern` this does not promote a second-way hit, having only `&self`.
        if let Some(cache) = &self.cache
            && (
                // #[gamma::skip(range.inclusive_to_exclusive, tag = "equivalent", reason = "The short-name cache is optional; a narrower probe range falls back to the same full-name lookup. Campaign ID: d9777ae45db3.")]
                (
                // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "Changing the lower bound only admits an empty-name cache miss or excludes one-byte cache hits; the full-name fallback is unchanged. Campaign IDs: 24236b88e6d9 a05f65c2c858.")]
                1
            )..=
            // #[gamma::skip(literal.int_decrement, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "Only the short-name cache probe range/set or its provisioning changes. Every hit checks packed bytes and length, and every miss falls back to the full interner lookup. Campaign: b0e0b398f7f9 f1e28ddfeab6 211a203b3419.")]
            8
            )
                .contains(&len)
        {
            let key = pack_short(bytes);
            #[expect(
                clippy::cast_possible_truncation,
                reason = "len is guarded to 1..=8 by the enclosing check"
            )]
            let len8 = len as u8;
            let set =
            // #[gamma::skip(call.replace_with_default, call_result.default, tag = "equivalent", reason = "Only the short-name cache probe range/set or its provisioning changes. Every hit checks packed bytes and length, and every miss falls back to the full interner lookup. Campaign: 79e18c49c079 a710565b26aa.")]
            cache_set(
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Only the short-name cache probe range/set or its provisioning changes. Every hit checks packed bytes and length, and every miss falls back to the full interner lookup. Campaign: e327a8e9ca21.")]
            key);
            for entry in &cache[set] {
                if
                // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Dec10:91229898b8d0 Only cache filling, promotion, or a cache-hit shortcut changes. Every retained slot still pairs the correct atom with its full packed key and length. Misses return the unchanged backing table's atom without allocating for an existing string or relaxing admission limits.")]
                entry.len == len8 && entry.key == key {
                    return Some(entry.atom);
                }
            }
        }
        match &self.table {
            Table::Live(lexicon) => lexicon.get(s),
            Table::Frozen(frozen) => {
                #[cfg(all(
                    exemel_seeded_hash,
                    any(
                        feature = "readonly-dom",
                        all(feature = "xinclude", feature = "readwrite-dom")
                    )
                ))]
                if let Some(names) = &self.imported_names {
                    return builtin_atom(s).or_else(|| names.get(s));
                }
                #[cfg(any(test, feature = "dom"))]
                return frozen.get(s);
                // Only read-only stores freeze an interner, and they need `dom`.
                #[cfg(not(any(test, feature = "dom")))]
                {
                    let _ = frozen;
                    unreachable!("only read-only stores, which need `dom`, freeze an interner")
                }
            }
        }
    }

    /// Resolve an atom back to its string.
    ///
    /// # Panics
    /// Panics if `atom`'s index is out of range for this interner.
    ///
    /// Use an atom only with the interner that created it.
    /// This method cannot detect an atom from another interner if its index is in range.
    /// In that case, it can return a different string without an error.
    ///
    /// To compare names from separate interners, use
    /// [`ExpandedName::equals_across`](crate::model::ExpandedName::equals_across).
    #[must_use]
    #[expect(
        clippy::inline_always,
        reason = "keep atom resolution in concrete parser and navigator loops"
    )]
    #[inline(always)]
    pub(crate) fn resolve(&self, atom: Atom) -> &str {
        match &self.table {
            Table::Live(lexicon) => lexicon.resolve(atom),
            Table::Frozen(frozen) => self.resolve_read_only(frozen, atom),
        }
    }

    #[expect(
        clippy::inline_always,
        reason = "resolve imported names in the concrete navigator"
    )]
    #[inline(always)]
    #[cfg_attr(
        not(all(
            exemel_seeded_hash,
            any(
                feature = "readonly-dom",
                all(feature = "xinclude", feature = "readwrite-dom")
            )
        )),
        expect(
            clippy::unused_self,
            reason = "only builds that import names consult them before the frozen table"
        )
    )]
    fn resolve_read_only<'s>(&'s self, frozen: &'s Frozen, atom: Atom) -> &'s str {
        #[cfg(all(
            exemel_seeded_hash,
            any(
                feature = "readonly-dom",
                all(feature = "xinclude", feature = "readwrite-dom")
            )
        ))]
        if let Some(names) = &self.imported_names {
            return BUILTIN_NAMES
                .get(atom.index() as usize)
                .copied()
                .unwrap_or_else(|| names.resolve(atom));
        }
        frozen.resolve(atom)
    }

    /// The number of distinct interned strings.
    #[must_use]
    pub(crate) fn len(&self) -> usize {
        self.stored_names as usize
    }

    /// Whether the interner holds no strings (never true after [`Interner::new`]).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn is_empty(&self) -> bool {
        match &self.table {
            Table::Live(lexicon) => lexicon.is_empty(),
            Table::Frozen(frozen) => frozen.reader.is_empty(),
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(target_pointer_width = "64")]
    use core::hint;
    use core::iter;

    fn assert_generated_interner(names: &[String], max_names: usize, max_bytes: usize) {
        let mut interner = Interner::new();
        interner.set_name_limits(max_names, max_bytes);
        let mut model = BTreeMap::new();
        for name in BUILTIN_NAMES {
            model.insert(String::from(name), interner.intern(name));
        }
        let mut bytes = 0;
        for name in names.iter().take(64) {
            let name: String = name.chars().take(24).collect();
            let previous = model.get(&name).copied();
            let admitted = previous.is_some()
                || (model.len() - BUILTIN_NAMES.len() < max_names
                    && bytes + name.len() <= max_bytes);
            match interner.try_intern(&name) {
                Ok(atom) => {
                    assert!(admitted, "accepted an over-budget name: {name:?}");
                    if let Some(previous) = previous {
                        assert_eq!(atom, previous);
                    } else {
                        assert!(!model.values().any(|previous| *previous == atom));
                        bytes += name.len();
                        model.insert(name.clone(), atom);
                    }
                    for _ in 0..10 {
                        assert_eq!(interner.try_intern(&name).expect("repeat name fits"), atom);
                    }
                }
                Err(error) => {
                    assert!(!admitted, "rejected an admissible name: {name:?}: {error}");
                    assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
                    assert_eq!(interner.get(&name), previous);
                }
            }
            assert_eq!(interner.len(), model.len());
            assert_eq!(interner.stored_bytes(), BUILTIN_BYTES + bytes);
            for (name, atom) in &model {
                assert_eq!(interner.get(name), Some(*atom));
                assert_eq!(interner.resolve(*atom), name);
            }
        }
        let mut cloned = interner.clone();
        interner.freeze();
        cloned.freeze();
        for (name, atom) in model {
            assert_eq!(interner.get(&name), Some(atom));
            assert_eq!(cloned.get(&name), Some(atom));
            assert_eq!(interner.resolve(atom), name);
            assert_eq!(cloned.resolve(atom), name);
        }
    }

    #[test]
    fn generated_names_match_a_budgeted_model_before_and_after_freezing() {
        let seed: Vec<_> = include_str!("data/corpus/padded-names.seed")
            .lines()
            .map(|line| line.replace("\\0", "\0"))
            .collect();
        for (names, bytes) in [(0, 0), (3, 5), (64, 1024)] {
            assert_generated_interner(&seed, names, bytes);
        }
        bolero::check!()
            .with_type::<(Vec<String>, u8, u8)>()
            .for_each(|(names, count, bytes)| {
                assert_generated_interner(names, usize::from(*count % 32), usize::from(*bytes));
            });
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn gamma_slice_capacity_preflight_matches_exact_quotas_without_insertion() {
        let mut interner = super::Interner::new();
        let existing = interner.intern("existing");
        let names = interner.len();
        let bytes = interner.stored_bytes();
        interner.set_name_limits(3, "existing".len() + "é".len() + "abc".len());
        for batch in [
            &[][..],
            &["é", "abc"][..],
            &["existing", "abc", "é", "abc"][..],
        ] {
            interner
                .check_capacity_of(batch)
                .expect("batch fits the exact remaining quota");
        }
        interner
            .check_capacity_of(&["é", "abcd"])
            .expect_err("new UTF-8 bytes exceed the remaining quota");
        interner
            .check_capacity_of(&["a", "b", "c"])
            .expect_err("new names exceed the remaining quota");
        assert_eq!(interner.len(), names);
        assert_eq!(interner.stored_bytes(), bytes);
        assert_eq!(interner.get("existing"), Some(existing));
        assert_eq!(interner.get("é"), None);
        assert_eq!(interner.get("abc"), None);
    }

    #[test]
    fn zero_campaign_uncached_name_admission_observes_exact_byte_capacity() {
        let mut interner = super::Interner::new();
        let initial_names = interner.len();
        let initial_bytes = interner.stored_bytes();
        interner.set_name_limits(2, "unique".len());
        let atom = interner
            .try_intern("unique")
            .expect("the exact byte budget");
        assert_eq!(interner.try_intern("unique").expect("existing name"), atom);
        assert_eq!(
            interner
                .try_intern("another")
                .expect_err("no bytes remain")
                .category(),
            crate::ErrorCategory::ResourceLimit,
        );
        assert_eq!(interner.len(), initial_names + 1);
        assert_eq!(interner.stored_bytes(), initial_bytes + "unique".len());
    }

    #[test]
    fn zero_campaign_ordered_names_keep_dense_atoms_before_and_after_freezing() {
        use super::{Atom, BUILTIN_NAMES, OrderedLive};

        for mut live in [OrderedLive::new(), OrderedLive::with_capacity(2, 0)] {
            let mut names = BUILTIN_NAMES.to_vec();
            names.extend(["alpha", "alphabet", "zeta", "a\0", "xyzzy"]);
            for (index, name) in names.iter().enumerate() {
                let expected = Atom::from_index(u32::try_from(index).expect("small vocabulary"));
                assert_eq!(live.intern(name), expected, "{name:?}");
                assert_eq!(live.intern(name), expected, "repeated {name:?}");
                assert_eq!(live.get(name), Some(expected), "{name:?}");
                assert_eq!(live.resolve(expected), *name);
                assert_eq!(live.atom_at(index), expected);
            }
            assert_eq!(live.get("missing"), None);
            assert_eq!(live.len(), names.len());
            assert!(!live.is_empty());
            let frozen = live.freeze();
            assert_eq!(frozen.len(), names.len());
            assert!(!frozen.is_empty());
            for (index, name) in names.iter().enumerate() {
                let atom = Atom::from_index(u32::try_from(index).expect("small vocabulary"));
                assert_eq!(frozen.resolve(atom), *name);
            }
        }
    }

    #[test]
    fn dec10_cached_admission_accepts_the_exact_remaining_byte_capacity() {
        let mut interner = super::Interner::new();
        interner.enable_short_cache();
        interner.set_capacity_limits(interner.len() + 1, interner.stored_bytes() + 3);
        let atom = interner.try_intern("abc").expect("three bytes remain");
        assert_eq!(interner.resolve(atom), "abc");
        let error = interner
            .try_intern("d")
            .expect_err("the successful insertion consumed the remaining capacity");
        assert!(error.is_capacity_exceeded());
    }

    #[test]
    fn dec10_representation_name_exhaustion_is_not_a_reader_limit_failure() {
        let error = super::Interner::check_addition(
            u32::MAX as usize,
            0,
            0,
            u32::MAX as usize,
            u32::MAX as usize,
            true,
        )
        .expect_err("the representation cannot hold another atom");
        assert!(error.is_capacity_exceeded());
        assert_eq!(
            error.context(),
            Some("interner distinct-name limit exceeded")
        );
    }

    #[test]
    fn dec10_short_cache_distinguishes_zero_padded_names_on_every_hit_path() {
        let mut interner = super::Interner::new();
        interner.enable_short_cache();
        let mut expected = Vec::new();
        for name in ["a", "a\0", "a\0\0", "\0", "\0\0", "\0\0\0"] {
            let atom = interner.try_intern(name).expect("short names fit");
            assert_eq!(interner.resolve(atom), name);
            for &(previous, previous_atom) in &expected {
                assert_ne!(atom, previous_atom);
                assert_eq!(interner.get(previous), Some(previous_atom));
            }
            expected.push((name, atom));
        }
        for _ in 0..3 {
            for &(name, atom) in &expected {
                assert_eq!(interner.get(name), Some(atom));
                assert_eq!(interner.try_intern(name).expect("repeat names fit"), atom);
            }
        }
        for index in 0..512 {
            let name = format!("key{index}");
            let atom = interner.try_intern(&name).expect("cache replacement fits");
            assert_eq!(interner.get(&name), Some(atom));
            assert_eq!(interner.resolve(atom), name);
        }
    }

    #[test]
    fn dec10_two_way_cache_checks_length_and_key_in_the_same_slot() {
        let (first, second) = colliding_pair();
        let padded_first = format!("{first}\0");
        let padded_second = format!("{second}\0");
        let names = [
            first.as_str(),
            padded_first.as_str(),
            second.as_str(),
            padded_second.as_str(),
        ];
        let mut interner = super::Interner::new();
        interner.enable_short_cache();
        for &a in &names {
            for &b in &names {
                for &c in &names {
                    for name in [a, b, c, a] {
                        let atom = interner.try_intern(name).expect("a short name fits");
                        assert_eq!(interner.resolve(atom), name);
                        assert_eq!(interner.get(name), Some(atom));
                    }
                }
            }
        }
    }

    #[test]
    fn dec10_cloned_interner_preserves_reader_byte_limits_and_error_categories() {
        let mut original = super::Interner::new();
        original.set_name_limits(100, 1);
        let mut cloned = original.clone();
        let error = cloned
            .try_intern("too-long")
            .expect_err("cloning must not relax reader-supplied byte limits");
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert_eq!(error.context(), Some(super::DISTINCT_NAME_BYTE_LIMIT));
        assert_eq!(original.len(), cloned.len());
        assert!(cloned.get("too-long").is_none());
    }

    #[test]
    fn dec10_complete_atom_translation_can_be_extended_without_new_source_names() {
        let mut source = super::Interner::new();
        let expected = source.intern("source-name");
        let mut target = super::Interner::new();
        let mut translations = target.merge_atoms(&source).expect("source names fit");
        let before = translations.clone();
        target
            .extend_atom_translations(&source, &mut translations)
            .expect("an already complete translation is a no-op");
        assert_eq!(translations, before);
        assert_eq!(
            target.resolve(translations[expected.index() as usize]),
            "source-name"
        );
    }

    #[test]
    fn dec10_late_translation_capacity_failure_preserves_the_entire_prefix() {
        let mut source = super::Interner::new();
        source.intern("first");
        let mut target = super::Interner::new();
        let mut translations = target.merge_atoms(&source).expect("initial names fit");
        source.intern("second");
        source.intern("third");
        target.set_capacity_limits(target.len() + 1, target.stored_bytes() + 100);
        let before = translations.clone();
        let count = target.len();
        target
            .extend_atom_translations(&source, &mut translations)
            .expect_err("both missing names must be admitted before either is inserted");
        assert_eq!(translations, before);
        assert_eq!(target.len(), count);
        assert!(target.get("second").is_none());
        assert!(target.get("third").is_none());
    }

    #[test]
    fn dec10_large_batch_preflight_charges_names_after_filtering_empty_builtins() {
        let interner = super::Interner::new();
        let names = iter::repeat_n("", 8).chain(["new-long-name"]);
        let error = interner
            .check_capacity_with_limits(names, interner.len() + 1, interner.stored_bytes() + 1)
            .expect_err("the post-filter name still consumes its full UTF-8 byte length");
        assert!(error.is_capacity_exceeded());
        assert_eq!(
            error.context(),
            Some("interner stored UTF-8 byte limit exceeded")
        );
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn dec10_slice_preflight_does_not_spend_an_extra_name_slot_when_bytes_fit() {
        let mut interner = super::Interner::new();
        interner.set_capacity_limits(interner.len() + 1, interner.stored_bytes() + 100);
        let error = interner
            .check_capacity_of(&["first-new-name", "second-new-name"])
            .expect_err("two distinct names cannot occupy one remaining slot");
        assert_eq!(
            error.context(),
            Some("interner distinct-name limit exceeded")
        );
        assert!(interner.get("first-new-name").is_none());
        assert!(interner.get("second-new-name").is_none());
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn dec10_wide_capacity_requests_preserve_the_full_representable_limit() {
        let mut interner = super::Interner::new();
        interner.set_capacity_limits(usize::MAX, usize::MAX);
        interner
            .check_capacity_with_limits(["new-name"], u32::MAX as usize, u32::MAX as usize)
            .expect("a small name fits the saturated representation limits");
        assert_eq!(
            interner.capacity_limits(),
            (u32::MAX as usize, u32::MAX as usize)
        );
    }

    #[test]
    fn interrupted_campaign_dense_translation_extensions_keep_the_first_new_atom() {
        let mut source = super::Interner::new();
        let mut target = super::Interner::new();
        let first = source.intern("first");
        let mut translations = target
            .merge_atoms(&source)
            .expect("campaign fixture must succeed");
        assert_eq!(
            target.resolve(translations[first.index() as usize]),
            "first"
        );
        let second = source.intern("second");
        target
            .extend_atom_translations(&source, &mut translations)
            .expect("campaign fixture must succeed");
        assert_eq!(translations.len(), source.len());
        assert_eq!(
            target.resolve(translations[second.index() as usize]),
            "second"
        );
        assert_eq!(super::clamp_to_u32(u32::MAX as usize), u32::MAX);
    }

    #[test]
    fn interrupted_campaign_cached_names_preserve_zero_bytes_and_full_keys() {
        let mut interner = super::Interner::new();
        let zero = interner.intern("\0");
        let a = interner.intern("a");
        let b = interner.intern("b");
        interner.enable_short_cache();
        for (text, expected) in [("\0", zero), ("a", a), ("b", b)] {
            assert_eq!(interner.get(text), Some(expected));
        }
        assert_eq!(interner.get("c"), None);
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn interrupted_campaign_batch_capacity_counts_only_new_names_at_exact_limits() {
        let mut interner = super::Interner::new();
        let existing = interner.intern("existing");
        let count = interner.len();
        let bytes = interner.stored_bytes();
        interner.set_capacity_limits(count + 1, bytes + 3);
        interner
            .check_capacity_of(&[])
            .expect("an empty batch uses no name capacity");
        interner
            .check_capacity_of(&["existing", "abc", "abc"])
            .expect("duplicate batch names are charged once");
        assert!(interner.check_capacity_of(&["abc", "d"]).is_err());
        assert!(interner.check_capacity_of(&["abcd"]).is_err());
        assert_eq!(interner.get("existing"), Some(existing));
    }

    #[test]
    fn interrupted_campaign_exact_name_and_byte_capacity_boundaries() {
        let mut interner = super::Interner::new();
        let count = interner.len();
        let bytes = interner.stored_bytes();
        interner.set_name_limits(1, 3);
        assert_eq!(
            interner
                .try_intern("abc")
                .map(|atom| interner.resolve(atom)),
            Ok("abc")
        );
        assert_eq!(interner.len(), count + 1);
        assert_eq!(interner.stored_bytes(), bytes + 3);
        for from_options in [false, true] {
            assert_eq!(
                super::Interner::check_addition(5, 7, 3, 6, 10, from_options),
                Ok((6, 10))
            );
            let count_error = super::Interner::check_addition(6, 7, 3, 6, 10, from_options)
                .expect_err("no name slot remains");
            let byte_error = super::Interner::check_addition(5, 8, 3, 6, 10, from_options)
                .expect_err("only two bytes remain");
            assert_eq!(
                count_error.context(),
                Some(if from_options {
                    super::DISTINCT_NAME_LIMIT
                } else {
                    "interner distinct-name limit exceeded"
                })
            );
            assert_eq!(
                byte_error.context(),
                Some(if from_options {
                    super::DISTINCT_NAME_BYTE_LIMIT
                } else {
                    "interner stored UTF-8 byte limit exceeded"
                })
            );
            super::Interner::check_addition(5, 7, 3, 6, 10, from_options)
                .expect("campaign fixture must succeed");
        }
        let mut interner = super::Interner::new();
        interner.set_capacity_limits(interner.len() + 1, interner.stored_bytes() + 2);
        assert!(interner.check_capacity(["abc"]).is_err());
        interner
            .try_intern("ab")
            .expect("campaign fixture must succeed");
        assert!(interner.check_capacity(["abc"]).is_err());
    }

    #[test]
    fn interrupted_campaign_clearing_limits_repeatedly_preserves_later_capacity_limits() {
        let mut interner = super::Interner::new();
        interner.set_name_limits(0, 0);
        interner.clear_name_limits();
        assert!(!interner.limits_from_options);
        interner.set_capacity_limits(interner.len(), interner.stored_bytes());
        interner.clear_name_limits();
        assert!(
            interner
                .try_intern("new")
                .expect_err("capacity limit is not an option limit")
                .is_capacity_exceeded()
        );
    }

    #[test]
    fn interrupted_campaign_sorted_atoms_include_every_dynamic_name_once() {
        let mut live = super::Live::new();
        let source = ["abcdefgh-z", "z", "abcdefgh-a", "a", "abcdefgh-m", "é"];
        for name in source {
            live.intern(name);
        }
        let ordered = super::names_in_order(&live);
        let resolved: Vec<_> = ordered.into_iter().map(|atom| live.resolve(atom)).collect();
        assert_eq!(
            resolved,
            ["a", "abcdefgh-a", "abcdefgh-m", "abcdefgh-z", "z", "é"]
        );
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn campaign_uncached_byte_boundary_preserves_capacity_error_classification() {
        let bytes = hint::black_box(u32::MAX as usize);
        let added_bytes = hint::black_box("z".len());
        assert!(
            bytes
                .checked_add(added_bytes)
                .is_some_and(|total| total > bytes)
        );
        let error = super::Interner::check_addition(
            super::BUILTIN_NAMES.len(),
            bytes,
            added_bytes,
            u32::MAX as usize,
            bytes,
            true,
        )
        .expect_err("one additional byte must exceed the interner representation limit");
        assert!(error.is_capacity_exceeded());
        assert_eq!(
            error.context(),
            Some("interner stored UTF-8 byte limit exceeded")
        );
    }

    #[test]
    fn campaign_byte_limit_error_keeps_priority_when_one_name_slot_remains() {
        let mut interner = super::Interner::new();
        interner.set_name_limits(1, 1);
        let error = interner
            .try_intern("overflow")
            .expect_err("the byte limit must reject this new name");
        assert_eq!(error.context(), Some(super::DISTINCT_NAME_BYTE_LIMIT));
        assert_eq!(interner.len(), super::BUILTIN_NAMES.len());
        assert_eq!(interner.stored_bytes(), super::BUILTIN_BYTES);
    }
    use super::*;
    use alloc::format;
    use alloc::string::{String, ToString};
    use core::array::from_fn;

    fn contents(interner: &Interner) -> Vec<String> {
        (0..interner.len())
            .map(|index| {
                interner
                    .resolve(Atom::from_index(
                        u32::try_from(index).expect("small test index"),
                    ))
                    .to_string()
            })
            .collect()
    }

    #[cfg(all(
        exemel_seeded_hash,
        any(
            feature = "readonly-dom",
            all(feature = "xinclude", feature = "readwrite-dom")
        )
    ))]
    #[test]
    fn imported_lookup_compaction_preserves_dense_atoms_at_the_shrink_boundary() {
        let mut imported = Interner::for_atom_imports();
        let mut reference = Interner::new();
        let names: Vec<_> = (0..33).map(|index| format!("name-{index}")).collect();
        for name in &names {
            assert_eq!(
                imported
                    .try_import_unique(name)
                    .expect("unique import fits"),
                reference
                    .try_import_unique(name)
                    .expect("live insertion fits")
            );
        }
        assert!(!imported.is_frozen());
        assert!(format!("{imported:?}").contains("frozen: false"));
        assert_eq!(
            imported.try_intern(&names[0]).expect("existing import"),
            reference.get(&names[0]).expect("reference atom")
        );
        imported.freeze();
        assert!(imported.is_frozen());
        assert!(format!("{imported:?}").contains("frozen: true"));
        assert_eq!(contents(&imported), contents(&reference));
        for name in &names {
            assert_eq!(imported.get(name), reference.get(name));
        }
        assert_eq!(imported.get("missing"), None);
    }

    #[cfg(all(
        exemel_seeded_hash,
        any(
            feature = "readonly-dom",
            all(feature = "xinclude", feature = "readwrite-dom")
        )
    ))]
    #[test]
    fn unique_imports_preserve_atoms_capacity_and_frozen_lookup() {
        let mut imported = Interner::for_atom_imports();
        let mut reference = Interner::new();
        let names = [
            "short",
            "abcdefgh-shared-a",
            "abcdefgh-shared-b",
            "embedded\0name",
            "abcdefghijklmnopqrstuvwx",
            "abcdefghijklmnopqrstuvwxy",
            "é-世界",
        ];
        for name in names {
            assert_eq!(
                imported
                    .try_import_unique(name)
                    .expect("unique import fits"),
                reference.intern(name)
            );
        }
        let expected = contents(&reference);
        assert_eq!(contents(&imported), expected);
        let bytes = imported.stored_bytes();
        imported.set_capacity_limits(imported.len(), bytes);
        assert_eq!(
            imported.try_intern("short").expect("existing name fits"),
            reference.get("short").expect("reference contains name")
        );
        assert!(
            imported
                .try_import_unique("new")
                .expect_err("new name exceeds capacity")
                .is_capacity_exceeded()
        );
        assert_eq!(contents(&imported), expected);
        assert_eq!(imported.stored_bytes(), bytes);
        imported.freeze();
        imported.freeze();
        for name in names {
            assert_eq!(imported.get(name), reference.get(name));
        }
        assert_eq!(imported.get("abcdefgh-shared-c"), None);
        assert_eq!(contents(&imported.clone()), expected);
    }

    #[cfg(all(
        exemel_seeded_hash,
        any(
            feature = "readonly-dom",
            all(feature = "xinclude", feature = "readwrite-dom")
        )
    ))]
    #[test]
    fn unique_imports_extend_a_lookup_index_without_duplicating_names() {
        let mut imported = Interner::for_atom_imports();
        let first = imported
            .try_import_unique("first")
            .expect("unique import fits");
        let second = imported.intern("second");
        let mut expected = Vec::new();
        for index in 0..160 {
            let name = format!("imported-{index}");
            let atom = imported
                .try_import_unique(&name)
                .expect("unique import fits");
            expected.push((name, atom));
            assert_eq!(imported.intern("second"), second);
        }
        assert_eq!(imported.intern("first"), first);
        assert_eq!(imported.intern("second"), second);
        imported.freeze();
        for (name, atom) in expected {
            assert_eq!(imported.get(&name), Some(atom));
            assert_eq!(imported.resolve(atom), name);
        }
    }

    #[cfg(any(
        feature = "readonly-dom",
        all(feature = "xinclude", feature = "readwrite-dom")
    ))]
    #[test]
    fn atom_imports_preserve_dense_names_and_capacity_across_lazy_caching() {
        let mut interner = Interner::for_atom_imports();
        let before = interner.len();
        let first = interner.intern("é");
        let second = interner.intern("abcdefgh-long");
        for _ in 0..3 {
            assert_eq!(interner.intern("é"), first);
            assert_eq!(interner.intern("abcdefgh-long"), second);
            assert_eq!(interner.intern("xml"), Atom::XML);
        }
        assert_eq!(interner.len(), before + 2);
        let expected = contents(&interner);
        let bytes = interner.stored_bytes();
        interner.set_capacity_limits(interner.len(), bytes);
        assert_eq!(interner.try_intern("é").expect("existing name fits"), first);
        assert!(
            interner
                .try_intern("new")
                .expect_err("new name exceeds capacity")
                .is_capacity_exceeded()
        );
        assert_eq!(contents(&interner), expected);
        assert_eq!(interner.stored_bytes(), bytes);
        interner.freeze();
        interner.freeze();
        assert_eq!(contents(&interner), expected);
        assert_eq!(interner.len(), before + 2);
        assert_eq!(interner.get("é"), Some(first));
        assert_eq!(interner.get("abcdefgh-long"), Some(second));
        assert_eq!(interner.get("new"), None);
        let cloned = interner.clone();
        assert_eq!(contents(&cloned), expected);
        assert_eq!(cloned.stored_bytes(), bytes);
    }

    #[cfg(any(
        feature = "readonly-dom",
        all(feature = "xinclude", feature = "readwrite-dom")
    ))]
    #[test]
    #[should_panic(expected = "cannot intern into a frozen interner")]
    fn atom_imports_reject_mutation_after_freezing() {
        let mut interner = Interner::for_atom_imports();
        interner.intern("name");
        interner.freeze();
        interner.intern("name");
    }

    #[test]
    fn capacity_atom_translations_preserve_prefix_and_dense_source_order() {
        let mut source = Interner::new();
        let _ = source.intern("shared");
        let mut target = Interner::new();
        let _ = target.intern("target-only");
        let shared = target.intern("shared");
        let before = contents(&target);
        target
            .check_merge_capacity(&source)
            .expect("the merge fits");
        assert_eq!(contents(&target), before);
        let mut translations = target.merge_atoms(&source).expect("initial merge fits");
        let prefix = translations.clone();
        let new_source = source.intern("source-only");
        let bytes = target.stored_bytes();
        target
            .extend_atom_translations(&source, &mut translations)
            .expect("the suffix fits");
        assert_eq!(&translations[..prefix.len()], prefix.as_slice());
        assert_eq!(translations.len(), source.len());
        assert_eq!(translations[5], shared);
        assert_eq!(target.stored_bytes(), bytes + "source-only".len());
        assert_eq!(
            target.resolve(translations[new_source.index() as usize]),
            "source-only"
        );
        for (index, &translated) in translations.iter().enumerate() {
            let original = Atom::from_index(u32::try_from(index).expect("small test index"));
            assert_eq!(target.resolve(translated), source.resolve(original));
        }
        let complete = translations.clone();
        let bytes = target.stored_bytes();
        source.freeze();
        target
            .extend_atom_translations(&source, &mut translations)
            .expect("an empty suffix needs no capacity");
        assert_eq!(translations, complete);
        assert_eq!(target.stored_bytes(), bytes);
    }

    #[test]
    fn capacity_atom_translation_failure_is_atomic_for_the_entire_suffix() {
        let mut source = Interner::new();
        let mut target = Interner::new();
        let mut translations = target.merge_atoms(&source).expect("known names fit");
        let _ = source.intern("x");
        let _ = source.intern("yyy");
        let bytes = target.stored_bytes();
        target.set_capacity_limits(usize::MAX, bytes + 1);
        let before = contents(&target);
        let prefix = translations.clone();
        let capacity = translations.capacity();
        assert!(
            target
                .check_merge_capacity(&source)
                .expect_err("the entire source exceeds byte capacity")
                .is_capacity_exceeded()
        );
        assert_eq!(contents(&target), before);
        assert!(
            target
                .extend_atom_translations(&source, &mut translations)
                .expect_err("the complete suffix exceeds byte capacity")
                .is_capacity_exceeded()
        );
        assert_eq!(translations, prefix);
        assert_eq!(translations.capacity(), capacity);
        assert_eq!(contents(&target), before);
        assert_eq!(target.stored_bytes(), bytes);
        assert!(
            target
                .merge_atoms(&source)
                .expect_err("merging also preflights the whole source")
                .is_capacity_exceeded()
        );
        assert_eq!(contents(&target), before);
        assert_eq!(target.stored_bytes(), bytes);
    }

    #[test]
    fn capacity_large_batches_keep_exact_duplicate_and_existing_name_limits() {
        let interner = Interner::new();
        let count = interner.len();
        let bytes = interner.stored_bytes();
        let existing = iter::repeat_n("xml", 32);
        interner
            .check_capacity_with_limits(existing.clone(), count, bytes)
            .expect("existing names fit without extra capacity");
        let names = || existing.clone().chain(iter::repeat_n("new", 32));
        interner
            .check_capacity_with_limits(names(), count + 1, bytes + 3)
            .expect("duplicates occupy one new name");
        for (max_names, max_bytes) in [(count, bytes + 3), (count + 1, bytes + 2)] {
            assert!(
                interner
                    .check_capacity_with_limits(names(), max_names, max_bytes)
                    .expect_err("the exact name or byte boundary must hold")
                    .is_capacity_exceeded()
            );
        }
        assert_eq!(interner.len(), count);
        assert_eq!(interner.stored_bytes(), bytes);
    }

    #[test]
    fn capacity_batch_counts_only_distinct_new_names() {
        let interner = Interner::new();
        let count = interner.len();
        let bytes = interner.stored_bytes();
        let names = ["xml", "", "é", "é", XML_NS_URI, "猫", "猫", "xmlns"];

        interner
            .check_capacity_with_limits(names, count + 2, bytes + 5)
            .expect("two new names occupy five UTF-8 bytes");
        for (max_names, max_bytes) in [(count + 1, bytes + 5), (count + 2, bytes + 4)] {
            let before = contents(&interner);
            let error = interner
                .check_capacity_with_limits(names, max_names, max_bytes)
                .expect_err("one unit beyond capacity");
            assert!(error.is_capacity_exceeded());
            assert_eq!(error.position(), Position::START);
            assert!(error.context().is_some());
            assert_eq!(contents(&interner), before);
            assert_eq!(interner.stored_bytes(), bytes);
        }
        interner
            .check_capacity_with_limits(["xml", "", XML_NS_URI, "xml"], count, bytes)
            .expect("existing names need no capacity");
        interner
            .check_capacity_with_limits([], count, bytes)
            .expect("an empty batch needs no capacity");
        interner
            .check_capacity(["é", "é"])
            .expect("public preflight uses representation limits");
    }

    #[test]
    fn capacity_injected_limits_allow_existing_names_at_current_usage() {
        let mut interner = Interner::new();
        let count = interner.len();
        let bytes = interner.stored_bytes();
        interner.set_capacity_limits(count, bytes);
        let mut cloned = interner.clone();
        for table in [&mut interner, &mut cloned] {
            table
                .check_capacity(["", "xml", XML_NS_URI, "xml"])
                .expect("all seed names remain available at capacity");
            assert_eq!(
                table.try_intern("xml").expect("existing name fits"),
                Atom::XML
            );
            assert_eq!(table.intern("xmlns"), Atom::XMLNS);
            assert!(
                table
                    .check_capacity(["new"])
                    .expect_err("batch checks use injected limits")
                    .is_capacity_exceeded()
            );
            assert!(
                table
                    .try_intern("new")
                    .expect_err("checked insertion uses injected limits")
                    .is_capacity_exceeded()
            );
            assert_eq!(table.len(), count);
            assert_eq!(table.stored_bytes(), bytes);
        }
        interner.freeze();
        interner
            .check_capacity(["xml"])
            .expect("frozen lookup retains the injected limits");
        assert!(
            interner
                .clone()
                .try_intern("new")
                .expect_err("cloning a frozen table retains the injected limits")
                .is_capacity_exceeded()
        );
    }

    #[test]
    fn capacity_checked_insertion_reaches_both_exact_boundaries() {
        let mut interner = Interner::new();
        let count = interner.len();
        let bytes = interner.stored_bytes();
        let atom = interner
            .try_intern_with_limits("é", count + 1, bytes + 2)
            .expect("the exact limits are inclusive");
        assert_eq!(interner.len(), count + 1);
        assert_eq!(interner.stored_bytes(), bytes + 2);
        assert_eq!(interner.resolve(atom), "é");

        for (name, expected) in [
            ("é", atom),
            ("", Atom::EMPTY),
            ("xml", Atom::XML),
            (XML_NS_URI, Atom::XML_NS_URI),
        ] {
            assert_eq!(
                interner
                    .try_intern_with_limits(name, count + 1, bytes + 2)
                    .expect("cached and uncached existing names fit at capacity"),
                expected
            );
        }
        assert_eq!(interner.stored_bytes(), bytes + 2);
    }

    #[test]
    fn capacity_failed_insertion_preserves_names_bytes_and_cache() {
        let mut interner = Interner::new();
        let count = interner.len();
        let bytes = interner.stored_bytes();
        let before = contents(&interner);
        let cache_before = format!("{:?}", interner.cache);
        for name in ["é", "a-name-longer-than-the-cache"] {
            for (max_names, max_bytes) in
                [(count, usize::MAX), (usize::MAX, bytes + name.len() - 1)]
            {
                let error = interner
                    .try_intern_with_limits(name, max_names, max_bytes)
                    .expect_err("a new name cannot fit");
                assert!(error.is_capacity_exceeded());
                assert_eq!(error.position(), Position::START);
                assert!(error.context().is_some());
                assert_eq!(contents(&interner), before);
                assert_eq!(interner.stored_bytes(), bytes);
                assert_eq!(format!("{:?}", interner.cache), cache_before);
                assert_eq!(interner.get(name), None);
            }
        }
        let atom = interner
            .try_intern("later")
            .expect("failure leaves insertion usable");
        assert_eq!(atom.index() as usize, count);
        assert_eq!(interner.stored_bytes(), bytes + "later".len());
    }

    #[test]
    fn capacity_accounting_survives_clone_and_freeze() {
        let mut interner = Interner::new();
        let _ = interner.intern("é");
        let _ = interner.try_intern("long-uncached-name").expect("fits");
        for _ in 0..CACHE_ENABLE_REPEATS {
            let _ = interner.intern("é");
        }
        let expected = contents(&interner);
        let bytes: usize = expected.iter().map(String::len).sum();
        assert_eq!(interner.stored_bytes(), bytes);
        let live_clone = interner.clone();
        interner.freeze();
        interner.freeze();
        assert!(interner.cache.is_none());
        assert!(live_clone.cache.is_some());
        let frozen_clone = interner.clone();

        for table in [&interner, &live_clone, &frozen_clone] {
            assert_eq!(contents(table), expected);
            assert_eq!(table.stored_bytes(), bytes);
            table
                .check_capacity_with_limits(["é", "long-uncached-name"], table.len(), bytes)
                .expect("existing names fit after cloning or freezing");
            table
                .check_capacity_with_limits(["猫", "猫"], table.len() + 1, bytes + 3)
                .expect("new names are deduplicated after cloning or freezing");
            assert!(
                table
                    .check_capacity_with_limits(["猫"], table.len() + 1, bytes + 2)
                    .expect_err("stored bytes still count")
                    .is_capacity_exceeded()
            );
        }
        let mut cloned = frozen_clone;
        let _ = cloned
            .try_intern("猫")
            .expect("a frozen interner's clone is mutable");
        assert_eq!(cloned.stored_bytes(), bytes + 3);
    }

    #[test]
    fn capacity_arithmetic_rejects_overflow() {
        assert!(
            Interner::check_addition(usize::MAX, 0, 0, usize::MAX, usize::MAX, true)
                .expect_err("name count overflows")
                .is_capacity_exceeded()
        );
        assert!(
            Interner::check_addition(0, usize::MAX, 1, usize::MAX, usize::MAX, true)
                .expect_err("byte count overflows")
                .is_capacity_exceeded()
        );
    }

    #[test]
    #[should_panic(expected = "cannot intern into a frozen interner")]
    fn capacity_checked_interning_still_rejects_frozen_mutation() {
        let mut interner = Interner::new();
        interner.freeze();
        let _ = interner.try_intern("xml");
    }

    /// The set a short name maps to, mirroring [`Interner::intern`].
    fn set_of(name: &str) -> usize {
        cache_set(pack_short(name.as_bytes()))
    }

    /// Two short names that land in the same cache set, which is the situation the second way
    /// exists for. Searched rather than hard-coded so the pair survives a change to the mixer.
    fn colliding_pair() -> (String, String) {
        let mut first_by_set: [Option<String>; CACHE_SETS] = from_fn(|_| None);
        let mut i = 0_u32;
        loop {
            let candidate = format!("n{i}");
            let slot = &mut first_by_set[set_of(&candidate)];
            if let Some(first) = slot {
                return (first.clone(), candidate);
            }
            *slot = Some(candidate);
            i = i
                .checked_add(1)
                .expect("a collision exists within CACHE_SETS + 1 names");
        }
    }

    #[test]
    fn eager_short_cache_builds_on_the_second_repeat() {
        let mut interner = Interner::new().with_eager_short_cache();
        let a = interner.intern("a");
        let b = interner.intern("b");
        assert!(
            interner.cache.is_none(),
            "distinct names leave the cache off"
        );
        assert_eq!(interner.intern("a"), a);
        assert!(interner.cache.is_none(), "one repeat leaves the cache off");
        assert_eq!(interner.intern("b"), b);
        assert!(
            interner.cache.is_some(),
            "the second repeat builds the cache"
        );
        assert_eq!(interner.intern("a"), a);
    }

    /// A table enables its cache after a few repeated short names and seeds it with the most
    /// recent short names, newest first, so a second pass over a vocabulary hits.
    #[test]
    fn repeated_short_names_seed_the_cache_with_recent_names() {
        for count in [40, 600] {
            let mut interner = Interner::new();
            let names: Vec<String> = (0..count).map(|i| format!("s{i}")).collect();
            let mut entries = vec![
                ("xml".to_string(), Atom::XML),
                ("xmlns".to_string(), Atom::XMLNS),
            ];
            entries.extend(
                names
                    .iter()
                    .map(|name| (name.clone(), interner.intern(name))),
            );
            let _ = interner.intern("a-name-longer-than-the-cache");
            assert!(
                interner.cache.is_none(),
                "distinct names leave the cache off"
            );
            for _ in 1..CACHE_ENABLE_REPEATS {
                assert_eq!(interner.intern(&names[0]), entries[2].1);
            }
            assert!(
                interner.cache.is_none(),
                "too few repeats leave the cache off"
            );
            assert_eq!(interner.intern(&names[0]), entries[2].1);

            let cache = interner
                .cache
                .as_ref()
                .expect("a repeated short name enables the cache");
            let window = interner.len().saturating_sub(CACHE_SETS * CACHE_WAYS);
            let mut filled = [0_usize; CACHE_SETS];
            for (name, atom) in entries.iter().rev() {
                let set = set_of(name);
                if (atom.index() as usize) < window || filled[set] == CACHE_WAYS {
                    continue;
                }
                let slot = cache[set][filled[set]];
                assert_eq!(
                    (slot.key, usize::from(slot.len), slot.atom),
                    (pack_short(name.as_bytes()), name.len(), *atom)
                );
                filled[set] += 1;
            }
            let seeded = cache.iter().flatten().filter(|slot| slot.len != 0).count();
            assert_eq!(
                seeded,
                filled.iter().sum::<usize>(),
                "only recent short names are seeded"
            );
        }
    }

    /// Alternating two names that share a set must leave *both* cached. With a single way each
    /// evicts the other and every access misses, which is what made the cache do negative work on
    /// a document whose elements repeat a fixed set of attribute names.
    #[test]
    fn a_set_holds_two_names_at_once_instead_of_thrashing() {
        let (a, b) = colliding_pair();
        let set = set_of(&a);
        let mut interner = Interner::new();
        let atom_a = interner.intern(&a);
        let atom_b = interner.intern(&b);
        for _ in 0..8 {
            assert_eq!(interner.intern(&a), atom_a);
            assert_eq!(interner.intern(&b), atom_b);
        }
        let cached: Vec<Atom> = interner
            .cache
            .as_ref()
            .expect("a repeated short name enables the cache")[set]
            .iter()
            .filter(|slot| slot.len != 0)
            .map(|slot| slot.atom)
            .collect();
        assert!(
            cached.contains(&atom_a) && cached.contains(&atom_b),
            "both set-mates must stay cached, found {cached:?}"
        );
    }

    /// Promotion and eviction must never conflate two names that share a set, however they are
    /// interleaved, and a third name must displace only the colder of the two.
    #[test]
    fn set_mates_stay_distinct_under_every_interleaving() {
        let (a, b) = colliding_pair();
        let mut interner = Interner::new();
        let atom_a = interner.intern(&a);
        let atom_b = interner.intern(&b);
        assert_ne!(atom_a, atom_b);
        for pattern in [
            [0, 0, 1, 1, 0, 1],
            [0, 1, 0, 1, 0, 1],
            [1, 1, 1, 0, 0, 0],
            [1, 0, 0, 0, 1, 1],
        ] {
            for which in pattern {
                let (name, expected) = if which == 0 {
                    (&a, atom_a)
                } else {
                    (&b, atom_b)
                };
                assert_eq!(interner.intern(name), expected);
                assert_eq!(interner.resolve(expected).to_string(), *name);
            }
        }
        // A third short name evicts at most one way, so the most recently used set-mate survives.
        let _ = interner.intern(&a);
        let _ = interner.intern("zzz");
        assert_eq!(interner.intern(&a), atom_a);
        assert_eq!(interner.intern(&b), atom_b);
    }

    #[cfg(not(exemel_seeded_hash))]
    #[test]
    fn ordered_backend_preserves_lookup_when_frozen() {
        let mut interner = Interner::new();
        let atom = interner.intern("a-name-longer-than-the-cache");
        assert_eq!(interner.get("a-name-longer-than-the-cache"), Some(atom));
        assert_eq!(interner.get("not-interned"), None);

        interner.freeze();

        assert_eq!(interner.resolve(atom), "a-name-longer-than-the-cache");
        assert_eq!(interner.get("a-name-longer-than-the-cache"), Some(atom));
        assert_eq!(interner.get("not-interned"), None);
    }
}

#[cfg(test)]
mod interner_visibility_tests {
    use super::*;
    #[cfg(feature = "c14n")]
    use core::iter;
    use core::sync::atomic::Ordering;

    #[test]
    fn identity_exhaustion_never_reissues_an_identity() {
        let counter = AtomicUsize::new(usize::MAX - 1);
        assert_eq!(
            next_identity(&counter).map(NonZeroUsize::get),
            Some(usize::MAX - 1)
        );
        assert!(next_identity(&counter).is_none());
        assert!(next_identity(&counter).is_none());
        assert_eq!(counter.load(Ordering::Relaxed), usize::MAX);
    }

    #[cfg(feature = "c14n")]
    #[test]
    #[expect(clippy::unwrap_used, reason = "test code")]
    fn unidentified_canonicalization_sources_never_alias_live_or_frozen_tables() {
        use alloc::string::ToString;

        use crate::c14n::CanonicalizationEngine;
        use crate::model::{EventKind, XmlEvent};

        let memory = bytesbuf::mem::GlobalPool::new();
        for frozen in [false, true] {
            for root_opened in [false, true] {
                let mut source = Interner::new();
                let local = source.intern("root");
                let identity = source.identity();
                if frozen {
                    source.freeze();
                }
                assert_eq!(source.identity(), identity);
                let mut unknown = Interner::new();
                let other = unknown.intern("different");
                assert_eq!(local, other);
                unknown.identity = None;
                if frozen {
                    unknown.freeze();
                }
                let mut session = CanonicalizationEngine::builder()
                    .build()
                    .canonicalize_events(&memory);
                let document = XmlEvent::new(EventKind::StartDocument { declaration: None });
                assert_eq!(session.push(&document).unwrap().count(), 0);
                if root_opened {
                    let root = crate::XmlEvent::StartElement {
                        name: crate::QName::local(local),
                        expanded: crate::ExpandedName::new(None, local),
                        attributes: Vec::new(),
                        namespaces: Vec::new(),
                        empty: false,
                    };
                    for chunk in session.push(&XmlEvent::borrow_raw(&root, &source)).unwrap() {
                        drop(chunk.unwrap());
                    }
                }
                let event = if root_opened {
                    crate::XmlEvent::EndElement {
                        name: crate::QName::local(other),
                        expanded: crate::ExpandedName::new(None, other),
                    }
                } else {
                    crate::XmlEvent::StartElement {
                        name: crate::QName::local(other),
                        expanded: crate::ExpandedName::new(None, other),
                        attributes: Vec::new(),
                        namespaces: Vec::new(),
                        empty: false,
                    }
                };
                let event = XmlEvent::borrow_raw(&event, &unknown);
                let mut operation = session.push(&event).unwrap();
                let error = operation.next().unwrap().unwrap_err();
                assert_eq!(
                    error.kind(),
                    crate::c14n::CanonicalizerErrorKind::InvalidEvent
                );
                assert_eq!(
                    error.invalid_event_message(),
                    Some("event name source has no identity")
                );
                assert!(operation.next().is_none());
                drop(operation);
                assert_eq!(
                    session.push(&document).unwrap_err().to_string(),
                    error.to_string()
                );
                assert_eq!(
                    session
                        .push_many(iter::once(&document))
                        .unwrap_err()
                        .to_string(),
                    error.to_string()
                );
                assert_eq!(session.finish().unwrap_err().to_string(), error.to_string());
            }
        }
    }

    #[test]
    fn short_name_keys_match_zero_padded_bytes_at_every_length_and_lane() {
        assert_eq!(pack_short(&[]), 0);
        for len in 1..=8 {
            for lane in 0..len {
                for byte in 0..=u8::MAX {
                    let mut input = [0xA5; 8];
                    input[lane] = byte;
                    let input = &input[..len];
                    let expected = input
                        .iter()
                        .enumerate()
                        .fold(0_u64, |key, (i, &b)| key | (u64::from(b) << (i * 8)));
                    assert_eq!(
                        pack_short(input),
                        expected,
                        "length {len}, lane {lane}, byte {byte}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_frozen_interner_still_resolves_and_looks_up_by_name() {
        // Freezing drops the dedup hash map, so `get` falls back to a binary search over an index of
        // atoms sorted by name. It must stay exactly as accurate as the hash lookup it replaces,
        // including for the well-known atoms and for names that are prefixes of one another.
        let names = [
            "chapter",
            "chap",
            "chapters",
            "",
            "id",
            "http://example.com/ns",
            "\0",
            "\0\0",
            "chap\0",
            "chap\0ter",
            "abcdefgh",
            "abcdefgh\0",
            "abcdefgh-a",
            "abcdefgh-b",
            "abcdefgh-\u{e9}",
            "\u{e9}",
            "\u{732b}",
        ];
        let mut i = Interner::new();
        let atoms: Vec<Atom> = names.iter().map(|n| i.intern(n)).collect();
        let len_before = i.len();

        assert!(!i.is_frozen());
        i.freeze();
        assert!(i.is_frozen());
        assert_eq!(i.len(), len_before);
        assert!(!i.is_empty());

        for (name, atom) in names.iter().zip(&atoms) {
            assert_eq!(i.resolve(*atom), *name);
            assert_eq!(i.get(name), Some(*atom));
        }
        assert_eq!(i.get("missing"), None);
        assert_eq!(i.get("chapte"), None);
        assert_eq!(i.resolve(Atom::XML), "xml");
        assert_eq!(i.get("xml"), Some(Atom::XML));
        assert_eq!(i.get(XML_NS_URI), Some(Atom::XML_NS_URI));
    }

    #[test]
    fn freezing_twice_is_a_no_op() {
        let mut i = Interner::new();
        let a = i.intern("chapter");
        i.freeze();
        i.freeze();
        assert_eq!(i.resolve(a), "chapter");
        assert_eq!(i.get("chapter"), Some(a));
    }

    #[test]
    #[should_panic(expected = "cannot intern into a frozen interner")]
    fn interning_into_a_frozen_interner_panics() {
        let mut i = Interner::new();
        i.freeze();
        // A short name, which would hit the short-name cache had freezing not cleared it.
        let _ = i.intern("xml");
    }

    #[test]
    fn clearing_name_limits_removes_only_option_limits() {
        let mut capacity = Interner::new();
        capacity.set_capacity_limits(capacity.len(), capacity.stored_bytes());
        capacity.clear_name_limits();
        assert!(
            capacity
                .try_intern("new")
                .expect_err("capacity limits stay after clearing name limits")
                .is_capacity_exceeded()
        );
        let mut options = Interner::new();
        options.set_name_limits(0, 0);
        assert_eq!(
            options
                .try_intern("new")
                .expect_err("a zero name limit rejects a new name")
                .category(),
            crate::ErrorCategory::ResourceLimit
        );
        options.clear_name_limits();
        let atom = options
            .try_intern("new")
            .expect("cleared name limits admit a new name");
        assert_eq!(options.resolve(atom), "new");
    }
}
