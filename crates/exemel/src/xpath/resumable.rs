//! `XPath` evaluation that can pause for a host operation without keeping a borrow of the host's navigator.
//!
//! A function's arguments, predicate focus, local bindings, and evaluation budgets live in its
//! suspended future. The host can therefore append an owned secondary tree before returning its root.
//! It does not restart the expression or keep a reference into the old navigator.
//! Operations whose operands are already evaluated use the ordinary evaluator's scalar helpers.
//! This evaluator is for XSLT's untyped contexts, not schema assertion PSVI contexts.

use crate::dom::LegacyNavigatorExt;
use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::mem;
use smallvec::{SmallVec, smallvec};

use crate::Result;
use crate::dom::{Navigator, NodeHandle};
use crate::xpath::ast::{BinOp, CoreFn, Expr, Step};
use crate::xpath::eval::{Budget, DynCtx, Evaluator, LAZY_EXISTS_STEPS};
use crate::xpath::{Context, NodeTypes, Value};
use alloc::format;

/// Interpret the bound registry's function slots for an XSLT evaluation.
///
/// The navigator can grow when a function returns. No reference obtained from it survives `call`.
pub(crate) trait Host {
    fn navigator(&self) -> &dyn Navigator;

    fn work_meter(&self) -> Option<&dyn Fn(u64) -> Result<()>> {
        None
    }

    fn call(
        &mut self,
        slot: usize,
        args: Vec<Value>,
        context: NodeHandle,
    ) -> impl Future<Output = Result<Value>>;
}

pub(crate) async fn evaluate(
    host: &mut impl Host,
    expr: &Expr,
    contains_call: bool,
    node: NodeHandle,
    context: &Context,
    focus: (usize, usize),
) -> Result<Value> {
    context.validate_source(host.navigator())?;
    host.navigator().resolve(node)?;
    let mut evaluation = Evaluation {
        origin: node,
        budget: Budget::for_context(context),
    };
    if contains_call {
        evaluation.eval(host, expr, node, context).await
    } else {
        evaluation.primitive_at(host, expr, node, context, focus)
    }
}

pub(super) async fn evaluate_boolean(
    host: &mut impl Host,
    expr: &Expr,
    contains_call: bool,
    node: NodeHandle,
    context: &Context,
    focus: (usize, usize),
) -> Result<bool> {
    context.validate_source(host.navigator())?;
    host.navigator().resolve(node)?;
    let mut evaluation = Evaluation {
        origin: node,
        budget: Budget::for_context(context),
    };
    if contains_call {
        evaluation
            .eval_boolean_mode(host, expr, node, context, true)
            .await
    } else {
        evaluation.primitive_boolean_at(host, expr, node, context, focus)
    }
}

struct Evaluation {
    origin: NodeHandle,
    budget: Budget,
}

impl Evaluation {
    fn with_evaluator<T>(
        &mut self,
        host: &impl Host,
        context: &Context,
        operation: impl FnOnce(&Evaluator<'_, dyn Navigator + '_>) -> Result<T>,
    ) -> Result<T> {
        let mut evaluator = super::xpath::evaluator(host.navigator(), self.origin, context, None);
        evaluator.resolved_tests = context.existing_resolved_tests();
        evaluator.work_meter = host.work_meter();
        mem::swap(&mut evaluator.budget, &mut self.budget);
        let result = operation(&evaluator);
        self.budget = evaluator.budget;
        result
    }

    fn primitive(
        &mut self,
        host: &impl Host,
        expr: &Expr,
        node: NodeHandle,
        context: &Context,
    ) -> Result<Value> {
        self.primitive_at(host, expr, node, context, (context.position, context.size))
    }

    fn primitive_at(
        &mut self,
        host: &impl Host,
        expr: &Expr,
        node: NodeHandle,
        context: &Context,
        focus: (usize, usize),
    ) -> Result<Value> {
        self.with_evaluator(host, context, |evaluator| {
            evaluator.eval(
                expr,
                &DynCtx {
                    node,
                    position: focus.0,
                    size: focus.1,
                    locals: None,
                },
            )
        })
    }

    fn primitive_boolean(
        &mut self,
        host: &impl Host,
        expr: &Expr,
        node: NodeHandle,
        context: &Context,
    ) -> Result<bool> {
        self.primitive_boolean_at(host, expr, node, context, (context.position, context.size))
    }

    fn primitive_boolean_at(
        &mut self,
        host: &impl Host,
        expr: &Expr,
        node: NodeHandle,
        context: &Context,
        focus: (usize, usize),
    ) -> Result<bool> {
        self.with_evaluator(host, context, |evaluator| {
            evaluator.eval_boolean(
                expr,
                &DynCtx {
                    node,
                    position: focus.0,
                    size: focus.1,
                    locals: None,
                },
            )
        })
    }

    fn charge(
        &mut self,
        host: &impl Host,
        context: &Context,
        items: usize,
        visits: usize,
    ) -> Result<()> {
        self.with_evaluator(host, context, |evaluator| {
            evaluator
                .charge_resumable_items(items)
                .and_then(|()| evaluator.charge_resumable_visits(visits))
        })
    }

    fn absolute_root(
        &mut self,
        host: &impl Host,
        context: &Context,
        node: NodeHandle,
    ) -> Result<NodeHandle> {
        self.with_evaluator(host, context, |evaluator| evaluator.absolute_root(node))
    }

    async fn eval<'a, H: Host + 'a>(
        &'a mut self,
        host: &'a mut H,
        expr: &'a Expr,
        node: NodeHandle,
        context: &'a Context,
    ) -> Result<Value> {
        let _depth = self.budget.materialization.enter_evaluation()?;
        if !contains_call(expr) {
            return self.primitive(host, expr, node, context);
        }
        Box::pin(self.eval_composite(host, expr, node, context)).await
    }

    /// Retain the expression that produced the value across a suspended condition.
    /// The scalar comparison helper needs its type, not the types of both branches.
    async fn comparison_operand<'e>(
        &mut self,
        host: &mut impl Host,
        expr: &'e Expr,
        node: NodeHandle,
        context: &Context,
    ) -> Result<(Value, &'e Expr)> {
        match expr {
            Expr::If(test, yes, no) => {
                let _depth = self.budget.materialization.enter_evaluation()?;
                let branch = if self.eval_boolean(host, test, node, context).await? {
                    yes
                } else {
                    no
                };
                Box::pin(self.comparison_operand(host, branch, node, context)).await
            }
            Expr::Func(name, args) if name.core() == Some(CoreFn::Data) && args.len() == 1 => {
                let _depth = self.budget.materialization.enter_evaluation()?;
                let (value, selected) =
                    Box::pin(self.comparison_operand(host, &args[0], node, context)).await?;
                let value = self.with_evaluator(host, context, |ev| ev.atomize(value))?;
                Ok((value, selected))
            }
            Expr::Sequence(items) => {
                let _depth = self.budget.materialization.enter_evaluation()?;
                let mut values = Vec::new();
                let mut source = expr;
                for item in items {
                    let (value, selected) =
                        Box::pin(self.comparison_operand(host, item, node, context)).await?;
                    if self.with_evaluator(host, context, |ev| {
                        Ok(ev.is_datetime_expr(selected, &value, None))
                    })? {
                        source = selected;
                    }
                    self.flatten_into(host, context, value, &mut values, true)?;
                }
                Ok((Value::Seq(values), source))
            }
            Expr::Filter {
                primary,
                predicates,
                steps,
            } if predicates.is_empty() && steps.is_empty() => {
                let _depth = self.budget.materialization.enter_evaluation()?;
                Box::pin(self.comparison_operand(host, primary, node, context)).await
            }
            _ => Ok((self.eval(host, expr, node, context).await?, expr)),
        }
    }

    /// Evaluates `expr` one operand at a time, so a function call can suspend the evaluation.
    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive expression dispatch preserves suspended evaluation state"
    )]
    async fn eval_composite<'a, H: Host + 'a>(
        &'a mut self,
        host: &'a mut H,
        expr: &'a Expr,
        node: NodeHandle,
        context: &'a Context,
    ) -> Result<Value> {
        match expr {
            Expr::BoundFunc(slot, origin, args) => {
                let mut values = Vec::with_capacity(args.len());
                for arg in args {
                    values.push(self.eval(host, arg, node, context).await?);
                }
                let value = host
                    .call(*slot, values, if *origin { self.origin } else { node })
                    .await?;
                value.validate_source(host.navigator())?;
                Ok(value)
            }
            Expr::Union(..) => {
                let mut pending = Vec::new();
                let mut left = expr;
                while let Expr::Union(a, b) = left {
                    pending.push(&**b);
                    // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Without descending to the left operand, the pending stack grows without bound.")]
                    left = a;
                }
                let mut nodes = self.eval(host, left, node, context).await?.into_nodes()?;
                while let Some(right) = pending.pop() {
                    nodes.extend(self.eval(host, right, node, context).await?.into_nodes()?);
                }
                Ok(Value::Nodes(
                    host.navigator().cursor_in_document_order(nodes),
                ))
            }
            Expr::Binary(..) => {
                // The parser admits arbitrarily long left spines without recursive parsing.
                let mut pending = Vec::new();
                let mut left = expr;
                while let Expr::Binary(op, a, b) = left {
                    pending.push((*op, &**a, &**b));
                    // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Without descending to the left operand, the pending stack grows without bound.")]
                    left = a;
                }
                let mut value = if let Some((op, operand, _)) = pending.last_mut()
                    && op.is_comparison()
                {
                    let (value, selected) =
                        self.comparison_operand(host, left, node, context).await?;
                    *operand = selected;
                    value
                } else {
                    self.eval(host, left, node, context).await?
                };
                while let Some((op, left_expr, right)) = pending.pop() {
                    match op {
                        BinOp::And if !value.to_boolean() => {
                            value = Value::Bool(false);
                            continue;
                        }
                        BinOp::Or if value.to_boolean() => {
                            value = Value::Bool(true);
                            continue;
                        }
                        _ => {}
                    }
                    let (right_value, right_expr) = if matches!(op, BinOp::Or | BinOp::And) {
                        (
                            Value::Bool(self.eval_boolean(host, right, node, context).await?),
                            right,
                        )
                    } else if op.is_comparison() {
                        self.comparison_operand(host, right, node, context).await?
                    } else {
                        (self.eval(host, right, node, context).await?, right)
                    };
                    let mut evaluator =
                        super::xpath::evaluator(host.navigator(), self.origin, context, None);
                    // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "evaluated binary helpers charge their MaterializationBudget but never evaluator.work_meter; they do not walk an AST")]
                    evaluator.work_meter = host.work_meter();
                    evaluator.budget.materialization = self.budget.materialization.clone();
                    value = evaluator.apply_evaluated_binary(
                        op,
                        left_expr,
                        &value,
                        right_expr,
                        &right_value,
                    )?;
                }
                Ok(value)
            }
            Expr::If(test, yes, no) => {
                let test = self.eval_boolean(host, test, node, context).await?;
                self.eval(host, if test { yes } else { no }, node, context)
                    .await
            }
            Expr::Neg(inner) | Expr::TypeOp { expr: inner, .. } => {
                let value = self.eval(host, inner, node, context).await?;
                if let Expr::TypeOp {
                    kind,
                    type_name,
                    occurrence,
                    ..
                } = expr
                {
                    let mut evaluator =
                        super::xpath::evaluator(host.navigator(), self.origin, context, None);
                    // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "untyped XSLT type operators use MaterializationBudget without an AST walk or evaluator.work_meter; PSVI contexts are excluded below")]
                    evaluator.work_meter = host.work_meter();
                    evaluator.budget.materialization = self.budget.materialization.clone();
                    // XSLT contexts have no PSVI annotations. Keeping the original operand
                    // still matters for the evaluator's static-shape type approximation.
                    debug_assert!(
                        context
                            .node_types
                            .as_deref()
                            .is_none_or(NodeTypes::is_empty),
                        "XSLT contexts carry no PSVI node types"
                    );
                    debug_assert!(
                        context.untyped_node.is_none(),
                        "XSLT contexts carry no untyped-node annotation"
                    );
                    evaluator.apply_evaluated_type_op(
                        *kind,
                        inner,
                        value,
                        type_name,
                        *occurrence,
                        &DynCtx {
                            node,
                            position: context.position,
                            size: context.size,
                            locals: None,
                        },
                    )
                } else {
                    self.with_evaluator(host, context, |evaluator| {
                        evaluator.apply_evaluated_neg(&value)
                    })
                }
            }
            Expr::Func(name, args) => {
                super::eval::validate_core_arity(name.core(), args.len())?;
                if matches!(&**name, "boolean" | "not") {
                    let value = self.eval_boolean(host, &args[0], node, context).await?;
                    return Ok(Value::Bool(if &**name == "not" { !value } else { value }));
                }
                if name.core().is_some() {
                    let mut values = Vec::with_capacity(args.len());
                    for arg in args {
                        values.push(self.eval(host, arg, node, context).await?);
                    }
                    return self.with_evaluator(host, context, |evaluator| {
                        evaluator.apply_evaluated_core_function(
                            name,
                            values,
                            &DynCtx {
                                node,
                                position: context.position,
                                size: context.size,
                                locals: None,
                            },
                        )
                    });
                }
                let mut ctx = context.clone();
                let mut arguments = Vec::with_capacity(args.len());
                for (i, arg) in args.iter().enumerate() {
                    let value = self.eval(host, arg, node, context).await?;
                    let name = format!("\0argument{i}");
                    ctx = ctx.with_variable(&name, value);
                    arguments.push(Expr::Var(name.into()));
                }
                self.primitive(host, &Expr::Func(name.clone(), arguments), node, &ctx)
            }
            Expr::Range(a, b) => {
                let left = self.eval(host, a, node, context).await?;
                let right = self.eval(host, b, node, context).await?;
                self.with_evaluator(host, context, |evaluator| {
                    evaluator.apply_evaluated_range(&left, &right)
                })
            }
            Expr::Sequence(expressions) => {
                let mut values = Vec::new();
                for expr in expressions {
                    let value = self.eval(host, expr, node, context).await?;
                    self.flatten_into(host, context, value, &mut values, true)?;
                }
                Ok(Value::Seq(values))
            }
            Expr::For { var, seq, body }
            | Expr::Quantified {
                var,
                seq,
                test: body,
                ..
            } => {
                let sequence = self.eval(host, seq, node, context).await?;
                let mut items = Vec::new();
                self.flatten_into(host, context, sequence, &mut items, false)?;
                let mut output = Vec::new();
                let quantified = match expr {
                    Expr::Quantified { every, .. } => Some(*every),
                    _ => None,
                };
                for item in items {
                    self.charge(host, context, 1, 0)?;
                    let ctx = context.clone().with_variable(var, item);
                    if let Some(every) = quantified {
                        if self.eval_boolean(host, body, node, &ctx).await? != every {
                            return Ok(Value::Bool(!every));
                        }
                    } else {
                        let value = self.eval(host, body, node, &ctx).await?;
                        self.flatten_into(host, context, value, &mut output, false)?;
                    }
                }
                Ok(quantified.map_or_else(|| Value::Seq(output), Value::Bool))
            }
            Expr::SimpleMap(left, right) => {
                let value = self.eval(host, left, node, context).await?;
                let nodes = value.into_nodes()?;
                let size = nodes.len();
                let mut output = Vec::new();
                for (i, node) in nodes.into_iter().enumerate() {
                    self.charge(host, context, 1, 0)?;
                    let ctx = context.clone().with_position(i + 1, size);
                    let mapped = self.eval(host, right, node, &ctx).await?;
                    self.flatten_into(host, context, mapped, &mut output, false)?;
                }
                Ok(if output.len() == 1 {
                    output.pop().expect("one value")
                } else {
                    Value::Seq(output)
                })
            }
            Expr::Path { absolute, steps } => {
                let start = if *absolute {
                    self.absolute_root(host, context, node)?
                } else {
                    node
                };
                Ok(Value::Nodes(
                    self.walk(host, vec![start], steps, context).await?,
                ))
            }
            Expr::Filter {
                primary,
                predicates,
                steps,
            } => {
                if predicates.is_empty() && steps.is_empty() {
                    return self.eval(host, primary, node, context).await;
                }
                let primary = self.eval(host, primary, node, context).await?;
                let mut nodes = host
                    .navigator()
                    .cursor_in_document_order(primary.into_nodes()?);
                self.filter(host, &mut nodes, 0, predicates, context)
                    .await?;
                let mut output = Vec::new();
                for node in nodes {
                    output.extend(self.walk(host, vec![node], steps, context).await?);
                }
                Ok(Value::Nodes(
                    host.navigator().cursor_in_document_order(output),
                ))
            }
            Expr::Number(_) | Expr::Literal(_) | Expr::Var(_) => {
                self.primitive(host, expr, node, context)
            }
        }
    }

    fn eval_boolean<'a, H: Host + 'a>(
        &'a mut self,
        host: &'a mut H,
        expr: &'a Expr,
        node: NodeHandle,
        context: &'a Context,
    ) -> impl Future<Output = Result<bool>> + 'a {
        self.eval_boolean_mode(host, expr, node, context, false)
    }

    async fn eval_boolean_mode<'a, H: Host + 'a>(
        &'a mut self,
        host: &'a mut H,
        expr: &'a Expr,
        node: NodeHandle,
        context: &'a Context,
        lazy_predicates: bool,
    ) -> Result<bool> {
        let _depth = self.budget.materialization.enter_evaluation()?;
        if !contains_call(expr) {
            return self.primitive_boolean(host, expr, node, context);
        }
        Box::pin(async move {
            let mut pending = Vec::new();
            let mut current = expr;
            loop {
                match current {
                    Expr::Binary(op @ (BinOp::Or | BinOp::And), a, b) => {
                        pending.push((*op, &**b));
                        // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "The boolean walk must consume its left spine.")]
                        current = a;
                    }
                    Expr::Filter {
                        primary,
                        predicates,
                        steps,
                    } if predicates.is_empty() && steps.is_empty() => current = primary,
                    // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "A non-boolean expression ends the boolean spine scan.")]
                    _ => break,
                }
            }
            let mut value = if let Expr::Path { absolute, steps } = current {
                let start = if *absolute {
                    self.absolute_root(host, context, node)?
                } else {
                    node
                };
                self.exists_from(
                    host,
                    start,
                    steps,
                    context,
                    lazy_predicates,
                    LAZY_EXISTS_STEPS,
                )
                .await?
            } else {
                self.eval(host, current, node, context).await?.to_boolean()
            };
            while let Some((op, right)) = pending.pop() {
                if !matches!((op, value), (BinOp::Or, true) | (BinOp::And, false)) {
                    value = self
                        .eval_boolean_mode(host, right, node, context, lazy_predicates)
                        .await?;
                }
            }
            Ok(value)
        })
        .await
    }

    async fn exists_from<'a, H: Host + 'a>(
        &'a mut self,
        host: &'a mut H,
        node: NodeHandle,
        steps: &'a [Step],
        context: &'a Context,
        lazy_predicates: bool,
        remaining_lazy_steps: usize,
    ) -> Result<bool> {
        let _depth = self.budget.materialization.enter_evaluation()?;
        let Some((step, rest)) = steps.split_first() else {
            return Ok(true);
        };
        if remaining_lazy_steps == 0 {
            return Ok(!self
                .walk(host, vec![node], steps, context)
                .await?
                .is_empty());
        }
        Box::pin(async move {
            let mut nodes = self.step_candidates(
                crate::dom::NodeRef::new(host.navigator(), node),
                step,
                context,
                host.work_meter(),
            )?;
            // Earlier predicates must finish to establish the final predicate's position/size.
            let (predicate, preceding) = if lazy_predicates {
                step.predicates
                    .split_last()
                    .map_or((None, &[][..]), |(last, rest)| (Some(last), rest))
            } else {
                (None, step.predicates.as_slice())
            };
            self.filter(host, &mut nodes, 0, preceding, context).await?;
            let size = nodes.len();
            for (i, node) in nodes.into_iter().enumerate() {
                if let Some(predicate) = predicate {
                    self.charge(host, context, 0, 1)?;
                    if !self
                        .predicate_matches(host, predicate, node, i + 1, size, context)
                        .await?
                    {
                        continue;
                    }
                }
                if self
                    .exists_from(
                        host,
                        node,
                        rest,
                        context,
                        lazy_predicates,
                        // #[gamma::skip(expr.decrement, tag = "timeout", reason = "This mutation exceeds the test time limit.")]
                        remaining_lazy_steps - 1,
                    )
                    .await?
                {
                    return Ok(true);
                }
            }
            Ok(false)
        })
        .await
    }

    fn step_candidates(
        &mut self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        step: &Step,
        context: &Context,
        work_meter: Option<&dyn Fn(u64) -> Result<()>>,
    ) -> Result<Vec<NodeHandle>> {
        let mut candidates = Vec::new();
        self.append_step_candidates(node, step, context, work_meter, &mut candidates)?;
        Ok(candidates)
    }

    fn append_step_candidates(
        &mut self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        step: &Step,
        context: &Context,
        work_meter: Option<&dyn Fn(u64) -> Result<()>>,
        candidates: &mut Vec<NodeHandle>,
    ) -> Result<()> {
        let mut evaluator = super::xpath::evaluator(node.document(), self.origin, context, None);
        evaluator.resolved_tests = context.existing_resolved_tests();
        evaluator.work_meter = work_meter;
        mem::swap(&mut evaluator.budget, &mut self.budget);
        let result = evaluator.resumable_step_into(node, step, candidates);
        self.budget = evaluator.budget;
        result
    }

    async fn walk(
        &mut self,
        host: &mut impl Host,
        mut nodes: Vec<NodeHandle>,
        steps: &[Step],
        context: &Context,
    ) -> Result<Vec<NodeHandle>> {
        for step in steps {
            let mut next = Vec::new();
            for node in nodes {
                let base = next.len();
                self.append_step_candidates(
                    crate::dom::NodeRef::new(host.navigator(), node),
                    step,
                    context,
                    host.work_meter(),
                    &mut next,
                )?;
                self.filter(host, &mut next, base, &step.predicates, context)
                    .await?;
            }
            nodes = host.navigator().cursor_in_document_order(next);
        }
        Ok(nodes)
    }

    async fn filter(
        &mut self,
        host: &mut impl Host,
        nodes: &mut Vec<NodeHandle>,
        base: usize,
        predicates: &[Expr],
        context: &Context,
    ) -> Result<()> {
        for predicate in predicates {
            let size = nodes.len() - base;
            self.charge(host, context, 0, size)?;
            let mut kept = 0;
            for i in 0..size {
                let node = nodes[base + i];
                if self
                    .predicate_matches(host, predicate, node, i + 1, size, context)
                    .await?
                {
                    nodes[base + kept] = node;
                    kept += 1;
                }
            }
            nodes.truncate(base + kept);
        }
        Ok(())
    }

    async fn predicate_matches(
        &mut self,
        host: &mut impl Host,
        predicate: &Expr,
        node: NodeHandle,
        position: usize,
        size: usize,
        context: &Context,
    ) -> Result<bool> {
        let ctx = context.clone().with_position(position, size);
        if matches!(predicate, Expr::Path { .. } | Expr::Union(..)) {
            self.eval_boolean(host, predicate, node, &ctx).await
        } else {
            Ok(match self.eval(host, predicate, node, &ctx).await? {
                Value::Num(number) => number == position as f64,
                other => other.to_boolean(),
            })
        }
    }
    fn flatten_into(
        &mut self,
        host: &impl Host,
        context: &Context,
        value: Value,
        output: &mut Vec<Value>,
        charge_items: bool,
    ) -> Result<()> {
        let mut stack = SmallVec::<[Value; 1]>::from_buf([value]);
        while let Some(current) = stack.pop() {
            match current {
                Value::Nodes(nodes) => {
                    let count = nodes.len();
                    if charge_items {
                        self.charge(host, context, count, 0)?;
                    }
                    if count == 1 {
                        self.budget.materialization.charge(size_of::<Value>())?;
                        output.push(Value::Nodes(nodes));
                    } else if
                    // #[gamma::skip(cond.always_true, relational.gt_to_ge, literal.int_decrement, tag = "equivalent", reason = "count == 1 is handled by the preceding branch, so only count == 0 differs from count > 1, and charging 0 bytes plus extending an empty iterator is an observable no-op.")]
                    count > 1 {
                        self.budget.materialization.charge(count.saturating_mul(
                            size_of::<Value>().saturating_add(size_of::<NodeHandle>()),
                        ))?;
                        output.extend(nodes.into_iter().map(|node| Value::Nodes(vec![node])));
                    }
                }
                Value::Seq(values) => {
                    stack.extend(values.into_iter().rev());
                }
                scalar => {
                    if charge_items {
                        self.charge(host, context, 1, 0)?;
                    }
                    self.budget.materialization.charge(size_of::<Value>())?;
                    output.push(scalar);
                }
            }
        }
        Ok(())
    }
}

pub(super) fn contains_call(expr: &Expr) -> bool {
    contains_subexpression(expr, |expr| matches!(expr, Expr::BoundFunc(..)))
}

/// Whether evaluating `expr` can observe variable bindings.
/// Any function call counts, because extensions such as `dyn:evaluate` read the context's variables.
pub(crate) fn may_read_variables(expr: &Expr) -> bool {
    contains_subexpression(expr, |expr| {
        matches!(expr, Expr::Var(_) | Expr::Func(..) | Expr::BoundFunc(..))
    })
}

pub(crate) fn variable_references(expr: &Expr) -> Vec<String> {
    enum Work<'a> {
        Visit(&'a Expr),
        PushScope(&'a str),
        PopScope(&'a str),
    }

    let mut references: Vec<String> = Vec::new();
    let mut seen = crate::reader::secure_collections::set_with_capacity::<&str>(
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Initial capacity 0 vs 1 of this private deduplication set does not change membership, order, or observable behavior.")]
        0,
    );
    let mut scope = crate::reader::secure_collections::map_with_capacity::<&str, usize>(
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Initial capacity 0 vs 1 of this private scope-depth map does not change lookups or observable behavior.")]
        0,
    );
    let mut pending = vec![Work::Visit(expr)];
    while let Some(work) = pending.pop() {
        match work {
            Work::PushScope(var) => {
                *scope.entry(var).or_insert(0) += 1;
            }
            Work::PopScope(var) => {
                let count = scope
                    .get_mut(var)
                    .expect("each PopScope follows a matching PushScope");
                *count -= 1;
                if *count == 0 {
                    scope.remove(var);
                }
            }
            Work::Visit(expr) => match expr {
                Expr::Var(name) => {
                    if !scope.contains_key(name.as_str()) && seen.insert(name.as_str()) {
                        references.push(name.to_string());
                    }
                }
                Expr::For { var, seq, body }
                | Expr::Quantified {
                    var,
                    seq,
                    test: body,
                    ..
                } => {
                    pending.push(Work::Visit(seq));
                    pending.push(Work::PopScope(var.as_str()));
                    pending.push(Work::Visit(body));
                    pending.push(Work::PushScope(var.as_str()));
                }
                Expr::Binary(_, a, b)
                | Expr::Union(a, b)
                | Expr::SimpleMap(a, b)
                | Expr::Range(a, b) => {
                    pending.push(Work::Visit(a));
                    pending.push(Work::Visit(b));
                }
                Expr::Neg(inner) | Expr::TypeOp { expr: inner, .. } => {
                    pending.push(Work::Visit(inner));
                }
                Expr::If(a, b, c) => {
                    pending.push(Work::Visit(a));
                    pending.push(Work::Visit(b));
                    pending.push(Work::Visit(c));
                }
                Expr::Func(_, args) | Expr::BoundFunc(_, _, args) | Expr::Sequence(args) => {
                    pending.extend(args.iter().map(Work::Visit));
                }
                Expr::Path { steps, .. } => {
                    for step in steps {
                        pending.extend(step.predicates.iter().map(Work::Visit));
                    }
                }
                Expr::Filter {
                    primary,
                    predicates,
                    steps,
                } => {
                    pending.push(Work::Visit(primary));
                    pending.extend(predicates.iter().map(Work::Visit));
                    for step in steps {
                        pending.extend(step.predicates.iter().map(Work::Visit));
                    }
                }
                Expr::Number(_) | Expr::Literal(_) => {}
            },
        }
    }
    references
}

fn contains_subexpression(expr: &Expr, found: impl Fn(&Expr) -> bool) -> bool {
    // Evaluation asks this for each suspended subexpression, so keep the walk off the heap.
    let mut pending: SmallVec<[&Expr; 16]> = smallvec![expr];
    while let Some(expr) = pending.pop() {
        #[cfg(all(test, feature = "std"))]
        Context::record_campaign_work("expression-probe", 1);
        if found(expr) {
            return true;
        }
        match expr {
            Expr::Binary(_, a, b)
            | Expr::Union(a, b)
            | Expr::SimpleMap(a, b)
            | Expr::Range(a, b)
            | Expr::For {
                seq: a, body: b, ..
            }
            | Expr::Quantified {
                seq: a, test: b, ..
            } => pending.extend(
                // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "contains_subexpression is an existential traversal. Its only callers use pure structural matches (bound-call membership / pointer identity); child reordering visits the same tree and changes neither the boolean result nor a meter or callback side effect.")]
                [&**a, &**b],
            ),
            Expr::Neg(inner) | Expr::TypeOp { expr: inner, .. } => pending.push(inner),
            Expr::If(a, b, c) => pending.extend(
                // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "contains_subexpression is an existential traversal. Its only callers use pure structural matches (bound-call membership / pointer identity); child reordering visits the same tree and changes neither the boolean result nor a meter or callback side effect.")]
                [&**a, &**b, &**c],
            ),
            Expr::Func(_, args) | Expr::BoundFunc(_, _, args) | Expr::Sequence(args) => {
                pending.extend(args);
            }
            Expr::Path { steps, .. } => {
                for step in steps {
                    pending.extend(&step.predicates);
                }
            }
            Expr::Filter {
                primary,
                predicates,
                steps,
            } => {
                pending.push(primary);
                pending.extend(predicates);
                for step in steps {
                    pending.extend(&step.predicates);
                }
            }
            Expr::Number(_) | Expr::Literal(_) | Expr::Var(_) => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        clippy::panic,
        clippy::float_cmp,
        reason = "test code"
    )]

    use super::{Evaluation, Host};
    use crate::dom::{Document, Navigator, NodeHandle};
    use crate::stream::adapters::StringEventReader;
    use crate::xpath::ast::{CoreFn, Expr, FuncName};
    use crate::xpath::eval::DynCtx;
    use crate::xpath::xpath::evaluator;
    use crate::xpath::{
        Arity, BoundXPath, Context, FunctionRegistry, MaterializationBudget, Value, XPath,
    };
    use crate::{Error, LockCell, Position, Result, U64Cell};
    use alloc::boxed::Box;
    use alloc::collections::BTreeMap;
    use alloc::format;
    use alloc::string::{String, ToString};
    use alloc::sync::Arc;
    use alloc::vec;
    use alloc::vec::Vec;
    use core::cell::Cell;
    use core::future;
    use core::future::poll_fn;
    use core::mem;
    use core::pin::Pin;
    use core::task::{Context as TaskContext, Poll, Waker};

    fn interrupted_ready<T>(future: impl Future<Output = Result<T>>) -> Result<T> {
        let mut future = Box::pin(future);
        match poll(future.as_mut()) {
            Poll::Ready(result) => result,
            Poll::Pending => panic!("unexpected suspension"),
        }
    }

    #[test]
    fn resumable_datetime_comparison_uses_the_selected_operand_once() {
        let choice = "(if (trace($flag)) then '2026-01-01T12:00:00Z' else xs:dateTime('2026-01-01T12:00:00Z'))";
        let other = "'2026-01-01T14:00:00+02:00'";
        for source in [
            format!("{choice} eq {other}"),
            format!("{other} = {choice}"),
            format!("data({choice}) eq {other}"),
            format!("({choice}, ()) = {other}"),
        ] {
            let xp = compile(&source);
            for flag in [true, false] {
                let mut host = TestHost::new("<r/>");
                let node = host.document.root().as_node().handle();
                let context = Context::new().with_variable("flag", Value::Bool(flag));
                let result =
                    interrupted_ready(xp.evaluate_resumable(&mut host, node, &context)).unwrap();
                assert_eq!(result, Value::Bool(!flag), "{source}");
                assert_eq!(host.exchange.borrow_mut().events, [format!("trace:{flag}")]);
            }
        }
    }

    #[test]
    fn dec10_free_variables_include_filter_and_attached_path_predicates() {
        let expression =
            XPath::compile_unoptimized("($source)[$filter]/x[$step]/y[$tail]").unwrap();
        let mut references = super::variable_references(&expression.expr);
        references.sort();
        assert_eq!(references, ["filter", "source", "step", "tail"]);
    }

    #[test]
    fn dec10_path_predicates_need_only_the_first_matching_child_visit() {
        let mut host = TestHost::new("<r><child/><child/><child/></r>");
        let node = host.document.document_element().unwrap().as_node().handle();
        let context = Context::new();
        let capacity = default_capacity(&host, &context, node, false);
        let mut evaluation = Evaluation {
            origin: node,
            budget: super::Budget::default(),
        };
        evaluation.charge(&host, &context, 0, capacity - 1).unwrap();
        let predicate = XPath::compile_unoptimized("child").unwrap();
        assert!(
            interrupted_ready(evaluation.predicate_matches(
                &mut host,
                &predicate.expr,
                node,
                1,
                1,
                &context,
            ))
            .unwrap()
        );
    }

    #[test]
    fn dec10_resumable_boolean_absolute_paths_return_exhausted_root_walk_errors() {
        let mut host = TestHost::new("<r><parent><child/></parent></r>");
        let node = host
            .document
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .handle();
        let context = Context::new();
        let visits = default_capacity(&host, &context, node, false);
        let mut evaluation = Evaluation {
            origin: node,
            budget: super::Budget::default(),
        };
        evaluation.charge(&host, &context, 0, visits).unwrap();
        assert_eq!(
            interrupted_ready(evaluation.eval_boolean(
                &mut host,
                &compile("/r[trace(true())]").xpath.expr,
                node,
                &context,
            ))
            .unwrap_err()
            .context(),
            Some("XPath evaluation exceeded its node-traversal budget"),
        );
    }

    #[test]
    fn interrupted_campaign_free_variable_dependencies_preserve_their_deterministic_order() {
        for (source, expected) in [
            ("$left + $right", vec!["right", "left"]),
            (
                "if ($condition) then $yes else $no",
                vec!["no", "yes", "condition"],
            ),
        ] {
            assert_eq!(
                super::variable_references(&compile(source).xpath.expr),
                expected
            );
        }
    }

    #[test]
    fn sec110_variable_references_handles_nested_and_reshadowed_for_scopes_in_linear_time() {
        // Verify re-shadowing restores outer binding count on PopScope, and free references in
        // initializer expressions are still reported before the binding enters scope.
        let compiled = compile(
            "for $x in $init, $y in $x return (for $x in $y return $x + $inner_free) + $x + $outer_free",
        );
        let refs = super::variable_references(&compiled.xpath.expr);
        assert_eq!(refs, vec!["outer_free", "inner_free", "init"]);

        // Deeply nested Expr::For spine (4,000 scopes) must stay linear-time and stack-safe.
        let mut spine = Expr::Binary(
            crate::xpath::ast::BinOp::Add,
            Box::new(Expr::Var(compact_str::CompactString::const_new("v0"))),
            Box::new(Expr::Var(compact_str::CompactString::const_new(
                "free_tail",
            ))),
        );
        for i in (0..4_000).rev() {
            spine = Expr::For {
                var: compact_str::CompactString::from(format!("v{i}")),
                seq: Box::new(Expr::Var(compact_str::CompactString::from(format!(
                    "ext{i}"
                )))),
                body: Box::new(spine),
            };
        }
        let refs = super::variable_references(&spine);
        assert_eq!(refs.len(), 4_001);
        assert_eq!(refs[0], "free_tail");
        assert_eq!(refs[1], "ext3999");
        assert_eq!(refs[4_000], "ext0");
    }

    #[test]
    fn interrupted_campaign_resumable_entry_points_propagate_foreign_sources_and_invalid_focus() {
        let mut host = TestHost::new("<r/>");
        let foreign = TestHost::new("<foreign/>");
        let root = host.document.root_handle().as_node();
        let expression = compile("1");
        for boolean in [false, true] {
            let context =
                Context::new().with_context_root(foreign.document.root_handle().as_node());
            assert_eq!(
                interrupted_ready(evaluate_route(
                    boolean,
                    &expression,
                    &mut host,
                    root,
                    &context
                ))
                .unwrap_err()
                .category(),
                crate::ErrorCategory::InvalidInput
            );
            assert_eq!(
                interrupted_ready(evaluate_route(
                    boolean,
                    &expression,
                    &mut host,
                    foreign.document.root_handle().as_node(),
                    &Context::new(),
                ))
                .unwrap_err()
                .category(),
                crate::ErrorCategory::InvalidInput
            );
            for focus in [(0, 1), (2, 1)] {
                assert_eq!(
                    interrupted_ready(evaluate_focused_route(
                        boolean,
                        &expression,
                        &mut host,
                        root,
                        &Context::new(),
                        focus,
                    ))
                    .unwrap_err()
                    .category(),
                    crate::ErrorCategory::InvalidInput
                );
            }
        }
    }

    #[test]
    fn interrupted_campaign_resumable_fast_paths_preserve_materialization_and_stack_limits() {
        use crate::xpath::ast::{Axis, BinOp, NodeTest, Step};
        let mut host = TestHost::new("<r><a/></r>");
        let root = host.document.root_handle().as_node();
        let context = Context::new();
        let path = Expr::Path {
            absolute: false,
            steps: vec![Step::new(
                Axis::Descendant,
                NodeTest::Name {
                    prefix: None,
                    local: Some("a".into()),
                },
                vec![],
            )],
        };
        let mut evaluation = Evaluation {
            origin: root,
            budget: super::Budget::default(),
        };
        evaluation.budget.materialization = MaterializationBudget::new(size_of::<NodeHandle>());
        let visits = default_capacity(&host, &context, root, false);
        evaluation.charge(&host, &context, 0, visits - 1).unwrap();
        let result = interrupted_ready(evaluation.eval(&mut host, &path, root, &context)).unwrap();
        assert_eq!(
            result,
            Value::Nodes(vec![
                host.document
                    .document_element()
                    .unwrap()
                    .as_node()
                    .first_child()
                    .unwrap()
                    .handle()
            ])
        );
        assert!(evaluation.charge(&host, &context, 0, 1).is_err());
        evaluation.budget = super::Budget::default();
        evaluation.budget.materialization =
            MaterializationBudget::new(0).with_evaluation_depth_limit(2);
        assert!(
            interrupted_ready(evaluation.eval_boolean(&mut host, &path, root, &context)).unwrap()
        );
        let boolean = Expr::Binary(
            BinOp::Or,
            Box::new(Expr::Literal("yes".into())),
            Box::new(Expr::BoundFunc(2, false, vec![])),
        );
        evaluation.budget.materialization =
            MaterializationBudget::new(3).with_evaluation_depth_limit(3);
        assert!(
            interrupted_ready(evaluation.eval_boolean(&mut host, &boolean, root, &context))
                .unwrap()
        );
        let transparent = Expr::Filter {
            primary: Box::new(Expr::BoundFunc(2, false, vec![])),
            predicates: vec![],
            steps: vec![],
        };
        evaluation.budget.materialization =
            MaterializationBudget::new(0).with_evaluation_depth_limit(2);
        assert!(
            interrupted_ready(evaluation.eval_boolean(&mut host, &transparent, root, &context))
                .unwrap()
        );
        let filtered = Expr::Filter {
            primary: Box::new(Expr::BoundFunc(2, false, vec![])),
            predicates: vec![Expr::Number(0.0)],
            steps: vec![],
        };
        evaluation.budget.materialization = MaterializationBudget::default();
        assert!(
            !interrupted_ready(evaluation.eval_boolean(&mut host, &filtered, root, &context))
                .unwrap()
        );
    }

    #[test]
    fn interrupted_campaign_resumable_existence_predicates_charge_exact_visits_and_propagate_failures()
     {
        use crate::xpath::ast::{Axis, NodeTest, Step};
        let mut host = TestHost::new("<r/>");
        let root = host.document.root_handle().as_node();
        let context = Context::new();
        let mut evaluation = Evaluation {
            origin: root,
            budget: super::Budget::default(),
        };
        let predicate = Expr::BoundFunc(1, false, vec![Expr::Number(1.0)]);
        let step = Step::new(Axis::Child, NodeTest::AnyNode, vec![predicate]);
        let items = default_capacity(&host, &context, root, true);
        let visits = default_capacity(&host, &context, root, false);
        evaluation
            .charge(&host, &context, items - 16, visits - 16)
            .unwrap();
        assert!(
            interrupted_ready(evaluation.exists_from(
                &mut host,
                root,
                &[step],
                &context,
                true,
                super::LAZY_EXISTS_STEPS,
            ))
            .unwrap()
        );
        evaluation.charge(&host, &context, 16, 14).unwrap();
        assert!(evaluation.charge(&host, &context, 1, 0).is_err());
        assert!(evaluation.charge(&host, &context, 0, 1).is_err());
        evaluation.budget.materialization =
            MaterializationBudget::default().with_evaluation_depth_limit(0);
        assert_eq!(
            interrupted_ready(evaluation.exists_from(
                &mut host,
                root,
                &[],
                &context,
                true,
                super::LAZY_EXISTS_STEPS,
            ))
            .unwrap_err()
            .context(),
            Some("maximum XPath evaluation depth exceeded")
        );
        assert_eq!(
            interrupted_ready(evaluation.eval_boolean(
                &mut host,
                &Expr::Number(1.0),
                root,
                &context
            ))
            .unwrap_err()
            .context(),
            Some("maximum XPath evaluation depth exceeded")
        );
        evaluation.budget = super::Budget::default();
        let failing = Step::new(
            Axis::Child,
            NodeTest::AnyNode,
            vec![
                Expr::Var("missing".into()),
                Expr::BoundFunc(2, false, vec![]),
            ],
        );
        interrupted_ready(evaluation.exists_from(
            &mut host,
            root,
            &[failing],
            &context,
            true,
            super::LAZY_EXISTS_STEPS,
        ))
        .expect_err("the missing predicate variable must fail");
        let absolute = Expr::Path {
            absolute: true,
            steps: vec![Step::new(
                Axis::Child,
                NodeTest::AnyNode,
                vec![Expr::BoundFunc(2, false, vec![])],
            )],
        };
        evaluation.budget = super::Budget::default();
        evaluation.charge(&host, &context, 0, visits).unwrap();
        assert_eq!(
            interrupted_ready(evaluation.eval_boolean(&mut host, &absolute, root, &context))
                .expect_err("the exhausted visit budget must fail")
                .category(),
            crate::ErrorCategory::ResourceLimit,
        );
    }

    #[test]
    fn interrupted_campaign_resumable_step_meters_and_borrowed_predicates_preserve_allowances() {
        use crate::xpath::ast::{Axis, NodeTest, Step};
        let mut host = TestHost::new("<r/>");
        let root = host.document.root_handle().as_node();
        let context = Context::new();
        let mut evaluation = Evaluation {
            origin: root,
            budget: super::Budget::default(),
        };
        let child = Step::new(Axis::Child, NodeTest::AnyNode, vec![]);
        let reject = |_| Err(Error::resource_limit(Position::START).with_context("step probe"));
        assert_eq!(
            evaluation
                .step_candidates(
                    crate::dom::NodeRef::new(&host.document, root),
                    &child,
                    &context,
                    Some(&reject),
                )
                .unwrap_err()
                .context(),
            Some("step probe")
        );
        evaluation.budget.materialization = MaterializationBudget::new(0);
        let predicate = Expr::Path {
            absolute: false,
            steps: vec![child],
        };
        assert!(
            interrupted_ready(
                evaluation.predicate_matches(&mut host, &predicate, root, 1, 1, &context)
            )
            .unwrap()
        );
        let items = default_capacity(&host, &context, root, true);
        evaluation.charge(&host, &context, items - 16, 0).unwrap();
        let mut nodes = vec![root];
        interrupted_ready(evaluation.filter(
            &mut host,
            &mut nodes,
            0,
            &[Expr::Number(1.0)],
            &context,
        ))
        .unwrap();
        assert_eq!(nodes, [root]);
        evaluation.charge(&host, &context, 16, 0).unwrap();
        assert!(evaluation.charge(&host, &context, 1, 0).is_err());
    }

    #[test]
    fn walk_filters_each_context_tail_with_its_own_positions() {
        use crate::xpath::ast::{Axis, NodeTest, Step};

        let mut host = TestHost::new("<r><g><a/><b/></g><g><c/><d/></g></r>");
        let element = host.document.document_element().unwrap();
        let parents = element
            .as_node()
            .child_elements()
            .map(|child| child.as_node().handle())
            .collect();
        let expected: Vec<_> = element
            .as_node()
            .child_elements()
            .map(|child| {
                child
                    .as_node()
                    .child_elements()
                    .next()
                    .unwrap()
                    .as_node()
                    .handle()
            })
            .collect();
        let origin = element.as_node().handle();
        let mut evaluation = Evaluation {
            origin,
            budget: super::Budget::default(),
        };
        let steps = [Step::new(
            Axis::Child,
            NodeTest::AnyNode,
            vec![Expr::Number(1.0)],
        )];
        let actual =
            interrupted_ready(evaluation.walk(&mut host, parents, &steps, &Context::new()))
                .unwrap();
        assert_eq!(actual, expected);
    }

    #[test]
    fn interrupted_campaign_flattening_splits_each_node_and_keeps_scalar_sequence_order() {
        let host = TestHost::new("<r><a/></r>");
        let root = host.document.root_handle().as_node();
        let child = host.document.document_element_handle().unwrap().as_node();
        let context = Context::new();
        let mut evaluation = Evaluation {
            origin: root,
            budget: super::Budget::default(),
        };
        let mut output = Vec::new();
        evaluation
            .flatten_into(
                &host,
                &context,
                Value::Seq(vec![
                    Value::Num(7.0),
                    Value::Seq(vec![Value::Nodes(vec![root, child]), Value::Bool(false)]),
                ]),
                &mut output,
                false,
            )
            .unwrap();
        assert_eq!(
            output,
            [
                Value::Num(7.0),
                Value::Nodes(vec![root]),
                Value::Nodes(vec![child]),
                Value::Bool(false),
            ]
        );

        let mut charged = Vec::new();
        evaluation
            .flatten_into(
                &host,
                &context,
                Value::Nodes(vec![root, child]),
                &mut charged,
                true,
            )
            .unwrap();
        assert_eq!(
            charged,
            [Value::Nodes(vec![root]), Value::Nodes(vec![child])]
        );

        let items = default_capacity(&host, &context, root, true);
        let mut exhausted = Evaluation {
            origin: root,
            budget: super::Budget::default(),
        };
        exhausted.charge(&host, &context, items - 1, 0).unwrap();
        assert_eq!(
            exhausted
                .flatten_into(
                    &host,
                    &context,
                    Value::Nodes(vec![root, child]),
                    &mut Vec::new(),
                    true,
                )
                .unwrap_err()
                .category(),
            crate::ErrorCategory::ResourceLimit
        );
    }

    #[test]
    fn exists_from_falls_back_to_walk_when_lazy_step_budget_is_exhausted() {
        use crate::xpath::ast::{Axis, NodeTest, Step};
        let mut host = TestHost::new("<r><a/></r>");
        let root = host.document.root_handle().as_node();
        let context = Context::new();
        let mut evaluation = Evaluation {
            origin: root,
            budget: super::Budget::default(),
        };
        let matching = [
            Step::new(
                Axis::Child,
                NodeTest::Name {
                    prefix: None,
                    local: Some("r".into()),
                },
                vec![],
            ),
            Step::new(
                Axis::Child,
                NodeTest::Name {
                    prefix: None,
                    local: Some("a".into()),
                },
                vec![],
            ),
        ];
        assert!(
            interrupted_ready(
                evaluation.exists_from(&mut host, root, &matching, &context, true, 0,)
            )
            .unwrap()
        );
        let missing = [Step::new(
            Axis::Child,
            NodeTest::Name {
                prefix: None,
                local: Some("absent".into()),
            },
            vec![],
        )];
        assert!(
            !interrupted_ready(
                evaluation.exists_from(&mut host, root, &missing, &context, true, 0,)
            )
            .unwrap()
        );
    }

    #[test]
    fn interrupted_campaign_variable_references_keep_both_binding_regions_and_deduplicate() {
        let expression = XPath::compile(
            "($outer, for $local in $sequence return ($local, $outside, $outside), \
             some $item in $input satisfies ($item = $needed), $tail)",
        )
        .unwrap();
        let references = super::variable_references(&expression.expr);
        assert_eq!(references.len(), 6);
        for name in ["outer", "sequence", "outside", "input", "needed", "tail"] {
            assert_eq!(
                references
                    .iter()
                    .filter(|reference| *reference == name)
                    .count(),
                1
            );
        }
        assert!(
            !references
                .iter()
                .any(|name| name == "local" || name == "item")
        );
    }

    #[test]
    fn eval_uses_primitive_path_for_call_free_subexpressions_without_extra_depth() {
        let mut host = TestHost::new("<r><a/><b/><c/><d/></r>");
        let root = host.document.root_handle().as_node();
        let elem = host.document.document_element_handle().unwrap().as_node();
        let children: Vec<NodeHandle> = host.document.cursor_children(elem).collect();
        assert_eq!(children.len(), 4);
        let first = children[0];
        let context = Context::new().with_variable("nodes", Value::Nodes(children));
        let expr = XPath::compile("$nodes[1]").unwrap();
        let mut evaluation = Evaluation {
            origin: root,
            budget: super::Budget::default(),
        };
        evaluation.budget.materialization = MaterializationBudget::new(size_of::<NodeHandle>());
        assert_eq!(
            interrupted_ready(evaluation.eval(&mut host, &expr.expr, root, &context)).unwrap(),
            Value::Nodes(vec![first])
        );
    }

    #[test]
    fn composite_flatten_into_sites_propagate_materialization_and_charge_items_limits() {
        let mut host = TestHost::new("<r><a/></r>");
        let root = host.document.root_handle().as_node();
        let context = Context::new();
        let items = default_capacity(&host, &context, root, true);

        // Expr::Sequence propagates materialization error and passes charge_items = true.
        let seq = compile("(trace(1), 2)");
        let mut eval = Evaluation {
            origin: root,
            budget: super::Budget::default(),
        };
        eval.budget.materialization = MaterializationBudget::new(size_of::<Value>());
        assert_eq!(
            interrupted_ready(eval.eval(&mut host, &seq.xpath.expr, root, &context))
                .unwrap_err()
                .category(),
            crate::ErrorCategory::ResourceLimit
        );
        let mut eval_items = Evaluation {
            origin: root,
            budget: super::Budget::default(),
        };
        eval_items.charge(&host, &context, items - 1, 0).unwrap();
        assert_eq!(
            interrupted_ready(eval_items.eval(&mut host, &seq.xpath.expr, root, &context))
                .unwrap_err()
                .category(),
            crate::ErrorCategory::ResourceLimit
        );

        // Expr::For sequence flatten_into propagates materialization error.
        let for_seq = compile("for $x in (trace(1), 2) return $x");
        let mut eval_for_seq = Evaluation {
            origin: root,
            budget: super::Budget::default(),
        };
        eval_for_seq.budget.materialization = MaterializationBudget::new(3 * size_of::<Value>());
        assert_eq!(
            interrupted_ready(eval_for_seq.eval(&mut host, &for_seq.xpath.expr, root, &context))
                .unwrap_err()
                .category(),
            crate::ErrorCategory::ResourceLimit
        );

        // Expr::For body flatten_into propagates materialization error.
        let for_body = compile("for $x in 1 return trace($x)");
        let mut eval_for_body = Evaluation {
            origin: root,
            budget: super::Budget::default(),
        };
        eval_for_body.budget.materialization = MaterializationBudget::new(size_of::<Value>());
        assert_eq!(
            interrupted_ready(eval_for_body.eval(&mut host, &for_body.xpath.expr, root, &context))
                .unwrap_err()
                .category(),
            crate::ErrorCategory::ResourceLimit
        );

        // Expr::SimpleMap right flatten_into propagates materialization error.
        let simple_map = compile("r/trace(1)");
        assert!(matches!(*simple_map.xpath.expr, Expr::SimpleMap(..)));
        let mut eval_map = Evaluation {
            origin: root,
            budget: super::Budget::default(),
        };
        eval_map.budget.materialization = MaterializationBudget::new(0);
        assert_eq!(
            interrupted_ready(eval_map.eval(&mut host, &simple_map.xpath.expr, root, &context))
                .unwrap_err()
                .category(),
            crate::ErrorCategory::ResourceLimit
        );
    }

    #[test]
    fn direct_flatten_into_enforces_item_visit_and_materialization_limits() {
        let host = TestHost::new("<r><a/></r>");
        let root = host.document.root_handle().as_node();
        let child = host.document.document_element_handle().unwrap().as_node();
        let context = Context::new();
        let items = default_capacity(&host, &context, root, true);
        let visits = default_capacity(&host, &context, root, false);

        // Direct flatten_into exact item/visit/materialization charge checks.
        let mut zero_visits = Evaluation {
            origin: root,
            budget: super::Budget::default(),
        };
        zero_visits.charge(&host, &context, 0, visits).unwrap();
        let mut out = Vec::new();
        zero_visits
            .flatten_into(&host, &context, Value::Nodes(vec![root]), &mut out, true)
            .unwrap();
        assert_eq!(out.len(), 1);

        let mut single_node_oob = Evaluation {
            origin: root,
            budget: super::Budget::default(),
        };
        single_node_oob.budget.materialization = MaterializationBudget::new(size_of::<Value>() - 1);
        assert!(
            single_node_oob
                .flatten_into(
                    &host,
                    &context,
                    Value::Nodes(vec![root]),
                    &mut Vec::new(),
                    false
                )
                .is_err()
        );

        let mut multi_node_oob = Evaluation {
            origin: root,
            budget: super::Budget::default(),
        };
        multi_node_oob.budget.materialization = MaterializationBudget::new(size_of::<Value>());
        assert!(
            multi_node_oob
                .flatten_into(
                    &host,
                    &context,
                    Value::Nodes(vec![root, child]),
                    &mut Vec::new(),
                    false
                )
                .is_err()
        );

        // Scalar arm: charge_items = true charges exactly (1, 0) and propagates errors.
        let mut scalar_exact = Evaluation {
            origin: root,
            budget: super::Budget::default(),
        };
        scalar_exact
            .charge(&host, &context, items - 1, visits)
            .unwrap();
        scalar_exact
            .flatten_into(&host, &context, Value::Num(1.0), &mut Vec::new(), true)
            .unwrap();
        assert!(
            scalar_exact
                .flatten_into(&host, &context, Value::Num(2.0), &mut Vec::new(), true)
                .is_err()
        );

        let mut scalar_oob = Evaluation {
            origin: root,
            budget: super::Budget::default(),
        };
        scalar_oob.budget.materialization = MaterializationBudget::new(size_of::<Value>() - 1);
        assert!(
            scalar_oob
                .flatten_into(&host, &context, Value::Num(1.0), &mut Vec::new(), false)
                .is_err()
        );
    }

    #[test]
    fn exists_from_decrements_lazy_step_budget_by_one_and_propagates_walk_errors() {
        use crate::xpath::ast::{Axis, NodeTest, Step};

        let make_doc = |depth: usize| {
            let mut xml = String::new();
            for _ in 0..depth {
                xml.push_str("<a>");
            }
            xml.push_str("<b/><b/>");
            for _ in 0..depth {
                xml.push_str("</a>");
            }
            xml
        };
        let make_steps = |depth: usize| {
            let mut steps = Vec::with_capacity(depth + 1);
            for _ in 0..depth {
                steps.push(Step::new(
                    Axis::Child,
                    NodeTest::Name {
                        prefix: None,
                        local: Some("a".into()),
                    },
                    vec![],
                ));
            }
            steps.push(Step::new(
                Axis::Child,
                NodeTest::Name {
                    prefix: None,
                    local: Some("b".into()),
                },
                vec![Expr::BoundFunc(1, false, vec![Expr::Number(1.0)])],
            ));
            steps
        };

        // 9 steps (depth 8 + b): stays lazy when decrementing by 1 (1 trace), would fall back
        // eagerly if decrementing by 2 (16 -> 0 after 8 steps -> 2 traces).
        let mut host9 = TestHost::new(&make_doc(8));
        let root9 = host9.document.root_handle().as_node();
        let mut eval9 = Evaluation {
            origin: root9,
            budget: super::Budget::default(),
        };
        assert!(
            interrupted_ready(eval9.exists_from(
                &mut host9,
                root9,
                &make_steps(8),
                &Context::new(),
                true,
                super::LAZY_EXISTS_STEPS,
            ))
            .unwrap()
        );
        assert_eq!(host9.exchange.borrow_mut().events.len(), 1);

        // 17 steps (depth 16 + b): reaches remaining_lazy_steps == 0 on step 17 and falls back
        // to eager walk (2 traces on the two <b> siblings).
        let mut host17 = TestHost::new(&make_doc(16));
        let root17 = host17.document.root_handle().as_node();
        let mut eval17 = Evaluation {
            origin: root17,
            budget: super::Budget::default(),
        };
        assert!(
            interrupted_ready(eval17.exists_from(
                &mut host17,
                root17,
                &make_steps(16),
                &Context::new(),
                true,
                super::LAZY_EXISTS_STEPS,
            ))
            .unwrap()
        );
        assert_eq!(host17.exchange.borrow_mut().events.len(), 2);

        // Fallback walk error propagation when remaining_lazy_steps == 0.
        let mut eval_err = Evaluation {
            origin: root9,
            budget: super::Budget::default(),
        };
        let failing = [Step::new(
            Axis::Child,
            NodeTest::AnyNode,
            vec![Expr::Var("missing".into())],
        )];
        let _ = interrupted_ready(eval_err.exists_from(
            &mut host9,
            root9,
            &failing,
            &Context::new(),
            true,
            0,
        ))
        .unwrap_err();
    }

    #[cfg(feature = "std")]
    #[test]
    fn append_step_candidates_reuses_context_resolved_test_cache() {
        use crate::xpath::ast::{Axis, NodeTest, Step};

        let host = TestHost::new("<r><a/></r>");
        let root = host.document.root_handle().as_node();
        let context = Context::new();
        context.enable_resolved_test_cache();
        let step = Step::new(
            Axis::Child,
            NodeTest::Name {
                prefix: None,
                local: Some("r".into()),
            },
            vec![],
        );
        let mut evaluation = Evaluation {
            origin: root,
            budget: super::Budget::default(),
        };
        let mut out = Vec::new();
        evaluation
            .append_step_candidates(
                crate::dom::NodeRef::new(&host.document, root),
                &step,
                &context,
                None,
                &mut out,
            )
            .unwrap();
        out.clear();
        let (res, resolutions) = Context::measure_campaign_work("step-resolution", || {
            evaluation.append_step_candidates(
                crate::dom::NodeRef::new(&host.document, root),
                &step,
                &context,
                None,
                &mut out,
            )
        });
        res.unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(resolutions, Vec::<usize>::new());
    }

    #[test]
    fn variable_references_pops_for_scopes_and_walks_negation_and_type_ops() {
        // Because `seq` is pushed before `PopScope(var)`, `$x` in `seq` is visited AFTER
        // `PopScope("x")` — so failing to pop or under-decrementing hides free `$x`.
        let shadow_free = XPath::compile_unoptimized("for $x in $x return $x").unwrap();
        assert_eq!(super::variable_references(&shadow_free.expr), ["x"]);

        // Nested shadowing keeps `$x` bound after the inner pop (count 2 -> 1 != 0).
        let nested =
            XPath::compile_unoptimized("for $x in 1 return (for $x in $x return $x)").unwrap();
        assert_eq!(super::variable_references(&nested.expr), Vec::<&str>::new());

        // Negation and TypeOp inner expressions are visited.
        let neg_and_cast =
            XPath::compile_unoptimized("(-$neg, $casted cast as xs:integer)").unwrap();
        let mut refs = super::variable_references(&neg_and_cast.expr);
        refs.sort();
        assert_eq!(refs, ["casted", "neg"]);
    }

    #[derive(Default)]
    struct Exchange {
        location: Option<String>,
        answer: Option<Result<Option<Document>>>,
        events: Vec<String>,
    }

    struct TestHost {
        document: Document,
        exchange: Arc<LockCell<Exchange>>,
        documents: BTreeMap<String, Option<NodeHandle>>,
    }

    impl TestHost {
        fn new(source: &str) -> Self {
            Self {
                document: Document::parse(StringEventReader::from_str(source)).unwrap(),
                exchange: Arc::new(LockCell::new(Exchange::default())),
                documents: BTreeMap::new(),
            }
        }
    }

    impl Host for TestHost {
        fn navigator(&self) -> &dyn Navigator {
            &self.document
        }

        async fn call(
            &mut self,
            slot: usize,
            mut args: Vec<Value>,
            context: NodeHandle,
        ) -> Result<Value> {
            match slot {
                0 => {
                    let location = args[0].to_string_value(&self.document);
                    if let Some(root) = self.documents.get(&location) {
                        return Ok(Value::Nodes(root.iter().copied().collect()));
                    }
                    {
                        let mut exchange = self.exchange.borrow_mut();
                        assert!(exchange.location.is_none());
                        exchange.events.push(format!("request:{location}"));
                        exchange.location = Some(location.clone());
                    };
                    let answer = poll_fn(|_| {
                        self.exchange
                            .borrow_mut()
                            .answer
                            .take()
                            .map_or(Poll::Pending, Poll::Ready)
                    })
                    .await?;
                    let root = answer.map(|document| {
                        self.document
                            .append_document(&document)
                            .map(crate::dom::DocumentHandle::as_node)
                            .unwrap()
                    });
                    self.documents.insert(location, root);
                    Ok(Value::Nodes(root.into_iter().collect()))
                }
                1 => {
                    let value = args.remove(0);
                    self.exchange
                        .borrow_mut()
                        .events
                        .push(format!("trace:{}", value.to_string_value(&self.document)));
                    Ok(value)
                }
                2 => Ok(Value::Nodes(vec![context])),
                _ => panic!("invalid test function slot"),
            }
        }
    }

    fn compile(expression: &str) -> BoundXPath<TestHost> {
        bind(XPath::compile(expression).unwrap())
    }

    fn bind(expression: XPath) -> BoundXPath<TestHost> {
        let registry = FunctionRegistry::<TestHost>::new()
            .register("document", Arity::Exactly(1), |_, _, _| {
                panic!("synchronous document call")
            })
            .unwrap()
            .register("trace", Arity::Exactly(1), |host, args, _| {
                host.exchange
                    .borrow_mut()
                    .events
                    .push(format!("trace:{}", args[0].to_string_value(&host.document)));
                Ok(args[0].clone())
            })
            .unwrap()
            .register("current", Arity::Exactly(0), |_, _, node| {
                Ok(Value::Nodes(vec![node.handle()]))
            })
            .unwrap();
        expression.bind(&Arc::new(registry)).unwrap()
    }

    fn poll<T>(future: Pin<&mut impl Future<Output = T>>) -> Poll<T> {
        future.poll(&mut TaskContext::from_waker(Waker::noop()))
    }

    fn answer(exchange: &Arc<LockCell<Exchange>>, location: &str, xml: Option<&str>) {
        let mut exchange = exchange.borrow_mut();
        assert_eq!(exchange.location.take().as_deref(), Some(location));
        assert!(exchange.answer.is_none());
        exchange.answer =
            Some(Ok(xml.map(|xml| {
                Document::parse(StringEventReader::from_str(xml)).unwrap()
            })));
    }

    #[track_caller]
    fn finish(future: Pin<&mut impl Future<Output = Result<Value>>>) -> Value {
        match poll(future) {
            Poll::Ready(value) => value.unwrap(),
            Poll::Pending => panic!("unexpected suspension"),
        }
    }

    async fn evaluate_route(
        boolean: bool,
        expression: &BoundXPath<TestHost>,
        host: &mut TestHost,
        root: NodeHandle,
        context: &Context,
    ) -> Result<Value> {
        if boolean {
            expression
                .evaluate_boolean_resumable(host, root, context)
                .await
                .map(Value::Bool)
        } else {
            expression.evaluate_resumable(host, root, context).await
        }
    }

    async fn evaluate_focused_route(
        boolean: bool,
        expression: &BoundXPath<TestHost>,
        host: &mut TestHost,
        root: NodeHandle,
        context: &Context,
        focus: (usize, usize),
    ) -> Result<Value> {
        if boolean {
            expression
                .evaluate_boolean_resumable_at(host, root, context, focus)
                .await
                .map(Value::Bool)
        } else {
            expression
                .evaluate_resumable_at(host, root, context, focus)
                .await
        }
    }

    fn default_capacity(
        host: &TestHost,
        context: &Context,
        root: NodeHandle,
        items: bool,
    ) -> usize {
        let mut evaluation = Evaluation {
            origin: root,
            budget: super::Budget::default(),
        };
        let mut capacity = 0;
        for bit in (0..usize::BITS).rev() {
            let amount = 1_usize << bit;
            let result = if items {
                evaluation.charge(host, context, amount, 0)
            } else {
                evaluation.charge(host, context, 0, amount)
            };
            if result.is_ok() {
                capacity += amount;
            }
        }
        capacity
    }

    #[test]
    fn boolean_left_spines_return_boolean_values_and_keep_later_operators() {
        for (source, expected, events) in [
            ("trace(0) and trace(2)", false, &["trace:0"][..]),
            ("trace(1) or trace(2)", true, &["trace:1"][..]),
            (
                "(trace(0) and trace(2)) or trace(1)",
                true,
                &["trace:0", "trace:1"][..],
            ),
            (
                "(trace(1) or trace(2)) and trace(0)",
                false,
                &["trace:1", "trace:0"][..],
            ),
        ] {
            let mut host = TestHost::new("<r/>");
            let root = host.document.root_handle().as_node();
            let context = Context::new();
            let expression = compile(source);
            let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
            assert_eq!(finish(future.as_mut()), Value::Bool(expected), "{source}");
            drop(future);
            assert_eq!(host.exchange.borrow_mut().events, events, "{source}");
        }
    }

    #[test]
    fn composite_operands_propagate_host_errors_without_running_later_calls() {
        for source in [
            "document('failure') | /r",
            "/r | document('failure')",
            "if(document('failure')) then trace('after') else trace('after')",
            "-document('failure')",
            "document('failure') cast as xs:string",
            "boolean(document('failure'))",
            "concat(document('failure'), trace('after'))",
            "document('failure') to 2",
            "1 to document('failure')",
            "(document('failure'), trace('after'))",
            "for $x in document('failure') return trace('after')",
            "for $x in 1 return document('failure')",
            "some $x in 1 satisfies document('failure')",
            "(/r/*)[document('failure')]",
        ] {
            let mut host = TestHost::new("<r><child/></r>");
            host.exchange.borrow_mut().answer =
                Some(Err(Error::well_formedness(Position::START)
                    .with_context("resumable source failure")));
            let root = host.document.root_handle().as_node();
            let context = Context::new();
            let expression = compile(source);
            let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
            let Poll::Ready(Err(error)) = poll(future.as_mut()) else {
                panic!("expected original host error: {source}");
            };
            assert_eq!(
                error.context(),
                Some("resumable source failure"),
                "{source}"
            );
            drop(future);
            assert_eq!(
                host.exchange.borrow_mut().events,
                ["request:failure"],
                "{source}"
            );
        }
    }

    #[test]
    fn unbound_function_arguments_preserve_a_bound_child_failure() {
        let mut host = TestHost::new("<r/>");
        host.exchange.borrow_mut().answer = Some(Err(
            Error::well_formedness(Position::START).with_context("unbound argument failure")
        ));
        let root = host.document.root_handle().as_node();
        let context = Context::new();
        let child = compile("document('failure')");
        let mut expression = XPath::compile("custom(0)").unwrap();
        let Expr::Func(_, args) = Arc::make_mut(&mut expression.expr) else {
            panic!("unbound function");
        };
        args[0] = child.xpath.expr.as_ref().clone();
        let mut evaluation = Evaluation {
            origin: root,
            budget: super::Budget::default(),
        };
        let mut future =
            Box::pin(evaluation.eval_composite(&mut host, &expression.expr, root, &context));
        let Poll::Ready(Err(error)) = poll(future.as_mut()) else {
            panic!("expected child failure before unbound function dispatch");
        };
        assert_eq!(error.context(), Some("unbound argument failure"));
    }

    #[test]
    fn default_materialization_allowance_is_not_replenished_for_evaluated_operators() {
        for source in [
            "current() + current()",
            "current() cast as xs:string",
            "-current()",
        ] {
            let mut host = TestHost::new("<r>12</r>");
            let root = host.document.root_handle().as_node();
            let context = Context::new();
            let expression = compile(source);
            let mut evaluation = Evaluation {
                origin: root,
                budget: super::Budget::default(),
            };
            let remaining = evaluation.budget.materialization.remaining();
            evaluation.budget.materialization.charge(remaining).unwrap();
            let mut future = Box::pin(evaluation.eval_composite(
                &mut host,
                &expression.xpath.expr,
                root,
                &context,
            ));
            let Poll::Ready(Err(error)) = poll(future.as_mut()) else {
                panic!("evaluated operator replenished its allowance: {source}");
            };
            assert_eq!(
                error.category(),
                crate::ErrorCategory::ResourceLimit,
                "{source}"
            );
            assert!(
                error.to_string().contains("materialization budget"),
                "{source}"
            );
        }
    }

    #[test]
    fn one_binding_consumes_one_iteration_item_and_no_traversal_visits() {
        let mut host = TestHost::new("<r/>");
        let root = host.document.root_handle().as_node();
        let context = Context::new();
        let items = default_capacity(&host, &context, root, true);
        let visits = default_capacity(&host, &context, root, false);
        assert!(items >= 2 && visits != 0);
        for source in [
            "for $x in 1 return current()",
            "some $x in 1 satisfies current()",
            "current()/current()",
        ] {
            let expression = compile(source);
            for allowance in [0, 1, 2] {
                let mut evaluation = Evaluation {
                    origin: root,
                    budget: super::Budget::default(),
                };
                evaluation
                    .charge(&host, &context, items - allowance, visits)
                    .unwrap();
                let mut future = Box::pin(evaluation.eval_composite(
                    &mut host,
                    &expression.xpath.expr,
                    root,
                    &context,
                ));
                let Poll::Ready(result) = poll(future.as_mut()) else {
                    panic!("binding suspended without an asynchronous function");
                };
                drop(future);
                if allowance == 0 {
                    assert_eq!(
                        result.unwrap_err().context(),
                        Some("XPath evaluation exceeded its sequence/iteration budget"),
                        "{source}"
                    );
                } else {
                    result.unwrap();
                    evaluation
                        .charge(&host, &context, allowance - 1, 0)
                        .unwrap();
                    assert!(
                        evaluation.charge(&host, &context, 1, 0).is_err(),
                        "{source}"
                    );
                }
            }
        }
    }

    #[test]
    fn relative_call_predicates_keep_their_context_and_absolute_root_walks_keep_errors() {
        let mut host = TestHost::new("<r><parent><child/></parent></r>");
        let parent = host
            .document
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap();
        let node = parent.as_node().handle();
        let child = parent
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .handle();
        let context = Context::new();
        let expression = compile("child[trace(true())]");
        let mut future = Box::pin(expression.evaluate_resumable(&mut host, node, &context));
        assert_eq!(finish(future.as_mut()), Value::Nodes(vec![child]));
        drop(future);

        let visits = default_capacity(&host, &context, node, false);
        let mut evaluation = Evaluation {
            origin: node,
            budget: super::Budget::default(),
        };
        evaluation.charge(&host, &context, 0, visits).unwrap();
        let absolute = compile("/r[trace(true())]");
        let mut future =
            Box::pin(evaluation.eval_composite(&mut host, &absolute.xpath.expr, node, &context));
        let Poll::Ready(Err(error)) = poll(future.as_mut()) else {
            panic!("absolute root walk ignored its exhausted traversal allowance");
        };
        assert_eq!(
            error.context(),
            Some("XPath evaluation exceeded its node-traversal budget")
        );
    }

    #[test]
    fn completed_host_calls_reject_foreign_node_handles_without_panicking() {
        struct ForeignHost {
            document: Document,
            returned: NodeHandle,
        }
        impl Host for ForeignHost {
            fn navigator(&self) -> &dyn Navigator {
                &self.document
            }
            fn call(
                &mut self,
                _: usize,
                _: Vec<Value>,
                _: NodeHandle,
            ) -> impl future::Future<Output = Result<Value>> {
                future::ready(Ok(Value::Nodes(vec![self.returned])))
            }
        }
        let foreign = TestHost::new("<foreign/>");
        let original = TestHost::new("<r/>");
        let root = original.document.root_handle().as_node();
        let mut host = ForeignHost {
            document: original.document,
            returned: foreign.document.root_handle().as_node(),
        };
        let expression = compile("current()");
        let context = Context::new();
        let mut future = Box::pin(super::evaluate(
            &mut host,
            &expression.xpath.expr,
            true,
            root,
            &context,
            (1, 1),
        ));
        assert!(matches!(poll(future.as_mut()), Poll::Ready(Err(_))));
    }

    #[test]
    fn an_unoptimized_parenthesized_call_yields_its_value() {
        let mut host = TestHost::new("<r/>");
        let root = host.document.root_handle().as_node();
        let exchange = Arc::clone(&host.exchange);
        let expression = bind(XPath::compile_unoptimized("(trace('x'))").unwrap());
        let context = Context::new();
        let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
        assert_eq!(finish(future.as_mut()), Value::Str("x".into()));
        drop(future);
        assert_eq!(exchange.borrow_mut().events, ["trace:x"]);
    }

    #[test]
    fn dec12_explicit_focus_clones_context_only_for_host_calls() {
        use crate::xpath::bound_xpath::FOCUSED_CONTEXT_CLONES;

        for boolean in [false, true] {
            for calls_host in [false, true] {
                let mut host = TestHost::new("<r/>");
                let root = host.document.root_handle().as_node();
                let context = Context::new().with_default_element_namespace("n".repeat(8192));
                let expression = compile(if calls_host { "trace(1)" } else { "1" });
                assert_eq!(expression.requires_focused_context(), calls_host);
                FOCUSED_CONTEXT_CLONES.with(|count| count.set(0));
                let mut future = Box::pin(evaluate_focused_route(
                    boolean,
                    &expression,
                    &mut host,
                    root,
                    &context,
                    (2, 3),
                ));
                assert_eq!(
                    finish(future.as_mut()),
                    if boolean {
                        Value::Bool(true)
                    } else {
                        Value::Num(1.0)
                    }
                );
                drop(future);
                assert_eq!(
                    FOCUSED_CONTEXT_CLONES.with(Cell::get),
                    usize::from(calls_host)
                );
                assert_eq!((context.position(), context.size()), (1, 1));
            }
        }
    }

    #[test]
    fn explicit_focus_overrides_shared_context_without_leaking_into_predicates() {
        let mut host = TestHost::new("<r><i/><i/></r>");
        let root = host.document.root_handle().as_node();
        let mut context = Context::new();
        context.position = 0;
        context.size = 0;
        let expression = compile("count(r/i[position() = last()]) + position() + last()");
        let mut future =
            Box::pin(expression.evaluate_resumable_at(&mut host, root, &context, (3, 5)));
        assert_eq!(finish(future.as_mut()), Value::Num(9.0));
        drop(future);
        assert_eq!((context.position, context.size), (0, 0));
        let expression = compile("position() = 3 and last() = 5");
        let mut future =
            Box::pin(expression.evaluate_boolean_resumable_at(&mut host, root, &context, (3, 5)));
        assert!(matches!(poll(future.as_mut()), Poll::Ready(Ok(true))));
    }

    #[test]
    fn explicit_focus_survives_suspension_and_keeps_once_only_host_calls() {
        for boolean in [false, true] {
            let mut host = TestHost::new("<r/>");
            let root = host.document.root_handle().as_node();
            let exchange = Arc::clone(&host.exchange);
            let context = Context::new();
            let expression = compile(if boolean {
                "trace(position()) = 2 and count(document('aux')/aux/v) = 1 and last() = 7"
            } else {
                "trace(position()) + count(document('aux')/aux/v) + last()"
            });
            let mut future = Box::pin(evaluate_focused_route(
                boolean,
                &expression,
                &mut host,
                root,
                &context,
                (2, 7),
            ));
            assert!(poll(future.as_mut()).is_pending());
            answer(&exchange, "aux", Some("<aux><v/></aux>"));
            assert_eq!(
                finish(future.as_mut()),
                if boolean {
                    Value::Bool(true)
                } else {
                    Value::Num(10.0)
                }
            );
            drop(future);
            assert_eq!((context.position, context.size), (1, 1));
            assert_eq!(exchange.borrow_mut().events, ["trace:2", "request:aux"]);
        }
    }

    #[test]
    fn both_entry_routes_keep_once_only_calls_and_focus_after_suspension() {
        for boolean in [false, true] {
            let mut host = TestHost::new("<r/>");
            let root = host.document.root_handle().as_node();
            let exchange = Arc::clone(&host.exchange);
            let expression =
                compile("trace(position()) = 2 and document('payload')/d and trace(last()) = 3");
            let mut context = Context::new();
            context.position = 2;
            context.size = 3;
            let mut future = Box::pin(evaluate_route(
                boolean,
                &expression,
                &mut host,
                root,
                &context,
            ));
            assert!(poll(future.as_mut()).is_pending());
            assert!(poll(future.as_mut()).is_pending());
            assert_eq!(exchange.borrow_mut().events, ["trace:2", "request:payload"]);
            answer(&exchange, "payload", Some("<d/>"));
            assert_eq!(finish(future.as_mut()), Value::Bool(true));
            assert_eq!(
                exchange.borrow_mut().events,
                ["trace:2", "request:payload", "trace:3"]
            );
        }
    }

    #[test]
    fn both_entry_routes_keep_pure_errors_and_suspended_budget_failures() {
        for boolean in [false, true] {
            let mut host = TestHost::new("<r/>");
            let root = host.document.root_handle().as_node();
            let pure = compile("concat($v, $v)");
            let context = Context::new()
                .with_variable("v", Value::Str(String::from("abcd")))
                .with_materialization_budget(&MaterializationBudget::new(7));
            let mut future = Box::pin(evaluate_route(boolean, &pure, &mut host, root, &context));
            let Poll::Ready(Err(error)) = poll(future.as_mut()) else {
                panic!("both pure routes must retain the materialization error");
            };
            assert!(error.to_string().contains("materialization budget"));
            drop(future);
            let other = TestHost::new("<other/>");
            let context = Context::new().with_variable(
                "v",
                Value::Nodes(vec![other.document.root_handle().as_node()]),
            );
            let mut future = Box::pin(evaluate_route(boolean, &pure, &mut host, root, &context));
            assert!(matches!(poll(future.as_mut()), Poll::Ready(Err(_))));
            drop(future);
            let mut context = Context::new();
            context.position = 0;
            let mut future = Box::pin(evaluate_route(boolean, &pure, &mut host, root, &context));
            assert!(matches!(poll(future.as_mut()), Poll::Ready(Err(_))));
            drop(future);

            let expression = compile("concat('prefix', string(document('payload')/d))");
            let budget = MaterializationBudget::new(1024);
            let context = Context::new().with_materialization_budget(&budget);
            let exchange = Arc::clone(&host.exchange);
            let mut future = Box::pin(evaluate_route(
                boolean,
                &expression,
                &mut host,
                root,
                &context,
            ));
            assert!(poll(future.as_mut()).is_pending());
            while budget.charge(1).is_ok() {}
            answer(&exchange, "payload", Some("<d>loaded</d>"));
            let Poll::Ready(Err(error)) = poll(future.as_mut()) else {
                panic!("both suspended routes must retain the exhausted allowance");
            };
            assert!(error.to_string().contains("materialization budget"));
        }
    }

    #[test]
    fn suspended_evaluations_keep_the_host_operation_work_allowance() {
        for boolean in [false, true] {
            for exhausted in [false, true] {
                let mut host = TestHost::new("<r><item/><item/><item/></r>");
                let root = host.document.root_handle().as_node();
                let exchange = Arc::clone(&host.exchange);
                let remaining = Arc::new(crate::U64Cell::new(10_000));
                let budget = MaterializationBudget::default().with_operation_work_budget(
                    Arc::clone(&remaining),
                    "test hosted work exhausted",
                );
                let context = Context::new().with_materialization_budget(&budget);
                let expression = compile("count(/r/item) + count(document('payload')/d/item)");
                let mut future = Box::pin(evaluate_route(
                    boolean,
                    &expression,
                    &mut host,
                    root,
                    &context,
                ));
                assert!(poll(future.as_mut()).is_pending());
                assert!(
                    remaining.get() < 10_000,
                    "the first operand charged real work"
                );
                if exhausted {
                    remaining.set(0);
                }
                answer(&exchange, "payload", Some("<d><item/><item/></d>"));
                let Poll::Ready(result) = poll(future.as_mut()) else {
                    panic!("answered expression must complete");
                };
                if exhausted {
                    let error = result.expect_err("suspension must not refill hosted work");
                    assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
                    assert_eq!(error.context(), Some("test hosted work exhausted"));
                } else {
                    assert_eq!(
                        result.expect("normal suspended evaluation"),
                        if boolean {
                            Value::Bool(true)
                        } else {
                            Value::Num(5.0)
                        }
                    );
                }
            }
        }
    }

    #[test]
    fn pure_fast_path_keeps_source_position_and_materialization_checks() {
        let mut host = TestHost::new("<r/>");
        let root = host.document.root_handle().as_node();
        let expression = compile("concat($v, $v)");
        let context = Context::new()
            .with_variable("v", Value::Str(String::from("abcd")))
            .with_materialization_budget(&MaterializationBudget::new(7));
        let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
        let Poll::Ready(Err(error)) = poll(future.as_mut()) else {
            panic!("pure dispatch must preserve materialization errors");
        };
        assert!(error.to_string().contains("materialization budget"));
        drop(future);
        let other = TestHost::new("<other/>");
        let context = Context::new().with_variable(
            "v",
            Value::Nodes(vec![other.document.root_handle().as_node()]),
        );
        let mut future = Box::pin(expression.evaluate_boolean_resumable(&mut host, root, &context));
        assert!(matches!(poll(future.as_mut()), Poll::Ready(Err(_))));
        drop(future);
        let mut context = Context::new();
        context.position = 0;
        let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
        assert!(matches!(poll(future.as_mut()), Poll::Ready(Err(_))));
    }

    #[test]
    fn borrowed_variable_counts_do_not_copy_but_keep_the_work_quota() {
        for allowance in [1, 2] {
            let mut host = TestHost::new("<r><i/><i/></r>");
            let root = host.document.root_handle().as_node();
            let nodes: Vec<_> = host
                .document
                .document_element()
                .unwrap()
                .as_node()
                .child_elements()
                .map(|node| node.as_node().handle())
                .collect();
            let remaining = Arc::new(U64Cell::new(allowance));
            let budget = MaterializationBudget::new(0).with_operation_work_budget(
                Arc::clone(&remaining),
                "borrowed variable work limit exceeded",
            );
            let context = Context::new()
                .with_variable("v", Value::Nodes(nodes))
                .with_materialization_budget(&budget);
            let expression = compile("count($v)");
            let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
            let Poll::Ready(result) = poll(future.as_mut()) else {
                panic!("count must complete without suspension");
            };
            drop(future);
            if allowance == 2 {
                assert_eq!(result.unwrap(), Value::Num(2.0));
            } else {
                assert_eq!(
                    result.unwrap_err().context(),
                    Some("borrowed variable work limit exceeded")
                );
            }
            assert_eq!(remaining.get(), 0);
            assert_eq!(budget.remaining(), 0);
            assert_eq!(host.exchange.borrow_mut().events, Vec::<String>::new());
        }
    }

    #[test]
    fn borrowed_variable_strings_and_comparisons_keep_read_work_accounting() {
        for (source, materialization, required) in
            [("starts-with($v, 'abc')", 3, 9), ("$v = $v", 0, 12)]
        {
            for allowance in [required - 1, required] {
                let mut host = TestHost::new("<r/>");
                let root = host.document.root_handle().as_node();
                let remaining = Arc::new(U64Cell::new(allowance));
                let budget = MaterializationBudget::new(materialization)
                    .with_operation_work_budget(
                        Arc::clone(&remaining),
                        "borrowed variable work limit exceeded",
                    );
                let context = Context::new()
                    .with_variable("v", Value::Str("abcdef".into()))
                    .with_materialization_budget(&budget);
                let expression = compile(source);
                let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
                let Poll::Ready(result) = poll(future.as_mut()) else {
                    panic!("string reads must complete without suspension");
                };
                drop(future);
                if allowance == required {
                    assert_eq!(result.unwrap(), Value::Bool(true), "{source}");
                    assert_eq!(budget.remaining(), 0);
                } else {
                    assert_eq!(
                        result.unwrap_err().context(),
                        Some("borrowed variable work limit exceeded")
                    );
                }
                assert_eq!(remaining.get(), 0);
            }
        }
    }

    #[test]
    fn borrowed_reads_keep_expanded_names_and_local_shadowing() {
        let mut host = TestHost::new("<r><i/><i/></r>");
        let root = host.document.root_handle().as_node();
        let nodes: Vec<_> = host
            .document
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .map(|node| node.as_node().handle())
            .collect();
        let context = Context::new()
            .with_namespace("p", "urn:variables")
            .with_variable("{urn:variables}v", Value::Nodes(nodes.clone()))
            .with_variable("v", Value::Nodes(nodes))
            .with_materialization_budget(&MaterializationBudget::new(0));
        let expression = compile("count($p:v)");
        let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
        assert_eq!(finish(future.as_mut()), Value::Num(2.0));
        drop(future);
        // The for-expression owns its input and output sequences, unlike the borrowed count.
        let context = context.with_materialization_budget(&MaterializationBudget::default());
        let expression = compile("for $v in (1, 2) return count($v)");
        let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
        assert_eq!(
            finish(future.as_mut()),
            Value::Seq(vec![Value::Num(1.0), Value::Num(1.0)])
        );
    }

    #[test]
    fn owned_variable_results_still_require_their_materialization_budget() {
        let mut host = TestHost::new("<r><i/><i/></r>");
        let root = host.document.root_handle().as_node();
        let nodes: Vec<_> = host
            .document
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .map(|node| node.as_node().handle())
            .collect();
        let context = Context::new()
            .with_variable("v", Value::Nodes(nodes))
            .with_materialization_budget(&MaterializationBudget::new(0));
        let expression = compile("$v");
        let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
        let Poll::Ready(Err(error)) = poll(future.as_mut()) else {
            panic!("an owned node-set must still allocate its result");
        };
        assert!(error.to_string().contains("materialization budget"));
        drop(future);
        let expression = compile("count($v)");
        let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
        assert_eq!(finish(future.as_mut()), Value::Num(2.0));
    }

    #[test]
    fn borrowed_variable_consumers_validate_nonfirst_handles_before_work_errors() {
        let mut host = TestHost::new("<r><i/></r>");
        let foreign = TestHost::new("<other/>");
        let root = host.document.root_handle().as_node();
        let mixed = Value::Nodes(vec![
            host.document.document_element().unwrap().as_node().handle(),
            foreign.document.root_handle().as_node(),
        ]);
        let expected = mixed.validate_source(&host.document).unwrap_err();
        for source in ["count($v)", "exists($v)", "string-length($v)", "$v = $v"] {
            let budget = MaterializationBudget::new(0).with_operation_work_budget(
                Arc::new(U64Cell::new(0)),
                "borrowed variable work limit exceeded",
            );
            let context = Context::new()
                .with_variable("v", mixed.clone())
                .with_materialization_budget(&budget);
            let expression = compile(source);
            let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
            let Poll::Ready(result) = poll(future.as_mut()) else {
                panic!("invalid handles must fail without suspension");
            };
            assert_eq!(result.unwrap_err(), expected, "{source}");
            drop(future);
        }
    }

    #[test]
    fn literal_concat_presizing_preserves_failed_charge_boundaries() {
        for allowance in 0..=8 {
            let mut host = TestHost::new("<r/>");
            let root = host.document.root_handle().as_node();
            let budget = MaterializationBudget::new(allowance);
            let context = Context::new().with_materialization_budget(&budget);
            let expression = compile("concat('ab', 'cd')");
            let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
            let Poll::Ready(result) = poll(future.as_mut()) else {
                panic!("literals must not suspend");
            };
            drop(future);
            if allowance == 8 {
                assert_eq!(result.unwrap(), Value::Str("abcd".into()));
                assert_eq!(budget.remaining(), 0);
            } else {
                assert!(
                    result
                        .unwrap_err()
                        .to_string()
                        .contains("materialization budget")
                );
                assert_eq!(budget.remaining(), allowance % 2);
            }
        }
    }

    #[test]
    fn evaluated_core_arguments_charge_only_their_actual_string_copies() {
        for limit in [7, 8] {
            let mut host = TestHost::new("<r/>");
            let root = host.document.root_handle().as_node();
            let budget = MaterializationBudget::new(limit);
            let context = Context::new().with_materialization_budget(&budget);
            let expression = compile("concat(trace('ab'), trace('cd'))");
            let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
            let Poll::Ready(result) = poll(future.as_mut()) else {
                panic!("trace must complete without suspension");
            };
            drop(future);
            if limit == 8 {
                assert_eq!(result.unwrap(), Value::Str(String::from("abcd")));
                assert_eq!(budget.remaining(), 0);
            } else {
                assert!(
                    result
                        .unwrap_err()
                        .to_string()
                        .contains("materialization budget")
                );
                assert_eq!(budget.remaining(), 1);
            }
            assert_eq!(host.exchange.borrow_mut().events, ["trace:ab", "trace:cd"]);
            let expression = compile("trace('xy')");
            let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
            assert!(matches!(poll(future.as_mut()), Poll::Ready(Err(_))));
            drop(future);
            assert_eq!(host.exchange.borrow_mut().events, ["trace:ab", "trace:cd"]);
        }
    }

    #[test]
    fn evaluated_core_and_range_arguments_reject_nonfirst_foreign_handles() {
        let host = TestHost::new("<r><v>2</v></r>");
        let foreign = TestHost::new("<other/>");
        let root = host.document.root_handle().as_node();
        let valid = host.document.document_element().unwrap().as_node().handle();
        let mixed = Value::Nodes(vec![valid, foreign.document.root_handle().as_node()]);
        let expected = mixed.validate_source(&host.document).unwrap_err();
        let context = Context::new();
        let evaluator = evaluator(&host.document, root, &context, None);
        let focus = DynCtx {
            node: root,
            position: 1,
            size: 1,
            locals: None,
        };
        for function in [CoreFn::Count, CoreFn::Exists, CoreFn::Empty] {
            assert_eq!(
                evaluator
                    .apply_evaluated_core_function(
                        &FuncName::Core(function),
                        vec![mixed.clone()],
                        &focus
                    )
                    .unwrap_err(),
                expected
            );
        }
        assert_eq!(
            evaluator
                .apply_evaluated_range(&mixed, &Value::Num(3.0))
                .unwrap_err(),
            expected
        );
        assert_eq!(
            evaluator
                .apply_evaluated_range(&Value::Num(1.0), &mixed)
                .unwrap_err(),
            expected
        );
    }

    #[cfg(feature = "dsig")]
    #[test]
    fn boolean_candidate_work_exhaustion_precedes_host_predicates() {
        let expression = compile("/r/item[trace(true())]");
        for allowance in [0, 64] {
            let mut host = TestHost::new("<r><item/><item/></r>");
            let root = host.document.root_handle().as_node();
            let remaining = Arc::new(U64Cell::new(allowance));
            let budget =
                MaterializationBudget::new(1024).with_work_budget(Some(Arc::clone(&remaining)));
            let context = Context::new().with_materialization_budget(&budget);
            let result = {
                let mut future =
                    Box::pin(expression.evaluate_boolean_resumable(&mut host, root, &context));
                let Poll::Ready(result) = poll(future.as_mut()) else {
                    panic!("a local predicate must not suspend");
                };
                result
            };
            if allowance == 0 {
                assert_eq!(
                    result.unwrap_err().context(),
                    Some("signature transform budget exhausted")
                );
                assert_eq!(host.exchange.borrow_mut().events, Vec::<String>::new());
                assert_eq!(remaining.get(), 0);
            } else {
                assert!(result.unwrap());
                assert_eq!(host.exchange.borrow_mut().events, ["trace:true"]);
            }
        }
    }

    #[test]
    fn both_entry_routes_propagate_boolean_rhs_failures_after_the_left_call() {
        let mut host = TestHost::new("<r/>");
        let root = host.document.root_handle().as_node();
        let context = Context::new();
        for boolean in [false, true] {
            for source in ["trace(true()) and $missing", "trace(false()) or $missing"] {
                let expression = compile(source);
                let expected = expression
                    .evaluate(
                        crate::dom::NodeRef::new(&host.document, root),
                        &context,
                        &host,
                    )
                    .unwrap_err();
                let expected_events = mem::take(&mut host.exchange.borrow_mut().events);
                assert_eq!(expected_events.len(), 1);
                let mut future = Box::pin(evaluate_route(
                    boolean,
                    &expression,
                    &mut host,
                    root,
                    &context,
                ));
                let Poll::Ready(Err(actual)) = poll(future.as_mut()) else {
                    panic!("expected the original right-operand failure");
                };
                drop(future);
                assert_eq!(actual, expected, "{source}");
                assert_eq!(
                    mem::take(&mut host.exchange.borrow_mut().events),
                    expected_events,
                    "{source}",
                );
            }
        }
    }

    #[test]
    fn pure_string_operations_charge_translation_tables_and_joined_output() {
        let mut host = TestHost::new("<r><n>abc</n><n>def</n></r>");
        let root = host.document.root_handle().as_node();
        for (source, allowance, expected) in [
            ("translate('abc', 'abc', 'ABC')", 36, "ABC"),
            (
                "string-join(/r/n, '|')",
                2 * size_of::<NodeHandle>() + 8,
                "abc|def",
            ),
        ] {
            let expression = compile(source);
            for limit in 0..=allowance {
                let context =
                    Context::new().with_materialization_budget(&MaterializationBudget::new(limit));
                let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
                if limit == allowance {
                    assert_eq!(
                        finish(future.as_mut()),
                        Value::Str(String::from(expected)),
                        "{source}",
                    );
                } else {
                    let Poll::Ready(Err(error)) = poll(future.as_mut()) else {
                        panic!("expected the exhausted string allowance for {source}");
                    };
                    assert!(error.to_string().contains("materialization budget"));
                }
            }
        }
        assert_eq!(host.exchange.borrow_mut().events, Vec::<String>::new());
    }

    #[test]
    fn effect_classification_is_specific_to_each_binding() {
        let registry = Arc::new(FunctionRegistry::<TestHost>::new());
        let pure = XPath::compile("trace('x')")
            .unwrap()
            .bind(&registry)
            .unwrap();
        let effectful = compile("trace('x')");
        let mut host = TestHost::new("<r/>");
        let root = host.document.root_handle().as_node();
        let context = Context::new();
        let mut future = Box::pin(pure.evaluate_resumable(&mut host, root, &context));
        assert!(matches!(poll(future.as_mut()), Poll::Ready(Err(_))));
        drop(future);
        for _ in 0..3 {
            let mut future = Box::pin(effectful.evaluate_resumable(&mut host, root, &context));
            assert_eq!(finish(future.as_mut()), Value::Str(String::from("x")));
        }
        assert_eq!(host.exchange.borrow_mut().events, ["trace:x"; 3]);
    }

    #[test]
    fn arguments_and_completed_host_calls_are_retained_across_suspension() {
        let mut host = TestHost::new("<r/>");
        let exchange = Arc::clone(&host.exchange);
        let expression = compile(
            "concat(trace('prefix:'), string(document(concat('doc-', trace('uri')))/d), trace(':suffix'))",
        );
        let context = Context::new();
        let root = host.document.root_handle().as_node();
        let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
        assert!(poll(future.as_mut()).is_pending());
        assert_eq!(
            exchange.borrow_mut().events,
            ["trace:prefix:", "trace:uri", "request:doc-uri"]
        );
        assert!(poll(future.as_mut()).is_pending());
        assert_eq!(exchange.borrow_mut().events.len(), 3);
        answer(&exchange, "doc-uri", Some("<d>loaded</d>"));
        assert!(
            matches!(finish(future.as_mut()), Value::Str(value) if value == "prefix:loaded:suffix")
        );
        assert_eq!(
            exchange.borrow_mut().events,
            [
                "trace:prefix:",
                "trace:uri",
                "request:doc-uri",
                "trace::suffix"
            ]
        );
    }

    #[test]
    fn materialization_allowance_survives_document_suspension() {
        let mut host = TestHost::new("<r/>");
        let exchange = Arc::clone(&host.exchange);
        let expression = compile("concat('prefix', string(document('payload')/d))");
        let budget = MaterializationBudget::new(1024);
        let context = Context::new().with_materialization_budget(&budget);
        let root = host.document.root_handle().as_node();
        let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
        assert!(poll(future.as_mut()).is_pending());
        for _ in 0..1024 {
            let _ = budget.charge(1);
        }
        assert!(budget.charge(1).is_err());
        answer(&exchange, "payload", Some("<d>loaded</d>"));
        let Poll::Ready(Err(error)) = poll(future.as_mut()) else {
            panic!("resumption must preserve the exhausted materialization allowance");
        };
        assert!(error.to_string().contains("materialization budget"));
    }

    #[test]
    fn a_document_uri_can_depend_on_a_suspended_document_expression() {
        let mut host = TestHost::new("<r/>");
        let exchange = Arc::clone(&host.exchange);
        let expression = compile("string(document(document('locations')/links/link)/d/value)");
        let context = Context::new();
        let root = host.document.root_handle().as_node();
        let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
        assert!(poll(future.as_mut()).is_pending());
        answer(
            &exchange,
            "locations",
            Some("<links><link>payload</link></links>"),
        );
        assert!(poll(future.as_mut()).is_pending());
        answer(&exchange, "payload", Some("<d><value>42</value></d>"));
        assert!(matches!(finish(future.as_mut()), Value::Str(value) if value == "42"));
        assert_eq!(
            exchange.borrow_mut().events,
            ["request:locations", "request:payload"]
        );
    }

    #[test]
    fn predicates_suspend_independently_with_their_original_focus() {
        let mut host = TestHost::new("<r><i href='yes'/><i href='no'/><i href='yes'/></r>");
        let exchange = Arc::clone(&host.exchange);
        let expression = compile("count(/r/i[trace(position()) and document(@href)/d/ok])");
        let context = Context::new();
        let root = host.document.root_handle().as_node();
        let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
        assert!(poll(future.as_mut()).is_pending());
        answer(&exchange, "yes", Some("<d><ok/></d>"));
        assert!(poll(future.as_mut()).is_pending());
        answer(&exchange, "no", Some("<d/>"));
        assert!(matches!(finish(future.as_mut()), Value::Num(2.0)));
        assert_eq!(
            exchange.borrow_mut().events,
            ["trace:1", "request:yes", "trace:2", "request:no", "trace:3"]
        );
    }

    #[test]
    fn unavailable_documents_and_identity_are_host_controlled() {
        let mut host = TestHost::new("<r/>");
        let exchange = Arc::clone(&host.exchange);
        let expression = compile(
            "count(document('missing') | document('missing') | document('present') | document('present'))",
        );
        let context = Context::new();
        let root = host.document.root_handle().as_node();
        let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
        assert!(poll(future.as_mut()).is_pending());
        answer(&exchange, "missing", None);
        assert!(poll(future.as_mut()).is_pending());
        answer(&exchange, "present", Some("<d/>"));
        assert!(matches!(finish(future.as_mut()), Value::Num(1.0)));
        assert_eq!(
            exchange.borrow_mut().events,
            ["request:missing", "request:present"]
        );
    }

    #[test]
    fn dropping_a_suspended_evaluation_never_runs_its_tail() {
        let mut host = TestHost::new("<r/>");
        let exchange = Arc::clone(&host.exchange);
        let expression = compile("concat(trace('before'), document('doc'), trace('after'))");
        let context = Context::new();
        let root = host.document.root_handle().as_node();
        let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
        assert!(poll(future.as_mut()).is_pending());
        drop(future);
        assert_eq!(
            exchange.borrow_mut().events,
            ["trace:before", "request:doc"]
        );
    }

    #[test]
    fn a_loading_error_propagates_without_running_the_tail() {
        let mut host = TestHost::new("<r/>");
        let exchange = Arc::clone(&host.exchange);
        let expression = compile("concat(trace('before'), document('doc'), trace('after'))");
        let context = Context::new();
        let root = host.document.root_handle().as_node();
        let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
        assert!(poll(future.as_mut()).is_pending());
        exchange.borrow_mut().answer = Some(Err(
            Error::well_formedness(Position::START).with_context("caller loading failure")
        ));
        match poll(future.as_mut()) {
            Poll::Ready(Err(error)) => {
                assert!(error.to_string().contains("caller loading failure"));
            }
            _ => panic!("expected original loading error"),
        }
        assert_eq!(
            exchange.borrow_mut().events,
            ["trace:before", "request:doc"]
        );
    }

    #[test]
    fn reverse_axis_positions_and_current_origin_are_preserved() {
        let mut host = TestHost::new("<r><i n='first'/><i n='second'/><i n='third'/></r>");
        let expression = compile("string(/r/i[3]/preceding-sibling::i[trace(position()) = 1]/@n)");
        let context = Context::new();
        let root = host.document.root_handle().as_node();
        let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
        assert!(matches!(finish(future.as_mut()), Value::Str(value) if value == "second"));
        drop(future);
        assert_eq!(host.exchange.borrow_mut().events, ["trace:1", "trace:2"]);
        let expression = compile("count(/r/i[count(current() | /) = 1])");
        let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
        assert!(matches!(finish(future.as_mut()), Value::Num(3.0)));
    }

    #[test]
    fn short_circuiting_does_not_issue_requests_for_unused_branches() {
        let mut host = TestHost::new("<r/>");
        let context = Context::new();
        let root = host.document.root_handle().as_node();
        for source in [
            "trace(false()) and document('never')",
            "trace(true()) or document('never')",
            "if (trace(true())) then 'yes' else document('never')",
        ] {
            let expression = compile(source);
            let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
            let _ = finish(future.as_mut());
        }
        assert_eq!(
            host.exchange.borrow_mut().events,
            ["trace:false", "trace:true", "trace:true"]
        );
    }

    #[test]
    fn range_variables_survive_suspension_and_shadow_outer_variables() {
        let mut host = TestHost::new("<r/>");
        let exchange = Arc::clone(&host.exchange);
        let expression = compile(
            "string-join(for $uri in ('a', 'b') return concat(trace($uri), string(document($uri)/d)), ',')",
        );
        let context = Context::new().with_variable("uri", Value::Str("outer".into()));
        let root = host.document.root_handle().as_node();
        let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
        assert!(poll(future.as_mut()).is_pending());
        answer(&exchange, "a", Some("<d>1</d>"));
        assert!(poll(future.as_mut()).is_pending());
        answer(&exchange, "b", Some("<d>2</d>"));
        assert!(matches!(finish(future.as_mut()), Value::Str(value) if value == "a1,b2"));
        assert_eq!(
            exchange.borrow_mut().events,
            ["trace:a", "request:a", "trace:b", "request:b"]
        );
    }

    #[test]
    fn evaluated_range_bounds_and_core_arguments_survive_document_suspension() {
        let mut host = TestHost::new("<r/>");
        let root = host.document.root_handle().as_node();
        let exchange = Arc::clone(&host.exchange);
        let context = Context::new();
        let expression = compile("string-join(trace(1) to number(document('limit')/n), ',')");
        let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
        assert!(poll(future.as_mut()).is_pending());
        answer(&exchange, "limit", Some("<n>3</n>"));
        assert_eq!(finish(future.as_mut()), Value::Str(String::from("1,2,3")));
        drop(future);
        assert_eq!(exchange.borrow_mut().events, ["trace:1", "request:limit"]);
    }

    #[test]
    fn simple_map_focus_is_rebound_without_changing_current_origin() {
        let mut host = TestHost::new("<r><i n='a'/><i n='b'/></r>");
        let exchange = Arc::clone(&host.exchange);
        let expression = compile("string-join(/r/i/trace(concat(@n, position(), last())), ',')");
        let context = Context::new();
        let root = host.document.root_handle().as_node();
        let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
        assert!(matches!(finish(future.as_mut()), Value::Str(value) if value == "a12,b22"));
        assert_eq!(exchange.borrow_mut().events, ["trace:a12", "trace:b22"]);
    }

    #[test]
    fn quantified_expressions_short_circuit_with_their_bound_values() {
        let mut host = TestHost::new("<r/>");
        let context = Context::new();
        let root = host.document.root_handle().as_node();
        for (source, expected) in [
            ("some $x in (1, 2, 3) satisfies trace($x) = 2", true),
            ("every $x in (1, 2, 3) satisfies trace($x) < 2", false),
        ] {
            let expression = compile(source);
            let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
            assert!(matches!(finish(future.as_mut()), Value::Bool(value) if value == expected));
        }
        assert_eq!(
            host.exchange.borrow_mut().events,
            ["trace:1", "trace:2", "trace:1", "trace:2"]
        );
    }

    #[test]
    fn numeric_and_type_operators_keep_the_original_static_operand_shape() {
        let mut host = TestHost::new("<r/>");
        let context = Context::new();
        let root = host.document.root_handle().as_node();
        for (source, expected) in [
            ("-(trace(2) + trace(3))", -5.0),
            ("trace(7) - trace(2)", 5.0),
            ("trace(1) + trace(2) * trace(3)", 7.0),
            ("10 div xs:integer(trace(2))", 5.0),
            ("10 mod xs:integer(trace(3))", 1.0),
            ("count(trace(2) to trace(4))", 3.0),
        ] {
            let expression = compile(source);
            let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
            assert!(
                matches!(finish(future.as_mut()), Value::Num(value) if value == expected),
                "{source}"
            );
        }
        for source in [
            "xs:integer(trace(2)) instance of xs:integer",
            "trace('2') castable as xs:integer",
            "(trace('2') cast as xs:integer) = 2",
        ] {
            let expression = compile(source);
            let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
            assert!(
                matches!(finish(future.as_mut()), Value::Bool(true)),
                "{source}"
            );
        }
        let expression = compile("10 div xs:integer(trace(0))");
        let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
        assert!(
            matches!(poll(future.as_mut()), Poll::Ready(Err(error)) if error.to_string().contains("FOAR0001"))
        );
    }

    #[test]
    fn traversal_budget_is_not_replenished_when_a_function_suspends() {
        let mut host = TestHost::new("<r/>");
        let exchange = Arc::clone(&host.exchange);
        let mut evaluation = Evaluation {
            origin: host.document.root_handle().as_node(),
            budget: super::Budget::default(),
        };
        let context = Context::new();
        evaluation.charge(&host, &context, 0, 9_999_999).unwrap();
        let expression = compile("string(document('doc')/d/value)");
        let root = host.document.root_handle().as_node();
        let mut future =
            Box::pin(evaluation.eval(&mut host, &expression.xpath.expr, root, &context));
        assert!(poll(future.as_mut()).is_pending());
        answer(&exchange, "doc", Some("<d><value>42</value></d>"));
        assert!(matches!(poll(future.as_mut()), Poll::Ready(Err(error))
        if error.to_string().contains("node-traversal budget")));
    }

    #[test]
    fn composite_evaluation_of_a_leaf_matches_primitive_evaluation() {
        let mut host = TestHost::new("<r/>");
        let root = host.document.root_handle().as_node();
        let mut evaluation = Evaluation {
            origin: root,
            budget: super::Budget::default(),
        };
        let context = Context::new();
        for (source, expected) in [
            ("'leaf'", Value::Str("leaf".into())),
            ("7", Value::Num(7.0)),
        ] {
            let expression = compile(source);
            let mut future = Box::pin(evaluation.eval_composite(
                &mut host,
                &expression.xpath.expr,
                root,
                &context,
            ));
            assert_eq!(finish(future.as_mut()), expected, "{source}");
        }
    }

    #[test]
    fn invalid_core_arity_fails_before_an_effectful_argument_runs() {
        let mut host = TestHost::new("<r/>");
        let expression = compile("contains(document('never'))");
        let context = Context::new();
        let root = host.document.root_handle().as_node();
        let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
        assert!(matches!(poll(future.as_mut()), Poll::Ready(Err(_))));
        drop(future);
        assert_eq!((host.exchange.borrow_mut().events).len(), 0);
    }

    #[test]
    fn generated_eager_and_resumable_routes_agree_on_values_errors_and_calls() {
        bolero::check!().with_type::<(Vec<u8>, Vec<u8>, u8)>().for_each(
            |(xml_seed, expression_seed, limit)| {
                let xml = exemel_test_corpus::generate::xml_document(xml_seed);
                let mut host = TestHost::new(&xml);
                let root = host.document.root_handle().as_node();
                let context = Context::new()
                    .with_namespace("ns", "urn:x")
                    .with_namespace("p", "urn:p");
                let base = exemel_test_corpus::generate::xpath_expression(expression_seed);
                let limit = limit % 8;
                for source in [
                    format!("trace({base})"),
                    format!("trace({base}) = trace({base})"),
                    format!("trace(boolean({base})) and trace(/root/*[position() <= {limit}])"),
                    format!("/root/*[trace(position()) <= {limit}]"),
                    format!("count(/root/*[trace(@x) or trace(position() <= {limit})])"),
                    String::from("for $x in trace(/root/*) return trace(name($x))"),
                    format!("if (trace(boolean({base}))) then trace({limit}) else trace(-{limit})"),
                ] {
                    for boolean in [false, true] {
                        let source = if boolean {
                            format!("boolean({source})")
                        } else {
                            source.clone()
                        };
                        let expression = compile(&source);
                        let expected = expression.evaluate(
                            crate::dom::NodeRef::new(&host.document, root),
                            &context,
                            &host,
                        );
                        let expected_events = mem::take(&mut host.exchange.borrow_mut().events);
                        let actual = interrupted_ready(evaluate_route(boolean, &expression, &mut host, root, &context));
                        if !matches!((&expected, &actual),
                            (Ok(Value::Num(left)), Ok(Value::Num(right))) if left.is_nan() && right.is_nan())
                        {
                            assert_eq!(actual, expected, "{source}");
                        }
                        assert_eq!(
                            mem::take(&mut host.exchange.borrow_mut().events),
                            expected_events,
                            "{source}",
                        );
                    }
                }
            },
        );
    }

    #[test]
    fn resumable_and_synchronous_evaluation_agree_on_values_and_host_call_order() {
        let mut host =
            TestHost::new("<r><i n='a'><j n='a1'/><j n='a2'/></i><i n='b'><j n='b1'/></i></r>");
        let root = host.document.root_handle().as_node();
        let context = Context::new().with_variable("outer", Value::Num(7.0));
        for source in [
            "trace(2) + trace(3)",
            "trace(7) - trace(2)",
            "-trace(2)",
            "trace(2) < trace(3)",
            "trace(2) eq trace(2)",
            "trace(1) + trace(2) * trace(3)",
            "trace(1) div trace(2)",
            "trace(5) mod trace(3)",
            "trace(false()) and trace(true())",
            "trace(true()) or trace(false())",
            "trace(false()) or trace(true())",
            "trace(false()) or trace(false())",
            "if (trace(true())) then trace(1) else trace(2)",
            "concat(trace('a'), trace('b'))",
            "contains(trace('abc'), trace('b'))",
            "starts-with(trace('abc'), trace('a'))",
            "ends-with(trace('abc'), trace('c'))",
            "substring-before(trace('abc'), trace('b'))",
            "substring-after(trace('abc'), trace('b'))",
            "substring(trace('abcd'), trace(2), trace(2))",
            "string-length(trace('abc'))",
            "normalize-space(trace('  a   b  '))",
            "translate(trace('abca'), trace('abc'), trace('ABC'))",
            "upper-case(trace('abc'))",
            "lower-case(trace('ABC'))",
            "abs(trace(-2))",
            "floor(trace(2.5))",
            "ceiling(trace(2.5))",
            "round(trace(2.5))",
            "string-join((trace('a'), trace('b')), ',')",
            "sum((trace(1), trace(2), trace(3)))",
            "avg((trace(1), trace(2), trace(3)))",
            "min((trace(1), trace(2), trace(3)))",
            "max((trace(1), trace(2), trace(3)))",
            "distinct-values((trace('a'), trace('b'), trace('a')))",
            "data(trace(/r/i))",
            "in-scope-prefixes(trace(/r))",
            "name(trace(/r/i))",
            "local-name(trace(/r/i))",
            "namespace-uri(trace(/r/i))",
            "exists(trace(/r/i))",
            "empty(trace(/missing))",
            "trace(1.8) to trace(3.2)",
            "trace(3) to trace(1)",
            "trace('NaN') to trace(3)",
            "count(trace(1) to trace(3))",
            "count(/r/i[trace(position()) = 1])",
            "count(r/i[trace(@n) = 'a'])",
            "string(/r/i[trace(position()) = 2]/@n)",
            "string((/r/i)[trace(last())]/@n)",
            "count(/r/i[count(current() | /) = 1])",
            "boolean(/r/i/j[trace(position()) = 1])",
            "not(/r/i/j[trace(position()) = 3])",
            "trace(true()) and /r/i/j[trace(position()) = 1]",
            "if (/r/i/j[trace(position()) = 1]) then trace('yes') else trace('no')",
            "count(/r/i[j[trace(position()) = 1]])",
            "string-join(/r/i/trace(concat(@n, position(), last())), ',')",
            "/r/i[1]/trace(.)",
            "/r/i/trace(.)",
            "count(trace(/missing) | trace(/r))",
            "string-join(for $x in (1, 2, 3) return trace($x + $outer), ',')",
            "some $x in (1, 2, 3) satisfies trace($x) = 2",
            "every $x in (1, 2, 3) satisfies trace($x) < 2",
            "trace('42') castable as xs:integer",
            "trace('42') cast as xs:integer",
            "xs:integer(trace(2)) instance of xs:integer",
            "(trace('hello') treat as xs:string)",
            "count(trace(/r/i) | trace(/r/i/j))",
            "count(trace(/r/i)/j[trace(position())]/@n)",
        ] {
            let expression = compile(source);
            let expected = expression
                .evaluate(
                    crate::dom::NodeRef::new(&host.document, root),
                    &context,
                    &host,
                )
                .unwrap();
            let expected_events = mem::take(&mut host.exchange.borrow_mut().events);
            let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
            let actual = finish(future.as_mut());
            drop(future);
            assert_eq!(actual, expected, "{source}");
            assert_eq!(
                mem::take(&mut host.exchange.borrow_mut().events),
                expected_events,
                "{source}",
            );
        }
    }

    #[test]
    fn resumable_node_consumers_preserve_type_errors_and_stop_host_calls_at_the_failure() {
        let mut host = TestHost::new("<r/>");
        let root = host.document.root_handle().as_node();
        let context = Context::new();
        for source in [
            "count(trace(()) | trace(/r))",
            "trace(1) | trace(/r)",
            "trace(/r) | trace('not nodes')",
            "(trace(1))[1]",
            "trace(1)/trace(.)",
        ] {
            let expression = compile(source);
            let expected = expression
                .evaluate(
                    crate::dom::NodeRef::new(&host.document, root),
                    &context,
                    &host,
                )
                .unwrap_err();
            let expected_events = mem::take(&mut host.exchange.borrow_mut().events);
            let mut future = Box::pin(expression.evaluate_resumable(&mut host, root, &context));
            let actual = match poll(future.as_mut()) {
                Poll::Ready(value) => value.unwrap_err(),
                Poll::Pending => panic!("unexpected suspension for {source}"),
            };
            drop(future);
            assert_eq!(actual, expected, "{source}");
            assert_eq!(
                mem::take(&mut host.exchange.borrow_mut().events),
                expected_events,
                "{source}",
            );
        }
    }

    #[test]
    fn variable_reads_are_detected_through_every_subexpression() {
        for (expression, reads) in [
            ("$x", true),
            ("/a[$x]/b", true),
            ("(a)[1][$x]", true),
            ("1 + -$x", true),
            ("count(.)", true),
            ("dyn:evaluate('1')", true),
            ("'v'", false),
            ("/a/b", false),
            ("a[1] | b[@c = 'd']", false),
            ("(a)[2]/b[-1]", false),
        ] {
            let xpath = XPath::compile(expression).unwrap();
            assert_eq!(
                super::may_read_variables(&xpath.expr),
                reads,
                "{expression}"
            );
        }
    }

    #[test]
    fn cor69_resumable_exists_handles_paths_longer_than_eval_depth() {
        let mut host = TestHost::new("<r><a/></r>");
        let root = host.document.root_handle().as_node();
        let context = Context::new();
        let steps = vec!["."; 100].join("/");
        let present = compile(&format!("/r/{steps}/a"));
        let absent = compile(&format!("/r/{steps}/missing"));
        {
            let mut f_present =
                Box::pin(present.evaluate_boolean_resumable(&mut host, root, &context));
            let Poll::Ready(Ok(found)) = poll(f_present.as_mut()) else {
                panic!("long path should evaluate without hitting depth limit");
            };
            assert!(found);
        };
        {
            let mut f_absent =
                Box::pin(absent.evaluate_boolean_resumable(&mut host, root, &context));
            let Poll::Ready(Ok(not_found)) = poll(f_absent.as_mut()) else {
                panic!("long missing path should evaluate without hitting depth limit");
            };
            assert!(!not_found);
        }
    }

    #[test]
    fn sec51_and_sec71_resumable_sequence_and_neg_enforce_budgets() {
        let mut host = TestHost::new("<r>1234567890</r>");
        let root = host.document.root_handle().as_node();

        // Resumable sequence construction charges MaterializationBudget.
        let seq = compile("(1, 2, 3, 4, 5)");
        let tiny = MaterializationBudget::new(size_of::<Value>() * 2);
        let ctx = Context::new().with_materialization_budget(&tiny);
        {
            let mut f_seq = Box::pin(seq.evaluate_resumable(&mut host, root, &ctx));
            let Poll::Ready(Err(err)) = poll(f_seq.as_mut()) else {
                panic!("sequence must fail when materialization budget is exhausted");
            };
            assert_eq!(err.category(), crate::ErrorCategory::ResourceLimit);
        };

        // Resumable unary negation routes through `apply_evaluated_neg` and enforces work budgets.
        let neg = compile("-/r/text()");
        let work = Arc::new(U64Cell::new(5));
        let budget = MaterializationBudget::new(1024)
            .with_operation_work_budget(Arc::clone(&work), "neg work limit");
        let ctx = Context::new().with_materialization_budget(&budget);
        {
            let mut f_neg = Box::pin(neg.evaluate_resumable(&mut host, root, &ctx));
            let Poll::Ready(Err(err)) = poll(f_neg.as_mut()) else {
                panic!("negation of borrowed text must enforce operation work budget");
            };
            assert_eq!(err.category(), crate::ErrorCategory::ResourceLimit);
        }
    }
}
