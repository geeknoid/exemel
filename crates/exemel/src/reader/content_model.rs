//! An element's declared content model.

use crate::Atom;
use alloc::collections::BTreeSet;
use alloc::vec::Vec;
use core::cell::Cell;

use crate::reader::content_particle::{ContentParticle, charge_work};

/// The content model declared for an element by `<!ELEMENT>`.
#[derive(Clone, Debug)]
pub(super) enum ContentModel {
    /// `EMPTY`: no children (and no text) allowed.
    Empty,
    /// `ANY`: any children and text allowed.
    Any,
    /// Mixed content `(#PCDATA | a | b)*`: text plus the listed element names in any order.
    Mixed(Vec<Atom>),
    /// Element content: a regular expression over child element names.
    Children(ContentParticle),
}

impl ContentModel {
    /// Whether character data (non-whitespace text) is permitted directly in this element.
    pub(super) fn allows_text(&self) -> bool {
        matches!(self, Self::Any | Self::Mixed(_))
    }

    /// Whether this is element content (`children`): only child elements plus ignorable
    /// whitespace are permitted directly.
    pub(super) fn is_element_content(&self) -> bool {
        matches!(self, Self::Children(_))
    }

    /// Whether the exact sequence of child element names is valid for this model.
    pub(super) fn accepts(&self, children: &[Atom], work: &Cell<usize>) -> Result<bool, ()> {
        charge_work(work, 1)?;
        Ok(match self {
            Self::Any => true,
            Self::Empty => children.is_empty(),
            Self::Mixed(names) => {
                for child in children {
                    let mut found = false;
                    for name in names {
                        charge_work(work, 1)?;
                        if name == child {
                            found = true;
                            break;
                        }
                    }
                    if !found {
                        return Ok(false);
                    }
                }
                true
            }
            Self::Children(particle) => {
                charge_work(work, children.len())?;
                if let Some(accepts) = particle.accepts_repeated_name(children) {
                    return Ok(accepts);
                }
                let mut starts = BTreeSet::new();
                starts.insert(0);
                particle
                    .reach(&starts, children, work)?
                    .contains(&children.len())
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::content_particle::ParticleKind;
    use crate::reader::occurrence::Occurrence;
    use alloc::vec;

    #[test]
    fn interrupted_campaign_zero_work_rejects_even_constant_content_models() {
        for model in [
            ContentModel::Any,
            ContentModel::Empty,
            ContentModel::Mixed(Vec::new()),
        ] {
            assert_eq!(model.accepts(&[], &Cell::new(0)), Err(()));
        }
    }

    #[test]
    fn campaign_mixed_membership_and_work_are_exact() {
        let mixed = ContentModel::Mixed(vec![Atom::XML, Atom::XMLNS]);
        for (children, allowance, expected, remaining) in [
            (&[Atom::XML][..], 2, Ok(true), 0),
            (&[Atom::XMLNS][..], 3, Ok(true), 0),
            (&[Atom::XML_NS_URI][..], 3, Ok(false), 0),
            (&[Atom::XML, Atom::XMLNS][..], 4, Ok(true), 0),
            (&[Atom::XML][..], 1, Err(()), 0),
            (&[][..], 1, Ok(true), 0),
        ] {
            let work = Cell::new(allowance);
            assert_eq!(mixed.accepts(children, &work), expected);
            assert_eq!(work.get(), remaining);
        }
        let children = ContentModel::Children(ContentParticle {
            kind: ParticleKind::Name(Atom::XML),
            occ: Occurrence::One,
        });
        let work = Cell::new(2);
        assert_eq!(children.accepts(&[Atom::XML], &work), Ok(true));
        assert_eq!(work.get(), 0);
    }

    #[test]
    fn model_matching_shares_the_dtd_work_allowance() {
        let model = ContentModel::Children(ContentParticle {
            kind: ParticleKind::Name(Atom::XML),
            occ: Occurrence::Star,
        });
        let children = [Atom::XML; 8];
        let work = Cell::new(12);
        assert_eq!(model.accepts(&children, &work), Ok(true));
        assert_eq!(model.accepts(&children, &work), Err(()));
        assert_eq!(model.accepts(&children, &Cell::new(12)), Ok(true));

        let mixed = ContentModel::Mixed(vec![Atom::XMLNS, Atom::XML]);
        assert_eq!(mixed.accepts(&children, &Cell::new(8)), Err(()));
        assert_eq!(mixed.accepts(&children, &Cell::new(32)), Ok(true));
    }

    #[test]
    fn only_children_is_element_content() {
        let particle = ContentParticle {
            kind: ParticleKind::Name(Atom::XML),
            occ: Occurrence::One,
        };

        assert!(ContentModel::Children(particle).is_element_content());
        assert!(!ContentModel::Empty.is_element_content());
        assert!(!ContentModel::Any.is_element_content());
        assert!(!ContentModel::Mixed(Vec::new()).is_element_content());
    }
}
