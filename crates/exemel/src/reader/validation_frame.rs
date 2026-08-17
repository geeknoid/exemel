//! Per-element validation state tracked while streaming.

use crate::Atom;
use alloc::vec::Vec;

/// Records, for one open element, the information needed to validate it against its declared
/// content model when its end tag is reached.
#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "distinct per-element validation state flags, not a state enum"
)]
pub(super) struct ValidationFrame {
    /// The element's name (index into the content-model table).
    pub(super) name: Atom,
    /// The child element names seen so far, in order.
    pub(super) children: Vec<Atom>,
    /// Whether the element has a declared content model.
    pub(super) declared: bool,
    /// Whether non-whitespace character data is permitted (from the content model).
    pub(super) allows_text: bool,
    /// Whether the declared model is `EMPTY` (no content at all, not even whitespace).
    pub(super) is_empty: bool,
    /// Whether this element has element content (`children`) declared in the external subset;
    /// ignorable whitespace here violates the Standalone Document Declaration VC when
    /// `standalone="yes"` (§2.9).
    pub(super) external_element_content: bool,
    /// Whether the end-tag check reads `children`. `ANY` accepts every sequence and an
    /// undeclared element fails before its children are read, so neither records them.
    pub(super) records_children: bool,
}

impl Clone for ValidationFrame {
    fn clone(&self) -> Self {
        let Self {
            name,
            children,
            declared,
            allows_text,
            is_empty,
            external_element_content,
            records_children,
        } = self;
        Self {
            name: *name,
            children: children.clone(),
            declared: *declared,
            allows_text: *allows_text,
            is_empty: *is_empty,
            external_element_content: *external_element_content,
            records_children: *records_children,
        }
    }

    /// Copy `source`, reusing the allocation of `children`.
    fn clone_from(&mut self, source: &Self) {
        let Self {
            name,
            children,
            declared,
            allows_text,
            is_empty,
            external_element_content,
            records_children,
        } = source;
        self.name = *name;
        self.children.clone_from(children);
        self.declared = *declared;
        self.allows_text = *allows_text;
        self.is_empty = *is_empty;
        self.external_element_content = *external_element_content;
        self.records_children = *records_children;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn interrupted_campaign_cloning_replaces_all_validation_state() {
        for flag in [false, true] {
            let source = ValidationFrame {
                name: Atom::XML,
                children: vec![Atom::XMLNS, Atom::XML],
                declared: flag,
                allows_text: flag,
                is_empty: flag,
                external_element_content: flag,
                records_children: flag,
            };
            let mut reused = ValidationFrame {
                name: Atom::XMLNS,
                children: vec![],
                declared: !flag,
                allows_text: !flag,
                is_empty: !flag,
                external_element_content: !flag,
                records_children: !flag,
            };
            reused.clone_from(&source);
            for copy in [source.clone(), reused] {
                assert_eq!(copy.name, source.name);
                assert_eq!(copy.children, source.children);
                assert_eq!(copy.declared, flag);
                assert_eq!(copy.allows_text, flag);
                assert_eq!(copy.is_empty, flag);
                assert_eq!(copy.external_element_content, flag);
                assert_eq!(copy.records_children, flag);
            }
        }
    }
}
