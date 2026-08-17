mod cached_element_name;
mod element_name;
mod plain_element_name;

use alloc::boxed::Box;
use alloc::vec::Vec;

use self::cached_element_name::CachedElementName;
use self::element_name::ElementName;
use self::plain_element_name::PlainElementName;

use crate::model::{EventKind, XmlName};
use crate::{Error, ExpandedName, Interner, Position, QName, Result, XmlEvent};

const PLAIN_NAME: u8 = u8::MAX - 1;
const GENERAL_NAME: u8 = u8::MAX;
/// A power of two, so `& (NAME_CACHE_SLOTS - 1)` picks a slot. It must stay below `PLAIN_NAME`;
/// 32 slots cover the distinct names of typical documents without a large per-writer table.
const NAME_CACHE_SLOTS: usize = 32;

/// Recently opened element names, indexed by native atoms or borrowed-name hashes.
///
/// It is boxed and allocated on first use, so moving a session moves a pointer instead of ~2.5 KiB.
type NameCache = [Option<CachedElementName>; NAME_CACHE_SLOTS];

fn new_name_cache() -> Box<NameCache> {
    // Collecting writes the empty slots directly into the heap allocation without a stack copy.
    let slots: Box<[Option<CachedElementName>]> = (0..NAME_CACHE_SLOTS).map(|_| None).collect();
    slots
        .try_into()
        .expect("the iterator yields exactly NAME_CACHE_SLOTS slots")
}

// #[gamma::skip(fn_value.one, fn_value.zero, expr.decrement, expr.increment, bitwise.xor_to_and, literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "public_name_hash only chooses an initial cache probe slot and pre-filter hash; every lookup probes all 32 slots and verifies full matches_public equality.")]
fn public_name_hash(name: XmlName<'_>) -> u64 {
    // This bounded cache compares full names on every hit, including hash collisions.
    #[cfg(exemel_seeded_hash)]
    {
        ahash::RandomState::with_seeds(0, 1, 2, 3).hash_one((
            name.local,
            name.prefix,
            name.namespace,
        ))
    }
    #[cfg(not(exemel_seeded_hash))]
    {
        name.local
            .bytes()
            .chain(name.prefix.into_iter().flat_map(str::bytes))
            .chain(name.namespace.into_iter().flat_map(str::bytes))
            .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
            })
    }
}

/// Document ordering checks shared by input adapters and caller-fed sessions.
#[derive(Clone, Debug, Default)]
pub(crate) struct EventStructure {
    open: Vec<u8>,
    uncached: Vec<ElementName>,
    plain: Vec<PlainElementName>,
    name_cache: Option<Box<NameCache>>,
    phase: DocumentPhase,
    seen_root: bool,
    seen_doctype: bool,
    mode: DocumentMode,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DocumentMode {
    #[default]
    OptionalBoundaries,
    Document,
    Recovery,
    Fragments,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DocumentPhase {
    #[default]
    Empty,
    Fragment,
    Started,
    Ended,
}

#[cold]
#[inline(never)]
fn malformed(message: &'static str) -> Error {
    Error::well_formedness(Position::START).with_context(message)
}

#[cold]
#[inline(never)]
fn invalid_state_after_end() -> Error {
    Error::invalid_state(Position::START).with_context("event after end of document")
}

#[cold]
#[inline(never)]
fn duplicate_doctype() -> Error {
    Error::malformed_doctype(Position::START).with_context("duplicate or misplaced doctype")
}

#[cold]
#[inline(never)]
fn not_single_root() -> Error {
    Error::not_single_root(Position::START)
}

#[cold]
#[inline(never)]
fn check_top_level_text(text: &str, mode: DocumentMode) -> Result<()> {
    if text
        .bytes()
        .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
        || mode == DocumentMode::Fragments
    {
        Ok(())
    } else {
        Err(not_single_root())
    }
}

#[cold]
#[inline(never)]
fn matches_fallback(
    stored: &ElementName,
    name: QName,
    expanded: ExpandedName,
    names: &Interner,
) -> bool {
    stored.matches(name, expanded, names)
}

// Share the checks without converting native events or outlining their hot loop.
macro_rules! push_structure {
    ($this:ident, $event:ident, $kind:ident, $push_name:ident, $pop_name:ident $(, $names:ident, $expanded:ident)?) => {{
        if $this.phase == DocumentPhase::Ended {
            return Err(invalid_state_after_end());
        }
        if $this.mode == DocumentMode::Fragments
            && matches!(
                $event,
                $kind::StartDocument { .. } | $kind::EndDocument | $kind::Doctype(_)
            )
        {
            return Err(malformed(
                "document boundaries and doctypes are not permitted in fragments",
            ));
        }
        if matches!($this.mode, DocumentMode::Document | DocumentMode::Recovery)
            && $this.phase == DocumentPhase::Empty
            && !matches!($event, $kind::StartDocument { .. })
        {
            return Err(malformed("expected start of document"));
        }
        match $event {
            $kind::StartDocument { .. } if $this.phase == DocumentPhase::Empty => {
                $this.phase = DocumentPhase::Started;
            }
            $kind::StartDocument { .. } => {
                return Err(malformed("duplicate or misplaced start of document"));
            }
            $kind::EndDocument
                if $this.phase == DocumentPhase::Started
                    && ($this.seen_root || $this.mode == DocumentMode::Recovery)
                    && $this.open.is_empty() =>
            {
                $this.phase = DocumentPhase::Ended;
            }
            $kind::EndDocument => return Err(malformed("unexpected end of document")),
            $kind::StartElement { name, $($expanded,)? .. } => {
                if $this.open.is_empty() {
                    if $this.seen_root
                        && !matches!($this.mode, DocumentMode::Recovery | DocumentMode::Fragments)
                    {
                        return Err(not_single_root());
                    }
                    $this.seen_root = true;
                }
                $this.$push_name(*name $(, *$expanded, $names)?);
            }
            $kind::EndElement { name, $($expanded,)? } => {
                $this.$pop_name(*name $(, *$expanded, $names)?)?;
            }
            $kind::Doctype(_) if !$this.seen_root && !$this.seen_doctype => {
                $this.seen_doctype = true;
            }
            $kind::Doctype(_) => {
                return Err(duplicate_doctype());
            }
            $kind::Text(text) => {
                if $this.open.is_empty() {
                    check_top_level_text(AsRef::<str>::as_ref(text), $this.mode)?;
                }
            }
            $kind::CData(_) | $kind::EntityReference(_)
                if $this.open.is_empty() && $this.mode != DocumentMode::Fragments =>
            {
                return Err(not_single_root());
            }
            _ => {}
        }
        if $this.phase == DocumentPhase::Empty {
            $this.phase = DocumentPhase::Fragment;
        }
        Ok(())
    }};
}

impl EventStructure {
    pub(crate) fn fragments() -> Self {
        Self {
            mode: DocumentMode::Fragments,
            ..Self::default()
        }
    }

    pub(crate) fn depth(&self) -> usize {
        self.open.len()
    }

    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    // #[gamma::skip(fn_value.unit, parameter.default_shadow, cond.always_false, cond.always_true, cond.negate, relational.gt_to_ge, relational.gt_to_lt, literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, stmt.delete_call, tag = "equivalent", reason = "reserve_depth only preallocates capacity on private Vec fields; Vec::push grows automatically with identical observable behavior.")]
    pub(crate) fn reserve_depth(&mut self, depth: usize) {
        if depth > 32 {
            self.open.reserve(depth.saturating_sub(self.open.len()));
            self.plain.reserve(depth.saturating_sub(self.plain.len()));
        }
    }

    #[cfg(all(test, any(feature = "readwrite-dom", feature = "readonly-dom")))]
    pub(crate) fn open_capacity(&self) -> usize {
        self.open.capacity()
    }

    #[cfg(feature = "std")]
    pub(super) fn begin_scope(&mut self, scoped: usize) -> Result<()> {
        if self.phase == DocumentPhase::Ended {
            return Err(
                Error::invalid_state(Position::START).with_context("event after end of document")
            );
        }
        if matches!(self.mode, DocumentMode::Document | DocumentMode::Recovery)
            && self.phase == DocumentPhase::Empty
        {
            return Err(
                Error::well_formedness(Position::START).with_context("expected start of document")
            );
        }
        if self.depth() == 0 && scoped == 0 {
            if self.seen_root
                && !matches!(self.mode, DocumentMode::Recovery | DocumentMode::Fragments)
            {
                return Err(Error::not_single_root(Position::START));
            }
            self.seen_root = true;
        }
        if self.phase == DocumentPhase::Empty {
            self.phase = DocumentPhase::Fragment;
        }
        Ok(())
    }

    #[cfg(feature = "std")]
    pub(super) fn start_scope_document(&mut self) -> Result<()> {
        self.check_scope_document_boundary()?;
        if self.phase != DocumentPhase::Empty {
            return Err(Error::well_formedness(Position::START)
                .with_context("duplicate or misplaced start of document"));
        }
        self.phase = DocumentPhase::Started;
        Ok(())
    }

    #[cfg(feature = "std")]
    pub(super) fn end_scope_document(&mut self, scoped: usize) -> Result<()> {
        self.check_scope_document_boundary()?;
        if self.phase != DocumentPhase::Started
            || (!self.seen_root && self.mode != DocumentMode::Recovery)
            || self.depth() != 0
            || scoped != 0
        {
            return Err(
                Error::well_formedness(Position::START).with_context("unexpected end of document")
            );
        }
        self.phase = DocumentPhase::Ended;
        Ok(())
    }

    #[cfg(feature = "std")]
    fn check_scope_document_boundary(&self) -> Result<()> {
        if self.phase == DocumentPhase::Ended {
            return Err(
                Error::invalid_state(Position::START).with_context("event after end of document")
            );
        }
        if self.mode == DocumentMode::Fragments {
            return Err(Error::well_formedness(Position::START)
                .with_context("document boundaries and doctypes are not permitted in fragments"));
        }
        Ok(())
    }

    pub(crate) fn has_root(&self) -> bool {
        self.seen_root
    }

    pub(crate) fn is_ended(&self) -> bool {
        self.phase == DocumentPhase::Ended
    }

    pub(crate) fn document() -> Self {
        Self {
            mode: DocumentMode::Document,
            ..Self::default()
        }
    }

    /// The check of a document whose events before an element went to the tree unchecked, because
    /// the parser had checked them. `open` names the elements still open there, outermost first.
    #[cfg(all(
        feature = "xinclude",
        any(feature = "readwrite-dom", feature = "readonly-dom")
    ))]
    pub(crate) fn resume(
        recover: bool,
        started: bool,
        seen_root: bool,
        open: impl IntoIterator<Item = (QName, ExpandedName)>,
        names: &Interner,
    ) -> Self {
        let mut structure = Self {
            phase: if started {
                DocumentPhase::Started
            } else {
                DocumentPhase::Fragment
            },
            seen_root,
            mode: Self::output_mode(recover),
            ..Self::default()
        };
        for (name, expanded) in open {
            structure.push_name(name, expanded, names);
        }
        structure
    }

    /// The check of a document from before the last start tag that this input check accepted.
    /// The document element only counts as seen if `seen_root`, because the last start tag may be
    /// the first. The copy accepts several roots only if this check recovers.
    #[cfg(all(
        feature = "xinclude",
        any(feature = "readwrite-dom", feature = "readonly-dom")
    ))]
    pub(crate) fn resume_before_last_start(&self, seen_root: bool) -> Self {
        let mut structure = self.clone();
        match structure.open.pop() {
            Some(PLAIN_NAME) => {
                structure.plain.pop();
            }
            Some(GENERAL_NAME) => {
                structure.uncached.pop();
            }
            Some(slot) => {
                let cached = structure
                    .name_cache
                    .as_mut()
                    .and_then(|cache| cache[usize::from(slot)].as_mut())
                    .expect("an open cache slot keeps its name until the slot closes");
                cached.open -= 1;
            }
            None => {}
        }
        structure.seen_root = seen_root;
        structure.mode = Self::output_mode(self.mode == DocumentMode::Recovery);
        structure
    }

    #[cfg(all(
        feature = "xinclude",
        any(feature = "readwrite-dom", feature = "readonly-dom")
    ))]
    fn output_mode(recover: bool) -> DocumentMode {
        if recover {
            DocumentMode::Recovery
        } else {
            DocumentMode::OptionalBoundaries
        }
    }

    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(crate) fn document_with_recovery(recover: bool) -> Self {
        let mut structure = Self {
            mode: if recover {
                DocumentMode::Recovery
            } else {
                DocumentMode::Document
            },
            ..Self::default()
        };
        structure.open.reserve(32);
        structure
    }

    #[expect(
        clippy::inline_always,
        reason = "reuse names in the structural event loop"
    )]
    #[inline(always)]
    fn push_name(&mut self, name: QName, expanded: ExpandedName, names: &Interner) {
        if let Some(source) = names.identity()
            && let Some(cache) = self.name_cache.as_mut()
        {
            let slot = name.local.index() as usize & (NAME_CACHE_SLOTS - 1);
            if let Some(cached) = cache[slot].as_mut()
                && cached.stored.matches_native(source, name, expanded)
            {
                cached.open += 1;
                self.open
                    .push(u8::try_from(slot).expect("cache slot fits u8"));
                return;
            }
        }
        self.push_name_miss(name, expanded, names);
    }

    #[cold]
    #[inline(never)]
    fn push_name_miss(&mut self, name: QName, expanded: ExpandedName, names: &Interner) {
        if names.identity().is_none() {
            self.push_uncached(name, expanded, names);
            return;
        }
        let slot = name.local.index() as usize & (NAME_CACHE_SLOTS - 1);
        let cached = &mut self.name_cache.get_or_insert_with(new_name_cache)[slot];
        // Active frames pin their lexical snapshot, including across source changes.
        // #[gamma::skip(cond.always_true, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        if cached.as_ref().is_some_and(|cached| cached.open != 0) {
            self.push_uncached(name, expanded, names);
            return;
        }
        *cached = Some(CachedElementName {
            stored: ElementName::new(name, expanded, names),
            open: 1,
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Native cache entries have is_public() == false, so public_hash is never observed.")]
            public_hash: 0,
        });
        self.open
            .push(u8::try_from(slot).expect("cache slot fits u8"));
    }

    fn push_uncached(&mut self, name: QName, expanded: ExpandedName, names: &Interner) {
        if name.prefix.is_none() && name.local == expanded.local && expanded.namespace.is_none() {
            if
            // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, logical.and_remove_left, logical.and_remove_right, tag = "equivalent", reason = "Only initial Vec capacity or eager reserve timing changes. Vec::push still grows as needed and appends the identical open-name frames. Campaign: d152ecae1cb5 579f109e8ef7 71e3f18acb56 71af38fafcc8 b4465ca8cf28.")]
            // #[gamma::skip(logical.and_to_or, tag = "equivalent", reason = "Dec10:630fc6785e2e These guards, reservation margins, deleted reserve and omitted initial open-vector capacity only change preallocation. Vec::push still appends the identical validated name frames.")]
            // #[gamma::skip(relational.eq_to_ne, tag = "equivalent", reason = "Dec10:d9eb0b1c97cb These guards, reservation margins, deleted reserve and omitted initial open-vector capacity only change preallocation. Vec::push still appends the identical validated name frames.")]
            self.plain.len() == self.plain.capacity() &&
            // #[gamma::skip(unary.remove_not, tag = "equivalent", reason = "Dec10:5d408492b92a These guards, reservation margins, deleted reserve and omitted initial open-vector capacity only change preallocation. Vec::push still appends the identical validated name frames.")]
            !self.plain.is_empty()
            {
                // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Dec10:e7ed628ea5f9 These guards, reservation margins, deleted reserve and omitted initial open-vector capacity only change preallocation. Vec::push still appends the identical validated name frames.")]
                self.plain.reserve(
                    // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec10:b55405d47257 These guards, reservation margins, deleted reserve and omitted initial open-vector capacity only change preallocation. Vec::push still appends the identical validated name frames.")]
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:9bc505629d29 These guards, reservation margins, deleted reserve and omitted initial open-vector capacity only change preallocation. Vec::push still appends the identical validated name frames.")]
                    // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Dec10:1abcd02a7558 These guards, reservation margins, deleted reserve and omitted initial open-vector capacity only change preallocation. Vec::push still appends the identical validated name frames.")]
                    // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Dec10:5f9c7fc4cc7c These guards, reservation margins, deleted reserve and omitted initial open-vector capacity only change preallocation. Vec::push still appends the identical validated name frames.")]
                    32,
                );
            }
            self.plain.push(PlainElementName::new(name.local, names));
            self.open.push(PLAIN_NAME);
        } else {
            self.uncached.push(ElementName::new(name, expanded, names));
            self.open.push(GENERAL_NAME);
        }
    }

    fn push_public_name(&mut self, name: XmlName<'_>) {
        if name.prefix.is_none() && name.namespace.is_none() && name.local.len() <= 8 {
            self.push_public_uncached(name);
            return;
        }
        let hash =
            // #[gamma::skip(call.replace_with_default, call_result.default, tag = "equivalent", reason = "public_name_hash is only a cache slot hint and pre-filter before full matches_public comparison.")]
            public_name_hash(name);
        let start =
            // #[gamma::skip(bitwise.and_to_or, bitwise.and_to_xor, literal.int_increment, literal.int_decrement, arith.sub_to_add, arith.sub_to_div, tag = "equivalent", reason = "start only selects the initial probe offset; the loop below reduces (start + offset) & (NAME_CACHE_SLOTS - 1) over all 32 slots bijectively.")]
            usize::from(hash.to_le_bytes()[0]) & (NAME_CACHE_SLOTS - 1);
        let cache = self.name_cache.get_or_insert_with(new_name_cache);
        let mut available = None;
        for offset in
            // #[gamma::skip(range.exclusive_to_inclusive, expr.increment, tag = "equivalent", reason = "Probing one extra offset only revisits slot start mod 32 after all 32 slots were already inspected.")]
            0..NAME_CACHE_SLOTS
        {
            let slot = (start + offset) & (NAME_CACHE_SLOTS - 1);
            if let Some(cached) = &mut cache[slot] {
                let hash_match =
                    // #[gamma::skip(logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "is_public() and public_hash == hash are only pre-filters before the exact cached.stored.matches_public(name) check.")]
                    cached.stored.is_public() && cached.public_hash == hash;
                if
                // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Skipping the public/hash pre-filter still checks the exact cached.stored.matches_public(name) predicate.")]
                hash_match && cached.stored.matches_public(name) {
                    cached.open += 1;
                    self.open
                        .push(u8::try_from(slot).expect("cache slot fits u8"));
                    return;
                }
                if
                // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Selecting a later unpinned slot instead of the first still reuses a valid closed cache slot.")]
                cached.open == 0 && available.is_none() {
                    available = Some(slot);
                }
            } else {
                available = Some(slot);
                // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "equivalent", reason = "Cache slots never revert from Some to None, so continuing past the first None finds no matching entry and still leaves an available slot.")]
                break;
            }
        }
        if let Some(slot) = available {
            cache[slot] = Some(CachedElementName {
                stored: ElementName::from_public(name),
                open: 1,
                public_hash: hash,
            });
            self.open
                .push(u8::try_from(slot).expect("cache slot fits u8"));
        } else {
            self.push_public_uncached(name);
        }
    }

    fn push_public_uncached(&mut self, name: XmlName<'_>) {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Storing plain uncached names in self.uncached via ElementName::from_public performs the exact same end-element validation as PlainElementName.")]
        name.prefix.is_none() && name.namespace.is_none() {
            self.plain.push(PlainElementName::from_public(name.local));
            self.open.push(PLAIN_NAME);
        } else {
            self.uncached.push(ElementName::from_public(name));
            self.open.push(GENERAL_NAME);
        }
    }

    #[expect(
        clippy::inline_always,
        reason = "fold name matching into the consuming session"
    )]
    #[inline(always)]
    fn pop_name(&mut self, name: QName, expanded: ExpandedName, names: &Interner) -> Result<()> {
        let matches = match self.open.last().copied() {
            Some(slot)
                if
                // #[gamma::skip(relational.lt_to_le, tag = "equivalent", reason = "Open-name slots are cache indices 0..31 or the PLAIN_NAME/GENERAL_NAME sentinels 255/254; no valid slot equals NAME_CACHE_SLOTS (32).")]
                usize::from(slot) < NAME_CACHE_SLOTS =>
            {
                let cached = self
                    .name_cache
                    .as_mut()
                    .and_then(|cache| cache[usize::from(slot)].as_mut())
                    .expect("cached open slot is initialized");
                let native_hit = names
                    .identity()
                    .is_some_and(|source| cached.stored.matches_native(source, name, expanded));
                if
                // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "matches_fallback checks the same native identity shortcut before lexical comparison, so native_hit is purely an inline fast path.")]
                native_hit || matches_fallback(&cached.stored, name, expanded, names) {
                    cached.open -= 1;
                    true
                } else {
                    false
                }
            }
            Some(slot) => self.pop_uncached_name(slot, name, expanded, names),
            None => false,
        };
        if !matches {
            return Err(malformed("mismatched end element"));
        }
        self.open.pop();
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn pop_uncached_name(
        &mut self,
        slot: u8,
        name: QName,
        expanded: ExpandedName,
        names: &Interner,
    ) -> bool {
        if slot == PLAIN_NAME {
            let matches = self
                .plain
                .last()
                .is_some_and(|open| open.matches(name, expanded, names));
            if matches {
                self.plain.pop();
            }
            matches
        } else {
            let matches = self
                .uncached
                .last()
                .is_some_and(|open| open.matches(name, expanded, names));
            if matches {
                self.uncached.pop();
            }
            matches
        }
    }

    fn pop_public_name(&mut self, name: XmlName<'_>) -> Result<()> {
        let matches = match self.open.last().copied() {
            Some(slot)
                if
                // #[gamma::skip(relational.lt_to_le, tag = "equivalent", reason = "Open-name slots are cache indices 0..31 or the PLAIN_NAME/GENERAL_NAME sentinels 255/254; no valid slot equals NAME_CACHE_SLOTS (32).")]
                usize::from(slot) < NAME_CACHE_SLOTS =>
            {
                if let Some(cache) = self.name_cache.as_mut()
                    && let Some(cached) = cache[usize::from(slot)].as_mut()
                    && cached.stored.matches_public(name)
                {
                    cached.open -= 1;
                    true
                } else {
                    false
                }
            }
            Some(PLAIN_NAME) => {
                let matches = self
                    .plain
                    .last()
                    .is_some_and(|open| open.matches_public(name));
                if matches {
                    self.plain.pop();
                }
                matches
            }
            Some(_) => {
                let matches = self
                    .uncached
                    .last()
                    .is_some_and(|open| open.matches_public(name));
                if matches {
                    self.uncached.pop();
                }
                matches
            }
            None => false,
        };
        if !matches {
            return Err(
                Error::well_formedness(Position::START).with_context("mismatched end element")
            );
        }
        self.open.pop();
        Ok(())
    }

    #[expect(
        clippy::inline_always,
        reason = "fold event ordering checks into the consuming session"
    )]
    #[inline(always)]
    pub(crate) fn push(&mut self, event: &XmlEvent<'_>, names: &Interner) -> Result<()> {
        push_structure!(self, event, XmlEvent, push_name, pop_name, names, expanded)
    }

    #[expect(
        clippy::inline_always,
        reason = "fold structural checks into native and public event consumers"
    )]
    #[inline(always)]
    pub(super) fn push_event(&mut self, event: &EventKind<'_>) -> Result<()> {
        push_structure!(self, event, EventKind, push_public_name, pop_public_name)
    }

    pub(crate) fn finish(&self) -> Result<()> {
        if !self.open.is_empty()
            || self.phase == DocumentPhase::Started
            || (matches!(self.mode, DocumentMode::Document | DocumentMode::Recovery)
                && self.phase != DocumentPhase::Ended)
        {
            return Err(Error::unexpected_eof(Position::START));
        }
        if !self.seen_root && !matches!(self.mode, DocumentMode::Recovery | DocumentMode::Fragments)
        {
            return Err(Error::not_single_root(Position::START));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test assertions")]

    use super::*;
    use crate::model::XmlEvent as PublicEvent;
    use alloc::format;
    use alloc::string::String;
    #[cfg(feature = "std")]
    use alloc::string::ToString;
    use alloc::vec;

    #[cfg(all(
        feature = "std",
        any(feature = "readwrite-dom", feature = "readonly-dom")
    ))]
    #[test]
    fn document_structure_reserves_a_bounded_initial_nesting_stack() {
        let mut names = Interner::new();
        let name = QName::local(names.intern("r"));
        let expanded = ExpandedName::no_namespace(name.local);
        for recover in [false, true] {
            let mut structure = EventStructure::document_with_recovery(recover);
            let reserved = structure.open.capacity();
            assert_eq!(reserved, 32);
            structure.start_scope_document().unwrap();
            for _ in 0..32 {
                structure.push(&start(name, expanded), &names).unwrap();
            }
            assert_eq!(structure.open.len(), 32);
            assert_eq!(structure.open.capacity(), reserved);
            for _ in 0..32 {
                structure
                    .push(&XmlEvent::EndElement { name, expanded }, &names)
                    .unwrap();
            }
            structure.end_scope_document(0).unwrap();
        }
    }

    #[cfg(all(
        feature = "xinclude",
        any(feature = "readwrite-dom", feature = "readonly-dom")
    ))]
    #[test]
    fn zero_campaign_resumed_nonrecovering_checks_reject_a_second_fragment_root() {
        let mut names = Interner::new();
        let local = names.intern("root");
        let name = QName::local(local);
        let expanded = ExpandedName::no_namespace(local);
        let mut fragments = EventStructure::fragments();
        fragments.push(&start(name, expanded), &names).unwrap();
        fragments
            .push(&XmlEvent::EndElement { name, expanded }, &names)
            .unwrap();
        fragments.push(&start(name, expanded), &names).unwrap();

        let mut resumed = fragments.resume_before_last_start(true);
        assert_eq!(
            resumed.push(&start(name, expanded), &names),
            Err(Error::not_single_root(Position::START)),
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn interrupted_campaign_scoped_document_end_requires_a_started_document_and_no_open_elements() {
        let mut fragment = EventStructure::default();
        fragment.begin_scope(0).unwrap();
        assert_eq!(
            fragment.end_scope_document(0).unwrap_err().context(),
            Some("unexpected end of document")
        );
        let mut names = Interner::new();
        let name = QName::local(names.intern("root"));
        let expanded = ExpandedName::no_namespace(name.local);
        let mut document = EventStructure::document();
        document.start_scope_document().unwrap();
        document.begin_scope(0).unwrap();
        document.push_name(name, expanded, &names);
        assert_eq!(
            document.end_scope_document(0).unwrap_err().context(),
            Some("unexpected end of document")
        );
        document.pop_name(name, expanded, &names).unwrap();
        document.end_scope_document(0).unwrap();
    }

    #[test]
    fn uncached_names_preserve_prefixes_and_distinct_expanded_locals() {
        let mut names = Interner::new().without_identity();
        let local = names.intern("leaf");
        let other = names.intern("expanded");
        let prefix = names.intern("p");
        for (name, expanded) in [
            (
                QName::prefixed(prefix, local),
                ExpandedName::no_namespace(local),
            ),
            (QName::local(local), ExpandedName::no_namespace(other)),
        ] {
            let mut structure = EventStructure::fragments();
            structure.push_uncached(name, expanded, &names);
            structure.pop_name(name, expanded, &names).unwrap();
            assert_eq!(structure.depth(), 0);
        }
    }

    #[test]
    fn closing_cached_names_unpins_their_slots() {
        let mut names = Interner::new();
        let name = QName::local(names.intern("cached"));
        let expanded = ExpandedName::no_namespace(name.local);
        let mut structure = EventStructure::fragments();
        structure.push_name(name, expanded, &names);
        structure.push_name(name, expanded, &names);
        let slot = name.local.index() as usize & (NAME_CACHE_SLOTS - 1);
        assert_eq!(
            structure.name_cache.as_ref().unwrap()[slot]
                .as_ref()
                .unwrap()
                .open,
            2
        );
        structure.pop_name(name, expanded, &names).unwrap();
        assert_eq!(
            structure.name_cache.as_ref().unwrap()[slot]
                .as_ref()
                .unwrap()
                .open,
            1
        );
        structure.pop_name(name, expanded, &names).unwrap();
        assert_eq!(
            structure.name_cache.as_ref().unwrap()[slot]
                .as_ref()
                .unwrap()
                .open,
            0
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn a_scope_establishes_fragment_phase_and_nested_scope_is_not_a_second_root() {
        let mut structure = EventStructure::default();
        structure.begin_scope(0).unwrap();
        assert_eq!(structure.phase, DocumentPhase::Fragment);
        assert!(structure.start_scope_document().is_err());
        let mut names = Interner::new();
        let name = QName::local(names.intern("root"));
        let expanded = ExpandedName::no_namespace(name.local);
        let mut structure = EventStructure::document();
        structure.start_scope_document().unwrap();
        structure.push_name(name, expanded, &names);
        structure.seen_root = true;
        structure.begin_scope(0).unwrap();
    }

    #[test]
    #[cfg(all(
        feature = "xinclude",
        any(feature = "readwrite-dom", feature = "readonly-dom")
    ))]
    fn resuming_before_the_last_start_pops_each_kind_of_open_name() {
        let mut names = Interner::new();
        let atoms: Vec<_> = (0..64)
            .map(|index| names.intern(format!("n{index}")))
            .collect();
        let cached = atoms[0];
        let colliding = atoms[1..]
            .iter()
            .copied()
            .find(|atom| atom.index() % 32 == cached.index() % 32)
            .unwrap();
        let prefix = names.intern("p");
        let namespace = names.intern("urn:p");
        let plain = |local| (QName::local(local), ExpandedName::no_namespace(local));
        let general = (
            QName::prefixed(prefix, colliding),
            ExpandedName::new(Some(namespace), colliding),
        );
        let pops = |structure: &EventStructure, open: &[(QName, ExpandedName)]| {
            let mut structure = structure.clone();
            open.iter()
                .rev()
                .all(|&(name, expanded)| structure.pop_name(name, expanded, &names).is_ok())
                && structure.open.is_empty()
        };

        let resumed = EventStructure::resume(
            false,
            false,
            false,
            [plain(cached), plain(colliding), general],
            &names,
        );
        assert_eq!(resumed.phase, DocumentPhase::Fragment);
        assert_eq!(resumed.open.len(), 3);
        assert!(pops(&resumed, &[plain(cached), plain(colliding), general]));
        assert!(!pops(&resumed, &[plain(cached), general, plain(colliding)]));

        let before_general = resumed.resume_before_last_start(true);
        assert!(before_general.seen_root);
        assert!(before_general.uncached.is_empty());
        assert!(pops(&before_general, &[plain(cached), plain(colliding)]));
        let before_plain = before_general.resume_before_last_start(false);
        assert!(!before_plain.seen_root);
        assert!(before_plain.plain.is_empty());
        assert!(pops(&before_plain, &[plain(cached)]));
        let before_cached = before_plain.resume_before_last_start(false);
        let slot = cached.index() as usize & (NAME_CACHE_SLOTS - 1);
        assert_eq!(
            before_cached.name_cache.as_ref().unwrap()[slot]
                .as_ref()
                .unwrap()
                .open,
            0
        );
        assert!(pops(&before_cached, &[]));
        assert!(!pops(&before_cached, &[plain(cached)]));
        assert!(pops(&before_cached.resume_before_last_start(false), &[]));
    }

    #[test]
    #[cfg(feature = "std")]
    fn scoped_document_boundaries_reject_invalid_transitions_without_advancing_state() {
        let mut structure = EventStructure::document();
        let error = structure.begin_scope(0).unwrap_err();
        assert!(error.is_well_formedness());
        assert!(error.to_string().contains("expected start of document"));
        structure.start_scope_document().unwrap();
        let duplicate = structure.start_scope_document().unwrap_err();
        assert!(
            duplicate
                .to_string()
                .contains("duplicate or misplaced start of document")
        );
        structure.end_scope_document(0).unwrap_err();
        structure.begin_scope(0).unwrap();
        structure.end_scope_document(1).unwrap_err();
        structure.end_scope_document(0).unwrap();
        for error in [
            structure.begin_scope(0).unwrap_err(),
            structure.start_scope_document().unwrap_err(),
            structure.end_scope_document(0).unwrap_err(),
        ] {
            assert_eq!(error.category(), crate::ErrorCategory::InvalidState);
            assert!(error.to_string().contains("event after end of document"));
        }
        structure.finish().unwrap();
    }

    #[test]
    #[cfg(feature = "std")]
    fn scoped_fragment_and_recovery_modes_keep_their_distinct_root_rules() {
        let mut fragment = EventStructure::fragments();
        for error in [
            fragment.start_scope_document().unwrap_err(),
            fragment.end_scope_document(0).unwrap_err(),
        ] {
            assert!(error.to_string().contains("not permitted in fragments"));
        }
        fragment.begin_scope(0).unwrap();
        fragment.begin_scope(0).unwrap();
        fragment.finish().unwrap();

        let mut optional = EventStructure::default();
        optional.begin_scope(0).unwrap();
        assert_eq!(
            optional.begin_scope(0).unwrap_err(),
            Error::not_single_root(Position::START)
        );
        optional.finish().unwrap();

        let mut recovery = EventStructure {
            mode: DocumentMode::Recovery,
            ..EventStructure::default()
        };
        recovery.start_scope_document().unwrap();
        recovery.end_scope_document(0).unwrap();
        recovery.finish().unwrap();
        let mut recovery = EventStructure {
            mode: DocumentMode::Recovery,
            ..EventStructure::default()
        };
        recovery.start_scope_document().unwrap();
        recovery.begin_scope(0).unwrap();
        recovery.begin_scope(0).unwrap();
        recovery.end_scope_document(0).unwrap();
        recovery.finish().unwrap();
    }

    #[test]
    fn public_descriptors_preserve_native_event_ordering_checks() {
        type MakeStructure = fn() -> EventStructure;

        let start = || EventKind::StartElement {
            name: XmlName::new("r"),
            attributes: (&[][..]).into(),
            namespaces: (&[][..]).into(),
            empty: false,
        };
        let end = || EventKind::EndElement {
            name: XmlName::new("r"),
        };
        let document = || EventKind::StartDocument { declaration: None };
        let doctype = || {
            EventKind::Doctype(crate::DoctypeInfo {
                name: crate::XmlText::Owned("r".into()),
                public_id: None,
                system_id: None,
            })
        };
        let cases = [
            vec![],
            vec![
                document(),
                EventKind::Comment("comment"),
                EventKind::ProcessingInstruction {
                    target: "pi",
                    data: "value",
                },
                doctype(),
                EventKind::Text("\n"),
                start(),
                EventKind::Text("value"),
                EventKind::CData(" "),
                end(),
                EventKind::Text("\n"),
                EventKind::EndDocument,
            ],
            vec![document(), EventKind::Text("outside")],
            vec![document(), EventKind::CData(" ")],
            vec![document(), EventKind::EntityReference("entity")],
            vec![document(), doctype(), doctype()],
            vec![
                document(),
                start(),
                EventKind::EndElement {
                    name: XmlName::new("wrong"),
                },
            ],
            vec![document(), start(), end(), start()],
            vec![document(), start(), end(), EventKind::EndDocument, end()],
            vec![document(), document()],
            vec![document(), EventKind::EndDocument],
            vec![start(), end(), start(), end()],
            vec![
                EventKind::CData(" "),
                EventKind::Text("outside"),
                start(),
                end(),
            ],
        ];
        let modes: [(&str, MakeStructure); 4] = [
            ("optional", EventStructure::default),
            ("document", EventStructure::document),
            ("fragments", EventStructure::fragments),
            ("recovery", || EventStructure {
                mode: DocumentMode::Recovery,
                ..EventStructure::default()
            }),
        ];
        for (mode, make_structure) in modes {
            for events in &cases {
                let mut native = make_structure();
                let mut public = make_structure();
                let mut native_names = Interner::new();
                for kind in events {
                    let event = PublicEvent::new(kind.clone());
                    let raw = event.to_raw(&mut native_names).unwrap();
                    let expected = native.push(&raw, &native_names);
                    let actual = public.push_event(kind);
                    assert_eq!(actual, expected, "{kind:?}, mode={mode}");
                    if expected.is_err() {
                        break;
                    }
                }
                assert_eq!(public.finish(), native.finish());
            }
        }
    }

    #[test]
    fn public_and_native_names_match_after_the_opening_storage_is_dropped() {
        let cases = [
            XmlName::new("root"),
            XmlName::new("a_long_element_name_that_needs_owned_storage"),
            XmlName {
                prefix: Some("p"),
                local: "element",
                namespace: Some("urn:a-long-namespace-that-needs-owned-storage"),
            },
        ];
        for expected in cases {
            for public_open in [false, true] {
                for identity in [false, true] {
                    let mut structure = EventStructure::fragments();
                    {
                        let local = String::from(expected.local);
                        let prefix = expected.prefix.map(String::from);
                        let namespace = expected.namespace.map(String::from);
                        let name = XmlName {
                            local: &local,
                            prefix: prefix.as_deref(),
                            namespace: namespace.as_deref(),
                        };
                        if public_open {
                            structure.push_event(&public_start(name)).unwrap();
                        } else {
                            let mut names = if identity {
                                Interner::new()
                            } else {
                                Interner::new().without_identity()
                            };
                            let event = PublicEvent::start_element(name);
                            let raw = event.to_raw(&mut names).unwrap();
                            structure.push(&raw, &names).unwrap();
                        }
                    }
                    if public_open {
                        let mut names = Interner::new();
                        names.intern("shift-the-closing-atom");
                        let event = PublicEvent::end_element(expected);
                        let raw = event.to_raw(&mut names).unwrap();
                        structure.push(&raw, &names).unwrap();
                    } else {
                        structure
                            .push_event(&EventKind::EndElement { name: expected })
                            .unwrap();
                    }
                    structure.finish().unwrap();
                }
            }
        }
    }

    #[test]
    fn public_cache_collisions_and_overflow_keep_open_names_pinned() {
        let mut structure = EventStructure::fragments();
        let namespace = Some("urn:a-long-namespace-that-needs-owned-storage");
        let locals: Vec<_> = (0..64).map(|index| format!("element_{index}")).collect();
        let name = |local| XmlName {
            prefix: Some("p"),
            local,
            namespace,
        };
        for local in &locals {
            structure.push_event(&public_start(name(local))).unwrap();
        }
        structure
            .push_event(&public_start(name(&locals[0])))
            .unwrap();
        let mut names = Interner::new();
        let event = PublicEvent::start_element(name(&locals[0]));
        let raw = event.to_raw(&mut names).unwrap();
        structure.push(&raw, &names).unwrap();
        let depth = structure.depth();
        for wrong in [
            XmlName {
                prefix: Some("other"),
                ..name(&locals[0])
            },
            XmlName {
                namespace: Some("urn:other"),
                ..name(&locals[0])
            },
            name("other"),
        ] {
            assert!(
                structure
                    .push_event(&EventKind::EndElement { name: wrong })
                    .is_err()
            );
            assert_eq!(structure.depth(), depth);
        }
        structure
            .push_event(&EventKind::EndElement {
                name: name(&locals[0]),
            })
            .unwrap();
        let event = PublicEvent::end_element(name(&locals[0]));
        let raw = event.to_raw(&mut names).unwrap();
        structure.push(&raw, &names).unwrap();
        for local in locals.iter().rev() {
            structure
                .push_event(&EventKind::EndElement { name: name(local) })
                .unwrap();
        }
        structure.finish().unwrap();
    }

    #[test]
    fn public_cache_hash_collision_still_compares_the_complete_name() {
        let expected = XmlName::new("expected_long_element_name");
        let hash = public_name_hash(expected);
        let slot = usize::from(hash.to_le_bytes()[0]) & (NAME_CACHE_SLOTS - 1);
        let mut structure = EventStructure::fragments();
        structure.name_cache.get_or_insert_with(new_name_cache)[slot] = Some(CachedElementName {
            stored: ElementName::from_public(XmlName::new("another_long_element_name")),
            open: 0,
            public_hash: hash,
        });
        structure.push_event(&public_start(expected)).unwrap();
        structure
            .push_event(&EventKind::EndElement { name: expected })
            .unwrap();
        structure.finish().unwrap();
    }

    #[test]
    fn public_cache_bypass_unpin_and_slot_reuse() {
        let mut short_only = EventStructure::fragments();
        short_only
            .push_event(&public_start(XmlName::new("a")))
            .unwrap();
        short_only
            .push_event(&public_start(XmlName::new("12345678")))
            .unwrap();
        assert!(short_only.name_cache.is_none());

        for cached_name in [
            XmlName::new("123456789"),
            XmlName {
                prefix: Some("p"),
                local: "a",
                namespace: None,
            },
            XmlName {
                prefix: None,
                local: "a",
                namespace: Some("urn:x"),
            },
        ] {
            let mut s = EventStructure::fragments();
            s.push_event(&public_start(cached_name)).unwrap();
            assert!(s.name_cache.is_some(), "expected cache for {cached_name:?}");
        }

        let long = XmlName::new("long_element_name");
        let mut reuse = EventStructure::fragments();
        reuse.push_event(&public_start(long)).unwrap();
        reuse.push_event(&public_start(long)).unwrap();
        assert!(reuse.plain.is_empty());
        assert!(reuse.uncached.is_empty());
        let first_slot = usize::from(reuse.open[0]);
        assert_eq!(reuse.open, [reuse.open[0], reuse.open[0]]);
        assert_eq!(
            reuse.name_cache.as_ref().unwrap()[first_slot]
                .as_ref()
                .unwrap()
                .open,
            2
        );
        reuse
            .push_event(&EventKind::EndElement { name: long })
            .unwrap();
        assert_eq!(
            reuse.name_cache.as_ref().unwrap()[first_slot]
                .as_ref()
                .unwrap()
                .open,
            1
        );
        reuse
            .push_event(&EventKind::EndElement { name: long })
            .unwrap();
        assert_eq!(
            reuse.name_cache.as_ref().unwrap()[first_slot]
                .as_ref()
                .unwrap()
                .open,
            0
        );

        let (probe_local, start) = (0_usize..256)
            .map(|i| format!("probe_element_{i}"))
            .find_map(|local| {
                let home = usize::from(public_name_hash(XmlName::new(&local)).to_le_bytes()[0])
                    & (NAME_CACHE_SLOTS - 1);
                (home >= 2 && home.is_multiple_of(2)).then_some((local, home))
            })
            .expect("found even non-zero home slot");
        let probe = XmlName::new(&probe_local);

        // Reuse when only offset 0 (start) is unpinned, and when only offset 31 (odd slot start-1) is unpinned.
        for free_slot in [
            start,
            (start + NAME_CACHE_SLOTS - 1) & (NAME_CACHE_SLOTS - 1),
        ] {
            let mut full = EventStructure::fragments();
            let cache = full.name_cache.get_or_insert_with(new_name_cache);
            for (idx, entry) in cache.iter_mut().enumerate() {
                let filler = format!("filler_slot_{idx}");
                *entry = Some(CachedElementName {
                    stored: ElementName::from_public(XmlName::new(&filler)),
                    open: usize::from(idx != free_slot),
                    public_hash: public_name_hash(XmlName::new(&filler)),
                });
            }
            full.push_event(&public_start(probe)).unwrap();
            assert!(
                full.plain.is_empty(),
                "free_slot={free_slot} should be reused"
            );
            assert!(full.uncached.is_empty());
            assert_eq!(
                full.open.last().copied(),
                Some(u8::try_from(free_slot).unwrap())
            );
        }
    }

    #[test]
    fn public_uncached_overflow_preserves_prefix_only_and_namespace_only_names() {
        let mut structure = EventStructure::fragments();
        let cache = structure.name_cache.get_or_insert_with(new_name_cache);
        for (idx, entry) in cache.iter_mut().enumerate() {
            let filler = format!("pinned_slot_{idx}");
            *entry = Some(CachedElementName {
                stored: ElementName::from_public(XmlName::new(&filler)),
                open: 1,
                public_hash: public_name_hash(XmlName::new(&filler)),
            });
        }
        let prefix_only = XmlName {
            prefix: Some("p"),
            local: "item",
            namespace: None,
        };
        let ns_only = XmlName {
            prefix: None,
            local: "item",
            namespace: Some("urn:item"),
        };
        structure.push_event(&public_start(prefix_only)).unwrap();
        structure.push_event(&public_start(ns_only)).unwrap();
        assert!(structure.plain.is_empty());
        assert_eq!(structure.uncached.len(), 2);
        assert!(
            structure
                .push_event(&EventKind::EndElement {
                    name: XmlName::new("item"),
                })
                .unwrap_err()
                .is_well_formedness()
        );
        structure
            .push_event(&EventKind::EndElement { name: ns_only })
            .unwrap();
        assert!(
            structure
                .push_event(&EventKind::EndElement {
                    name: XmlName::new("item"),
                })
                .unwrap_err()
                .is_well_formedness()
        );
        structure
            .push_event(&EventKind::EndElement { name: prefix_only })
            .unwrap();
        structure.finish().unwrap();
    }

    #[test]
    fn mismatched_plain_public_end_element_leaves_open_stack_intact() {
        let mut structure = EventStructure::fragments();
        structure
            .push_event(&public_start(XmlName::new("root")))
            .unwrap();
        assert!(
            structure
                .push_event(&EventKind::EndElement {
                    name: XmlName::new("other"),
                })
                .unwrap_err()
                .is_well_formedness()
        );
        structure
            .push_event(&EventKind::EndElement {
                name: XmlName::new("root"),
            })
            .unwrap();
        structure.finish().unwrap();
    }

    fn public_start(name: XmlName<'_>) -> EventKind<'_> {
        EventKind::StartElement {
            name,
            attributes: (&[][..]).into(),
            namespaces: (&[][..]).into(),
            empty: false,
        }
    }

    fn start(name: QName, expanded: ExpandedName) -> XmlEvent<'static> {
        XmlEvent::StartElement {
            name,
            expanded,
            attributes: Vec::new(),
            namespaces: Vec::new(),
            empty: false,
        }
    }

    #[test]
    fn name_cache_eviction_preserves_open_ancestors() {
        let mut names = Interner::new();
        let elements: Vec<_> = (0..40)
            .map(|index| {
                let local = names.intern(format!("element{index}"));
                (QName::local(local), ExpandedName::no_namespace(local))
            })
            .collect();
        let mut structure = EventStructure::fragments();
        for &(name, expanded) in &elements {
            structure.push(&start(name, expanded), &names).unwrap();
        }
        let (name, expanded) = elements[0];
        assert!(
            structure
                .push(&XmlEvent::EndElement { name, expanded }, &names)
                .unwrap_err()
                .is_well_formedness()
        );
        for &(name, expanded) in elements.iter().rev() {
            structure
                .push(&XmlEvent::EndElement { name, expanded }, &names)
                .unwrap();
        }
        structure.finish().unwrap();
    }

    #[test]
    fn shared_and_uncached_frames_close_in_lifo_order() {
        let mut names = Interner::new();
        let elements: Vec<_> = ["a", "a", "b", "a", "c", "b"]
            .map(|local| {
                let local = names.intern(local);
                (QName::local(local), ExpandedName::no_namespace(local))
            })
            .into();
        let mut structure = EventStructure::fragments();
        for &(name, expanded) in &elements {
            structure.push(&start(name, expanded), &names).unwrap();
        }
        for &(name, expanded) in elements.iter().rev() {
            structure
                .push(&XmlEvent::EndElement { name, expanded }, &names)
                .unwrap();
        }
        structure.finish().unwrap();
    }

    #[test]
    fn names_without_an_identity_bypass_the_cache() {
        let mut names = Interner::new();
        let local = names.intern("root");
        let prefix = names.intern("p");
        let namespace = names.intern("urn:p");
        let names = names.without_identity();
        let plain = (QName::local(local), ExpandedName::no_namespace(local));
        let general = (
            QName::prefixed(prefix, local),
            ExpandedName::new(Some(namespace), local),
        );
        let mut structure = EventStructure::fragments();
        for (name, expanded) in [plain, general] {
            structure.push(&start(name, expanded), &names).unwrap();
        }
        assert!(structure.name_cache.is_none());
        assert_eq!(structure.open, [PLAIN_NAME, GENERAL_NAME]);
        let (name, expanded) = plain;
        assert!(
            structure
                .push(&XmlEvent::EndElement { name, expanded }, &names)
                .unwrap_err()
                .is_well_formedness()
        );
        for (name, expanded) in [general, plain] {
            structure
                .push(&XmlEvent::EndElement { name, expanded }, &names)
                .unwrap();
        }
        structure.finish().unwrap();
    }

    #[test]
    fn replacement_interner_does_not_reuse_an_old_atom_identity() {
        let mut names = Interner::new();
        let name = QName::local(names.intern("root"));
        let expanded = ExpandedName::no_namespace(name.local);
        let mut structure = EventStructure::fragments();
        structure.push(&start(name, expanded), &names).unwrap();
        names = Interner::new();
        assert_eq!(names.intern("wrong"), name.local);
        assert!(
            structure
                .push(&XmlEvent::EndElement { name, expanded }, &names)
                .unwrap_err()
                .is_well_formedness()
        );
        names = Interner::new();
        names.intern("root");
        structure
            .push(&XmlEvent::EndElement { name, expanded }, &names)
            .unwrap();
        structure.finish().unwrap();
    }

    #[test]
    fn cached_names_preserve_expanded_namespace_checks() {
        let mut names = Interner::new();
        let name = QName::local(names.intern("leaf"));
        let outer = ExpandedName::new(Some(names.intern("urn:outer")), name.local);
        let inner = ExpandedName::new(Some(names.intern("urn:inner")), name.local);
        let mut structure = EventStructure::fragments();
        structure.push(&start(name, outer), &names).unwrap();
        structure.push(&start(name, inner), &names).unwrap();
        assert!(
            structure
                .push(
                    &XmlEvent::EndElement {
                        name,
                        expanded: outer,
                    },
                    &names,
                )
                .unwrap_err()
                .is_well_formedness()
        );
        for expanded in [inner, outer] {
            structure
                .push(&XmlEvent::EndElement { name, expanded }, &names)
                .unwrap();
        }
        structure.finish().unwrap();
    }

    #[test]
    fn atom_fast_path_retains_lexical_and_expanded_local_fallbacks() {
        let mut names = Interner::new();
        let name = QName {
            prefix: Some(names.intern("p")),
            local: names.intern("leaf"),
        };
        let expanded = ExpandedName::no_namespace(names.intern("expanded"));
        let end = QName::local(names.intern("p:leaf"));
        let mut structure = EventStructure::fragments();
        structure.push(&start(name, expanded), &names).unwrap();
        structure
            .push(
                &XmlEvent::EndElement {
                    name: end,
                    expanded,
                },
                &names,
            )
            .unwrap();
        structure.finish().unwrap();
    }

    #[test]
    fn cross_interner_names_preserve_utf8_and_empty_namespace_boundaries() {
        for (prefix, expanded_local) in [
            (None, "l\u{e9}af"),
            (None, "expanded"),
            (Some("\u{3c0}"), "l\u{e9}af"),
            (Some("\u{3c0}"), "expanded"),
        ] {
            for namespace in [None, Some(""), Some("urn:\u{754c}")] {
                let mut names = Interner::new();
                let name = QName {
                    prefix: prefix.map(|prefix| names.intern(prefix)),
                    local: names.intern("l\u{e9}af"),
                };
                let expanded = ExpandedName::new(
                    namespace.map(|uri| names.intern(uri)),
                    names.intern(expanded_local),
                );
                let mut structure = EventStructure::fragments();
                structure.push(&start(name, expanded), &names).unwrap();
                let mut other = Interner::new();
                other.intern("different atom assignments");
                let name = QName {
                    prefix: prefix.map(|prefix| other.intern(prefix)),
                    local: other.intern("l\u{e9}af"),
                };
                let expanded = ExpandedName::new(
                    namespace.map(|uri| other.intern(uri)),
                    other.intern(expanded_local),
                );
                let wrong_namespace = ExpandedName::new(
                    namespace.is_none().then_some(crate::Atom::EMPTY),
                    expanded.local,
                );
                assert!(
                    structure
                        .push(
                            &XmlEvent::EndElement {
                                name,
                                expanded: wrong_namespace,
                            },
                            &other,
                        )
                        .unwrap_err()
                        .is_well_formedness()
                );
                structure
                    .push(&XmlEvent::EndElement { name, expanded }, &other)
                    .unwrap();
                structure.finish().unwrap();
            }
        }
    }

    #[test]
    fn mixed_pinned_frames_preserve_cross_source_name_checks() {
        let mut names = Interner::new();
        let mut other = Interner::new();
        other.intern("shifted atom assignments");
        let mut structure = EventStructure::fragments();
        let mut endings = Vec::new();
        for index in 0..40 {
            let local = format!("element{index}\u{e9}");
            let name = QName::local(names.intern(&local));
            let expanded = ExpandedName::no_namespace(name.local);
            structure.push(&start(name, expanded), &names).unwrap();
            let end = QName::local(other.intern(&local));
            endings.push((end, ExpandedName::no_namespace(end.local)));
        }
        let plain = QName::local(names.intern("p:leaf"));
        let plain_expanded = ExpandedName::no_namespace(plain.local);
        structure
            .push(&start(plain, plain_expanded), &names)
            .unwrap();
        let general = QName {
            prefix: Some(names.intern("p")),
            local: names.intern("general"),
        };
        let general_expanded = ExpandedName::new(Some(names.intern("urn:general")), general.local);
        structure
            .push(&start(general, general_expanded), &names)
            .unwrap();
        structure
            .push(
                &XmlEvent::EndElement {
                    name: general,
                    expanded: general_expanded,
                },
                &names,
            )
            .unwrap();
        let end = QName {
            prefix: Some(other.intern("p")),
            local: other.intern("leaf"),
        };
        let expanded = ExpandedName::no_namespace(other.intern("p:leaf"));
        for wrong in [
            ExpandedName::no_namespace(end.local),
            ExpandedName::new(Some(crate::Atom::EMPTY), expanded.local),
        ] {
            assert!(
                structure
                    .push(
                        &XmlEvent::EndElement {
                            name: end,
                            expanded: wrong,
                        },
                        &other,
                    )
                    .unwrap_err()
                    .is_well_formedness()
            );
        }
        structure
            .push(
                &XmlEvent::EndElement {
                    name: end,
                    expanded,
                },
                &other,
            )
            .unwrap();
        for (name, expanded) in endings.into_iter().rev() {
            structure
                .push(&XmlEvent::EndElement { name, expanded }, &other)
                .unwrap();
        }
        structure.finish().unwrap();
    }
}
