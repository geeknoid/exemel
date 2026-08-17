use super::{ElementDecl, SimpleRef, Wildcard};
use alloc::vec::Vec;

/// Maximum occurrence of a particle.
#[derive(Clone, Copy, Debug)]
pub(crate) enum MaxOccurs {
    Bounded(u32),
    Unbounded,
}

impl MaxOccurs {
    pub(in crate::xsd::validate) fn allows(self, count: u32) -> bool {
        match self {
            Self::Bounded(n) => count <= n,
            Self::Unbounded => true,
        }
    }
}

/// The compositor of a content model group.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Compositor {
    Sequence,
    Choice,
    All,
}

/// The content model of a complex type.
#[derive(Clone, Debug)]
pub(crate) enum Content {
    /// Element-only (or mixed) content: a single root particle group.
    Elements(Group),
    /// Simple content: character data of a simple type (with optional attributes on the element).
    Simple(SimpleRef),
    /// Empty content (no children, no text).
    Empty,
}

/// A model group: a compositor over child particles.
#[derive(Clone, Debug)]
pub(crate) struct Group {
    pub(crate) compositor: Compositor,
    pub(crate) particles: Vec<Particle>,
}

/// The term of a particle: an element, a nested group, or a content wildcard.
#[derive(Clone, Debug)]
pub(crate) enum Term {
    Element(ElementDecl),
    Group(Group),
    Any(Wildcard),
}

impl Term {
    /// The element declaration of an element term.
    pub(in crate::xsd::validate) const fn as_element(&self) -> Option<&ElementDecl> {
        match self {
            Self::Element(decl) => Some(decl),
            _ => None,
        }
    }

    /// The model group of a group term.
    pub(in crate::xsd::validate) const fn as_group(&self) -> Option<&Group> {
        match self {
            Self::Group(group) => Some(group),
            _ => None,
        }
    }
}

/// A particle: a term with occurrence bounds.
#[derive(Clone, Debug)]
pub(crate) struct Particle {
    pub(crate) term: Term,
    pub(crate) min_occurs: u32,
    pub(crate) max_occurs: MaxOccurs,
}

#[cfg(test)]
mod tests {
    use super::super::{ProcessContents, WildcardNs};
    use super::{Compositor, Group, Term, Wildcard};
    use alloc::vec::Vec;

    #[test]
    fn term_accessors_select_only_their_variant() {
        let group = Term::Group(Group {
            compositor: Compositor::Choice,
            particles: Vec::new(),
        });
        assert!(group.as_element().is_none());
        assert_eq!(
            group.as_group().map(|group| group.compositor),
            Some(Compositor::Choice)
        );
        let any = Term::Any(Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        });
        assert!(any.as_element().is_none());
        assert!(any.as_group().is_none());
    }
}
