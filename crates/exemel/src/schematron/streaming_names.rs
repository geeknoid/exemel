use alloc::string::String;
use alloc::vec::Vec;
use core::num::NonZeroUsize;

use crate::{Atom, ExpandedName, Interner, QName, Result};

use super::streaming_atom::StreamingAtom;
use super::streaming_name::StreamingName;

pub(super) type StreamingQName = (Option<StreamingAtom>, StreamingAtom);

pub(super) struct StreamingNames<'a> {
    prepared: &'a Interner,
    names: Interner,
    source: Option<NonZeroUsize>,
    atoms: Vec<Option<StreamingAtom>>,
}

impl<'a> StreamingNames<'a> {
    #[cfg(test)]
    pub(super) fn set_instance_name_limit(&mut self, maximum: usize) {
        self.names.set_name_limits(maximum, usize::MAX);
    }

    pub(super) fn new(prepared: &'a Interner) -> Self {
        Self {
            prepared,
            names: Interner::new(),
            source: None,
            atoms: Vec::with_capacity(
                // #[gamma::skip(literal.int_increment, literal.int_decrement, literal.int_to_one, literal.int_to_zero, tag="equivalent", reason="prepare always resizes this growable name cache to the source interner extent; initial reservation changes neither names nor limits.")]
                64,
            ),
        }
    }

    pub(super) fn prepare(&mut self, source: &Interner) {
        let identity = source.identity();
        if identity.is_none() || self.source != identity {
            self.atoms.clear();
            self.source = identity;
        }
        self.atoms.resize(source.len(), None);
    }

    fn atom(&mut self, atom: Atom, source: &Interner) -> Result<StreamingAtom> {
        let slot = self.atoms.get_mut(atom.index() as usize).ok_or_else(|| {
            super::error::err("streaming event atom does not belong to its supplied interner")
        })?;
        if let Some(imported) = *slot {
            return Ok(imported);
        }
        let text = source.resolve(atom);
        let imported = match self.prepared.get(text) {
            Some(atom) => StreamingAtom::Schema(atom),
            None => StreamingAtom::Instance(self.names.try_intern(text)?),
        };
        *slot = Some(imported);
        Ok(imported)
    }

    pub(super) fn expanded(
        &mut self,
        name: ExpandedName,
        source: &Interner,
    ) -> Result<StreamingName> {
        Ok(StreamingName {
            namespace: name
                .namespace
                .map(|atom| self.atom(atom, source))
                .transpose()?
                .filter(|&atom| atom != StreamingAtom::Schema(Atom::EMPTY)),
            local: self.atom(name.local, source)?,
        })
    }

    pub(super) fn qname(&mut self, name: QName, source: &Interner) -> Result<StreamingQName> {
        Ok((
            name.prefix
                .map(|atom| self.atom(atom, source))
                .transpose()?,
            self.atom(name.local, source)?,
        ))
    }

    pub(super) fn resolve(&self, name: StreamingAtom) -> &str {
        match name {
            StreamingAtom::Schema(atom) => self.prepared.resolve(atom),
            StreamingAtom::Instance(atom) => self.names.resolve(atom),
        }
    }

    pub(super) fn display(&self, (prefix, local): StreamingQName) -> String {
        let local = self.resolve(local);
        match prefix {
            Some(prefix) => {
                let prefix = self.resolve(prefix);
                let mut text = String::with_capacity(prefix.len() + 1 + local.len());
                text.push_str(prefix);
                text.push(':');
                text.push_str(local);
                text
            }
            None => String::from(local),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString as _;

    #[test]
    fn name_translation_caches_survive_repeated_preparation_of_the_same_source() {
        let prepared = Interner::new();
        let mut source = Interner::new();
        let atom = source.intern("instance-name");
        let mut imported = StreamingNames::new(&prepared);
        imported.prepare(&source);
        let first = imported
            .qname(QName::local(atom), &source)
            .expect("instance translation");
        assert_eq!(imported.atoms[atom.index() as usize], Some(first.1));
        let cached = imported.atoms.clone();
        imported.prepare(&source);
        assert_eq!(imported.atoms, cached);
        assert_eq!(
            imported
                .qname(QName::local(atom), &source)
                .expect("cached translation"),
            first
        );
    }

    #[test]
    fn sources_without_identities_never_share_cached_atom_translations() {
        let prepared = Interner::new();
        let mut first = Interner::new().without_identity();
        let mut second = Interner::new().without_identity();
        let first_atom = first.intern("first-instance");
        let second_atom = second.intern("second-instance");
        assert_eq!(first_atom, second_atom);
        let mut imported = StreamingNames::new(&prepared);
        imported.prepare(&first);
        let name = imported
            .qname(QName::local(first_atom), &first)
            .expect("first translation");
        assert_eq!(imported.resolve(name.1), "first-instance");
        imported.prepare(&second);
        let name = imported
            .qname(QName::local(second_atom), &second)
            .expect("second translation");
        assert_eq!(imported.resolve(name.1), "second-instance");
    }

    #[test]
    fn prefixed_display_reserves_the_complete_lexical_name_without_excess_capacity() {
        let mut prepared = Interner::new();
        let prefix = prepared.intern("pre");
        let local = prepared.intern("local");
        let imported = StreamingNames::new(&prepared);
        let display = imported.display((
            Some(StreamingAtom::Schema(prefix)),
            StreamingAtom::Schema(local),
        ));
        assert_eq!(display, "pre:local");
        assert_eq!(display.capacity(), display.len());
    }

    #[test]
    fn expanded_local_name_admission_failure_is_returned_without_caching_a_translation() {
        let prepared = Interner::new();
        let mut source = Interner::new();
        let local = source.intern("new-instance-name");
        let mut imported = StreamingNames::new(&prepared);
        imported.prepare(&source);
        imported.set_instance_name_limit(0);
        let name = ExpandedName::no_namespace(local);
        let error = imported
            .expanded(name, &source)
            .expect_err("the name budget is full");
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        imported.set_instance_name_limit(1);
        let translated = imported
            .expanded(name, &source)
            .expect("one more admitted name");
        assert_eq!(imported.resolve(translated.local), "new-instance-name");
    }

    #[test]
    fn translations_follow_source_identity_and_keep_prepared_and_prior_names_stable() {
        let mut prepared = Interner::new();
        let known = prepared.intern("known");
        let mut imported = StreamingNames::new(&prepared);
        let mut first = Interner::new();
        let first_atom = first.intern("first");
        imported.prepare(&first);
        let first_name = imported
            .qname(QName::local(first_atom), &first)
            .expect("first name");
        assert_eq!(imported.resolve(first_name.1), "first");
        assert_eq!(imported.resolve(StreamingAtom::Schema(known)), "known");

        let mut second = Interner::new();
        let second_atom = second.intern("second");
        assert_eq!(first_atom, second_atom);
        imported.prepare(&second);
        let second_name = imported
            .qname(QName::local(second_atom), &second)
            .expect("second name");
        assert_eq!(imported.resolve(second_name.1), "second");
        assert_ne!(first_name, second_name);
        let first_in_second = second.intern("first");
        imported.prepare(&second);
        assert_eq!(
            imported
                .qname(QName::local(first_in_second), &second)
                .expect("same text"),
            first_name
        );
        imported.prepare(&first);
        assert_eq!(
            imported
                .qname(QName::local(first_atom), &first)
                .expect("original source"),
            first_name
        );
    }

    #[test]
    fn invalid_source_atoms_fail_before_interning() {
        let mut other = Interner::new();
        let atom = other.intern("not-in-source");
        let source = Interner::new();
        let prepared = Interner::new();
        let mut imported = StreamingNames::new(&prepared);
        imported.prepare(&source);
        let before = imported.names.len();
        let error = imported
            .qname(QName::local(atom), &source)
            .expect_err("unprepared name must fail");
        assert!(
            error
                .to_string()
                .contains("streaming event atom does not belong to its supplied interner")
        );
        assert_eq!(imported.names.len(), before);
    }

    #[test]
    fn invalid_prefix_and_namespace_atoms_fail_before_the_local_name() {
        let mut other = Interner::new();
        other.intern("first");
        let foreign = other.intern("second");
        let mut source = Interner::new();
        let local = source.intern("local");
        let prepared = Interner::new();
        let mut imported = StreamingNames::new(&prepared);
        imported.prepare(&source);
        let prefixed = QName {
            prefix: Some(foreign),
            local,
        };
        let namespaced = ExpandedName {
            namespace: Some(foreign),
            local,
        };
        imported
            .qname(prefixed, &source)
            .expect_err("foreign prefix must fail");
        imported
            .expanded(namespaced, &source)
            .expect_err("foreign namespace must fail");
        assert_eq!(imported.names.len(), Interner::new().len());
    }
}
