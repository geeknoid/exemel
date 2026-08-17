//! The per-document map from element names to content-automaton symbols.

use super::content_automaton::ContentAutomaton;
use crate::{Atom, ExpandedName, Interner};
use alloc::vec::Vec;
use core::ptr;

/// Atoms are dense within one document, so a lookup indexes a vector by the local-name atom and
/// then walks a short chain of `(automaton, namespace)` entries. Only the first child with a given
/// name compares text for each automaton.
#[derive(Default)]
pub(super) struct AutomatonSymbols {
    /// One more than the newest entry for each local-name atom, or 0.
    heads: Vec<usize>,
    entries: Vec<SymbolEntry>,
}

struct SymbolEntry {
    automaton: usize,
    namespace: Option<Atom>,
    symbol: Option<u32>,
    next: usize,
}

impl AutomatonSymbols {
    pub(super) fn symbol(
        &mut self,
        automaton: &ContentAutomaton,
        names: &Interner,
        name: ExpandedName,
    ) -> Option<u32> {
        let id = ptr::from_ref(automaton) as usize;
        let local = name.local.index() as usize;
        let mut cursor = self.heads.get(local).copied().unwrap_or(0);
        while let Some(entry) = cursor
            .checked_sub(1)
            .and_then(|index| self.entries.get(index))
        {
            if entry.automaton == id && entry.namespace == name.namespace {
                return entry.symbol;
            }

            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Deleting collision-chain advancement repeatedly examines the same symbol entry")]
            cursor = entry.next;
        }
        let symbol = automaton.symbol(
            name.namespace.map(|uri| names.resolve(uri)),
            names.resolve(name.local),
        );
        let head = self.entries.len() + 1;
        if self.heads.len() <= local {
            self.heads.resize(
                local + 1,
                // #[gamma::skip(literal.int_increment, tag = "timeout", reason = "A nonzero empty-bucket sentinel creates a self-referential symbol collision chain")]
                0,
            );
        }
        self.entries.push(SymbolEntry {
            automaton: id,
            namespace: name.namespace,
            symbol,
            next: self.heads[local],
        });
        self.heads[local] = head;
        symbol
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::redundant_closure_for_method_calls,
        clippy::iter_on_single_items,
        reason = "symbol-cache fixture construction"
    )]
    use super::*;
    use crate::dom::{NodeSource, ReadOnlyDocument};
    use crate::stream::adapters::StringEventReader;
    use alloc::string::String;

    #[test]
    fn latest_symbol_cache_separates_names_namespaces_and_automata() {
        let document = ReadOnlyDocument::parse(StringEventReader::from_str(
            "<r xmlns:p='urn:p'><a/><p:a/><b/></r>",
        ))
        .expect("fixture");
        let root = document
            .root()
            .as_node()
            .child_elements()
            .next()
            .expect("root");
        let names: Vec<_> = root
            .as_node()
            .child_elements()
            .map(|child| child.raw_expanded_name())
            .collect();
        let first = ContentAutomaton::test_symbols(
            ["\u{1f}a", "\u{1f}b", "urn:p\u{1f}a"]
                .into_iter()
                .map(String::from)
                .collect(),
        );
        let second =
            ContentAutomaton::test_symbols(["\u{1f}b"].into_iter().map(String::from).collect());
        let mut cache = AutomatonSymbols::default();
        for (automaton, name, expected) in [
            (&first, names[2], Some(1)),
            (&first, names[0], Some(0)),
            (&first, names[1], Some(2)),
            (&second, names[0], None),
            (&second, names[2], Some(0)),
            (&second, names[1], None),
        ] {
            assert_eq!(cache.symbol(automaton, document.interner(), name), expected);
        }
        assert_eq!(cache.entries.len(), 6);
        for (automaton, name, expected) in [
            (&first, names[0], Some(0)),
            (&first, names[1], Some(2)),
            (&first, names[2], Some(1)),
            (&second, names[0], None),
            (&second, names[2], Some(0)),
            (&second, names[1], None),
        ] {
            assert_eq!(cache.symbol(automaton, document.interner(), name), expected);
        }
        assert_eq!(
            cache.entries.len(),
            6,
            "each lookup must reuse its cached entry"
        );
        assert_eq!(
            cache.heads.len(),
            names
                .iter()
                .map(|name| name.local.index() as usize)
                .max()
                .expect("names")
                + 1
        );
    }
}
