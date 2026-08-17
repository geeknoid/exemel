use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::mem;

/// Entries kept in the linear list before switching to a `BTreeMap`. The cutoff only changes
/// speed.
pub(super) const INDEX_THRESHOLD: usize = 512;

/// Address lookup only; callers must check the stored name before reusing a result.
pub(super) enum ReferenceMemo<T> {
    Small(Vec<(usize, T)>),
    Indexed(BTreeMap<usize, T>),
}

impl<T> ReferenceMemo<T> {
    pub(super) fn new() -> Self {
        Self::Small(Vec::new())
    }

    pub(super) fn get(&self, key: usize) -> Option<&T> {
        match self {
            Self::Small(entries) => entries
                .iter()
                .find(|entry| entry.0 == key)
                .map(|entry| &entry.1),
            Self::Indexed(entries) => entries.get(&key),
        }
    }

    pub(super) fn get_mut(&mut self, key: usize) -> Option<&mut T> {
        #[cfg(all(test, feature = "std"))]
        tests::record_mutable_probe();
        match self {
            Self::Small(entries) => entries
                .iter_mut()
                .find(|entry| entry.0 == key)
                .map(|entry| &mut entry.1),
            Self::Indexed(entries) => entries.get_mut(&key),
        }
    }

    pub(super) fn insert_vacant(&mut self, key: usize, value: T) {
        match self {
            Self::Small(entries) => {
                debug_assert!(
                    entries.iter().all(|entry| entry.0 != key),
                    "insert_vacant requires an absent key"
                );
                if entries.len() < INDEX_THRESHOLD {
                    entries.push((key, value));
                } else {
                    let mut indexed: BTreeMap<_, _> = mem::take(entries).into_iter().collect();
                    indexed.insert(key, value);
                    *self = Self::Indexed(indexed);
                }
            }
            Self::Indexed(entries) => {
                let previous = entries.insert(key, value);
                debug_assert!(previous.is_none(), "insert_vacant requires an absent key");
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    #![cfg_attr(
        feature = "std",
        expect(clippy::unwrap_used, reason = "test assertions")
    )]

    use super::{INDEX_THRESHOLD, ReferenceMemo};
    #[cfg(feature = "std")]
    use core::cell::Cell;

    #[cfg(feature = "std")]
    std::thread_local! {
        static PROBES: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
        static MUTABLE_PROBES: Cell<usize> = const { Cell::new(0) };
    }

    #[cfg(feature = "std")]
    pub(in crate::xsd::validate::check) fn record_mutable_probe() {
        MUTABLE_PROBES.with(|count| count.set(count.get() + 1));
    }

    #[cfg(feature = "std")]
    pub(in crate::xsd::validate::check) fn reset_mutable_probes() {
        MUTABLE_PROBES.with(|count| count.set(0));
    }

    #[cfg(feature = "std")]
    pub(in crate::xsd::validate::check) fn mutable_probes() -> usize {
        MUTABLE_PROBES.with(Cell::get)
    }

    #[cfg(feature = "std")]
    pub(in crate::xsd::validate::check) fn record_probe(simple: bool) {
        PROBES.with(|counts| {
            let (types, simples) = counts.get();
            counts.set((types + usize::from(!simple), simples + usize::from(simple)));
        });
    }

    #[cfg(feature = "std")]
    pub(in crate::xsd::validate::check) fn reset_probes() {
        PROBES.with(|counts| counts.set((0, 0)));
    }

    #[cfg(feature = "std")]
    pub(in crate::xsd::validate::check) fn probes() -> (usize, usize) {
        PROBES.with(Cell::get)
    }

    #[cfg(feature = "std")]
    #[test]
    fn public_validation_exercises_both_memos_and_attribute_bypass() {
        use crate::dom::ReadOnlyDocument as Document;
        use crate::stream::adapters::StringEventReader;
        use crate::xsd::Schema;
        use alloc::format;

        for (case, declaration, input, expected) in [
            (
                "elements",
                "<xs:sequence><xs:element name='v' type='xs:int' maxOccurs='unbounded'/></xs:sequence>",
                "<r><v>1</v><v>2</v><v>3</v></r>",
                (3, 0),
            ),
            (
                "lists",
                "<xs:sequence><xs:element name='v' maxOccurs='unbounded'><xs:simpleType><xs:list itemType='xs:int'/></xs:simpleType></xs:element></xs:sequence>",
                "<r><v>1 2</v><v>3 4</v></r>",
                (0, 4),
            ),
            (
                "unions",
                "<xs:sequence><xs:element name='v' maxOccurs='unbounded'><xs:simpleType><xs:union memberTypes='xs:int xs:date'/></xs:simpleType></xs:element></xs:sequence>",
                "<r><v>1</v><v>2026-01-02</v></r>",
                (0, 6),
            ),
            (
                "attributes",
                "<xs:attribute name='a' type='xs:int'/>",
                "<r a='1'/>",
                (0, 0),
            ),
        ] {
            let source = format!(
                "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:element name='r'><xs:complexType>{declaration}</xs:complexType></xs:element></xs:schema>"
            );
            let schema =
                Schema::compile(Document::parse(StringEventReader::from_str(&source)).unwrap())
                    .unwrap()
                    .into_result()
                    .unwrap();
            let doc = Document::parse(StringEventReader::from_str(input)).unwrap();
            PROBES.with(|counts| counts.set((0, 0)));
            super::super::reference_links::tests::measure(false, || {
                schema.validate(&doc).unwrap().into_result().unwrap();
            });
            let (types, simples) = PROBES.with(Cell::get);
            std::println!("memo_probe case={case} type={types} simple={simples}");
            assert_eq!((types, simples), expected, "{case}");
        }
    }

    #[test]
    fn replacement_and_promotion_preserve_all_addresses() {
        let mut memo = ReferenceMemo::new();
        for key in (0..INDEX_THRESHOLD).rev() {
            memo.insert_vacant(key, key + 1);
        }
        assert!(matches!(memo, ReferenceMemo::Small(_)));
        memo.insert_vacant(INDEX_THRESHOLD, INDEX_THRESHOLD + 1);
        assert!(matches!(memo, ReferenceMemo::Indexed(_)));
        for key in 0..=INDEX_THRESHOLD {
            assert_eq!(memo.get(key).copied(), Some(key + 1));
        }
        *memo.get_mut(7).expect("existing entry") = 99;
        assert_eq!(memo.get_mut(7).copied(), Some(99));
        assert_eq!(memo.get_mut(INDEX_THRESHOLD + 1), None);
        let mut tiny = ReferenceMemo::new();
        tiny.insert_vacant(7, 1);
        *tiny.get_mut(7).expect("existing entry") = 2;
        assert_eq!(tiny.get_mut(7).copied(), Some(2));
        assert!(matches!(tiny, ReferenceMemo::Small(entries) if entries.len() == 1));
    }
}
