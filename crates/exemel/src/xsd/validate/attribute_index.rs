//! Declaration slots indexed by expanded name; declaration order remains unchanged.

use super::model::{AttributeDecl, ComplexType};
#[cfg(any(test, not(exemel_seeded_hash)))]
use alloc::vec::Vec;
#[cfg(test)]
use core::cell::Cell;
#[cfg(exemel_seeded_hash)]
use hashbrown::HashTable;

#[cfg(test)]
std::thread_local! {
    static REHASHES: Cell<usize> = const { Cell::new(0) };
    pub(super) static NAME_PROBES: Cell<usize> = const { Cell::new(0) };
}

/// Types with at least 32 attribute uses get an index; below that a linear scan is cheaper. The
/// cutoff only changes speed. The `xsd_attribute_width` benchmarks in `benches/xsd/preparation.rs`
/// measure widths on each side of it.
pub(super) const MIN_INDEXED_ATTRIBUTES: usize = 32;

/// Declaration slots indexed by expanded name.
///
/// Uses a per-index seeded `ahash::RandomState` table when runtime entropy is available so neither
/// untrusted schemas nor untrusted instance attributes can trigger deterministic hash collisions,
/// and falls back to an ordered sorted-slot index on targets without seeded hashing.
#[cfg(exemel_seeded_hash)]
#[derive(Debug)]
pub(super) struct AttributeIndex {
    hasher: ahash::RandomState,
    slots: HashTable<u32>,
}

/// Deterministic ordered fallback when runtime hash seeding is unavailable.
#[cfg(any(test, not(exemel_seeded_hash)))]
#[derive(Debug)]
pub(super) struct OrderedAttributeIndex {
    slots: Vec<u32>,
}

#[cfg(not(exemel_seeded_hash))]
pub(super) type AttributeIndex = OrderedAttributeIndex;

impl AttributeIndex {
    pub(super) fn new(ct: &ComplexType) -> Option<Self> {
        if ct.attributes.len() < MIN_INDEXED_ATTRIBUTES {
            return None;
        }
        Self::build(&ct.attributes)
    }

    fn build(declarations: &[AttributeDecl]) -> Option<Self> {
        Self::build_with_capacity(
            declarations,
            // #[gamma::skip(expr.increment, expr.decrement, tag="equivalent", reason="The sole production caller admits at least 32 declarations, so either neighboring capacity is representable. This is only an initial hash-table reservation; insertion still retains every declaration.")]
            declarations.len(),
        )
    }

    /// Builds the index into a table that first reserves `capacity` slots.
    #[cfg(exemel_seeded_hash)]
    fn build_with_capacity(declarations: &[AttributeDecl], capacity: usize) -> Option<Self> {
        Self::allocate_slots(declarations.len(), capacity).and_then(|(count, mut slots)| {
            let hasher = ahash::RandomState::new();
            for slot in 0..count {
                let decl = &declarations[slot as usize];
                let hash = hasher.hash_one((decl.namespace.as_deref(), decl.name.as_str()));
                // Keep the original first-match/prohibited rules if a component contains duplicates.
                if slots
                    .find(hash, |&other: &u32| {
                        same_name(
                            &declarations[other as usize],
                            decl.namespace.as_deref(),
                            &decl.name,
                        )
                    })
                    .is_some()
                {
                    return None;
                }
                slots.insert_unique(hash, slot, |&other| {
                    #[cfg(test)]
                    REHASHES.with(|count| count.set(count.get() + 1));
                    let other_decl = &declarations[other as usize];
                    hasher.hash_one((other_decl.namespace.as_deref(), other_decl.name.as_str()))
                });
            }
            Some(Self { hasher, slots })
        })
    }

    #[cfg(exemel_seeded_hash)]
    #[inline]
    fn allocate_slots(count: usize, capacity: usize) -> Option<(u32, HashTable<u32>)> {
        let count = u32::try_from(count).ok()?;
        Some((count, HashTable::with_capacity(capacity)))
    }

    #[cfg(exemel_seeded_hash)]
    pub(super) fn find(
        &self,
        declarations: &[AttributeDecl],
        ns: Option<&str>,
        local: &str,
    ) -> Option<usize> {
        self.slots
            .find(self.hasher.hash_one((ns, local)), |&slot| {
                same_name(&declarations[slot as usize], ns, local)
            })
            .map(|&slot| slot as usize)
    }
}

#[cfg(any(test, not(exemel_seeded_hash)))]
impl OrderedAttributeIndex {
    /// Builds the ordered fallback index on targets without seeded hashing.
    fn build_with_capacity(declarations: &[AttributeDecl], capacity: usize) -> Option<Self> {
        Self::allocate_slots(declarations.len(), capacity).and_then(|(count, mut slots)| {
            slots.extend(0..count);
            slots.sort_unstable_by(|&left, &right| {
                let left = &declarations[left as usize];
                let right = &declarations[right as usize];
                (left.namespace.as_deref(), left.name.as_str())
                    .cmp(&(right.namespace.as_deref(), right.name.as_str()))
            });
            for pair in slots.windows(2) {
                let left = &declarations[pair[0] as usize];
                let right = &declarations[pair[1] as usize];
                if left.namespace.as_deref() == right.namespace.as_deref()
                    && left.name == right.name
                {
                    return None;
                }
            }
            Some(Self { slots })
        })
    }

    #[inline]
    fn allocate_slots(count: usize, capacity: usize) -> Option<(u32, Vec<u32>)> {
        let count = u32::try_from(count).ok()?;
        Some((count, Vec::with_capacity(capacity)))
    }

    pub(super) fn find(
        &self,
        declarations: &[AttributeDecl],
        ns: Option<&str>,
        local: &str,
    ) -> Option<usize> {
        self.slots
            .binary_search_by(|&slot| {
                #[cfg(test)]
                NAME_PROBES.with(|count| count.set(count.get() + 1));
                let decl = &declarations[slot as usize];
                (decl.namespace.as_deref(), decl.name.as_str()).cmp(&(ns, local))
            })
            .ok()
            .map(|idx| self.slots[idx] as usize)
    }
}

#[cfg(exemel_seeded_hash)]
fn same_name(decl: &AttributeDecl, ns: Option<&str>, local: &str) -> bool {
    #[cfg(test)]
    NAME_PROBES.with(|count| count.set(count.get() + 1));
    decl.name == local && decl.namespace.as_deref() == ns
}

#[cfg(all(test, feature = "std"))]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test fixtures must compile")]

    use super::*;
    use crate::dom::ReadOnlyDocument as Document;
    use crate::stream::adapters::StringEventReader;
    use crate::xsd::Schema;

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn campaign_attribute_slot_admission_rejects_unrepresentable_counts_before_allocation() {
        let maximum = u32::MAX as usize;
        let (count, slots) =
            AttributeIndex::allocate_slots(maximum, 0).expect("representable count");
        assert_eq!(count, u32::MAX);
        assert_eq!(slots.capacity(), 0);
        assert!(AttributeIndex::allocate_slots(maximum + 1, usize::MAX).is_none());
    }
    use crate::xsd::validate::model::{TypeDef, TypeRef};
    use alloc::string::String;
    use core::fmt::Write as _;

    #[test]
    fn zero_dec11_attribute_index_admission_and_complete_slot_building_are_composed() {
        let schema = crate::xsd::validate::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="T"><xs:attribute name="a"/><xs:attribute name="b"/></xs:complexType></xs:schema>"#,
            &|_| None,
        ).expect("schema");
        let declarations = &schema.complex_types["T"].attributes;
        #[cfg(target_pointer_width = "64")]
        assert!(AttributeIndex::allocate_slots(u32::MAX as usize + 1, usize::MAX).is_none());
        let index = AttributeIndex::build_with_capacity(declarations, 2).expect("index");
        assert_eq!(index.find(declarations, None, "a"), Some(0));
        assert_eq!(index.find(declarations, None, "b"), Some(1));
    }

    #[test]
    fn gamma_ordered_attribute_index_fallback_sorts_deduplicates_and_checks_capacity() {
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:a="urn:a" targetNamespace="urn:a">
                          <xs:attribute name="a" type="xs:int"/>
                          <xs:element name="r"><xs:complexType>
                            <xs:attribute name="b" type="xs:int"/>
                            <xs:attribute ref="a:a"/>
                            <xs:attribute name="c" type="xs:int"/>
                            <xs:attribute name="a" type="xs:int"/>
                          </xs:complexType></xs:element>
                        </xs:schema>"#;
        let schema = Schema::compile(Document::parse(StringEventReader::from_str(source)).unwrap())
            .unwrap()
            .into_result()
            .unwrap();
        let TypeRef::Inline(def) = &schema.inner.elements.values().next().unwrap().type_ref else {
            unreachable!("inline fixture")
        };
        let TypeDef::Complex(ct) = def.as_ref() else {
            unreachable!("complex fixture")
        };
        let decls = &ct.attributes;
        let index = OrderedAttributeIndex::build_with_capacity(decls, 10).unwrap();
        assert_eq!(index.slots.len(), 4);
        assert_eq!(index.slots.capacity(), 10);
        assert_eq!(index.find(decls, None, "a"), Some(3));
        assert_eq!(index.find(decls, None, "b"), Some(0));
        assert_eq!(index.find(decls, None, "c"), Some(2));
        assert_eq!(index.find(decls, Some("urn:a"), "a"), Some(1));
        assert_eq!(index.find(decls, Some("urn:other"), "a"), None);
        assert_eq!(index.find(decls, None, "missing"), None);

        // Duplicate after a smaller unique entry lives at window (1, 2), killing windows(3) too.
        let dup = alloc::vec![decls[1].clone(), decls[0].clone(), decls[1].clone()];
        assert!(OrderedAttributeIndex::build_with_capacity(&dup, 3).is_none());

        // Adjacent entries sharing a local name in different namespaces are distinct.
        let same_local_diff_ns = alloc::vec![decls[3].clone(), decls[1].clone()];
        let diff_ns_index = OrderedAttributeIndex::build_with_capacity(&same_local_diff_ns, 2)
            .expect("different namespaces must not collide as duplicates");
        assert_eq!(diff_ns_index.find(&same_local_diff_ns, None, "a"), Some(0));
        assert_eq!(
            diff_ns_index.find(&same_local_diff_ns, Some("urn:a"), "a"),
            Some(1)
        );

        let (count, slots) = OrderedAttributeIndex::allocate_slots(2, 6).unwrap();
        assert_eq!(count, 2);
        assert_eq!(slots.capacity(), 6);
        #[cfg(target_pointer_width = "64")]
        assert!(OrderedAttributeIndex::allocate_slots(u32::MAX as usize + 1, 0).is_none());
    }

    #[test]
    fn duplicate_declarations_keep_the_ordered_fallback() {
        let mut source = String::from(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType>"#,
        );
        for slot in 0..32 {
            write!(source, r#"<xs:attribute name="a{slot}" type="xs:int"/>"#).unwrap();
        }
        source.push_str("</xs:complexType></xs:element></xs:schema>");
        let schema =
            Schema::compile(Document::parse(StringEventReader::from_str(&source)).unwrap())
                .unwrap()
                .into_result()
                .unwrap();
        let TypeRef::Inline(def) = &schema.inner.elements.values().next().unwrap().type_ref else {
            unreachable!("inline fixture")
        };
        let TypeDef::Complex(ct) = def.as_ref() else {
            unreachable!("complex fixture")
        };
        REHASHES.with(|count| count.set(0));
        assert!(AttributeIndex::new(ct).is_some());
        assert_eq!(REHASHES.with(Cell::get), 0);
        let mut duplicate = ct.as_ref().clone();
        duplicate.attributes.push(duplicate.attributes[0].clone());
        assert!(AttributeIndex::new(&duplicate).is_none());
        duplicate.attributes[0].prohibited = true;
        assert!(AttributeIndex::new(&duplicate).is_none());
    }

    #[test]
    fn shared_local_names_resolve_by_namespace() {
        let mut source = String::from(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:t" targetNamespace="urn:t"><xs:attribute name="a0" type="xs:int"/><xs:element name="r"><xs:complexType>"#,
        );
        for slot in 0..32 {
            write!(source, r#"<xs:attribute name="a{slot}" type="xs:int"/>"#).unwrap();
        }
        source.push_str(r#"<xs:attribute ref="t:a0"/></xs:complexType></xs:element></xs:schema>"#);
        let schema =
            Schema::compile(Document::parse(StringEventReader::from_str(&source)).unwrap())
                .unwrap()
                .into_result()
                .unwrap();
        let TypeRef::Inline(def) = &schema.inner.elements.values().next().unwrap().type_ref else {
            unreachable!("inline fixture")
        };
        let TypeDef::Complex(ct) = def.as_ref() else {
            unreachable!("complex fixture")
        };
        let index = AttributeIndex::new(ct).unwrap();
        let qualified = ct
            .attributes
            .iter()
            .position(|decl| decl.namespace.as_deref() == Some("urn:t"))
            .unwrap();
        let local = ct
            .attributes
            .iter()
            .position(|decl| decl.namespace.is_none() && decl.name == "a0")
            .unwrap();
        assert_eq!(index.find(&ct.attributes, None, "a0"), Some(local));
        assert_eq!(
            index.find(&ct.attributes, Some("urn:t"), "a0"),
            Some(qualified)
        );
        assert_eq!(index.find(&ct.attributes, Some("urn:x"), "a0"), None);
        assert_eq!(index.find(&ct.attributes, None, "a32"), None);
        assert_eq!(index.find(&ct.attributes, None, ""), None);
        assert_eq!(index.find(&ct.attributes, Some("urn:t"), ""), None);

        // A table that grows while it is built rehashes the slots it already holds.
        let grown = AttributeIndex::build_with_capacity(&ct.attributes, 0).unwrap();
        for (slot, decl) in ct.attributes.iter().enumerate() {
            assert_eq!(
                grown.find(&ct.attributes, decl.namespace.as_deref(), &decl.name),
                Some(slot)
            );
        }
    }

    #[test]
    fn indexed_lookup_matches_linear_lookup_at_each_width() {
        for width in [4_usize, 16, 31, 32, 33, 64, 128, 129, 512] {
            let mut source = String::from(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType>"#,
            );
            for slot in 0..width {
                write!(source, r#"<xs:attribute name="a{slot}" type="xs:int"/>"#).unwrap();
            }
            source.push_str("</xs:complexType></xs:element></xs:schema>");
            let schema =
                Schema::compile(Document::parse(StringEventReader::from_str(&source)).unwrap())
                    .unwrap()
                    .into_result()
                    .unwrap();
            let decl = schema.inner.elements.values().next().unwrap();
            let TypeRef::Inline(def) = &decl.type_ref else {
                unreachable!("inline fixture")
            };
            let TypeDef::Complex(ct) = def.as_ref() else {
                unreachable!("complex fixture")
            };
            assert_eq!(AttributeIndex::new(ct).is_some(), width >= 32);
            let indexed = AttributeIndex::build(&ct.attributes).unwrap();
            let mut linear_comparisons = 0;
            for (expected, attribute) in ct.attributes.iter().enumerate() {
                let name = attribute.name.as_str();
                assert_eq!(
                    ct.attributes.iter().position(|decl| {
                        linear_comparisons += 1;
                        decl.namespace.is_none() && decl.name == name
                    }),
                    Some(expected)
                );
                assert_eq!(indexed.find(&ct.attributes, None, name), Some(expected));
            }
            assert_eq!(linear_comparisons, width * (width + 1) / 2);
        }
    }
}
