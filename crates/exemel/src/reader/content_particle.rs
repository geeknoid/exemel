//! A particle in an element content model (`children` production).

use crate::Atom;
use alloc::collections::BTreeSet;
use alloc::vec::Vec;
use core::cell::Cell;

use crate::reader::occurrence::Occurrence;

pub(super) fn charge_work(work: &Cell<usize>, amount: usize) -> Result<(), ()> {
    let remaining = work.get().checked_sub(amount).ok_or(())?;
    work.set(remaining);
    Ok(())
}

/// A content particle: a name, a sequence, or a choice, each with an occurrence indicator.
#[derive(Clone, Debug)]
pub(super) struct ContentParticle {
    pub(super) kind: ParticleKind,
    pub(super) occ: Occurrence,
}

/// The shape of a [`ContentParticle`].
#[derive(Clone, Debug)]
pub(super) enum ParticleKind {
    /// A single element name.
    Name(Atom),
    /// A sequence `(a, b, c)`.
    Seq(Vec<ContentParticle>),
    /// A choice `(a | b | c)`.
    Choice(Vec<ContentParticle>),
}

impl ContentParticle {
    /// Match the common `name`, `name?`, `name*`, and `name+` models without constructing
    /// reachability sets. Composite particles still use the general matcher below.
    pub(super) fn accepts_repeated_name(&self, children: &[Atom]) -> Option<bool> {
        let (name, min, max) = self.repeated_name_bounds()?;
        let count_ok = children.len() >= min && max.is_none_or(|max| children.len() <= max);
        Some(count_ok && children.iter().all(|child| *child == name))
    }

    fn repeated_name_bounds(&self) -> Option<(Atom, usize, Option<usize>)> {
        let (name, min, max) = match &self.kind {
            ParticleKind::Name(name) => (*name, 1, Some(1)),
            ParticleKind::Seq(parts) if parts.len() == 1 => parts[0].repeated_name_bounds()?,
            _ => {
                return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Replacing None with Option::default returns exactly None. Campaign: 892f505b764d.")]
            None;
            }
        };
        let (min, max) = match self.occ {
            Occurrence::One => (min, max),
            Occurrence::Optional => (0, max),
            Occurrence::Star => (0, max.filter(|&max| max == 0)),
            Occurrence::Plus => (min, max.filter(|&max| max == 0)),
        };
        Some((name, min, max))
    }

    /// The set of positions in `children` reachable after matching this particle once from
    /// each position in `starts`, honoring the occurrence indicator. Exploring all reachable
    /// positions handles ambiguous models without backtracking bookkeeping.
    pub(super) fn reach(
        &self,
        starts: &BTreeSet<usize>,
        children: &[Atom],
        work: &Cell<usize>,
    ) -> Result<BTreeSet<usize>, ()> {
        charge_work(work, starts.len().saturating_add(1))?;
        Ok(match self.occ {
            Occurrence::One => self.reach_once(starts, children, work)?,
            Occurrence::Optional => {
                let mut out = starts.clone();
                let reached = self.reach_once(starts, children, work)?;
                charge_work(work, reached.len())?;
                out.extend(reached);
                out
            }
            Occurrence::Star => self.closure(starts, children, true, work)?,
            Occurrence::Plus => self.closure(starts, children, false, work)?,
        })
    }

    /// Repeatedly apply the particle's kind to grow the reachable set to a fixed point.
    /// `include_empty` adds the starting positions (zero repetitions) for `*`.
    fn closure(
        &self,
        starts: &BTreeSet<usize>,
        children: &[Atom],
        include_empty: bool,
        work: &Cell<usize>,
    ) -> Result<BTreeSet<usize>, ()> {
        let mut result: BTreeSet<usize> = if include_empty {
            starts.clone()
        } else {
            BTreeSet::new()
        };
        let mut frontier = self.reach_once(starts, children, work)?;
        loop {
            charge_work(work, frontier.len().saturating_add(1))?;
            let fresh: BTreeSet<usize> = frontier
                .into_iter()
                .filter(|position| !result.contains(position))
                .collect();
            if fresh.is_empty() {
                break;
            }
            charge_work(work, fresh.len())?;
            result.extend(&fresh);
            frontier = self.reach_once(&fresh, children, work)?;
        }
        Ok(result)
    }

    /// One application of the particle's kind (ignoring the occurrence indicator).
    fn reach_once(
        &self,
        starts: &BTreeSet<usize>,
        children: &[Atom],
        work: &Cell<usize>,
    ) -> Result<BTreeSet<usize>, ()> {
        charge_work(work, starts.len().saturating_add(1))?;
        Ok(match &self.kind {
            ParticleKind::Name(name) => starts
                .iter()
                .filter(|&&s| child_name_matches(children.get(s), *name))
                .map(|&s| s + 1)
                .collect(),
            ParticleKind::Seq(parts) => {
                let mut current = starts.clone();
                for part in parts {
                    current = part.reach(&current, children, work)?;
                    if current.is_empty() {
                        break;
                    }
                }
                current
            }
            ParticleKind::Choice(parts) => {
                let mut out = BTreeSet::new();
                for part in parts {
                    let reached = part.reach(starts, children, work)?;
                    charge_work(work, reached.len())?;
                    out.extend(reached);
                }
                out
            }
        })
    }
}

/// Whether the child at a candidate position is the element name a `Name` particle matches.
fn child_name_matches(child: Option<&Atom>, name: Atom) -> bool {
    child.copied() == Some(name)
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "bounded test models")]

    use super::*;
    use alloc::vec;

    #[test]
    fn dec10_failed_sequences_stop_before_charging_unreachable_particles() {
        let particle = ContentParticle {
            kind: ParticleKind::Seq(vec![
                name(Atom::XML, Occurrence::One),
                name(Atom::XMLNS, Occurrence::One),
            ]),
            occ: Occurrence::One,
        };
        let work = Cell::new(8);
        assert_eq!(
            particle.reach(&BTreeSet::from([0]), &[], &work),
            Ok(BTreeSet::new())
        );
        assert_eq!(work.get(), 0);
    }

    fn name(atom: Atom, occ: Occurrence) -> ContentParticle {
        ContentParticle {
            kind: ParticleKind::Name(atom),
            occ,
        }
    }

    #[test]
    fn occurrence_and_choice_reachability() {
        let a = Atom::XML;
        let b = Atom::XMLNS;
        let starts = BTreeSet::from([0]);
        let work = Cell::new(usize::MAX);

        assert_eq!(
            name(a, Occurrence::Optional)
                .reach(&starts, &[a], &work)
                .unwrap(),
            BTreeSet::from([0, 1])
        );
        assert_eq!(
            name(a, Occurrence::Plus)
                .reach(&starts, &[a, a, b], &work)
                .unwrap(),
            BTreeSet::from([1, 2])
        );
        assert_eq!(
            name(a, Occurrence::Star).accepts_repeated_name(&[a, a]),
            Some(true)
        );
        assert_eq!(
            name(a, Occurrence::Star).accepts_repeated_name(&[]),
            Some(true)
        );
        assert_eq!(
            name(a, Occurrence::Star).accepts_repeated_name(&[a, b]),
            Some(false)
        );
        assert_eq!(
            name(a, Occurrence::Optional).accepts_repeated_name(&[]),
            Some(true)
        );
        assert_eq!(
            name(a, Occurrence::Plus).accepts_repeated_name(&[]),
            Some(false)
        );
        assert_eq!(
            name(a, Occurrence::Optional).accepts_repeated_name(&[a, a]),
            Some(false)
        );
        let repeated_sequence = ContentParticle {
            kind: ParticleKind::Seq(vec![name(a, Occurrence::One)]),
            occ: Occurrence::Star,
        };
        assert_eq!(repeated_sequence.accepts_repeated_name(&[a, a]), Some(true));
        assert_eq!(
            name(a, Occurrence::Star)
                .reach(&starts, &[], &work)
                .unwrap(),
            BTreeSet::from([0])
        );

        let choice = ContentParticle {
            kind: ParticleKind::Choice(vec![name(a, Occurrence::One), name(b, Occurrence::One)]),
            occ: Occurrence::One,
        };
        assert_eq!(choice.accepts_repeated_name(&[b]), None);
        assert_eq!(
            choice.reach(&starts, &[b], &work).unwrap(),
            BTreeSet::from([1])
        );
    }

    #[test]
    fn interrupted_campaign_single_name_groups_allow_multiple_repetitions() {
        let a = Atom::XML;
        for occurrence in [Occurrence::Star, Occurrence::Plus] {
            let particle = ContentParticle {
                kind: ParticleKind::Seq(vec![name(a, Occurrence::One)]),
                occ: occurrence,
            };
            assert_eq!(particle.accepts_repeated_name(&[a, a, a]), Some(true));
        }
    }

    #[test]
    fn interrupted_campaign_reachability_charges_exactly_and_propagates_exhaustion() {
        let a = Atom::XML;
        let b = Atom::XMLNS;
        let cases = [
            (name(a, Occurrence::One), vec![a], vec![1], 4),
            (name(a, Occurrence::Optional), vec![a], vec![0, 1], 5),
            (name(a, Occurrence::Star), vec![a, a], vec![0, 1, 2], 15),
            (name(a, Occurrence::Plus), vec![a, a], vec![1, 2], 15),
            (
                ContentParticle {
                    kind: ParticleKind::Seq(vec![
                        name(a, Occurrence::One),
                        name(b, Occurrence::One),
                    ]),
                    occ: Occurrence::One,
                },
                vec![a, b],
                vec![2],
                12,
            ),
            (
                ContentParticle {
                    kind: ParticleKind::Choice(vec![
                        name(a, Occurrence::One),
                        name(b, Occurrence::One),
                    ]),
                    occ: Occurrence::One,
                },
                vec![a],
                vec![1],
                13,
            ),
        ];
        let starts = BTreeSet::from([0]);
        for (particle, children, expected, cost) in cases {
            for budget in 0..cost {
                assert_eq!(
                    particle.reach(&starts, &children, &Cell::new(budget)),
                    Err(()),
                    "{particle:?}, budget {budget}"
                );
            }
            let work = Cell::new(cost);
            assert_eq!(
                particle.reach(&starts, &children, &work).unwrap(),
                expected.into_iter().collect()
            );
            assert_eq!(work.get(), 0, "{particle:?}");
        }
    }

    #[test]
    fn interrupted_campaign_nullable_closures_stop_at_a_fixed_point() {
        let particle = ContentParticle {
            kind: ParticleKind::Seq(vec![name(Atom::XML, Occurrence::Optional)]),
            occ: Occurrence::Star,
        };
        assert_eq!(
            particle
                .reach(&BTreeSet::from([0]), &[Atom::XML], &Cell::new(100))
                .unwrap(),
            BTreeSet::from([0, 1])
        );
        for occ in [Occurrence::Star, Occurrence::Plus] {
            let repeated = ContentParticle {
                kind: ParticleKind::Seq(vec![name(Atom::XML, Occurrence::Optional)]),
                occ,
            };
            assert_eq!(repeated.accepts_repeated_name(&[]), Some(true));
            assert_eq!(
                repeated.accepts_repeated_name(&[Atom::XML, Atom::XML]),
                Some(true)
            );
            assert_eq!(repeated.accepts_repeated_name(&[Atom::XMLNS]), Some(false));
        }
    }
}
