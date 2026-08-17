//! `XPath` expressions.

use crate::xpath::ast::{BinOp, FuncName, Step};
use alloc::boxed::Box;
use alloc::vec::Vec;
use compact_str::CompactString;
use core::mem;

/// An `XPath` expression.
///
/// [`XPath::compile`](crate::xpath::XPath::compile) creates this expression. Callers do not create it directly.
#[derive(PartialEq, Debug)]
pub(crate) enum Expr {
    /// A binary operation.
    Binary(BinOp, Box<Self>, Box<Self>),
    /// Unary negation.
    Neg(Box<Self>),
    /// A union of expressions.
    Union(Box<Self>, Box<Self>),
    /// A location path.
    Path {
        /// Whether the path starts at the document root.
        absolute: bool,
        /// The steps.
        steps: Vec<Step>,
    },
    /// A filter expression (primary expression followed by predicates and an
    /// optional relative path).
    Filter {
        /// The primary expression.
        primary: Box<Self>,
        /// Predicates applied to the primary expression.
        predicates: Vec<Self>,
        /// A trailing relative path that can be empty.
        steps: Vec<Step>,
    },
    /// An `XPath` 2.0 path or simple-map step with a postfix expression on its right side.
    /// For example, `a/b/substring-after(., 'x')` uses a function call as a step.
    /// The evaluator evaluates the left expression to a sequence of items.
    /// It evaluates the right expression once per item, with that item as the context.
    /// It joins the results into a sequence.
    SimpleMap(Box<Self>, Box<Self>),
    /// A numeric literal.
    Number(f64),
    /// A string literal. A short literal is stored inline, so compiling and dropping it does not allocate.
    Literal(CompactString),
    /// A variable reference `$name`.
    Var(CompactString),
    /// A function call.
    Func(FuncName, Vec<Self>),
    /// A host function resolved to a registry slot during compilation.
    BoundFunc(usize, bool, Vec<Self>),
    /// An `XPath` 2.0 sequence constructor `(e1, e2, …)` (also the empty sequence `()`).
    Sequence(Vec<Self>),
    /// An `XPath` 2.0 range `a to b` (an integer sequence).
    Range(Box<Self>, Box<Self>),
    /// An `XPath` 2.0 conditional `if (c) then a else b`.
    If(Box<Self>, Box<Self>, Box<Self>),
    /// An `XPath` 2.0 quantified expression `some $v in seq satisfies test` (`every` when the flag
    /// is set).
    Quantified {
        /// `true` for `every`, `false` for `some`.
        every: bool,
        /// The range-variable name.
        var: CompactString,
        /// The sequence to iterate.
        seq: Box<Self>,
        /// The per-item test.
        test: Box<Self>,
    },
    /// An `XPath` 2.0 simple `for $v in seq return body` (single binding).
    For {
        /// The range-variable name.
        var: CompactString,
        /// The sequence to iterate.
        seq: Box<Self>,
        /// The evaluator evaluates this body once per item and joins the results into a sequence.
        body: Box<Self>,
    },
    /// An `XPath` 2.0 type operator: `expr instance of T`, `expr castable as T`, `expr cast as T`,
    /// or `expr treat as T`. `type_name` is the target type's local name, with an optional prefix.
    /// `occurrence` is the sequence-type cardinality marker (`' '`, `'?'`, `'*'`, `'+'`).
    TypeOp {
        /// Which operator this is.
        kind: TypeOpKind,
        /// The operand.
        expr: Box<Self>,
        /// The target type's local name, for example `date` or `untypedAtomic`.
        type_name: CompactString,
        /// The cardinality marker of the sequence type.
        occurrence: char,
    },
}

/// The four `XPath` 2.0 type operators.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum TypeOpKind {
    /// `instance of`
    InstanceOf,
    /// `castable as`
    Castable,
    /// `cast as`
    Cast,
    /// `treat as`
    Treat,
}

impl Clone for Expr {
    #[expect(
        clippy::too_many_lines,
        reason = "the two-phase worklist covers every AST variant without native-stack recursion"
    )]
    fn clone(&self) -> Self {
        enum Work<'a> {
            Visit(&'a Expr),
            Finish(&'a Expr, usize),
        }

        fn visit_steps<'a>(steps: &'a [Step], pending: &mut Vec<Work<'a>>) {
            for step in steps.iter().rev() {
                pending.extend(step.predicates.iter().rev().map(Work::Visit));
            }
        }

        fn clone_steps(steps: &[Step], children: &mut impl Iterator<Item = Expr>) -> Vec<Step> {
            steps
                .iter()
                .map(|step| {
                    Step::new(
                        step.axis,
                        step.test.clone(),
                        children.by_ref().take(step.predicates.len()).collect(),
                    )
                })
                .collect()
        }

        fn boxed_child(children: &mut impl Iterator<Item = Expr>) -> Box<Expr> {
            Box::new(children.next().expect("visited expression child"))
        }

        // Postorder traversal keeps native stack usage constant. Every owned partial
        // result is an Expr, so its iterative Drop also handles unwinding.
        let mut pending = Vec::new();
        let mut cloned = Vec::new();
        pending.push(Work::Visit(self));
        while let Some(work) = pending.pop() {
            match work {
                Work::Visit(expr) => {
                    pending.push(Work::Finish(expr, cloned.len()));
                    match expr {
                        Self::Binary(_, a, b)
                        | Self::Union(a, b)
                        | Self::SimpleMap(a, b)
                        | Self::Range(a, b)
                        | Self::Quantified {
                            seq: a, test: b, ..
                        }
                        | Self::For {
                            seq: a, body: b, ..
                        } => {
                            pending.push(Work::Visit(b));
                            pending.push(Work::Visit(a));
                        }
                        Self::Neg(a) | Self::TypeOp { expr: a, .. } => {
                            pending.push(Work::Visit(a));
                        }
                        Self::Path { steps, .. } => visit_steps(steps, &mut pending),
                        Self::Filter {
                            primary,
                            predicates,
                            steps,
                        } => {
                            visit_steps(steps, &mut pending);
                            pending.extend(predicates.iter().rev().map(Work::Visit));
                            pending.push(Work::Visit(primary));
                        }
                        Self::Func(_, items)
                        | Self::BoundFunc(_, _, items)
                        | Self::Sequence(items) => {
                            pending.extend(items.iter().rev().map(Work::Visit));
                        }
                        Self::If(a, b, c) => {
                            pending.push(Work::Visit(c));
                            pending.push(Work::Visit(b));
                            pending.push(Work::Visit(a));
                        }
                        Self::Number(_) | Self::Literal(_) | Self::Var(_) => {}
                    }
                }
                Work::Finish(expr, start) => {
                    let mut children = cloned.drain(start..);
                    let result = match expr {
                        Self::Binary(op, _, _) => Self::Binary(
                            *op,
                            boxed_child(&mut children),
                            boxed_child(&mut children),
                        ),
                        Self::Neg(_) => Self::Neg(boxed_child(&mut children)),
                        Self::Union(_, _) => {
                            Self::Union(boxed_child(&mut children), boxed_child(&mut children))
                        }
                        Self::Path { absolute, steps } => Self::Path {
                            absolute: *absolute,
                            steps: clone_steps(steps, &mut children),
                        },
                        Self::Filter {
                            predicates, steps, ..
                        } => Self::Filter {
                            primary: boxed_child(&mut children),
                            predicates: children.by_ref().take(predicates.len()).collect(),
                            steps: clone_steps(steps, &mut children),
                        },
                        Self::SimpleMap(_, _) => {
                            Self::SimpleMap(boxed_child(&mut children), boxed_child(&mut children))
                        }
                        Self::Number(value) => Self::Number(*value),
                        Self::Literal(value) => Self::Literal(value.clone()),
                        Self::Var(name) => Self::Var(name.clone()),
                        Self::Func(name, _) => {
                            Self::Func(name.clone(), children.by_ref().collect())
                        }
                        Self::BoundFunc(slot, origin, _) => {
                            Self::BoundFunc(*slot, *origin, children.by_ref().collect())
                        }
                        Self::Sequence(_) => Self::Sequence(children.by_ref().collect()),
                        Self::Range(_, _) => {
                            Self::Range(boxed_child(&mut children), boxed_child(&mut children))
                        }
                        Self::If(_, _, _) => Self::If(
                            boxed_child(&mut children),
                            boxed_child(&mut children),
                            boxed_child(&mut children),
                        ),
                        Self::Quantified { every, var, .. } => Self::Quantified {
                            every: *every,
                            var: var.clone(),
                            seq: boxed_child(&mut children),
                            test: boxed_child(&mut children),
                        },
                        Self::For { var, .. } => Self::For {
                            var: var.clone(),
                            seq: boxed_child(&mut children),
                            body: boxed_child(&mut children),
                        },
                        Self::TypeOp {
                            kind,
                            type_name,
                            occurrence,
                            ..
                        } => Self::TypeOp {
                            kind: *kind,
                            expr: boxed_child(&mut children),
                            type_name: type_name.clone(),
                            occurrence: *occurrence,
                        },
                    };
                    debug_assert_eq!(children.len(), 0, "every cloned child was consumed");
                    drop(children);
                    cloned.push(result);
                }
            }
        }
        cloned.pop().expect("cloned expression root")
    }
}

impl Drop for Expr {
    /// Drop the tree with an explicit stack.
    ///
    /// Recursive drop code uses one native stack frame per abstract syntax tree (AST) level.
    /// A left-deep chain such as `a|a|a|…` can therefore abort the process when a valid expression drops.
    /// The parser builds these chains iteratively, so it accepts far more operators than nesting levels.
    /// Moving each child to a worklist first keeps stack depth O(1).
    /// Leaf placeholders replace each node's children before the node drops.
    /// Its drop code therefore stops at once.
    ///
    /// A node whose children have no children of their own drops recursively instead. That
    /// recursion is two levels deep at most, and it is what keeps the placeholders of an already
    /// detached node, and the many small subtrees of a typical expression, off the worklist.
    fn drop(&mut self) {
        if
        // #[gamma::skip(call_result.default, call.replace_with_default, cond.always_false, tag="equivalent", reason="Disabling this shallow-drop shortcut only detaches more nodes. take_children replaces children with leaves and preserves ownership; every node still drops once with bounded recursion.")]
        children_are_childless(self) {
            return;
        }
        let mut pending = Vec::new();
        take_children(self, &mut pending);
        while let Some(mut node) = pending.pop() {
            if
            // #[gamma::skip(cond.always_true, call.replace_with_default, call_result.default, tag="equivalent", reason="Always detaching a pending node only visits additional leaf placeholders. take_children preserves ownership and leaves no recursive chain; all nodes still drop once.")]
            !children_are_childless(&node) {
                take_children(&mut node, &mut pending);
            }
        }
    }
}

/// Whether `e` has no child expressions.
fn is_childless(e: &Expr) -> bool {
    match e {
        Expr::Number(_) | Expr::Literal(_) | Expr::Var(_) => true,
        Expr::Path { steps, .. } => steps.iter().all(|step| step.predicates.is_empty()),
        Expr::Func(_, items) | Expr::BoundFunc(_, _, items) | Expr::Sequence(items) => {
            items.is_empty()
        }
        _ => false,
    }
}

/// Whether no direct child of `e` has children of its own, so dropping `e` recurses at most twice.
// #[gamma::skip(fn_value.bool_false, tag = "equivalent", reason = "Declining the shallow-drop shortcut uses the explicit stack to drop the same children and fields; only temporary drop storage changes.")]
fn children_are_childless(e: &Expr) -> bool {
    let all = |items: &[Expr]| items.iter().all(is_childless);
    match e {
        Expr::Binary(_, a, b)
        | Expr::Union(a, b)
        | Expr::SimpleMap(a, b)
        | Expr::Range(a, b)
        | Expr::Quantified {
            seq: a, test: b, ..
        }
        | Expr::For {
            seq: a, body: b, ..
        } => is_childless(a) && is_childless(b),
        Expr::Neg(a) | Expr::TypeOp { expr: a, .. } => is_childless(a),
        Expr::Path { steps, .. } => steps.iter().all(|step| all(&step.predicates)),
        Expr::Filter {
            primary,
            predicates,
            steps,
        } => {
            is_childless(primary)
                && all(predicates)
                && steps.iter().all(|step| all(&step.predicates))
        }
        Expr::Func(_, items) | Expr::BoundFunc(_, _, items) | Expr::Sequence(items) => all(items),
        Expr::If(a, b, c) => is_childless(a) && is_childless(b) && is_childless(c),
        Expr::Number(_) | Expr::Literal(_) | Expr::Var(_) => true,
    }
}

/// Move every direct child expression of `e` into `out`, leaving leaf placeholders in their place.
fn take_children(e: &mut Expr, out: &mut Vec<Expr>) {
    /// Replace a boxed child with a leaf and hand the child over.
    fn take(b: &mut Box<Expr>) -> Expr {
        mem::replace(
            &mut **b,
            Expr::Number(
                // #[gamma::skip(literal.float_to_one, tag="equivalent", reason="The detached-child placeholder is never evaluated. Only its childless Number variant is observed during destruction.")]
                0.0,
            ),
        )
    }
    /// Detach the predicates of every step in a path.
    fn take_steps(steps: &mut [Step], out: &mut Vec<Expr>) {
        for step in steps {
            out.append(&mut step.predicates);
        }
    }
    match e {
        Expr::Binary(_, a, b)
        | Expr::Union(a, b)
        | Expr::SimpleMap(a, b)
        | Expr::Range(a, b)
        | Expr::Quantified {
            seq: a, test: b, ..
        }
        | Expr::For {
            seq: a, body: b, ..
        } => {
            out.push(take(a));
            out.push(take(b));
        }
        Expr::Neg(a) | Expr::TypeOp { expr: a, .. } => out.push(take(a)),
        Expr::Path { steps, .. } => take_steps(steps, out),
        Expr::Filter {
            primary,
            predicates,
            steps,
        } => {
            out.push(take(primary));
            out.append(predicates);
            take_steps(steps, out);
        }
        Expr::Func(_, items) | Expr::BoundFunc(_, _, items) | Expr::Sequence(items) => {
            out.append(items);
        }
        Expr::If(a, b, c) => {
            out.push(take(a));
            out.push(take(b));
            out.push(take(c));
        }
        Expr::Number(_) | Expr::Literal(_) | Expr::Var(_) => {}
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::panic, reason = "test assertions")]

    extern crate std;

    use super::{Expr, TypeOpKind, take_children};
    use crate::xpath::ast::{Axis, BinOp, NodeTest, Step};
    use alloc::boxed::Box;
    use alloc::vec;
    use alloc::vec::Vec;
    use std::thread;

    fn number(n: f64) -> Expr {
        Expr::Number(n)
    }

    #[test]
    fn dec10_drop_plan_checks_each_child_and_each_predicate_step() {
        let leaf = || Box::new(number(3.0));
        let branch = || Box::new(Expr::Neg(leaf()));
        for expression in [
            Expr::Number(3.0),
            Expr::Literal("text".into()),
            Expr::Var("v".into()),
            Expr::Neg(leaf()),
            Expr::Binary(BinOp::Add, leaf(), leaf()),
            Expr::If(leaf(), leaf(), leaf()),
        ] {
            assert!(super::children_are_childless(&expression), "{expression:?}");
        }
        for expression in [
            Expr::Binary(BinOp::Add, leaf(), branch()),
            Expr::Binary(BinOp::Add, branch(), leaf()),
            Expr::Neg(branch()),
            Expr::If(branch(), leaf(), leaf()),
            Expr::If(leaf(), branch(), leaf()),
            Expr::If(leaf(), leaf(), branch()),
            Expr::Filter {
                primary: branch(),
                predicates: vec![],
                steps: vec![],
            },
        ] {
            assert!(
                !super::children_are_childless(&expression),
                "{expression:?}"
            );
        }
        for empty in [
            Expr::Number(3.0),
            Expr::Literal("text".into()),
            Expr::Var("v".into()),
            Expr::Func("true".into(), vec![]),
            Expr::BoundFunc(0, false, vec![]),
            Expr::Sequence(vec![]),
            Expr::Path {
                absolute: false,
                steps: vec![],
            },
        ] {
            assert!(super::is_childless(&empty), "{empty:?}");
        }
        let steps = || {
            vec![
                Step::new(Axis::Child, NodeTest::AnyNode, vec![]),
                Step::new(Axis::Child, NodeTest::AnyNode, vec![*branch()]),
            ]
        };
        assert!(!super::is_childless(&Expr::Path {
            absolute: false,
            steps: steps(),
        }));
        assert!(!super::children_are_childless(&Expr::Path {
            absolute: false,
            steps: steps(),
        }));
        assert!(!super::children_are_childless(&Expr::Filter {
            primary: leaf(),
            predicates: vec![],
            steps: steps(),
        }));
        assert!(super::children_are_childless(&Expr::Path {
            absolute: false,
            steps: vec![],
        }));
        assert!(super::children_are_childless(&Expr::Filter {
            primary: leaf(),
            predicates: vec![],
            steps: vec![],
        }));
    }

    #[test]
    fn interrupted_campaign_drop_classification_detects_predicate_children() {
        let mut path = Expr::Path {
            absolute: false,
            steps: vec![Step::new(Axis::Child, NodeTest::AnyNode, vec![])],
        };
        assert!(super::is_childless(&path));
        if let Expr::Path { steps, .. } = &mut path {
            steps[0].predicates.push(Expr::Number(1.0));
        }
        assert!(!super::is_childless(&path));
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one fixture covers every expression shape"
    )]
    fn mixed_expression() -> Expr {
        let steps = || {
            vec![
                Step::new(
                    Axis::AncestorOrSelf,
                    NodeTest::Name {
                        prefix: Some("ns".into()),
                        local: Some("élément".into()),
                    },
                    vec![
                        Expr::Var("p:position".into()),
                        Expr::Neg(Box::new(number(3.0))),
                    ],
                ),
                Step::new(
                    Axis::FollowingSibling,
                    NodeTest::Pi(Some("target".into())),
                    vec![],
                ),
                Step::new(
                    Axis::Attribute,
                    NodeTest::Name {
                        prefix: None,
                        local: None,
                    },
                    vec![number(4.0)],
                ),
            ]
        };
        let mut items = vec![
            Expr::Literal("a 'quoted' λ string".into()),
            Expr::Literal("".into()),
            Expr::Union(Box::new(number(1.0)), Box::new(number(2.0))),
            Expr::Path {
                absolute: true,
                steps: steps(),
            },
            Expr::Path {
                absolute: false,
                steps: vec![],
            },
            Expr::Filter {
                primary: Box::new(Expr::Func(
                    "ns:function".into(),
                    vec![number(5.0), Expr::Var("arg".into())],
                )),
                predicates: vec![number(6.0), number(7.0)],
                steps: steps(),
            },
            Expr::Filter {
                primary: Box::new(number(8.0)),
                predicates: vec![],
                steps: vec![],
            },
            Expr::SimpleMap(Box::new(number(9.0)), Box::new(number(10.0))),
            Expr::Func("empty".into(), vec![]),
            Expr::BoundFunc(17, true, vec![number(11.0), number(12.0)]),
            Expr::BoundFunc(usize::MAX, false, vec![]),
            Expr::Sequence(vec![]),
            Expr::Sequence(vec![number(13.0), number(14.0)]),
            Expr::Range(Box::new(number(15.0)), Box::new(number(16.0))),
            Expr::If(
                Box::new(number(17.0)),
                Box::new(number(18.0)),
                Box::new(number(19.0)),
            ),
            Expr::For {
                var: "ns:item".into(),
                seq: Box::new(number(20.0)),
                body: Box::new(Expr::Var("ns:item".into())),
            },
        ];
        for every in [false, true] {
            items.push(Expr::Quantified {
                every,
                var: "variable".into(),
                seq: Box::new(number(21.0)),
                test: Box::new(number(22.0)),
            });
        }
        for (kind, occurrence) in [
            (TypeOpKind::InstanceOf, ' '),
            (TypeOpKind::Castable, '?'),
            (TypeOpKind::Cast, '*'),
            (TypeOpKind::Treat, '+'),
        ] {
            items.push(Expr::TypeOp {
                kind,
                expr: Box::new(number(23.0)),
                type_name: "xs:integer".into(),
                occurrence,
            });
        }
        for op in [
            BinOp::Or,
            BinOp::And,
            BinOp::Eq,
            BinOp::Ne,
            BinOp::Lt,
            BinOp::Le,
            BinOp::Gt,
            BinOp::Ge,
            BinOp::Add,
            BinOp::Sub,
            BinOp::Mul,
            BinOp::Div,
            BinOp::Mod,
            BinOp::ValueEq,
            BinOp::ValueNe,
            BinOp::ValueLt,
            BinOp::ValueLe,
            BinOp::ValueGt,
            BinOp::ValueGe,
        ] {
            items.push(Expr::Binary(
                op,
                Box::new(number(24.0)),
                Box::new(number(25.0)),
            ));
        }
        Expr::Sequence(items)
    }

    #[test]
    fn clone_preserves_all_variants_and_metadata() {
        let original = mixed_expression();
        let cloned = original.clone();
        assert_eq!(original, mixed_expression());
        assert_eq!(cloned, mixed_expression());
        drop(original);
        assert_eq!(cloned, mixed_expression());
    }

    #[test]
    fn clone_preserves_number_bits() {
        for bits in [
            0_u64,
            (-0.0_f64).to_bits(),
            f64::INFINITY.to_bits(),
            f64::NEG_INFINITY.to_bits(),
            0x7ff8_1234_5678_9abc,
        ] {
            #[expect(clippy::redundant_clone, reason = "the test exercises Clone")]
            let cloned = number(f64::from_bits(bits)).clone();
            let Expr::Number(value) = cloned else {
                panic!("expected numeric literal");
            };
            assert_eq!(value.to_bits(), bits);
        }
    }

    #[test]
    fn deep_left_chain_clones_on_small_stack() {
        thread::Builder::new()
            .stack_size(256 << 10)
            .spawn(|| {
                let mut original = number(0.0);
                for i in 1..=100_000 {
                    original = Expr::Binary(
                        BinOp::Sub,
                        Box::new(original),
                        Box::new(number(f64::from(i))),
                    );
                }
                let cloned = original.clone();
                drop(original);
                let mut node = &cloned;
                for i in (1..=100_000).rev() {
                    let Expr::Binary(BinOp::Sub, left, right) = node else {
                        panic!("expected binary node");
                    };
                    assert!(matches!(**right, Expr::Number(n) if n == f64::from(i)));
                    node = left;
                }
                assert!(matches!(node, Expr::Number(0.0)));
                drop(cloned);
            })
            .expect("spawn")
            .join()
            .expect("clone and drop must fit a 256 KiB stack");
    }

    #[test]
    fn deep_predicate_and_other_nesting_clones_on_small_stack() {
        thread::Builder::new()
            .stack_size(256 << 10)
            .spawn(|| {
                let mut original = number(42.0);
                for i in 0..60_000 {
                    original = match i % 6 {
                        0 => Expr::Path {
                            absolute: true,
                            steps: vec![Step::new(
                                Axis::Descendant,
                                NodeTest::Text,
                                vec![number(1.0), original, number(2.0)],
                            )],
                        },
                        1 => Expr::Filter {
                            primary: Box::new(number(3.0)),
                            predicates: vec![number(4.0)],
                            steps: vec![Step::new(Axis::Child, NodeTest::Comment, vec![original])],
                        },
                        2 => Expr::Filter {
                            primary: Box::new(number(5.0)),
                            predicates: vec![original, number(6.0)],
                            steps: vec![],
                        },
                        3 => Expr::Neg(Box::new(original)),
                        4 => Expr::If(
                            Box::new(number(7.0)),
                            Box::new(original),
                            Box::new(number(8.0)),
                        ),
                        _ => Expr::BoundFunc(91, true, vec![original, number(9.0)]),
                    };
                }
                let cloned = original.clone();
                // Drop an intact deep copy before comparing detached, shallow nodes.
                drop(cloned.clone());
                let mut pending = vec![(original, cloned)];
                let mut nodes = 0;
                while let Some((mut original, mut cloned)) = pending.pop() {
                    let mut original_children = Vec::new();
                    let mut cloned_children = Vec::new();
                    take_children(&mut original, &mut original_children);
                    take_children(&mut cloned, &mut cloned_children);
                    assert_eq!(original, cloned);
                    assert_eq!(original_children.len(), cloned_children.len());
                    pending.extend(original_children.into_iter().zip(cloned_children));
                    nodes += 1;
                }
                assert_eq!(nodes, 150_001);
            })
            .expect("spawn")
            .join()
            .expect("nested clone and drop must fit a 256 KiB stack");
    }

    #[test]
    fn binary_expression_can_be_constructed() {
        let sum = Expr::Binary(
            BinOp::Add,
            Box::new(Expr::Number(1.0)),
            Box::new(Expr::Number(2.0)),
        );
        assert!(matches!(sum, Expr::Binary(BinOp::Add, _, _)));
    }

    #[test]
    fn deep_hand_built_ast_drops_without_overflowing() {
        thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(|| {
                let mut expr = Expr::Number(1.0);
                for _ in 0..200_000 {
                    expr = Expr::Union(Box::new(expr), Box::new(Expr::Number(1.0)));
                }
                drop(expr);
            })
            .expect("spawn")
            .join()
            .expect("AST must drop on a 1 MiB stack");
    }

    #[test]
    fn take_children_detaches_every_child_bearing_shape_in_order() {
        let mut binary = Expr::Binary(BinOp::Add, Box::new(number(1.0)), Box::new(number(2.0)));
        let mut out = Vec::new();
        take_children(&mut binary, &mut out);
        assert_eq!(out, vec![number(1.0), number(2.0)]);

        let step = Step::new(Axis::Child, NodeTest::AnyNode, vec![number(4.0)]);
        let mut path = Expr::Path {
            absolute: false,
            steps: vec![step.clone()],
        };
        out.clear();
        take_children(&mut path, &mut out);
        assert_eq!(out, vec![number(4.0)]);

        let mut filter = Expr::Filter {
            primary: Box::new(number(5.0)),
            predicates: vec![number(6.0)],
            steps: vec![step],
        };
        out.clear();
        take_children(&mut filter, &mut out);
        assert_eq!(out, vec![number(5.0), number(6.0), number(4.0)]);

        let mut function = Expr::Func("f".into(), vec![number(7.0), number(8.0)]);
        out.clear();
        take_children(&mut function, &mut out);
        assert_eq!(out, vec![number(7.0), number(8.0)]);

        let mut conditional = Expr::If(
            Box::new(number(9.0)),
            Box::new(number(10.0)),
            Box::new(number(11.0)),
        );
        out.clear();
        take_children(&mut conditional, &mut out);
        assert_eq!(out, vec![number(9.0), number(10.0), number(11.0)]);
    }
}
