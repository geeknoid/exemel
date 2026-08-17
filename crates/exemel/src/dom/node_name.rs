use super::{Navigator, NodeRef, NodeSource};
use crate::{ExpandedName, QName};

pub(super) fn validate_name<S: Navigator + ?Sized>(node: NodeRef<'_, S>) -> Option<()> {
    let lexical = node.raw_qname()?;
    let expanded = node.raw_expanded_name()?;
    names_are_valid(lexical, expanded, node.document().interner().len()).then_some(())
}

/// Whether a node's lexical and expanded names agree and use atoms below `len`.
pub(super) fn names_are_valid(lexical: QName, expanded: ExpandedName, len: usize) -> bool {
    lexical.local == expanded.local
        && (lexical.local.index() as usize) < len
        && lexical
            .prefix
            .is_none_or(|atom| (atom.index() as usize) < len)
        && expanded
            .namespace
            .is_none_or(|atom| (atom.index() as usize) < len)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Atom, Interner};

    #[test]
    fn every_name_component_rejects_the_first_atom_outside_the_name_table() {
        let names = Interner::new();
        let mut foreign = Interner::new();
        let outside = foreign.intern("outside-the-table");
        assert_eq!(outside.index() as usize, names.len());
        let lexical = QName {
            prefix: Some(Atom::XML),
            local: Atom::XML,
        };
        let expanded = ExpandedName::new(Some(Atom::XML_NS_URI), Atom::XML);
        assert!(names_are_valid(lexical, expanded, names.len()));
        for component in 0..3 {
            let mut lexical = lexical;
            let mut expanded = expanded;
            match component {
                0 => {
                    lexical.local = outside;
                    expanded.local = outside;
                }
                1 => lexical.prefix = Some(outside),
                _ => expanded.namespace = Some(outside),
            }
            assert!(!names_are_valid(lexical, expanded, names.len()));
        }
    }
}
