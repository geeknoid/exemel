use super::unsupported;
use crate::{Atom, Interner, Result};
use alloc::string::String;
use alloc::vec::Vec;
use core::num::NonZeroUsize;

#[derive(Debug, Default)]
pub(super) struct NameSlots {
    source: Option<NonZeroUsize>,
    fields: Vec<(u32, usize)>,
    attrs: Vec<(u32, usize)>,
}

impl NameSlots {
    #[cfg(all(test, feature = "std"))]
    pub(super) fn campaign_storage(&self) -> usize {
        self.fields.capacity() + self.attrs.capacity()
    }

    pub(super) fn prepare(&mut self, names: &Interner) {
        let identity = names.identity();
        if identity.is_none() || identity != self.source {
            self.fields.clear();
            self.attrs.clear();
            self.source = identity;
        }
    }

    fn lookup(
        cache: &mut Vec<(u32, usize)>,
        atom: Atom,
        local: &str,
        declared: &[String],
        error: &str,
    ) -> Result<usize> {
        let key = atom.index();
        match cache.binary_search_by_key(&key, |&(atom, _)| atom) {
            Ok(index) => Ok(cache[index].1),
            Err(index) => {
                let slot = declared
                    .iter()
                    .position(|name| name == local)
                    .ok_or_else(|| unsupported(error))?;
                if cache.capacity() == 0 {
                    cache.reserve(declared.len());
                }
                cache.insert(index, (key, slot));
                Ok(slot)
            }
        }
    }

    pub(super) fn field(&mut self, atom: Atom, local: &str, declared: &[String]) -> Result<usize> {
        Self::lookup(
            &mut self.fields,
            atom,
            local,
            declared,
            "unexpected source element or attribute",
        )
    }

    pub(super) fn attribute(
        &mut self,
        atom: Atom,
        local: &str,
        declared: &[String],
    ) -> Result<usize> {
        Self::lookup(
            &mut self.attrs,
            atom,
            local,
            declared,
            "unexpected record attribute",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    #[test]
    #[expect(
        clippy::unwrap_used,
        reason = "asserting the exact rejected-field diagnostic"
    )]
    fn dec10_unknown_fields_report_the_precise_structure_error() {
        let mut names = Interner::new();
        let atom = names.intern("not-declared");
        let mut slots = NameSlots::default();
        slots.prepare(&names);
        assert_eq!(
            slots
                .field(atom, "not-declared", &[])
                .unwrap_err()
                .context(),
            Some("non-streamable XSLT: unexpected source element or attribute")
        );
    }

    #[test]
    fn interrupted_campaign_slot_caches_reuse_known_sources_but_not_unidentified_sources() {
        let declared = [String::from("a"), String::from("b")];
        let mut names = Interner::new();
        let atom = names.intern("a");
        let mut slots = NameSlots::default();
        slots.prepare(&names);
        assert_eq!(slots.field(atom, "a", &declared).expect("known field"), 0);
        slots.prepare(&names);
        assert_eq!(slots.fields.len(), 1);
        let mut unknown = Interner::new().without_identity();
        let first = unknown.intern("a");
        slots.prepare(&unknown);
        assert_eq!(
            slots
                .field(first, "a", &declared)
                .expect("first anonymous source"),
            0
        );
        let mut other = Interner::new().without_identity();
        let second = other.intern("b");
        assert_eq!(first, second);
        slots.prepare(&other);
        assert_eq!(
            slots
                .field(second, "b", &declared)
                .expect("second anonymous source"),
            1
        );
    }

    #[test]
    fn interrupted_campaign_slot_caches_reserve_all_declared_slots_only_once() {
        let declared: Vec<_> = (0..32).map(|i| format!("n{i}")).collect();
        let mut names = Interner::new();
        let mut slots = NameSlots::default();
        slots.prepare(&names);
        let mut capacity = 0;
        for (index, local) in declared.iter().take(3).enumerate() {
            let atom = names.intern(local);
            assert_eq!(
                slots.field(atom, local, &declared).expect("declared slot"),
                index
            );
            if index == 0 {
                capacity = slots.fields.capacity();
                assert!(capacity >= declared.len());
            } else {
                assert_eq!(slots.fields.capacity(), capacity);
            }
        }
    }

    #[test]
    fn slots_follow_source_identity_and_separate_attributes_from_fields() {
        let fields = [String::from("a"), String::from("b")];
        let attrs = [String::from("b"), String::from("a")];
        let mut slots = NameSlots::default();
        let mut first = Interner::new();
        let a = first.intern("a");
        slots.prepare(&first);
        assert_eq!(slots.field(a, "a", &fields).expect("known field"), 0);
        assert_eq!(slots.attribute(a, "a", &attrs).expect("known attribute"), 1);
        let mut second = Interner::new();
        let b = second.intern("b");
        assert_eq!(a, b);
        slots.prepare(&second);
        assert_eq!(slots.field(b, "b", &fields).expect("different source"), 1);
        first.freeze();
        second.freeze();
        slots.prepare(&first);
        assert_eq!(slots.field(a, "a", &fields).expect("frozen first"), 0);
        slots.prepare(&second);
        assert_eq!(slots.attribute(b, "b", &attrs).expect("frozen second"), 0);
        slots
            .field(b, "missing", &[])
            .expect_err("unprepared field must fail");
    }
}
