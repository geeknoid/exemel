//! A single location step.

use crate::xpath::ast::{Axis, Expr, NodeTest};
use crate::xpath::eval::ResolvedTestSlot;
use alloc::vec::Vec;
use core::fmt;

/// A single location step.
///
/// Compiled internally from a location step such as `child::book`.
#[derive(Clone)]
pub(crate) struct Step {
    /// The axis.
    pub(crate) axis: Axis,
    /// The node test.
    pub(crate) test: NodeTest,
    /// Attached predicates.
    pub(crate) predicates: Vec<Expr>,
    /// The last resolution of a name test, kept for later evaluations through the same context.
    pub(in crate::xpath) resolved: ResolvedTestSlot,
}

impl Step {
    pub(crate) fn new(axis: Axis, test: NodeTest, predicates: Vec<Expr>) -> Self {
        Self {
            axis,
            test,
            predicates,
            resolved: ResolvedTestSlot::default(),
        }
    }
}

/// Two steps are equal when they select the same nodes, whatever their slots hold.
impl PartialEq for Step {
    fn eq(&self, other: &Self) -> bool {
        self.axis == other.axis && self.test == other.test && self.predicates == other.predicates
    }
}

#[expect(
    clippy::missing_fields_in_debug,
    reason = "the resolution slot is a cache"
)]
impl fmt::Debug for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Step")
            .field("axis", &self.axis)
            .field("test", &self.test)
            .field("predicates", &self.predicates)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::{Axis, Expr, NodeTest, Step};
    use alloc::format;
    use alloc::vec;

    #[test]
    fn interrupted_campaign_step_equality_requires_each_semantic_component() {
        let step = Step::new(Axis::Child, NodeTest::AnyNode, vec![Expr::Number(1.0)]);
        assert_eq!(step, step.clone());
        for different in [
            Step::new(Axis::Parent, NodeTest::AnyNode, vec![Expr::Number(1.0)]),
            Step::new(
                Axis::Child,
                NodeTest::Name {
                    prefix: None,
                    local: Some("book".into()),
                },
                vec![Expr::Number(1.0)],
            ),
            Step::new(Axis::Child, NodeTest::AnyNode, vec![Expr::Number(2.0)]),
        ] {
            assert_ne!(step, different);
        }
    }

    #[test]
    fn interrupted_campaign_step_debug_preserves_the_semantic_field_labels() {
        let step = Step::new(
            Axis::Child,
            NodeTest::Name {
                prefix: None,
                local: Some("book".into()),
            },
            vec![],
        );
        assert_eq!(
            format!("{step:?}"),
            "Step { axis: Child, test: Name { prefix: None, local: Some(\"book\") }, predicates: [] }"
        );
    }

    #[test]
    fn child_name_step_can_be_constructed() {
        let step = Step::new(
            Axis::Child,
            NodeTest::Name {
                prefix: None,
                local: Some("book".into()),
            },
            vec![],
        );
        assert_eq!(step.axis, Axis::Child);
    }
}
