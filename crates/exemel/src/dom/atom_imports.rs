use alloc::boxed::Box;
use core::num::NonZeroUsize;

use crate::Atom;

type Translations<const N: usize> = [Option<(Atom, Atom)>; N];

#[derive(Debug)]
pub(super) struct AtomImports<const RECENT: usize = 64, const PINNED: usize = 32> {
    source: Option<NonZeroUsize>,
    recent: Translations<RECENT>,
    pinned: Option<Box<Translations<PINNED>>>,
}

impl<const RECENT: usize, const PINNED: usize> AtomImports<RECENT, PINNED> {
    pub(super) const fn new() -> Self {
        assert!(
            RECENT.is_power_of_two(),
            "the recent-import cache size must be a power of two"
        );
        Self {
            source: None,
            recent: [None; RECENT],
            pinned: None,
        }
    }

    #[cfg(any(
        feature = "readonly-dom",
        all(feature = "xinclude", feature = "readwrite-dom")
    ))]
    pub(super) const fn source(&self) -> Option<NonZeroUsize> {
        self.source
    }

    pub(super) fn prepare(&mut self, source: Option<NonZeroUsize>) {
        if self.source != source {
            self.recent.fill(None);
            self.pinned = None;
            self.source = source;
        }
    }

    #[expect(
        clippy::inline_always,
        reason = "avoid an extra call per name in both direct construction loops"
    )]
    #[inline(always)]
    pub(super) fn get(&mut self, atom: Atom) -> Option<Atom> {
        self.source?;
        let index = atom.index() as usize;
        let slot = index & (RECENT - 1);
        if let Some((source, imported)) = self.recent[slot]
            && source == atom
        {
            return Some(imported);
        }
        if index < PINNED
            && let Some(pinned) = &self.pinned
            && let Some((source, imported)) = pinned[index]
            && source == atom
        {
            self.recent[slot] = Some((source, imported));
            return Some(imported);
        }
        None
    }

    pub(super) fn insert(&mut self, atom: Atom, imported: Atom) {
        let index = atom.index() as usize;
        let slot = index & (RECENT - 1);
        // Retain early names when a later atom evicts them from the bounded cache.
        if self.source.is_some()
            && index >= RECENT
            && let Some((source, imported)) = self.recent[slot]
            && (source.index() as usize) < PINNED
        {
            self.pinned.get_or_insert_with(|| Box::new([None; PINNED]))[source.index() as usize] =
                Some((source, imported));
        }
        self.recent[slot] = Some((atom, imported));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Interner;
    use alloc::format;
    use alloc::vec::Vec;

    fn atom(index: u32) -> Atom {
        let mut names = Interner::new();
        let mut atoms: Vec<_> = ["", "xml", "xmlns", crate::XML_NS_URI, crate::XMLNS_NS_URI]
            .map(|name| names.get(name).expect("predefined name"))
            .into();
        while atoms.len() <= index as usize {
            atoms.push(names.intern(format!("atom{}", atoms.len())));
        }
        atoms[index as usize]
    }

    #[test]
    fn early_imports_survive_boundary_evictions_and_are_promoted_on_lookup() {
        for later in [4, 8, 12] {
            let mut imports = AtomImports::<4, 8>::new();
            imports.prepare(NonZeroUsize::new(1));
            let early = atom(0);
            let value = atom(100);
            imports.insert(early, value);
            imports.insert(atom(later), atom(100 + later));
            assert_eq!(imports.get(early), Some(value));
            assert_eq!(imports.recent[0], Some((early, value)));
            assert_eq!(imports.get(early), Some(value));
        }
    }

    #[test]
    fn pinned_lookup_rejects_the_first_index_outside_its_table() {
        let mut imports = AtomImports::<4, 8>::new();
        imports.prepare(NonZeroUsize::new(1));
        imports.insert(atom(0), atom(100));
        imports.insert(atom(4), atom(104));
        assert_eq!(imports.get(atom(8)), None);
        assert_eq!(imports.get(atom(0)), Some(atom(100)));
    }

    #[test]
    fn repeated_low_imports_and_identityless_imports_do_not_allocate_a_pinned_table() {
        for identity in [None, NonZeroUsize::new(1)] {
            let mut imports = AtomImports::<4, 8>::new();
            imports.prepare(identity);
            imports.insert(atom(0), atom(100));
            imports.insert(atom(0), atom(100));
            assert!(imports.pinned.is_none());
            if identity.is_none() {
                imports.insert(atom(4), atom(104));
                assert!(imports.pinned.is_none());
                assert_eq!(imports.get(atom(0)), None);
            }
        }
    }

    #[test]
    fn preparing_the_same_source_preserves_imports_but_changing_it_invalidates_them() {
        let mut imports = AtomImports::<4, 8>::new();
        imports.prepare(NonZeroUsize::new(1));
        imports.insert(atom(0), atom(100));
        imports.prepare(NonZeroUsize::new(1));
        assert_eq!(imports.get(atom(0)), Some(atom(100)));
        imports.prepare(NonZeroUsize::new(2));
        assert_eq!(imports.get(atom(0)), None);
    }
}
