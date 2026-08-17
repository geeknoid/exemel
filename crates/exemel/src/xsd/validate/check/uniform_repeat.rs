use super::super::model::{Compositor, Group, MaxOccurs, Term};

/// A fixed nonempty block under unit or positive unbounded sequence occurrences.
#[derive(Clone, Copy, Debug)]
pub(super) struct UniformRepeat {
    depth: usize,
    pub(super) minimum: u64,
    pub(super) width: usize,
}

impl UniformRepeat {
    pub(super) fn compile(mut group: &Group) -> Option<Self> {
        let mut depth = 0;
        let mut minimum = 1_u64;
        let mut repeated = false;
        loop {
            if group.compositor != Compositor::Sequence {
                return None;
            }
            if let [particle] = group.particles.as_slice() {
                if let Term::Group(child) = &particle.term {
                    match particle.max_occurs {
                        MaxOccurs::Unbounded if
                            // #[gamma::skip(match_guard.always_true, tag = "equivalent", reason = "Admitting a zero-minimum wrapper makes the accumulated minimum zero permanently; the final minimum greater than one check still rejects the plan.")]
                            particle.min_occurs != 0 => {
                            repeated = true;
                            minimum = minimum.saturating_mul(u64::from(particle.min_occurs));
                        }
                        MaxOccurs::Bounded(1) if particle.min_occurs == 1 => {}
                        _ => return None,
                    }
                    // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The sole-child descent must replace the current group before restarting the loop.")]
                    group = child;
                    depth += 1;
                    continue;
                }
                if
                // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "A zero-minimum terminal makes the accumulated minimum zero, so either this exit or the terminal-shape rejection returns no plan.")]
                matches!(particle.max_occurs, MaxOccurs::Unbounded) && particle.min_occurs != 0 {
                    minimum = minimum.saturating_mul(u64::from(particle.min_occurs));
                    // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "A terminal repeated element must exit rather than revisit the same group.")]
                    break;
                }
            }
            if group.particles.is_empty()
                || !group.particles.iter().all(|particle| {
                    particle.min_occurs == 1
                        && matches!(particle.max_occurs, MaxOccurs::Bounded(1))
                        && matches!(particle.term, Term::Element(_) | Term::Any(_))
                })
            {
                return None;
            }
            // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "The verified terminal block must exit rather than revisit the same group.")]
            // #[gamma::skip(loop.delete_break, tag = "timeout", reason = "Removing the terminal exit leaves the unchanged block in an infinite loop.")]
            break;
        }
        (repeated && minimum > 1).then_some(Self {
            depth,
            minimum,
            width: group.particles.len(),
        })
    }

    pub(super) fn group(self, mut group: &Group) -> &Group {
        for _ in 0..self.depth {
            group = group.particles[0]
                .term
                .as_group()
                .expect("compile counts depth only through sole group particles");
        }
        group
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::model::{Particle, ProcessContents, Wildcard, WildcardNs};
    use super::*;
    use alloc::{vec, vec::Vec};

    fn atom(min: u32, max: MaxOccurs) -> Particle {
        Particle {
            term: Term::Any(Wildcard {
                namespace: WildcardNs::Any,
                process: ProcessContents::Skip,
                not_qnames: Vec::new(),
            }),
            min_occurs: min,
            max_occurs: max,
        }
    }

    fn sequence(particles: Vec<Particle>) -> Group {
        Group {
            compositor: Compositor::Sequence,
            particles,
        }
    }

    fn wrap(child: Group, min: u32, max: MaxOccurs) -> Group {
        sequence(vec![Particle {
            term: Term::Group(child),
            min_occurs: min,
            max_occurs: max,
        }])
    }

    #[test]
    fn uniform_plans_preserve_product_minimum_and_terminal_block() {
        for minimum in [2, 3, 4] {
            let block = sequence(vec![
                atom(1, MaxOccurs::Bounded(1)),
                atom(1, MaxOccurs::Bounded(1)),
            ]);
            let nested = wrap(
                wrap(block, minimum, MaxOccurs::Unbounded),
                1,
                MaxOccurs::Bounded(1),
            );
            let plan = UniformRepeat::compile(&nested).expect("positive repeated block");
            assert_eq!(plan.minimum, u64::from(minimum));
            assert_eq!(plan.width, 2);
            assert_eq!(plan.group(&nested).particles.len(), 2);
            assert!(
                plan.group(&nested)
                    .particles
                    .iter()
                    .all(|p| matches!(p.term, Term::Any(_)))
            );
        }
        let nested = wrap(
            wrap(
                sequence(vec![atom(3, MaxOccurs::Unbounded)]),
                2,
                MaxOccurs::Unbounded,
            ),
            1,
            MaxOccurs::Bounded(1),
        );
        let plan = UniformRepeat::compile(&nested).expect("nested repetitions");
        assert_eq!((plan.minimum, plan.width), (6, 1));
        assert_eq!(plan.group(&nested).particles[0].min_occurs, 3);
    }

    #[test]
    fn optional_bounded_and_nonuniform_groups_have_no_uniform_plan() {
        let block = || {
            sequence(vec![
                atom(1, MaxOccurs::Bounded(1)),
                atom(1, MaxOccurs::Bounded(1)),
            ])
        };
        for group in [
            block(),
            sequence(vec![]),
            wrap(block(), 1, MaxOccurs::Unbounded),
            wrap(block(), 0, MaxOccurs::Unbounded),
            wrap(block(), 0, MaxOccurs::Bounded(1)),
            wrap(block(), 2, MaxOccurs::Bounded(1)),
            wrap(block(), 2, MaxOccurs::Bounded(3)),
            wrap(sequence(vec![]), 2, MaxOccurs::Unbounded),
            wrap(
                sequence(vec![atom(0, MaxOccurs::Unbounded)]),
                2,
                MaxOccurs::Unbounded,
            ),
            wrap(
                sequence(vec![
                    atom(0, MaxOccurs::Bounded(1)),
                    atom(1, MaxOccurs::Bounded(1)),
                ]),
                2,
                MaxOccurs::Unbounded,
            ),
            wrap(
                sequence(vec![
                    atom(1, MaxOccurs::Bounded(1)),
                    Particle {
                        term: Term::Group(block()),
                        min_occurs: 1,
                        max_occurs: MaxOccurs::Bounded(1),
                    },
                ]),
                2,
                MaxOccurs::Unbounded,
            ),
        ] {
            assert!(UniformRepeat::compile(&group).is_none(), "{group:?}");
        }
    }

    #[test]
    fn mutation_uniform_plans_require_repeated_groups_and_unit_wrappers() {
        let block = || sequence(vec![atom(1, MaxOccurs::Bounded(1))]);
        assert!(UniformRepeat::compile(&sequence(vec![atom(3, MaxOccurs::Unbounded)])).is_none());
        for minimum in [0, 2] {
            let group = wrap(
                wrap(block(), minimum, MaxOccurs::Bounded(1)),
                3,
                MaxOccurs::Unbounded,
            );
            assert!(UniformRepeat::compile(&group).is_none());
        }
        for group in [
            wrap(
                wrap(block(), 1, MaxOccurs::Bounded(1)),
                3,
                MaxOccurs::Unbounded,
            ),
            wrap(
                sequence(vec![atom(1, MaxOccurs::Unbounded)]),
                3,
                MaxOccurs::Unbounded,
            ),
        ] {
            let plan = UniformRepeat::compile(&group).expect("repeated block under unit wrapper");
            assert_eq!((plan.minimum, plan.width), (3, 1));
            assert!(matches!(plan.group(&group).particles[0].term, Term::Any(_)));
        }
    }
}
