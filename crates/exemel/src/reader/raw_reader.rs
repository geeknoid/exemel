//! A raw, lazy XML tokenizer — the fast path.
//!
//! [`RawReader`] is the low-level counterpart to [`crate::stream::adapters::StringEventReader`]: it splits the input into
//! structural tokens ([`RawEvent`]) that borrow the input and are **unprocessed** — no attribute
//! parsing, no entity/character-reference expansion, no namespace resolution, and no line-ending
//! or attribute-value normalization. Attributes are exposed as a lazy [`RawAttrs`] iterator over
//! the raw start-tag bytes, so a caller that reads two of ten attributes pays for only two.
//!
//! This is the mechanism that lets callers who "materialize only what they need" go as fast as a
//! bare tokenizer while [`crate::stream::adapters::StringEventReader`] retains the full correctness guarantees for callers who
//! want them. It is well-formedness-light: it validates token *structure* (every construct is
//! terminated) but leaves semantic checks (name legality, entity declaredness, namespace scoping,
//! character legality) to the cooked reader.
//!
//! # Security
//!
//! `RawReader` applies **no [`ReaderOptions`](crate::stream::ReaderOptions) budget**. It has no
//! entity-expansion limit (it never expands entities), no nesting-depth limit, no attribute-count
//! limit and no document-size limit — those live on [`crate::stream::adapters::StringEventReader`]'s parser, which `RawReader`
//! deliberately does not use. A caller that builds a recursive structure from `RawEvent`s on
//! untrusted input must therefore impose its own depth cap, or it can be driven to a stack
//! overflow by an adversarially nested document. Use [`crate::stream::adapters::StringEventReader`] for untrusted input unless
//! you are supplying those bounds yourself.

use crate::chars::decode_numeric_char_ref;
use crate::decode_predefined_entity;
use crate::reader::helpers::{add, advance};
use crate::reader::scan;
use crate::{Error, Position, Result};
#[cfg(exemel_seeded_hash)]
use ahash::RandomState;
use alloc::borrow::Cow;
#[cfg(any(test, not(exemel_seeded_hash)))]
use alloc::collections::BTreeSet;
use alloc::string::String;
#[cfg(exemel_seeded_hash)]
use core::hash::{BuildHasherDefault, Hasher};
use core::iter::FusedIterator;
#[cfg(exemel_seeded_hash)]
use core::mem;
#[cfg(exemel_seeded_hash)]
use hashbrown::HashSet;
use smallvec::SmallVec;

/// Up to 16 attributes are checked for duplicates by linear comparison, which beats hashing
/// for typical elements. Past that, a hash set keeps wide elements from costing O(n²).
const LINEAR_DUPLICATE_CHECK_LIMIT: usize = 16;

#[inline]
fn trim_raw(s: &str) -> &str {
    let bytes = s.as_bytes();
    let solid = |b: &u8| b.is_ascii() && !b.is_ascii_whitespace();
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Declining the solid-ASCII shortcut reaches trim_ascii, which removes nothing from those already-solid edges. Campaign: 799a2796593c.")]
    bytes.first().is_some_and(solid) && bytes.last().is_some_and(solid) {
        return s;
    }
    // A start tag's attribute region usually opens with exactly one space.
    if let [b' ', second, ..] = bytes
        && solid(second)
        && bytes.last().is_some_and(solid)
    {
        return &s[1..];
    }
    let ascii = s.trim_ascii();
    if ascii.as_bytes().first().is_some_and(|b| !b.is_ascii())
        || ascii.as_bytes().last().is_some_and(|b| !b.is_ascii())
    {
        s.trim()
    } else {
        ascii
    }
}

#[inline]
fn trim_raw_start(s: &str) -> &str {
    let ascii = s.trim_ascii_start();
    if ascii.as_bytes().first().is_some_and(|b| !b.is_ascii()) {
        ascii.trim_start()
    } else {
        ascii
    }
}

/// A raw, unprocessed XML token produced by [`RawReader`]. All string payloads borrow the input.
///
/// The [`RawReader`] example selects a start event and inspects its lazy attributes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RawEvent<'a> {
    /// A start tag `<name ...>` or empty-element tag `<name .../>`.
    StartElement {
        /// The element's raw (lexical) name.
        name: &'a str,
        /// The raw attribute region (between the name and the closing `>`/`/>`), parsed lazily.
        attrs: RawAttrs<'a>,
        /// Whether this was an empty-element tag (`<a/>`).
        empty: bool,
    },
    /// An end tag `</name>`.
    EndElement {
        /// The element's raw (lexical) name.
        name: &'a str,
    },
    /// Character data between tags (raw; entities and CRLF are *not* processed).
    Text(&'a str),
    /// The content of a `<![CDATA[ ... ]]>` section.
    CData(&'a str),
    /// The content of a `<!-- ... -->` comment.
    Comment(&'a str),
    /// A processing instruction `<?target data?>`.
    ProcessingInstruction {
        /// The PI target.
        target: &'a str,
        /// The PI data (may be empty).
        data: &'a str,
    },
    /// An XML or text declaration `<?xml ...?>` (its raw inner text).
    Declaration(&'a str),
    /// A `<!DOCTYPE ...>` declaration (its raw inner text, including any internal subset).
    Doctype(&'a str),
}

/// The outcome of a single resumable tokenizer step ([`RawReader::next_step`]).
///
/// Unlike the infallible-on-complete-input [`Iterator`] impl, this distinguishes a *truncated*
/// token (more input might complete it) from a genuine structural error, so the same reader can
/// drive a streaming (incrementally-fed) parser: on [`RawStep::NeedMore`] the cursor is left
/// unmoved and the caller retries the identical position once more bytes are available.
///
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum RawStep<'a> {
    /// A complete raw token was produced; the cursor has advanced past it.
    Event(RawEvent<'a>),
    /// Clean end of input at a token boundary.
    Eof,
    /// The available input ends in the middle of a token (or a text run that could still grow).
    /// Only returned when `complete` is `false`; the cursor is unchanged.
    NeedMore,
    /// A structural error (e.g. an unterminated construct with `complete` input).
    Error(Error),
}

/// A lazy iterator over the attributes in a start tag's raw region. Yields [`RawAttr`]s without
/// unescaping values or resolving namespaces.
///
/// The [`RawAttr`] example shows how to decode a value only when needed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct RawAttrs<'a> {
    rest: &'a str,
}

/// A single raw attribute: a name and its raw (un-unescaped, un-normalized) value.
///
/// Unlike a cooked reader, the raw tokenizer defers entity decoding until requested:
///
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct RawAttr<'a> {
    /// The raw (lexical) attribute name.
    pub(crate) name: &'a str,
    /// The raw attribute value (contents between the quotes, not unescaped or normalized).
    pub(crate) value: &'a str,
}

impl<'a> RawAttr<'a> {
    /// Decode predefined XML entities and numeric character references in this value.
    ///
    /// Returns the borrowed input when no reference is present. DTD-defined entities are not
    /// available on the raw path; use [`crate::stream::adapters::StringEventReader`] when those must be resolved.
    ///
    /// # Errors
    /// Returns [`Error::invalid_entity_reference`] for an unterminated, unknown, malformed, or
    /// XML 1.0-illegal reference.
    pub(super) fn unescape_value(self) -> Result<Cow<'a, str>> {
        let raw = self.value;
        let bytes = raw.as_bytes();
        let Some(first_amp) = scan::find_byte(b'&', bytes) else {
            return Ok(Cow::Borrowed(raw));
        };

        let mut decoded = String::with_capacity(raw.len());
        decoded.push_str(&raw[..first_amp]);
        let mut cursor = first_amp;
        loop {
            let entity_start = cursor + 1;
            let Some(end_rel) = scan::find_byte(b';', &bytes[entity_start..]) else {
                return Err(invalid_entity_reference());
            };
            let entity_end = entity_start + end_rel;
            let entity = &raw[entity_start..entity_end];
            if let Some(ch) = decode_predefined_entity(entity) {
                decoded.push(ch);
            } else if let Some(body) = entity.strip_prefix('#') {
                let Some(ch) = decode_numeric_char_ref(body, false) else {
                    return Err(invalid_entity_reference());
                };
                decoded.push(ch);
            } else {
                return Err(invalid_entity_reference());
            }
            // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
            cursor = entity_end + 1;
            let Some(next_rel) = scan::find_byte(b'&', &bytes[cursor..]) else {
                decoded.push_str(&raw[cursor..]);
                return Ok(Cow::Owned(decoded));
            };
            let next_amp = cursor + next_rel;
            decoded.push_str(&raw[cursor..next_amp]);
            cursor = next_amp;
        }
    }
}

impl<'a> RawAttrs<'a> {
    /// The raw attribute text, exactly as it appeared in the start tag.
    #[must_use]
    pub(crate) fn as_raw(self) -> &'a str {
        self.rest
    }

    /// Find the first attribute with raw name `name`, parsing only up to the match.
    #[must_use]
    pub(crate) fn get(self, name: impl AsRef<str>) -> Option<&'a str> {
        let name = name.as_ref();
        self.into_iter().find(|a| a.name == name).map(|a| a.value)
    }

    /// Iterate over raw attributes while rejecting duplicate lexical names.
    ///
    /// The common small-tag path performs no allocation. Larger tags switch to a
    /// HashDoS-resistant set so checking remains linear on untrusted input.
    #[must_use]
    pub(crate) fn checked(self) -> CheckedRawAttrs<'a> {
        CheckedRawAttrs {
            #[cfg(exemel_seeded_hash)]
            source: self.rest,
            inner: self.into_iter(),
            linear_names: SmallVec::new(),
            linear_fingerprints: [
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:5c0ae012073c Only initialized fingerprint entries are zipped with linear_names. The extra inclusive entry is in bounds because count is below sixteen, and zip ignores that uninitialized suffix; its initial value is unused.")]
            0; LINEAR_DUPLICATE_CHECK_LIMIT],
            #[cfg(exemel_seeded_hash)]
            hash_builder: RandomState::new(),
            #[cfg(exemel_seeded_hash)]
            indexed_hashes: None,
            #[cfg(any(test, not(exemel_seeded_hash)))]
            indexed_names:
                // #[gamma::skip(option.none_to_some, tag = "equivalent", reason = "An initially empty ordered set simply starts the same complete-name duplicate index early; every checked name is still inserted and compared. The seeded production algorithm never reads this fallback field.")]
                None,
        }
    }
}

impl<'a> IntoIterator for RawAttrs<'a> {
    type Item = RawAttr<'a>;
    type IntoIter = RawAttrsIter<'a>;
    fn into_iter(self) -> RawAttrsIter<'a> {
        RawAttrsIter { rest: self.rest }
    }
}

/// Iterator over [`RawAttrs`].
///
/// The [`RawAttr`] example iterates the raw attribute region and decodes one
/// value on demand.
#[derive(Clone, Debug)]
pub(crate) struct RawAttrsIter<'a> {
    rest: &'a str,
}

/// Iterator over raw attributes that rejects duplicate lexical names.
///
/// The raw tokenizer otherwise leaves attribute validation to its caller:
///
#[derive(Debug)]
pub(crate) struct CheckedRawAttrs<'a> {
    #[cfg(exemel_seeded_hash)]
    source: &'a str,
    inner: RawAttrsIter<'a>,
    linear_names: SmallVec<[&'a str; LINEAR_DUPLICATE_CHECK_LIMIT]>,
    linear_fingerprints: [u64; LINEAR_DUPLICATE_CHECK_LIMIT],
    #[cfg(exemel_seeded_hash)]
    hash_builder: RandomState,
    #[cfg(exemel_seeded_hash)]
    indexed_hashes: Option<HashSet<u64, BuildHasherDefault<IdentityHasher>>>,
    #[cfg(any(test, not(exemel_seeded_hash)))]
    indexed_names: Option<BTreeSet<&'a str>>,
}

impl<'a> Iterator for CheckedRawAttrs<'a> {
    type Item = Result<RawAttr<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        let attribute = self.inner.next()?;
        let duplicate = self.is_duplicate(attribute.name);
        if duplicate {
            Some(Err(
                Error::duplicate_attribute(Position::START).with_context(attribute.name)
            ))
        } else {
            Some(Ok(attribute))
        }
    }
}

impl<'a> CheckedRawAttrs<'a> {
    #[cfg(exemel_seeded_hash)]
    fn is_duplicate(&mut self, name: &'a str) -> bool {
        if let Some(hashes) = &mut self.indexed_hashes {
            let hash = self.hash_builder.hash_one(name);
            return Self::hash_duplicate(self.source, hashes, hash, name);
        }
        if let Some(duplicate) = self.linear_duplicate(name) {
            return duplicate;
        }

        // Every later attribute needs at least five bytes and real ones rarely use fewer than
        // eight, so this capacity holds the rest of the tag without rehashing.
        let expected = self.linear_names.len() + self.inner.rest.len() / 8;
        let mut hashes = HashSet::with_capacity_and_hasher(expected, BuildHasherDefault::default());
        hashes.extend(
            self.linear_names
                .iter()
                .map(|existing| self.hash_builder.hash_one(existing)),
        );
        self.linear_names.clear();
        let hash = self.hash_builder.hash_one(name);
        let duplicate = Self::hash_duplicate(self.source, &mut hashes, hash, name);
        self.indexed_hashes = Some(hashes);
        duplicate
    }

    #[cfg(exemel_seeded_hash)]
    #[inline]
    fn hash_duplicate(
        source: &str,
        hashes: &mut HashSet<u64, BuildHasherDefault<IdentityHasher>>,
        hash: u64,
        name: &str,
    ) -> bool {
        !hashes.insert(hash) && Self::has_previous_name_in(source, name)
    }

    /// Checks `name` against the names seen so far while there are few of them, comparing
    /// fingerprints before bytes. Returns `None` once the table is full and the caller must
    /// switch to an index.
    // #[gamma::skip(fn_value.none, tag = "equivalent", reason = "Declining the linear cache creates the full duplicate index on the first attribute and subsequently uses that same index for every attribute. Campaign: ed0b316c04f6.")]
    fn linear_duplicate(&mut self, name: &'a str) -> Option<bool> {
        let count = self.linear_names.len();
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:a690b480b1cc Declining the linear duplicate shortcut immediately builds the full seeded/ordered index from all prior names. On an already duplicated name the rebuilt index still detects that duplicate; early switching on the first name preserves every later lookup.")]
        // #[gamma::skip(cond.negate, tag = "equivalent", reason = "Dec10:a12d9579884f Declining the linear duplicate shortcut immediately builds the full seeded/ordered index from all prior names. On an already duplicated name the rebuilt index still detects that duplicate; early switching on the first name preserves every later lookup.")]
        // #[gamma::skip(relational.ge_to_le, tag = "equivalent", reason = "Dec10:d3554e7683b1 Declining the linear duplicate shortcut immediately builds the full seeded/ordered index from all prior names. On an already duplicated name the rebuilt index still detects that duplicate; early switching on the first name preserves every later lookup.")]
        count >= LINEAR_DUPLICATE_CHECK_LIMIT {
            return None;
        }
        let fingerprint =
        // #[gamma::skip(call.replace_with_default, tag = "equivalent", reason = "Dec10:1c3de7f7de5d Replacing the fingerprint call by zero consistently stores and compares zero for every name; removing the fingerprint prefilter still compares complete names. Neither changes duplicate detection.")]
        // #[gamma::skip(call_result.default, tag = "equivalent", reason = "Dec10:efd87b22e1dc Replacing the fingerprint call by zero consistently stores and compares zero for every name; removing the fingerprint prefilter still compares complete names. Neither changes duplicate detection.")]
        name_fingerprint(name);
        if self.linear_fingerprints[
        // #[gamma::skip(range.exclusive_to_inclusive, tag = "equivalent", reason = "Dec10:95ac22f340e5 Only initialized fingerprint entries are zipped with linear_names. The extra inclusive entry is in bounds because count is below sixteen, and zip ignores that uninitialized suffix; its initial value is unused.")]
        ..count]
            .iter()
            .zip(&self.linear_names)
            .any(|(&seen, &existing)|
            // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Dec10:9406659645d7 Replacing the fingerprint call by zero consistently stores and compares zero for every name; removing the fingerprint prefilter still compares complete names. Neither changes duplicate detection.")]
            seen == fingerprint && existing == name)
        {
            return
            // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Dec10:3b09894016c1 Declining the linear duplicate shortcut immediately builds the full seeded/ordered index from all prior names. On an already duplicated name the rebuilt index still detects that duplicate; early switching on the first name preserves every later lookup.")]
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Dec10:fcddb21178ad Declining the linear duplicate shortcut immediately builds the full seeded/ordered index from all prior names. On an already duplicated name the rebuilt index still detects that duplicate; early switching on the first name preserves every later lookup.")]
            Some(true);
        }
        self.linear_fingerprints[count] = fingerprint;
        self.linear_names.push(name);
        Some(false)
    }

    #[cfg(all(test, exemel_seeded_hash))]
    fn has_previous_name(&self, name: &str) -> bool {
        Self::has_previous_name_in(self.source, name)
    }

    /// Only a 64-bit hash collision reaches this rescan, so keep it off the hot path.
    #[cfg(exemel_seeded_hash)]
    #[cold]
    fn has_previous_name_in(source: &str, name: &str) -> bool {
        let start = (name.as_ptr() as usize)
            .checked_sub(source.as_ptr() as usize)
            .expect("raw attribute names borrow the checked source");
        RawAttrs {
            rest: &source[..start],
        }
        .into_iter()
        .any(|attribute| attribute.name == name)
    }
}

#[cfg(any(test, not(exemel_seeded_hash)))]
trait OrderedDuplicateCheck<'a> {
    fn is_duplicate(&mut self, name: &'a str) -> bool;
}

#[cfg(any(test, not(exemel_seeded_hash)))]
impl<'a> OrderedDuplicateCheck<'a> for CheckedRawAttrs<'a> {
    fn is_duplicate(&mut self, name: &'a str) -> bool {
        if let Some(names) = &mut self.indexed_names {
            return !names.insert(name);
        }
        if let Some(duplicate) = self.linear_duplicate(name) {
            return duplicate;
        }

        let mut names = BTreeSet::new();
        names.extend(self.linear_names.drain(..));
        let duplicate = !names.insert(name);
        self.indexed_names = Some(names);
        duplicate
    }
}

/// A cheap prefilter for the linear duplicate check: equal names always have equal
/// fingerprints. The head and tail words cover every byte of a name up to 16 bytes long, so
/// names that share a long prefix still differ here.
// #[gamma::skip(fn_value.one, tag = "equivalent", reason = "Fingerprints only reject unequal candidates cheaply; every fingerprint match still compares the complete name. Campaign: 05f976e80695.")]
// #[gamma::skip(fn_value.zero, tag = "equivalent", reason = "Dec10:3482ef3f8d75 A fingerprint only filters candidates before complete attribute-name equality. Both sides compute the same changed fingerprint; these seeds, bounded shifts/rotations, XOR/AND, and constant replacements cannot overflow and affect only collisions.")]
fn name_fingerprint(name: &str) -> u64 {
    let bytes = name.as_bytes();
    let (head, tail) = match (bytes.first_chunk::<8>(), bytes.last_chunk::<8>()) {
        (Some(head), Some(tail)) => (u64::from_le_bytes(*head), u64::from_le_bytes(*tail)),
        _ => (
            bytes.iter().fold(
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:51e097fcac2c A fingerprint only filters candidates before complete attribute-name equality. Both sides compute the same changed fingerprint; these seeds, bounded shifts/rotations, XOR/AND, and constant replacements cannot overflow and affect only collisions.")]
                0,
                |word, &byte|
                // #[gamma::skip(bitwise.or_to_and, tag = "equivalent", reason = "Dec10:baf728231441 A fingerprint only filters candidates before complete attribute-name equality. Both sides compute the same changed fingerprint; these seeds, bounded shifts/rotations, XOR/AND, and constant replacements cannot overflow and affect only collisions.")]
                (
                // #[gamma::skip(shift.shl_to_shr, tag = "equivalent", reason = "Dec10:7fd6ec2baac7 A fingerprint only filters candidates before complete attribute-name equality. Both sides compute the same changed fingerprint; these seeds, bounded shifts/rotations, XOR/AND, and constant replacements cannot overflow and affect only collisions.")]
                word <<
                // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec10:8785296ce043 A fingerprint only filters candidates before complete attribute-name equality. Both sides compute the same changed fingerprint; these seeds, bounded shifts/rotations, XOR/AND, and constant replacements cannot overflow and affect only collisions.")]
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:5b7f2ed2617d A fingerprint only filters candidates before complete attribute-name equality. Both sides compute the same changed fingerprint; these seeds, bounded shifts/rotations, XOR/AND, and constant replacements cannot overflow and affect only collisions.")]
                // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Dec10:80a0551583a3 A fingerprint only filters candidates before complete attribute-name equality. Both sides compute the same changed fingerprint; these seeds, bounded shifts/rotations, XOR/AND, and constant replacements cannot overflow and affect only collisions.")]
                // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Dec10:b29f26c27afc A fingerprint only filters candidates before complete attribute-name equality. Both sides compute the same changed fingerprint; these seeds, bounded shifts/rotations, XOR/AND, and constant replacements cannot overflow and affect only collisions.")]
                8) | u64::from(byte),
            ),
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:d5d775bd7203 A fingerprint only filters candidates before complete attribute-name equality. Both sides compute the same changed fingerprint; these seeds, bounded shifts/rotations, XOR/AND, and constant replacements cannot overflow and affect only collisions.")]
            0,
        ),
    };
    let mixed = head
        ^ tail.rotate_left(
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec10:c1b1197bcee7 A fingerprint only filters candidates before complete attribute-name equality. Both sides compute the same changed fingerprint; these seeds, bounded shifts/rotations, XOR/AND, and constant replacements cannot overflow and affect only collisions.")]
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:f19694f15619 A fingerprint only filters candidates before complete attribute-name equality. Both sides compute the same changed fingerprint; these seeds, bounded shifts/rotations, XOR/AND, and constant replacements cannot overflow and affect only collisions.")]
            // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Dec10:7d69ab671f84 A fingerprint only filters candidates before complete attribute-name equality. Both sides compute the same changed fingerprint; these seeds, bounded shifts/rotations, XOR/AND, and constant replacements cannot overflow and affect only collisions.")]
            // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Dec10:9baa8f5ba0e7 A fingerprint only filters candidates before complete attribute-name equality. Both sides compute the same changed fingerprint; these seeds, bounded shifts/rotations, XOR/AND, and constant replacements cannot overflow and affect only collisions.")]
            29,
        );
    // #[gamma::skip(bitwise.xor_to_and, tag="equivalent", reason="This final fingerprint mix only filters candidates before complete name equality; collisions change no duplicate result. The inner head/tail mix remains independently mutation eligible.")]
    mixed ^ bytes.len() as u64
}

#[cfg(exemel_seeded_hash)]
#[derive(Default)]
struct IdentityHasher(u64);

#[cfg(exemel_seeded_hash)]
impl Hasher for IdentityHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        debug_assert_eq!(
            bytes.len(),
            mem::size_of::<u64>(),
            "the hasher accepts one u64 per write"
        );
        let mut value = [0; mem::size_of::<u64>()];
        value.copy_from_slice(bytes);
        self.0 = u64::from_ne_bytes(value);
    }

    fn write_u64(&mut self, i: u64) {
        self.0 = i;
    }
}

impl<'a> Iterator for RawAttrsIter<'a> {
    type Item = RawAttr<'a>;

    fn next(&mut self) -> Option<RawAttr<'a>> {
        let bytes = self.rest.as_bytes();
        let mut i = 0;
        // #[gamma::skip(cond.negate, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
        while i < bytes.len() && scan::is_ws(bytes[i]) {
            // #[gamma::skip(literal.int_decrement, stmt.delete_call, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
            advance(&mut i, 1);
        }
        if
        // #[gamma::skip(cond.always_false, relational.ge_to_gt, tag = "equivalent", reason = "At an exhausted cursor, falling through also returns None at the later guarded equals check without indexing past the input.")]
        i >= bytes.len() {
            return None;
        }
        let name_start = i;
        while i < bytes.len() && !scan::is_ws(bytes[i]) && bytes[i] != b'=' {
            // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The lazy attribute-name scanner must advance past each name byte.")]
            advance(
                &mut i,
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero name-byte stride never reaches the equals sign.")]
                1,
            );
        }
        let name = &self.rest[name_start..i];
        if bytes.get(i) ==
            // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Disabling the adjacent-equals fast path falls through to the same whitespace-aware attribute parser.")]
            Some(&b'=')
            && let Some(&quote @ (b'"' | b'\'')) = bytes.get(
                // #[gamma::skip(arith.add_to_mul, tag = "equivalent", reason = "Reading the equals byte instead of the adjacent quote declines the fast path; the general path parses the same attribute.")]
                i +
                    // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Reading the equals byte rather than the adjacent quote only declines the attribute fast path.")]
                    1,
            )
        {
            let val_start = i + 2;
            let end_rel = scan::find_byte(quote, &bytes[val_start..])?;
            let value = &self.rest[val_start..val_start + end_rel];
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Without consuming the closing quote the iterator returns the same attribute forever.")]
            self.rest = &self.rest[val_start + end_rel + 1..];
            return Some(RawAttr { name, value });
        }
        while
        // #[gamma::skip(cond.negate, tag = "timeout", reason = "Negating the whitespace guard admits an exhausted cursor and loses forward progress.")]
        i < bytes.len() && scan::is_ws(bytes[i]) {
            // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The whitespace loop must advance its cursor.")]
            advance(
                &mut i,
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero whitespace stride never reaches the equals sign.")]
                1,
            );
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "This malformed tail deterministically returns None on every call even if retained, preserving the fused iterator contract.")]
            self.rest =
                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "xyzzy has no equals sign and also deterministically yields None, so the exhausted iterator stays fused.")]
                "";
            return None;
        }
        i += 1;
        while
        // #[gamma::skip(cond.negate, tag = "timeout", reason = "Negating the whitespace guard admits an exhausted cursor and loses forward progress.")]
        i < bytes.len() && scan::is_ws(bytes[i]) {
            // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The whitespace loop must advance its cursor.")]
            advance(
                &mut i,
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero whitespace stride never reaches the opening quote.")]
                1,
            );
        }
        if i >= bytes.len() || (bytes[i] != b'"' && bytes[i] != b'\'') {
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "A missing or invalid quote deterministically returns None again if the malformed tail is retained.")]
            self.rest =
                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "xyzzy is another tail without a valid attribute and yields None on every subsequent call.")]
                "";
            return None;
        }
        let quote = bytes[i];
        i += 1;
        let val_start = i;
        let end_rel = scan::find_byte(quote, &bytes[i..])?;
        let value = &self.rest[val_start..val_start + end_rel];
        i = val_start + end_rel + 1;
        // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "An unchanged iterator tail repeatedly emits the same attribute into the consumer collection.")]
        self.rest = &self.rest[i..];
        Some(RawAttr { name, value })
    }
}

/// A raw, lazy XML pull tokenizer over an in-memory `&str`. See the module docs.
///
#[derive(Clone, Debug)]
pub(crate) struct RawReader<'a> {
    input: &'a str,
    pos: usize,
}

impl<'a> RawReader<'a> {
    /// Create a raw reader over `input`.
    #[must_use]
    pub(crate) fn new(input: &'a str) -> Self {
        RawReader { input, pos: 0 }
    }

    /// The current byte offset into the input.
    #[must_use]
    // #[gamma::skip(fn_value.zero, fn_value.one, expr.decrement, tag = "timeout", reason = "The recorded offset mutations prevent checkpoint-based readers from making progress.")]
    pub(crate) fn offset(&self) -> usize {
        self.pos
    }

    /// Rewind (or seek) the reader to a byte offset previously obtained from [`Self::offset`]. This
    /// enables single- or multi-token lookahead: record the offset, pull events, and restore the
    /// offset to "un-read" them. The offset must be one previously returned by [`Self::offset`] on
    /// this reader (i.e. an event boundary); seeking into the middle of a token is not supported.
    // #[gamma::skip(fn_value.unit, parameter.default_shadow, stmt.delete_assign, tag = "timeout", reason = "The recorded rewind mutations stall checkpoint-and-resume loops.")]
    pub(super) fn rewind(&mut self, offset: usize) {
        self.pos = offset;
    }

    /// Advance past the entire subtree of the element whose start tag was just returned, stopping
    /// immediately after its matching end tag. Call this right after receiving a non-empty
    /// [`RawEvent::StartElement`] to skip a child you do not care about — the skipped content is
    /// never parsed or unescaped, so projection ("materialize only what you need") is cheap.
    ///
    /// # Errors
    /// Returns an error if the input ends before the matching end tag.
    pub(crate) fn skip_element(&mut self) -> Result<()> {
        let bytes = self.input.as_bytes();
        if let Some(rel) = scan::next_lt(bytes, self.pos) {
            let end = add(self.pos, rel);
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Declining this immediate-end-tag shortcut lets the depth loop consume the same matching end tag.")]
            bytes.get(
                // #[gamma::skip(arith.add_to_mul, tag = "equivalent", reason = "end * 1 points at the verified less-than byte, declining the shortcut before the same depth-loop scan.")]
                end +
                        // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Offset zero points at the verified less-than byte, declining the shortcut before the same depth-loop scan.")]
                        1,
            ) ==
            // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Declining the immediate-end shortcut invokes the same depth scan, or includes only the less-than/slash prefix before searching the same greater-than terminator. Campaign: 960a518210e2.")]
            Some(&b'/')
            {
                let name_start = end +
                // #[gamma::skip(literal.int_decrement, literal.int_to_zero, tag = "equivalent", reason = "Declining the immediate-end shortcut invokes the same depth scan, or includes only the less-than/slash prefix before searching the same greater-than terminator. Campaign: 31d070857dd6 1342f9ec9a04.")]
                2;
                let close = bytes
                    .get(name_start..)
                    .and_then(|rest| scan::find_byte(b'>', rest))
                    .ok_or_else(unexpected_eof)?;
                self.pos = name_start + close + 1;
                return Ok(());
            }
        }
        let mut depth = 1_usize;
        while depth > 0 {
            let Some(rel) = scan::next_lt(self.input.as_bytes(), self.pos) else {
                return Err(unexpected_eof());
            };
            self.pos = add(self.pos, rel);
            match self.input.as_bytes().get(self.pos + 1) {
                Some(b'/') => {
                    self.end_tag()?;
                    depth -= 1;
                }
                Some(b'!' | b'?') => {
                    self.markup()?;
                }
                Some(_) => {
                    if let RawEvent::StartElement { empty: false, .. } = self.start_tag()? {
                        depth += 1;
                    }
                }
                None => return Err(unexpected_eof()),
            }
        }
        Ok(())
    }

    /// Produce the next raw token in a resumable way.
    ///
    /// A truncated token is distinguished from a structural error, so this reader can drive a
    /// streaming parser fed input incrementally.
    ///
    /// When `complete` is `false`, an unterminated construct — or a character-data run that
    /// reaches the end of the currently-available input (and could still grow) — yields
    /// [`RawStep::NeedMore`] with the cursor left unmoved, so the caller can retry the identical
    /// position after appending more bytes. When `complete` is `true`, the same situations are
    /// reported as [`RawStep::Error`] (unterminated) or a final text token (a run reaching EOF).
    pub(crate) fn next_step(&mut self, complete: bool) -> RawStep<'a> {
        if self.pos >= self.input.len() {
            return RawStep::Eof;
        }
        let bytes = self.input.as_bytes();
        // #[gamma::skip(cond.always_false, cond.negate, literal.byte_to_distinct, literal.byte_to_nul, relational.eq_to_ne, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
        if bytes[self.pos] == b'<' {
            return match self.markup() {
                Ok(ev) => RawStep::Event(ev),
                // Every `markup` failure is an unterminated construct; when the input may still
                // grow, defer rather than reject.
                Err(e) if
                // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Every markup failure is unexpected_eof: the raw layer performs only delimiter scanning, not semantic validation. Removing the error-kind guard therefore retains the same incomplete-input outcomes. Campaign: 5a9eb983dbd8.")]
                !complete && e.is_unexpected_eof() => RawStep::NeedMore,
                Err(e) => RawStep::Error(e),
            };
        }
        // Character data up to the next '<'. If none is found and more input may still arrive,
        // the run is not yet known to be complete.
        let start = self.pos;
        match scan::next_lt(bytes, self.pos) {
            Some(rel) => {
                let end = add(self.pos, rel);
                // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
                self.pos = end;
                RawStep::Event(RawEvent::Text(&self.input[start..end]))
            }
            None if !complete => RawStep::NeedMore,
            None => {
                self.pos = self.input.len();
                RawStep::Event(RawEvent::Text(&self.input[start..]))
            }
        }
    }

    #[expect(
        clippy::inline_always,
        reason = "markup dispatch runs once per tag; a call frame costs more than the match"
    )]
    #[inline(always)]
    fn markup(&mut self) -> Result<RawEvent<'a>> {
        self.markup_with(|_, result| result)
    }

    /// Tokenize the markup at the cursor and pass the result to `finish`. Each arm calls `finish`
    /// itself, so a caller that wraps the result builds an inlined start- or end-tag event in its
    /// own return value instead of in a temporary that all arms share and that is then copied.
    #[expect(
        clippy::inline_always,
        reason = "markup dispatch runs once per tag; a call frame costs more than the match"
    )]
    #[inline(always)]
    fn markup_with<R>(&mut self, finish: impl FnOnce(&mut Self, Result<RawEvent<'a>>) -> R) -> R {
        match self.input.as_bytes().get(self.pos + 1) {
            Some(b'/') => {
                let result = self.end_tag();
                finish(self, result)
            }
            Some(b'!') => {
                let result = self.declaration_markup();
                finish(self, result)
            }
            Some(b'?') => {
                let result = self.pi_or_decl();
                finish(self, result)
            }
            Some(_) => {
                let result = self.start_tag();
                finish(self, result)
            }
            None => finish(self, Err(unexpected_eof())),
        }
    }

    /// Wrap a markup result as an [`Iterator`] item. An error moves the cursor to the end; see
    /// [`Iterator::next`].
    #[expect(
        clippy::inline_always,
        clippy::unnecessary_wraps,
        reason = "inlined into each markup arm so that the `next` item is built in place"
    )]
    #[inline(always)]
    fn fuse(&mut self, result: Result<RawEvent<'a>>) -> Option<Result<RawEvent<'a>>> {
        match result {
            Ok(event) => Some(Ok(event)),
            Err(error) => {
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "An unrecoverable raw-reader error must consume the input so callers cannot repeatedly retry it.")]
                self.pos = self.input.len();
                Some(Err(error))
            }
        }
    }

    /// Handle `<!`: a comment, a CDATA section, or a DOCTYPE. Kept out of line so the element
    /// and text paths of [`Iterator::next`] keep a small stack frame.
    #[inline(never)]
    fn declaration_markup(&mut self) -> Result<RawEvent<'a>> {
        let rest = &self.input[self.pos..];
        if rest.starts_with("<!--") {
            self.delimited("<!--", "-->", RawEvent::Comment)
        } else if rest.starts_with("<![CDATA[") {
            self.delimited("<![CDATA[", "]]>", RawEvent::CData)
        } else {
            self.doctype()
        }
    }

    /// Handle `<!-- ... -->` / `<![CDATA[ ... ]]>`: `open`/`close` bracket the payload.
    fn delimited(
        &mut self,
        open: &str,
        close: &str,
        make: fn(&'a str) -> RawEvent<'a>,
    ) -> Result<RawEvent<'a>> {
        let content_start = self.pos + open.len();
        let rel = scan::find(self.input.as_bytes(), content_start, close.as_bytes())
            .ok_or_else(unexpected_eof)?;
        let content = &self.input[content_start..content_start + rel];
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
        self.pos = add(add(content_start, rel), close.len());
        Ok(make(content))
    }

    fn end_tag(&mut self) -> Result<RawEvent<'a>> {
        let name_start = self.pos + 2;
        let bytes = self.input.as_bytes();
        let rel = bytes
            .get(name_start..)
            .and_then(|rest| scan::find_byte(b'>', rest))
            .ok_or_else(unexpected_eof)?;
        let name = trim_raw(&self.input[name_start..name_start + rel]);
        self.pos = name_start + rel + 1;
        Ok(RawEvent::EndElement { name })
    }

    #[inline(never)]
    fn pi_or_decl(&mut self) -> Result<RawEvent<'a>> {
        let content_start = self.pos + 2;
        let rel =
            scan::find(self.input.as_bytes(), content_start, b"?>").ok_or_else(unexpected_eof)?;
        let inner = &self.input[content_start..content_start + rel];
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
        self.pos = add(add(content_start, rel), 2);

        let (target, data) = match inner.find(|c: char| c.is_ascii_whitespace()) {
            Some(i) => (&inner[..i], trim_raw_start(&inner[i..])),
            None => (inner, ""),
        };
        // Only an exact lowercase `xml` target is an XML/text declaration; any other case
        // variant (`XmL`, `Xml`, …) is a reserved — hence malformed — PI target, but at this
        // well-formedness-light layer it is reported as an ordinary processing instruction
        // rather than being misclassified as a declaration.
        if target == "xml" {
            Ok(RawEvent::Declaration(inner))
        } else {
            Ok(RawEvent::ProcessingInstruction { target, data })
        }
    }

    fn doctype(&mut self) -> Result<RawEvent<'a>> {
        // `<!DOCTYPE ...>` may contain an internal subset `[ ... ]` that itself contains '>' (and
        // quoted literals whose contents may contain '>' or ']'); the shared scanner handles the
        // bracket/quote nesting so a quoted `]` or `>` cannot terminate the subset (or the
        // DOCTYPE) early.
        let content_start = self.pos + 2;
        let rel = scan::doctype_extent(self.input.as_bytes(), content_start)
            .ok_or_else(unexpected_eof)?;
        let end = content_start + rel;
        let inner = &self.input[content_start..end];
        self.pos = end + 1;
        Ok(RawEvent::Doctype(inner))
    }

    fn start_tag(&mut self) -> Result<RawEvent<'a>> {
        let s = scan::start_tag(self.input.as_bytes(), self.pos).ok_or_else(unexpected_eof)?;
        // The attribute region starts where the name ends, so one split finds both.
        let (name, attrs) =
            self.input[self.pos + 1..s.attrs_end].split_at(s.name_end - self.pos - 1);
        let attrs = RawAttrs {
            rest: trim_raw(attrs),
        };
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
        self.pos = s.tag_end;
        Ok(RawEvent::StartElement {
            name,
            attrs,
            empty: s.empty,
        })
    }
}

impl<'a> Iterator for RawReader<'a> {
    type Item = Result<RawEvent<'a>>;

    /// Produce the next raw token, or `None` at end of input.
    ///
    /// An error is **terminal**: `next_step` leaves the cursor unmoved on failure so a streaming
    /// caller can retry the same position after appending bytes, but an iterator has no such
    /// option and would otherwise yield the same error forever (e.g. on the input `"<"`). The
    /// cursor is therefore driven to the end, which also honours the [`FusedIterator`] contract.
    fn next(&mut self) -> Option<Result<RawEvent<'a>>> {
        if self.pos >= self.input.len() {
            return None;
        }
        // #[gamma::skip(cond.always_false, cond.negate, literal.byte_to_distinct, literal.byte_to_nul, relational.eq_to_ne, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
        if self.input.as_bytes()[self.pos] == b'<' {
            return self.markup_with(Self::fuse);
        }

        let start = self.pos;
        if let Some(rel) = scan::next_lt(
            self.input.as_bytes(),
            // #[gamma::skip(expr.decrement, expr.increment, tag = "timeout", reason = "Moving the search start repeats text or skips its terminating markup.")]
            start,
        ) {
            let end = add(
                // #[gamma::skip(expr.decrement, tag = "timeout", reason = "Retreating the text boundary makes raw iteration repeat the same input.")]
                start, rel,
            );
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
            self.pos = end;
            Some(Ok(RawEvent::Text(&self.input[start..end])))
        } else {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
            self.pos = self.input.len();
            Some(Ok(RawEvent::Text(&self.input[start..])))
        }
    }
}

#[cold]
#[inline(never)]
fn unexpected_eof() -> Error {
    Error::unexpected_eof(Position::START)
}

#[cold]
#[inline(never)]
fn invalid_entity_reference() -> Error {
    Error::invalid_entity_reference(Position::START)
}

impl FusedIterator for RawAttrsIter<'_> {}

impl FusedIterator for CheckedRawAttrs<'_> {}

impl FusedIterator for RawReader<'_> {}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    #[test]
    fn zero_campaign_attribute_fingerprints_reach_both_numeric_boundaries() {
        let mut attributes = RawAttrs {
            rest: "AQQQQQQQuuuuuuuu='first' XHHHHHHHBBBBBBBB='second' AQQQQQQQuuuuuuuu='duplicate'",
        }
        .checked();
        for expected in ["AQQQQQQQuuuuuuuu", "XHHHHHHHBBBBBBBB"] {
            assert_eq!(
                attributes.next().unwrap().expect("unique attribute").name,
                expected,
            );
        }
        attributes
            .next()
            .unwrap()
            .expect_err("the repeated full name must be rejected");
        assert!(attributes.next().is_none());
    }

    #[test]
    fn zero_campaign_ordered_attribute_checks_preserve_names_across_promotion() {
        use core::fmt::Write as _;

        for width in [1, LINEAR_DUPLICATE_CHECK_LIMIT, 17, 40] {
            for repeated in [0, width - 1] {
                let mut source = String::new();
                for index in 0..width {
                    write!(source, "a{index}='value{index}' ").expect("write fixture");
                }
                write!(source, "a{repeated}='repeated'").expect("write duplicate fixture");
                let mut checked = RawAttrs { rest: &source }.checked();
                for index in 0..=width {
                    let attribute = checked.inner.next().expect("next real attribute");
                    assert_eq!(
                        OrderedDuplicateCheck::is_duplicate(&mut checked, attribute.name),
                        index == width,
                        "width={width}, repeated={repeated}, index={index}",
                    );
                }
                assert!(checked.inner.next().is_none());
            }
        }
    }

    #[test]
    fn interrupted_campaign_raw_trimming_keeps_ascii_non_whitespace_control_bytes() {
        assert_eq!(trim_raw("  \u{b}x\u{b}  "), "\u{b}x\u{b}");
        assert_eq!(trim_raw_start("\u{b}x"), "\u{b}x");
    }

    #[test]
    fn interrupted_campaign_skipping_truncated_end_tags_returns_errors_without_panicking() {
        for input in ["<r></", "<r><a></a"] {
            let mut reader = RawReader::new(input);
            reader
                .next()
                .expect("campaign fixture must succeed")
                .expect("campaign fixture must succeed");
            assert!(reader.skip_element().unwrap_err().is_unexpected_eof());
        }
        let mut reader = RawReader::new("<r></><after/>");
        reader
            .next()
            .expect("campaign fixture must succeed")
            .expect("campaign fixture must succeed");
        reader.skip_element().unwrap();
        assert!(matches!(
            reader.next().unwrap().unwrap(),
            RawEvent::StartElement { .. }
        ));
        assert!(reader.next().is_none());
    }

    #[cfg(not(exemel_seeded_hash))]
    #[test]
    #[expect(clippy::panic, reason = "test assertion on enum variant")]
    fn interrupted_campaign_unseeded_raw_attributes_reject_duplicate_names() {
        let mut reader = RawReader::new("<r a='first' a='second'/>");
        let RawEvent::StartElement { attrs, .. } = reader.next().unwrap().unwrap() else {
            panic!("start tag");
        };
        assert!(attrs.checked().any(|attribute| attribute.is_err()));
    }

    #[test]
    fn campaign_skip_element_does_not_confuse_empty_children_or_preceding_slashes() {
        for xml in [
            "<r><a/></r><after/>",
            "<r>/<a/></r><after/>",
            "<r>text</r><after/>",
        ] {
            let mut reader = super::RawReader::new(xml);
            assert!(matches!(
                reader.next(),
                Some(Ok(super::RawEvent::StartElement { empty: false, .. }))
            ));
            reader.skip_element().unwrap();
            assert_eq!(reader.offset(), xml.find("<after/>").unwrap(), "{xml}");
            assert!(matches!(
                reader.next(),
                Some(Ok(super::RawEvent::StartElement { name: "after", .. }))
            ));
        }
    }
    use super::*;
    use alloc::{borrow::ToOwned, format, vec::Vec};

    fn first(rest: &str) -> Option<RawAttr<'_>> {
        RawAttrs { rest }.into_iter().next()
    }

    #[test]
    fn dec10_checked_attributes_accept_distinct_long_names_and_reject_repeated_ones() {
        for name in ["ZfFmIffIK23KR23j", "cqRyqvvqtLLtdtl5"] {
            let source = format!("{name}='first' different='other' {name}='repeated'");
            let mut attributes = RawAttrs { rest: &source }.checked();
            let first = attributes
                .next()
                .expect("first attribute")
                .expect("unique name");
            assert_eq!(first.name, name);
            assert_eq!(first.value, "first");
            assert_eq!(
                attributes
                    .next()
                    .expect("other attribute")
                    .expect("distinct name")
                    .name,
                "different"
            );
            let error = attributes
                .next()
                .expect("repeated attribute")
                .expect_err("the full name is duplicated");
            assert!(error.is_duplicate_attribute());
            assert_eq!(error.context(), Some(name));
            assert!(attributes.next().is_none());
        }
    }

    #[test]
    fn trim_raw_matches_ascii_then_unicode_trim() {
        for s in [
            "", " ", "x", " x", "  x", " x ", " \u{a0}x", " x\u{a0}", "\tx", "\u{c}x", " é",
        ] {
            let ascii = s.trim_ascii();
            let expected = if ascii.starts_with(|c: char| !c.is_ascii())
                || ascii.ends_with(|c: char| !c.is_ascii())
            {
                s.trim()
            } else {
                ascii
            };
            assert_eq!(trim_raw(s), expected, "{s:?}");
        }
    }

    #[test]
    fn attrs_iter_boundaries_and_malformed_recovery() {
        assert_eq!(
            first(r#"a="v""#),
            Some(RawAttr {
                name: "a",
                value: "v"
            })
        );
        assert_eq!(first("ab"), None);
        assert_eq!(first("a "), None);
        assert_eq!(first(r#"a b"v""#), None);
        assert_eq!(first("a= "), None);
        assert_eq!(first("a=bZb"), None);

        let attributes = RawAttrs {
            rest: r#"a = "1" b = 'two' c = "3""#,
        }
        .into_iter()
        .map(|attribute| (attribute.name, attribute.value))
        .collect::<Vec<_>>();
        assert_eq!(attributes, [("a", "1"), ("b", "two"), ("c", "3")]);
    }

    #[test]
    fn raw_attribute_values_unescape_lazily() {
        let borrowed = RawAttr {
            name: "a",
            value: "plain",
        }
        .unescape_value()
        .expect("plain attribute value must remain borrowed");
        assert!(matches!(borrowed, Cow::Borrowed("plain")));

        let decoded = RawAttr {
            name: "a",
            value: "&lt;&gt;&amp;&apos;&quot;&#65;&#x1F600;",
        }
        .unescape_value()
        .expect("valid references must decode");
        assert_eq!(decoded, "<>&'\"A😀");
    }

    #[test]
    fn raw_attribute_values_reject_invalid_references() {
        for value in ["&", "&missing;", "&#;", "&#x110000;", "&#0;", "&#x1;"] {
            let error = RawAttr { name: "a", value }
                .unescape_value()
                .expect_err("invalid reference must fail");
            assert!(error.is_invalid_entity_reference());
        }
    }

    #[test]
    fn raw_start_tag_scan_preserves_an_empty_lexical_name() {
        let mut reader = RawReader::new("< >");
        let event = reader.next().expect("event").expect("raw start tag");
        assert!(matches!(
            event,
            RawEvent::StartElement {
                name: "",
                attrs,
                empty: false,
            } if attrs.as_raw().is_empty()
        ));
    }

    #[test]
    fn checked_attributes_reject_duplicates_before_and_after_indexing() {
        let mut attributes = String::new();
        for index in 0..=LINEAR_DUPLICATE_CHECK_LIMIT {
            use core::fmt::Write;
            write!(attributes, " a{index}=\"{index}\"")
                .expect("writing into a string must succeed");
        }
        attributes.push_str(" a3=\"duplicate\"");

        let mut checked = RawAttrs { rest: &attributes }.checked();
        for index in 0..=LINEAR_DUPLICATE_CHECK_LIMIT {
            let attribute = checked
                .next()
                .expect("attribute must be present")
                .expect("unique attribute must pass");
            assert_eq!(attribute.name, format!("a{index}"));
        }
        let error = checked
            .next()
            .expect("duplicate must be present")
            .expect_err("duplicate attribute must fail");
        assert!(error.is_duplicate_attribute());
        assert_eq!(error.context(), Some("a3"));
        assert!(checked.next().is_none());
    }

    #[test]
    fn checked_attributes_continue_after_a_duplicate() {
        let names = RawAttrs {
            rest: r#" a="1" a="2" b="3""#,
        }
        .checked()
        .map(|result| result.map(|attribute| attribute.name))
        .collect::<Vec<_>>();
        assert_eq!(names.len(), 3);
        assert_eq!(names[0].as_ref().copied(), Ok("a"));
        assert!(
            names[1]
                .as_ref()
                .expect_err("second a must fail")
                .is_duplicate_attribute()
        );
        assert_eq!(names[2].as_ref().copied(), Ok("b"));
    }

    #[test]
    fn checked_attributes_compare_names_behind_matching_fingerprints() {
        // The complement of an eight-byte name has the same fingerprint, so only the exact
        // comparison tells these apart.
        let colliding = "\u{c0}\u{c0}\u{c0}\u{c0}";
        let complement = "<\u{7f}<\u{7f}<\u{7f}<\u{7f}";
        assert_eq!(name_fingerprint(colliding), name_fingerprint(complement));
        let source = format!(
            r#" {colliding}="1" {complement}="2" a00000000="" a00000001="" a00000001="" {complement}="""#
        );
        let verdicts = RawAttrs { rest: &source }
            .checked()
            .map(|result| result.map(|attribute| attribute.name).ok())
            .collect::<Vec<_>>();
        assert_eq!(
            verdicts,
            [
                Some(colliding),
                Some(complement),
                Some("a00000000"),
                Some("a00000001"),
                None,
                None
            ]
        );
    }

    #[cfg(exemel_seeded_hash)]
    #[test]
    fn indexed_duplicate_check_resolves_forced_hash_collisions_by_name() {
        let source = r#" a="1" b="2" b="3""#;
        let parsed = RawAttrs { rest: source }.into_iter().collect::<Vec<_>>();
        let first_b = parsed[1].name;
        let second_b = parsed[2].name;
        let mut checked = RawAttrs { rest: source }.checked();
        let hash = checked.hash_builder.hash_one(first_b);
        let mut hashes = HashSet::with_hasher(BuildHasherDefault::default());
        assert!(hashes.insert(hash));
        checked.indexed_hashes = Some(hashes);

        assert!(!checked.is_duplicate(first_b));
        assert!(checked.is_duplicate(second_b));

        let mut unique = RawAttrs { rest: source }.checked();
        unique.indexed_hashes = Some(HashSet::with_hasher(BuildHasherDefault::default()));
        assert!(!unique.is_duplicate(parsed[0].name));

        let adjacent = r#"a="1"a="2""#;
        let adjacent_names = RawAttrs { rest: adjacent }.into_iter().collect::<Vec<_>>();
        let adjacent_checked = RawAttrs { rest: adjacent }.checked();
        assert!(adjacent_checked.has_previous_name(adjacent_names[1].name));
    }

    fn reference_attributes(mut rest: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        loop {
            rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace());
            if rest.is_empty() {
                return out;
            }
            let name_end = rest
                .find(|c: char| c.is_ascii_whitespace() || c == '=')
                .unwrap_or(rest.len());
            let name = &rest[..name_end];
            rest = rest[name_end..].trim_start_matches(|c: char| c.is_ascii_whitespace());
            let Some(after_eq) = rest.strip_prefix('=') else {
                return out;
            };
            rest = after_eq.trim_start_matches(|c: char| c.is_ascii_whitespace());
            let Some(quote @ ('"' | '\'')) = rest.chars().next() else {
                return out;
            };
            rest = &rest[quote.len_utf8()..];
            let Some(value_end) = rest.find(quote) else {
                return out;
            };
            out.push((name.to_owned(), rest[..value_end].to_owned()));
            rest = &rest[value_end + quote.len_utf8()..];
        }
    }

    #[test]
    fn attribute_fast_path_matches_the_reference_grammar_exhaustively() {
        const ALPHABET: [char; 6] = ['a', 'v', '=', ' ', '"', '\''];
        for len in 0..=6_u32 {
            for encoded in 0..6_usize.pow(len) {
                let mut value = encoded;
                let mut input = String::new();
                for _ in 0..len {
                    input.push(ALPHABET[value % ALPHABET.len()]);
                    value /= ALPHABET.len();
                }
                let actual = RawAttrs { rest: &input }
                    .into_iter()
                    .map(|attribute| (attribute.name.to_owned(), attribute.value.to_owned()))
                    .collect::<Vec<_>>();
                assert_eq!(actual, reference_attributes(&input), "{input:?}");
            }
        }
    }

    #[cfg(exemel_seeded_hash)]
    #[test]
    fn identity_hasher_accepts_u64_bytes() {
        let value = 0x0123_4567_89ab_cdef_u64;
        let mut hasher = IdentityHasher::default();
        hasher.write(&value.to_ne_bytes());
        assert_eq!(hasher.finish(), value);
    }

    #[test]
    fn reader_support_skip_element_reports_truncated_nested_markup() {
        for input in [
            "<a><",
            "<a>text",
            "<a><!--",
            "<a><?pi",
            "<a><![CDATA[unfinished",
        ] {
            let mut reader = RawReader::new(input);
            assert!(matches!(
                reader.next().expect("start").unwrap(),
                RawEvent::StartElement { name: "a", .. }
            ));
            let error = reader
                .skip_element()
                .expect_err("truncated content cannot complete the skipped element");
            assert!(error.is_unexpected_eof(), "{input}: {error}");
        }
    }
}
