//! Reader type `DeclaredIdAttribute`.

use crate::Atom;

/// An ID-typed attribute declaration from `xml:id` or an internal-subset ATTLIST.
///
/// See the [`AttributeDefaultDecl`](crate::model::AttributeDefaultDecl) example for
/// reading an ATTLIST and inspecting its ID declaration.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct DeclaredIdAttribute {
    element: Atom,
    attribute: Atom,
    element_qname: Atom,
    attribute_qname: Atom,
}

impl DeclaredIdAttribute {
    pub(super) const fn new(
        element: Atom,
        attribute: Atom,
        element_qname: Atom,
        attribute_qname: Atom,
    ) -> Self {
        Self {
            element,
            attribute,
            element_qname,
            attribute_qname,
        }
    }

    /// The element local-name atom, resolved with the reader's interner.
    #[must_use]
    pub(crate) const fn element(&self) -> Atom {
        self.element
    }

    /// The attribute local-name atom declared as ID, resolved with the reader's interner.
    #[must_use]
    pub(crate) const fn attribute(&self) -> Atom {
        self.attribute
    }

    pub(crate) const fn element_qname(&self) -> Atom {
        self.element_qname
    }

    pub(crate) const fn attribute_qname(&self) -> Atom {
        self.attribute_qname
    }
}
