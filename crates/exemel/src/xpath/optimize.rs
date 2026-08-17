//! Simplify the `XPath` abstract syntax tree (AST) at compile time without changing its meaning.
//!
//! [`crate::xpath::XPath::compile`] applies rewrites once.
//! Evaluation then uses an equivalent expression tree that costs less to evaluate.

use crate::xpath::ast::{Axis, BinOp, CoreFn, Expr, FuncName, NodeTest, Step, TypeOpKind};
use crate::xpath::translation_table::TranslationTable;
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::mem;

/// Apply all rewrites to an expression tree in place without changing its meaning.
///
/// This function walks operator, binding-body, and simple-map spines with an explicit stack.
/// The parser builds these chains iteratively. Their AST depth equals the operator count, not the capped nesting depth.
/// Recursively walking a long chain can abort the process.
/// Native recursion here stays within the expression nesting depth, which the parser caps.
pub(super) fn optimize(expr: &mut Expr) {
    let mut spine: Vec<Expr> = Vec::new();
    let mut node = mem::replace(
        expr,
        Expr::Number(
            // #[gamma::skip(literal.float_to_one, tag = "equivalent", reason = "This numeric literal is a temporary AST placeholder. The detached original node/primary is retained, and the placeholder slot is overwritten by the optimized node before the tree is returned or evaluated. Changing its numeric value cannot affect the returned expression.")]
            0.0,
        ),
    );
    while let Some(left) = take_chain_left(&mut node) {
        spine.push(node);
        node = left;
    }
    // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The call optimize_node(&mut node) returns unit and is still evaluated exactly once by gamma_rt::default_after. The helper replaces only that unit result with Default::default() for (), also (). All in-place AST/cursor changes and any panic remain unchanged.")]
    optimize_node(&mut node);
    while let Some(mut parent) = spine.pop() {
        // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The call put_chain_left(&mut parent, node) returns unit and is still evaluated exactly once by gamma_rt::default_after. The helper replaces only that unit result with Default::default() for (), also (). All in-place AST/cursor changes and any panic remain unchanged.")]
        put_chain_left(&mut parent, node);
        // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The call optimize_chain_tail(&mut parent) returns unit and is still evaluated exactly once by gamma_rt::default_after. The helper replaces only that unit result with Default::default() for (), also (). All in-place AST/cursor changes and any panic remain unchanged.")]
        optimize_chain_tail(&mut parent);
        node = parent;
    }
    *expr = node;
}

/// Detach an iteratively parsed spine child, leaving a placeholder behind.
fn take_chain_left(expr: &mut Expr) -> Option<Expr> {
    match expr {
        Expr::Binary(_, a, _)
        | Expr::Union(a, _)
        | Expr::Range(a, _)
        | Expr::SimpleMap(a, _)
        | Expr::TypeOp { expr: a, .. } => Some(mem::replace(
            &mut **a,
            Expr::Number(
                // #[gamma::skip(literal.float_to_one, tag="equivalent", reason="put_chain_left overwrites this childless placeholder before optimizing or evaluating the parent.")]
                0.0,
            ),
        )),
        Expr::For { body, .. } | Expr::Quantified { test: body, .. } => {
            Some(mem::replace(
                &mut **body,
                Expr::Number(
                    // #[gamma::skip(literal.float_to_one, tag="equivalent", reason="The detached spine child is restored by put_chain_left before any parent rewrite; the placeholder is only dropped.")]
                    0.0,
                ),
            ))
        }
        _ => None,
    }
}

/// Put an already-optimized left operand back into the slot [`take_chain_left`] emptied.
fn put_chain_left(expr: &mut Expr, left: Expr) {
    match expr {
        Expr::Binary(_, a, _)
        | Expr::Union(a, _)
        | Expr::Range(a, _)
        | Expr::SimpleMap(a, _)
        | Expr::TypeOp { expr: a, .. } => {
            **a = left;
        }
        Expr::For { body, .. } | Expr::Quantified { test: body, .. } => **body = left,
        _ => {}
    }
}

/// Optimize the remaining operand of a spine node and apply the node's own rewrite.
fn optimize_chain_tail(expr: &mut Expr) {
    match expr {
        Expr::Binary(op, a, b) => {
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The call optimize(b) returns unit and is still evaluated exactly once by gamma_rt::default_after. The helper replaces only that unit result with Default::default() for (), also (). All in-place AST/cursor changes and any panic remain unchanged.")]
            optimize(b);
            if let (Expr::Number(x), Expr::Number(y)) = (a.as_ref(), b.as_ref())
                && let Some(value) = fold_arith(*op, *x, *y)
            {
                *expr = Expr::Number(value);
            }
        }
        Expr::Union(_, b) | Expr::Range(_, b) | Expr::SimpleMap(_, b) =>
        // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The call optimize(b) returns unit and is still evaluated exactly once by gamma_rt::default_after. The helper replaces only that unit result with Default::default() for (), also (). All in-place AST/cursor changes and any panic remain unchanged.")]
        {
            optimize(b);
        }
        Expr::For { seq, .. } | Expr::Quantified { seq, .. } =>
        // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The call optimize(seq) returns unit and is still evaluated exactly once by gamma_rt::default_after. The helper replaces only that unit result with Default::default() for (), also (). All in-place AST/cursor changes and any panic remain unchanged.")]
        {
            optimize(seq);
        }
        _ => {}
    }
}

/// Rewrite a leaf of the detached spine. Nested expressions use the explicit-stack walk.
fn optimize_node(expr: &mut Expr) {
    match expr {
        Expr::Binary(..)
        | Expr::Union(..)
        | Expr::Range(..)
        | Expr::SimpleMap(..)
        | Expr::TypeOp { .. }
        | Expr::For { .. }
        | Expr::Quantified { .. } => {
            unreachable!("operator and binding spines must be detached before leaf rewriting"); // coverage:ignore -- callers detach these spines.
        }
        Expr::Neg(a) => {
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The optimization call still executes; its unit return value has only one possible value.")]
            optimize(a);
            if let Expr::Number(n) = a.as_ref() {
                let n = *n;
                *expr = Expr::Number(-n);
            }
        }
        Expr::Path { steps, .. } =>
        // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The optimization call still executes; its unit return value has only one possible value.")]
        {
            optimize_steps(steps);
        }
        Expr::Filter {
            primary,
            predicates,
            steps,
        } => {
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The optimization call still executes; its unit return value has only one possible value.")]
            optimize(primary);
            for p in predicates.iter_mut() {
                // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The optimization call still executes; its unit return value has only one possible value.")]
                optimize(p);
            }
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "Predicate merging still executes; its unit return value has only one possible value.")]
            merge_predicates(predicates, false);
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The call optimize_steps(steps) returns unit and is still evaluated exactly once by gamma_rt::default_after. The helper replaces only that unit result with Default::default() for (), also (). All in-place AST/cursor changes and any panic remain unchanged.")]
            optimize_steps(steps);
            if predicates.is_empty() && steps.is_empty() {
                // A `Filter` with neither predicates nor a trailing path is a pure wrapper the
                // grammar produces for any parenthesised or primary expression — `[1]` parses this
                // way. Leaving it in place hides the primary from every structural match downstream:
                // the evaluator's `item[k]` early-stop looks for a leading `Expr::Number` predicate
                // and never fires on a real parsed expression because of it.
                *expr = mem::replace(
                    primary.as_mut(),
                    Expr::Number(
                        // #[gamma::skip(literal.float_to_one, tag = "equivalent", reason = "This numeric literal is a temporary AST placeholder. The detached original node/primary is retained, and the placeholder slot is overwritten by the optimized node before the tree is returned or evaluated. Changing its numeric value cannot affect the returned expression.")]
                        0.0,
                    ),
                );
            }
        }
        Expr::Func(_, args) | Expr::BoundFunc(_, _, args) => {
            for a in args {
                // #[gamma::skip(call_result.default, tag="equivalent", reason="optimize still executes once; replacing its unit result with unit changes nothing.")]
                optimize(a);
            }
            if let Expr::Func(name @ FuncName::Core(CoreFn::Translate), args) = expr
                && let [_, Expr::Literal(from), Expr::Literal(to)] = args.as_slice()
                && let Some(table) = TranslationTable::prepare(from, to)
            {
                *name = FuncName::PreparedTranslate(Arc::new(table));
            }
        }
        Expr::Sequence(items) => {
            for it in items {
                // #[gamma::skip(call_result.default, tag="equivalent", reason="optimize still executes once; replacing its unit result with unit changes nothing.")]
                optimize(it);
            }
        }
        Expr::If(c, a, b) => {
            // #[gamma::skip(call_result.default, tag="equivalent", reason="optimize still executes once; replacing its unit result with unit changes nothing.")]
            optimize(c);
            // #[gamma::skip(call_result.default, tag="equivalent", reason="optimize still executes once; replacing its unit result with unit changes nothing.")]
            optimize(a);
            // #[gamma::skip(call_result.default, tag="equivalent", reason="optimize still executes once; replacing its unit result with unit changes nothing.")]
            optimize(b);
        }
        Expr::Number(_) | Expr::Literal(_) | Expr::Var(_) => {}
    }
}

/// Compute a binary arithmetic operation on two numeric literals at compile time.
/// Only arithmetic operators use this rewrite because their result is a number.
/// Comparison and logical operators stay unchanged because evaluation converts their operands with `XPath`'s type rules.
/// Division and modulo follow IEEE-754 double semantics (`x div 0` → `±∞`/`NaN`), as in the evaluator.
fn fold_arith(op: BinOp, x: f64, y: f64) -> Option<f64> {
    match op {
        BinOp::Add => Some(x + y),
        BinOp::Sub => Some(x - y),
        BinOp::Mul => Some(x * y),
        BinOp::Div => Some(x / y),
        BinOp::Mod => Some(x % y),
        BinOp::Or
        | BinOp::And
        | BinOp::Eq
        | BinOp::Ne
        | BinOp::Lt
        | BinOp::Le
        | BinOp::Gt
        | BinOp::Ge
        | BinOp::ValueEq
        | BinOp::ValueNe
        | BinOp::ValueLt
        | BinOp::ValueLe
        | BinOp::ValueGt
        | BinOp::ValueGe => None,
    }
}

fn optimize_steps(steps: &mut Vec<Step>) {
    // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The call collapse_descendant_or_self(steps) returns unit and is still evaluated exactly once by gamma_rt::default_after. The helper replaces only that unit result with Default::default() for (), also (). All in-place AST/cursor changes and any panic remain unchanged.")]
    collapse_descendant_or_self(steps);
    for step in steps.iter_mut() {
        for pred in &mut step.predicates {
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The call optimize(pred) returns unit and is still evaluated exactly once by gamma_rt::default_after. The helper replaces only that unit result with Default::default() for (), also (). All in-place AST/cursor changes and any panic remain unchanged.")]
            optimize(pred);
        }
        // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The call merge_predicates(&mut step.predicates, false) returns unit and is still evaluated exactly once by gamma_rt::default_after. The helper replaces only that unit result with Default::default() for (), also (). All in-place AST/cursor changes and any panic remain unchanged.")]
        merge_predicates(&mut step.predicates, false);
    }
}

/// Merge each longest run of adjacent non-positional predicates on a step into one `and` filter.
/// For example, `a[@x='1'][@y='2']` evaluates as `a[@x='1' and @y='2']`, with one filter pass instead of two.
/// Merged predicates must have a proven boolean value, not a bare number that means `position()=N`.
/// They must also have no `position()` or `last()` reference in the step's own context.
/// For these predicates, filtering order does not matter, so `a[P][Q]` ≡ `a[P and Q]`.
/// A positional predicate ends the run and stays in place to preserve its context-sensitive meaning.
///
/// `calls_final` states that every remaining unbound call is a built-in function. Before binding,
/// a registry can still replace a built-in name with a numeric host function, so a bare call is
/// then not provably boolean.
fn merge_predicates(predicates: &mut Vec<Expr>, calls_final: bool) {
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "This only sends a zero/single-predicate Vec through the merge loop. There is no adjacent pair to combine, so draining and pushing back retains the identical zero/one expressions and order. The helper performs no materialization/work charging.")]
    predicates.len() <
        // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "This only sends a zero/single-predicate Vec through the merge loop. There is no adjacent pair to combine, so draining and pushing back retains the identical zero/one expressions and order. The helper performs no materialization/work charging.")]

        // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "This only sends a zero/single-predicate Vec through the merge loop. There is no adjacent pair to combine, so draining and pushing back retains the identical zero/one expressions and order. The helper performs no materialization/work charging.")]
        2
    {
        return;
    }
    let mut merged: Vec<Expr> = Vec::with_capacity(predicates.len());
    // Whether the last entry of `merged` is mergeable. Tracked rather than re-derived: once two
    // predicates are merged the accumulator grows, and re-running the classifiers over it made
    // merging Θ(n²) in the predicate count (and recursed once per merged predicate). `P and Q` is
    // mergeable exactly when both operands are, so the flag composes.
    let mut last_mergeable = false;
    for pred in predicates.drain(..) {
        let this_mergeable = mergeable_predicate(&pred, calls_final);
        if this_mergeable && last_mergeable {
            let prev = merged.pop().expect("checked non-empty above");
            merged.push(Expr::Binary(BinOp::And, Box::new(prev), Box::new(pred)));
        } else {
            merged.push(pred);
        }
        last_mergeable = this_mergeable;
    }
    *predicates = merged;
}

/// Whether a predicate can merge with an adjacent one through `and`.
/// It must be provably non-numeric and free of `position()` and `last()` at its own context level.
/// A numeric predicate is the positional `position()=N` shorthand.
/// Uncertain cases return `false` to prevent a merge. This restricts rewrites without changing meaning.
fn mergeable_predicate(expr: &Expr, calls_final: bool) -> bool {
    boolean_valued(expr, calls_final) && position_free(expr)
}

/// Whether a predicate keeps or drops each node independently of the node-set it filters.
///
/// The predicate must be mergeable: provably boolean-valued and free of `position()` and `last()`.
/// Two mergeable forms are still excluded because they can yield a number, which is the positional
/// `position()=N` shorthand. A host registry can bind a built-in function name to a numeric
/// function after compilation, and a filtered primary such as `(1, 2)[2]` can select a number.
fn node_set_independent(expr: &Expr) -> bool {
    let mut inner = expr;
    while let Expr::Filter {
        primary,
        predicates,
        steps,
    } = inner
        && predicates.is_empty()
        && steps.is_empty()
    {
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Peeling a transparent filter must advance to its primary expression.")]
        inner = primary;
    }
    !matches!(inner, Expr::Func(..) | Expr::Filter { .. })
        && mergeable_predicate(
            expr,
            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "The left conjunct excludes every Func and nontransparent Filter after peeling transparent filters. boolean_valued consults calls_final only in its Func arm; all other expression variants return the same answer for true and false. Thus changing this calls_final argument cannot change a successful result, and excluded functions still short-circuit before it.")]
            false,
        )
}

/// The numeric-valued core functions: a bare call to one of these is a positional predicate.
const NUMERIC_FNS: &[&str] = &[
    "position",
    "last",
    "count",
    "sum",
    "number",
    "string-length",
    "floor",
    "ceiling",
    "round",
];

/// Core/XSLT functions that are provably not numeric (boolean-, string-, or node-set-valued),
/// so a predicate built from one is not the positional `position()=N` shorthand.
const NON_NUMERIC_FNS: &[&str] = &[
    // boolean
    "true",
    "false",
    "not",
    "boolean",
    "lang",
    "starts-with",
    "contains",
    "function-available",
    "element-available",
    // string
    "string",
    "concat",
    "name",
    "local-name",
    "namespace-uri",
    "normalize-space",
    "substring",
    "substring-before",
    "substring-after",
    "translate",
    "format-number",
    "generate-id",
    "system-property",
    "unparsed-entity-uri",
    // node-set
    "id",
    "key",
    "document",
    "current",
];

/// Whether an expression is provably non-numeric.
/// As a predicate, it is then a boolean test, not the positional `position()=N` shorthand.
/// Unknown expressions can be numeric, so they return `false`.
/// A bare call to a built-in name counts only when `calls_final` rules out a host override.
fn boolean_valued(expr: &Expr, calls_final: bool) -> bool {
    // A bare `Filter { primary, [], [] }` is a no-op wrapper (e.g. `[1]` parses this way), so its
    // value type — and numeric-ness — is the primary's. Unwrap those iteratively.
    let mut expr = expr;
    while let Expr::Filter {
        primary,
        predicates,
        steps,
    } = expr
    {
        if predicates.is_empty() && steps.is_empty() {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Peeling a transparent filter must advance to its primary expression.")]
            expr = primary;
        } else {
            // A filter with predicates or a trailing path yields a node-set.
            return true;
        }
    }
    match expr {
        // Comparison/logical operators yield a boolean; a string literal or node-set is a
        // non-numeric existence/non-empty test.
        Expr::Binary(
            BinOp::Eq
            | BinOp::Ne
            | BinOp::Lt
            | BinOp::Le
            | BinOp::Gt
            | BinOp::Ge
            | BinOp::ValueEq
            | BinOp::ValueNe
            | BinOp::ValueLt
            | BinOp::ValueLe
            | BinOp::ValueGt
            | BinOp::ValueGe
            | BinOp::And
            | BinOp::Or,
            _,
            _,
        )
        | Expr::Literal(_)
        | Expr::Path { .. }
        | Expr::Union(_, _)
        // Unreachable: the loop above unwrapped no-op filters and returned `true` for the rest.
        | Expr::Filter { .. }
        // A quantified expression (`some`/`every`) always yields a boolean, as do `instance of` and
        // `castable as`.
        | Expr::Quantified { .. }
        | Expr::TypeOp { kind: TypeOpKind::InstanceOf | TypeOpKind::Castable, .. } => true,
        // Arithmetic, numeric literals, negation, and (conservatively) a variable are numeric. A
        // sequence/range is neither provably boolean nor numeric; treat it conservatively as
        // possibly numeric (its effective value is not a positional shorthand).
        Expr::Binary(_, _, _)
        | Expr::Number(_)
        | Expr::Neg(_)
        | Expr::Var(_)
        | Expr::Sequence(_)
        | Expr::Range(_, _)
        | Expr::If(_, _, _)
        | Expr::For { .. }
        // A simple-map / postfix-step path yields a sequence — treat like a sequence (not boolean).
        | Expr::SimpleMap(_, _)
        // `cast as` / `treat as` yield the operand's (possibly numeric) value.
        | Expr::TypeOp { .. }
        | Expr::BoundFunc(_, _, _) => false,
        Expr::Func(name, _) => {
            (
                // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "NUMERIC_FNS and NON_NUMERIC_FNS are disjoint literal-name sets. Every name accepted by the remaining NON_NUMERIC_FNS.contains is absent from NUMERIC_FNS; removing only the negative numeric-membership conjunct cannot change the result for any name or calls_final value.")]
                calls_final
                && !NUMERIC_FNS.contains(&(&**name)))
                && NON_NUMERIC_FNS.contains(&(&**name))
        }
    }
}

/// Whether an expression is free of `position()`/`last()` at the current context level. Nested
/// location paths and filter predicates establish their own context, so `position()`/`last()`
/// inside them do not refer to this step. The walk does not enter them.
///
/// The walk uses an explicit worklist.
/// A merged predicate run is a left-deep `and` chain whose depth equals the predicate count.
/// Recursively walking a long chain can abort the process.
fn position_free(expr: &Expr) -> bool {
    let mut work: Vec<&Expr> = vec![expr];
    while let Some(e) = work.pop() {
        match e {
            Expr::Func(name, _) if &**name == "position" || &**name == "last" => {
                return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The selected expression is the boolean literal false. The replacement is bool::default(), which is false; neither expression performs a call or has a side effect.")]
                false;
            }
            Expr::Func(_, args) | Expr::BoundFunc(_, _, args) | Expr::Sequence(args) => {
                work.extend(args);
            }
            // `for`/`some`/`every` bind range variables but do not rebind the context item, so both
            // the source sequence and the body/test still see this context.
            Expr::Binary(_, a, b)
            | Expr::Union(a, b)
            | Expr::Range(a, b)
            | Expr::Quantified {
                seq: a, test: b, ..
            }
            | Expr::For {
                seq: a, body: b, ..
            } => {
                work.push(a);
                work.push(b);
            }
            // Only the primary of a filter shares this context; its predicates/steps do not. The
            // right side of a simple map likewise runs in its own per-item focus.
            Expr::Neg(a)
            | Expr::TypeOp { expr: a, .. }
            | Expr::Filter { primary: a, .. }
            | Expr::SimpleMap(a, _) => work.push(a),
            Expr::If(c, a, b) => {
                work.push(c);
                work.push(a);
                work.push(b);
            }
            // A location path introduces its own step contexts; literals/numbers/vars have no
            // position.
            Expr::Path { .. } | Expr::Number(_) | Expr::Literal(_) | Expr::Var(_) => {}
        }
    }
    true
}

/// Merge the predicate runs that [`optimize`] left apart because a bare call to a built-in name
/// could still be bound to a numeric host function.
///
/// Call this once host functions are bound: every remaining `Func` is then a built-in, and a
/// `BoundFunc` stays unmergeable because its value type is unknown.
pub(super) fn merge_bound_predicates(expr: &mut Expr) {
    let mut pending = vec![expr];
    while let Some(expr) = pending.pop() {
        match expr {
            Expr::Path { steps, .. } => {
                for step in steps {
                    // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The call merge_predicates(&mut step.predicates, true) returns unit and is still evaluated exactly once by gamma_rt::default_after. The helper replaces only that unit result with Default::default() for (), also (). All in-place AST/cursor changes and any panic remain unchanged.")]
                    merge_predicates(&mut step.predicates, true);
                    pending.extend(&mut step.predicates);
                }
            }
            Expr::Filter {
                primary,
                predicates,
                steps,
            } => {
                pending.push(primary);
                // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The call merge_predicates(predicates, true) returns unit and is still evaluated exactly once by gamma_rt::default_after. The helper replaces only that unit result with Default::default() for (), also (). All in-place AST/cursor changes and any panic remain unchanged.")]
                merge_predicates(predicates, true);
                pending.extend(predicates);
                for step in steps {
                    // #[gamma::skip(call_result.default, tag="equivalent", reason="merge_predicates still executes once; its unit result and all in-place changes are preserved.")]
                    merge_predicates(&mut step.predicates, true);
                    pending.extend(&mut step.predicates);
                }
            }
            Expr::Func(_, args) | Expr::BoundFunc(_, _, args) | Expr::Sequence(args) => {
                pending.extend(args);
            }
            Expr::Neg(a) | Expr::TypeOp { expr: a, .. } => pending.push(a),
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
                pending.push(a);
                pending.push(b);
            }
            Expr::If(a, b, c) => {
                pending.push(a);
                pending.push(b);
                pending.push(c);
            }
            Expr::Number(_) | Expr::Literal(_) | Expr::Var(_) => {}
        }
    }
}

/// Rewrite `descendant-or-self::node()/child::TEST` (the desugaring of `//TEST`) into a single
/// `descendant::TEST` step.
///
/// This is valid only when every predicate on the `child` step keeps the same nodes whichever
/// node-set it filters. `//foo[1]` means "the first `foo` child of each node", which is *not*
/// `descendant::foo[1]` ("the first `foo` in the whole descendant node-set"). A positional
/// predicate therefore blocks the collapse, while `//foo[@a]` becomes `descendant::foo[@a]`.
/// The `descendant-or-self` step must be exactly `node()` with no predicates (i.e. produced by
/// `//`). An explicit `descendant-or-self::x/child::y` therefore stays unchanged.
fn collapse_descendant_or_self(steps: &mut Vec<Step>) {
    let mut read = 0;
    let mut write = 0;
    while read < steps.len() {
        if read + 1 < steps.len()
            && steps[read].axis == Axis::DescendantOrSelf
            && steps[read].test == NodeTest::AnyNode
            && steps[read].predicates.is_empty()
            && steps[read + 1].axis == Axis::Child
            && steps[read + 1].predicates.iter().all(node_set_independent)
        {
            steps[read + 1].axis = Axis::Descendant;
            steps.swap(write, read + 1);
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "advance returns unit; default_after preserves its cursor update and returns the same unit value")]
            advance(&mut read, 2);
        } else {
            steps.swap(write, read);
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "advance returns unit; default_after preserves its cursor update and returns the same unit value")]
            advance(&mut read, 1);
        }
        write += 1;
    }
    steps.truncate(write);
}

/// Advance the read cursor by `amount` in place.
fn advance(cursor: &mut usize, amount: usize) {
    *cursor += amount;
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unnecessary_box_returns,
        clippy::unwrap_used,
        reason = "exact constant-fold results; boxed helper mirrors the AST"
    )]
    use super::{
        boolean_valued, fold_arith, optimize, optimize_chain_tail, optimize_node, position_free,
        put_chain_left,
    };
    use crate::xpath::ast::{BinOp, Expr, TypeOpKind};
    use alloc::boxed::Box;
    use alloc::format;
    use alloc::string::String;
    use alloc::sync::Arc;
    use alloc::vec;
    use alloc::vec::Vec;
    #[cfg(feature = "std")]
    use std::thread;

    fn num(n: f64) -> Box<Expr> {
        Box::new(Expr::Number(n))
    }

    #[cfg(feature = "std")]
    #[test]
    fn interrupted_campaign_operator_spines_optimize_with_bounded_native_stack() {
        thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let mut expression = Expr::Number(1.0);
                for _ in 0..4096 {
                    expression = Expr::Binary(BinOp::Add, Box::new(expression), num(1.0));
                }
                optimize(&mut expression);
                assert_eq!(expression, Expr::Number(4097.0));
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn interrupted_campaign_path_rewrites_fold_nested_binding_sources_and_predicates() {
        use crate::xpath::ast::{Axis, NodeTest, Step};
        for expression in [
            "for $x in 2 + 3 return $x",
            "some $x in 2 + 3 satisfies $x = 5",
        ] {
            let mut parsed = crate::xpath::parser::parse(expression).unwrap();
            optimize(&mut parsed);
            match &parsed {
                Expr::For { seq, .. } | Expr::Quantified { seq, .. } => {
                    assert_eq!(**seq, Expr::Number(5.0));
                }
                other => unreachable!("unexpected fixture AST: {other:?}"),
            }
        }
        let mut path = Expr::Path {
            absolute: false,
            steps: vec![Step::new(
                Axis::Child,
                NodeTest::AnyNode,
                vec![Expr::Binary(BinOp::Add, num(2.0), num(3.0))],
            )],
        };
        optimize_node(&mut path);
        assert!(matches!(
            &path,
            Expr::Path { steps, .. } if steps[0].predicates == [Expr::Number(5.0)]
        ));
    }

    #[test]
    fn interrupted_campaign_bound_merging_descends_through_filters_and_nested_path_predicates() {
        use crate::xpath::ast::{Axis, NodeTest, Step};
        let predicates = || {
            vec![
                Expr::Func("true".into(), vec![]),
                Expr::Func("false".into(), vec![]),
            ]
        };
        let filter = || Expr::Filter {
            primary: num(7.0),
            predicates: predicates(),
            steps: vec![],
        };
        let mut expression = Expr::Filter {
            primary: Box::new(filter()),
            predicates: vec![],
            steps: vec![Step::new(Axis::Child, NodeTest::AnyNode, vec![filter()])],
        };
        super::merge_bound_predicates(&mut expression);
        let Expr::Filter { primary, steps, .. } = &expression else {
            unreachable!("fixture filter retained");
        };
        for nested in [primary.as_ref(), &steps[0].predicates[0]] {
            assert!(matches!(
                nested,
                Expr::Filter { predicates, .. } if matches!(
                    predicates.as_slice(),
                    [Expr::Binary(BinOp::And, _, _)]
                )
            ));
        }
        let mut filters = Expr::Filter {
            primary: num(7.0),
            predicates: vec![],
            steps: vec![Step::new(Axis::Child, NodeTest::AnyNode, vec![])],
        };
        assert!(boolean_valued(&filters, false));
        if let Expr::Filter { steps, .. } = &mut filters {
            steps.clear();
        }
        assert!(!boolean_valued(&filters, false));
    }

    #[test]
    fn interrupted_campaign_unbound_builtin_names_cannot_merge_before_host_binding() {
        let mut expression = Expr::Filter {
            primary: num(7.0),
            predicates: vec![
                Expr::Func("true".into(), vec![]),
                Expr::Func("false".into(), vec![]),
            ],
            steps: vec![],
        };
        optimize_node(&mut expression);
        assert!(matches!(&expression, Expr::Filter { predicates, .. } if predicates.len() == 2));
    }

    #[test]
    fn negation_folds_its_nested_operand_before_the_outer_sign() {
        let mut expression = Expr::Neg(Box::new(Expr::Neg(num(3.0))));
        optimize_node(&mut expression);
        assert_eq!(expression, Expr::Number(3.0));
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn dec10_binding_spines_preserve_the_body_while_folding_their_inputs() {
        let document = crate::dom::Document::parse(
            crate::stream::adapters::StringEventReader::from_str("<r/>"),
        )
        .unwrap();
        for (expression, expected) in [
            (
                "for $x in (1, 2) return $x + 3",
                crate::xpath::Value::Seq(vec![
                    crate::xpath::Value::Num(4.0),
                    crate::xpath::Value::Num(5.0),
                ]),
            ),
            (
                "some $x in (1, 2) satisfies $x = 2",
                crate::xpath::Value::Bool(true),
            ),
        ] {
            assert_eq!(
                crate::xpath::XPath::compile(expression)
                    .unwrap()
                    .evaluate(document.root().as_node())
                    .unwrap(),
                expected
            );
        }
    }

    #[test]
    fn dec10_sequence_items_and_filter_steps_are_optimized() {
        use crate::xpath::ast::{Axis, NodeTest, Step};
        let addition = || Expr::Binary(BinOp::Add, num(2.0), num(3.0));
        let mut sequence = Expr::Sequence(vec![addition(), addition()]);
        optimize_node(&mut sequence);
        assert_eq!(
            sequence,
            Expr::Sequence(vec![Expr::Number(5.0), Expr::Number(5.0)])
        );
        let mut filter = Expr::Filter {
            primary: num(7.0),
            predicates: vec![],
            steps: vec![Step::new(Axis::Child, NodeTest::AnyNode, vec![addition()])],
        };
        optimize_node(&mut filter);
        assert!(matches!(
            filter,
            Expr::Filter { ref steps, .. }
                if steps[0].predicates == [Expr::Number(5.0)]
        ));
    }

    #[test]
    fn dec10_bound_predicate_merging_reaches_every_container_child() {
        use crate::xpath::ast::{Axis, NodeTest, Step};
        let filter = || Expr::Filter {
            primary: num(7.0),
            predicates: vec![
                Expr::Func("true".into(), vec![]),
                Expr::Func("false".into(), vec![]),
            ],
            steps: vec![],
        };
        let mut expression = Expr::If(
            Box::new(Expr::Binary(
                BinOp::And,
                Box::new(filter()),
                Box::new(filter()),
            )),
            Box::new(Expr::Sequence(vec![filter()])),
            Box::new(Expr::Filter {
                primary: num(7.0),
                predicates: vec![filter()],
                steps: vec![
                    Step::new(Axis::Child, NodeTest::AnyNode, vec![filter()]),
                    Step::new(
                        Axis::Child,
                        NodeTest::AnyNode,
                        vec![
                            Expr::Func("true".into(), vec![]),
                            Expr::Func("false".into(), vec![]),
                        ],
                    ),
                ],
            }),
        );
        super::merge_bound_predicates(&mut expression);
        let debug = format!("{expression:?}");
        assert_eq!(debug.matches("Binary(And").count(), 7, "{debug}");
        let mut nested_path = Expr::Path {
            absolute: false,
            steps: vec![Step::new(Axis::Child, NodeTest::AnyNode, vec![filter()])],
        };
        super::merge_bound_predicates(&mut nested_path);
        assert_eq!(format!("{nested_path:?}").matches("Binary(And").count(), 1);
    }

    #[test]
    fn filter_predicates_are_optimized_and_merged() {
        let left = Expr::Binary(
            BinOp::Eq,
            Box::new(Expr::Neg(Box::new(Expr::Neg(num(3.0))))),
            num(3.0),
        );
        let right = Expr::Binary(BinOp::Eq, num(4.0), num(4.0));
        let mut expression = Expr::Filter {
            primary: num(0.0),
            predicates: vec![left, right.clone()],
            steps: Vec::new(),
        };
        optimize_node(&mut expression);
        assert_eq!(
            expression,
            Expr::Filter {
                primary: num(0.0),
                predicates: vec![Expr::Binary(
                    BinOp::And,
                    Box::new(Expr::Binary(BinOp::Eq, num(3.0), num(3.0))),
                    Box::new(right)
                )],
                steps: Vec::new(),
            }
        );
    }

    #[test]
    fn folds_arithmetic_on_literals() {
        let mut e = Expr::Binary(
            BinOp::Add,
            num(3.0),
            Box::new(Expr::Binary(BinOp::Mul, num(4.0), num(2.0))),
        );
        optimize(&mut e);
        assert_eq!(e, Expr::Number(11.0));
    }

    /// Collapse the parser's no-op `Filter` wrapper so positional-predicate optimizations see the
    /// underlying number.
    #[test]
    fn a_no_op_filter_wrapper_is_collapsed_to_its_primary() {
        let mut e = Expr::Filter {
            primary: num(1.0),
            predicates: Vec::new(),
            steps: Vec::new(),
        };
        optimize(&mut e);
        assert_eq!(e, Expr::Number(1.0));
    }

    /// The collapse is only valid for the *degenerate* wrapper. A filter that carries predicates or
    /// a trailing path is a real node-set operation and must survive.
    #[test]
    fn a_filter_carrying_predicates_or_steps_survives() {
        let mut with_predicate = Expr::Filter {
            primary: num(1.0),
            predicates: vec![Expr::Number(2.0)],
            steps: Vec::new(),
        };
        optimize(&mut with_predicate);
        assert!(matches!(with_predicate, Expr::Filter { .. }));
    }

    /// Collapsing is recursive: a wrapper nested inside another disappears entirely rather than
    /// leaving one layer behind.
    #[test]
    fn nested_no_op_filter_wrappers_collapse_completely() {
        let inner = Expr::Filter {
            primary: num(7.0),
            predicates: Vec::new(),
            steps: Vec::new(),
        };
        let mut e = Expr::Filter {
            primary: Box::new(inner),
            predicates: Vec::new(),
            steps: Vec::new(),
        };
        optimize(&mut e);
        assert_eq!(e, Expr::Number(7.0));
    }

    #[test]
    fn folds_negation() {
        let mut e = Expr::Neg(num(5.0));
        optimize(&mut e);
        assert_eq!(e, Expr::Number(-5.0));
    }

    #[test]
    fn iterative_spine_walk_folds_binary_and_visits_union_and_range_operands() {
        let mut binary = Expr::Binary(
            BinOp::Add,
            Box::new(Expr::Neg(num(2.0))),
            Box::new(Expr::Neg(num(3.0))),
        );
        optimize(&mut binary);
        assert_eq!(binary, Expr::Number(-5.0));

        let mut union = Expr::Union(Box::new(Expr::Neg(num(1.0))), Box::new(Expr::Neg(num(2.0))));
        optimize(&mut union);
        assert_eq!(union, Expr::Union(num(-1.0), num(-2.0)));

        let mut range = Expr::Range(Box::new(Expr::Neg(num(1.0))), Box::new(Expr::Neg(num(2.0))));
        optimize(&mut range);
        assert_eq!(range, Expr::Range(num(-1.0), num(-2.0)));
    }

    #[test]
    fn put_chain_left_and_optimize_chain_tail_ignore_a_non_chain_node() {
        // `optimize()` only ever passes a `Binary`/`Union`/`Range` node popped off the spine to
        // these helpers, so the fallback arm is otherwise dead. Exercise it directly: on a
        // non-chain node (e.g. a bare number), both must be no-ops.
        let mut leaf = Expr::Number(7.0);
        put_chain_left(&mut leaf, Expr::Number(99.0));
        assert_eq!(leaf, Expr::Number(7.0));

        optimize_chain_tail(&mut leaf);
        assert_eq!(leaf, Expr::Number(7.0));
    }

    #[test]
    fn does_not_fold_comparisons() {
        let mut e = Expr::Binary(BinOp::Gt, num(3.0), num(2.0));
        optimize(&mut e);
        assert!(matches!(e, Expr::Binary(BinOp::Gt, _, _)));
        assert_eq!(fold_arith(BinOp::Gt, 3.0, 2.0), None);
    }

    #[test]
    fn division_and_modulo_follow_ieee() {
        assert_eq!(fold_arith(BinOp::Sub, 5.0, 3.0), Some(2.0));
        assert_eq!(fold_arith(BinOp::Div, 1.0, 0.0), Some(f64::INFINITY));
        assert_eq!(fold_arith(BinOp::Mod, 7.0, 3.0), Some(1.0));
        assert_eq!(fold_arith(BinOp::Mod, -7.0, 3.0), Some(-1.0));
    }

    #[test]
    fn private_predicate_classifiers_cover_filter_and_negation() {
        let filtered_nodeset = Expr::Filter {
            primary: num(1.0),
            predicates: vec![Expr::Literal(String::from("keep").into())],
            steps: Vec::new(),
        };
        assert!(boolean_valued(&filtered_nodeset, false));

        let wrapped_number = Expr::Filter {
            primary: num(1.0),
            predicates: Vec::new(),
            steps: Vec::new(),
        };
        assert!(!boolean_valued(&wrapped_number, true));

        let position_in_primary = Expr::Filter {
            primary: Box::new(Expr::Func(String::from("position").into(), Vec::new())),
            predicates: vec![Expr::Number(1.0)],
            steps: Vec::new(),
        };
        assert!(!position_free(&position_in_primary));

        assert!(position_free(&Expr::Neg(num(1.0))));
    }

    #[test]
    fn position_free_covers_xpath2_expression_shapes() {
        let pos = Expr::Func(String::from("position").into(), Vec::new());
        assert!(!position_free(&Expr::If(
            num(0.0),
            Box::new(pos.clone()),
            num(2.0)
        )));
        assert!(!position_free(&Expr::If(
            num(0.0),
            num(1.0),
            Box::new(pos.clone())
        )));
        assert!(position_free(&Expr::Sequence(vec![Expr::Number(1.0)])));
        assert!(!position_free(&Expr::Sequence(vec![pos.clone()])));
        assert!(position_free(&Expr::Union(num(1.0), num(2.0))));
        assert!(!position_free(&Expr::Union(
            Box::new(pos.clone()),
            num(2.0)
        )));
        assert!(position_free(&Expr::Range(num(1.0), num(2.0))));
        assert!(!position_free(&Expr::Range(
            num(1.0),
            Box::new(pos.clone())
        )));
        assert!(position_free(&Expr::If(
            Box::new(Expr::Literal(String::from("x").into())),
            num(1.0),
            num(2.0)
        )));
        assert!(!position_free(&Expr::If(
            Box::new(pos.clone()),
            num(1.0),
            num(2.0)
        )));
        assert!(position_free(&Expr::Quantified {
            every: false,
            var: String::from("x").into(),
            seq: num(1.0),
            test: num(2.0),
        }));
        assert!(!position_free(&Expr::Quantified {
            every: true,
            var: String::from("x").into(),
            seq: Box::new(pos.clone()),
            test: num(2.0),
        }));
        assert!(position_free(&Expr::For {
            var: String::from("x").into(),
            seq: num(1.0),
            body: num(2.0),
        }));
        assert!(!position_free(&Expr::For {
            var: String::from("x").into(),
            seq: num(1.0),
            body: Box::new(pos.clone()),
        }));
        assert!(position_free(&Expr::SimpleMap(
            num(1.0),
            Box::new(pos.clone())
        )));
        assert!(!position_free(&Expr::SimpleMap(
            Box::new(pos.clone()),
            num(1.0)
        )));
        assert!(position_free(&Expr::TypeOp {
            kind: TypeOpKind::Cast,
            expr: num(1.0),
            type_name: String::from("int").into(),
            occurrence: ' ',
        }));
        assert!(!position_free(&Expr::TypeOp {
            kind: TypeOpKind::Cast,
            expr: Box::new(pos),
            type_name: String::from("int").into(),
            occurrence: ' ',
        }));
    }

    use crate::xpath::XPath;

    fn predicate_count(xpath: &str) -> usize {
        // Compile and count predicates on the first step of the (single) path, to observe merging.
        let compiled = XPath::compile(xpath).unwrap();
        format!("{compiled:?}").matches("Binary(And").count()
    }

    #[test]
    fn merges_adjacent_non_positional_predicates() {
        // Two attribute-comparison predicates merge into one `and`.
        assert!(predicate_count("a[@x='1'][@y='2']") >= 1);
        // Existence predicates merge too.
        assert!(predicate_count("a[b][c]") >= 1);
    }

    #[test]
    fn does_not_merge_positional_predicates() {
        // A bare numeric predicate is positional (`position()=1`): must not merge.
        assert_eq!(predicate_count("a[1][@x]"), 0);
        assert_eq!(predicate_count("a[@x][2]"), 0);
        // `position()`/`last()` predicates are positional.
        assert_eq!(predicate_count("a[position()=1][@x]"), 0);
        assert_eq!(predicate_count("a[@x][last()]"), 0);
        // A bare `count(x)` is the positional `position()=count(x)` shorthand.
        assert_eq!(predicate_count("a[count(b)][@x]"), 0);
    }

    #[test]
    fn merges_non_positional_around_a_positional_break() {
        // `[@x][@y]` merges but the leading positional `[1]` stays separate.
        let compiled = XPath::compile("a[1][@x][@y]").unwrap();
        let dump = format!("{compiled:?}");
        assert_eq!(dump.matches("Binary(And").count(), 1);
    }

    #[test]
    fn count_comparison_is_mergeable_but_bare_count_is_not() {
        // `count(b)=2` is boolean (position-independent) → mergeable.
        assert!(predicate_count("a[count(b)=2][@x]") >= 1);
    }

    #[test]
    fn does_not_merge_when_a_predicate_references_position() {
        // `b = position()` is position-dependent even though it is a comparison.
        assert_eq!(predicate_count("a[b = position()][@x]"), 0);
    }

    #[test]
    fn function_predicate_mergeability_tracks_the_numeric_classification() {
        // A host registry can still bind `contains` to a numeric function, so compilation alone
        // keeps a bare call separate.
        assert_eq!(predicate_count("a[contains(., 'x')][@y]"), 0);
        // Once bound without an override, the built-in is boolean → mergeable.
        let bound = |xpath: &str| {
            let registry = Arc::new(crate::xpath::FunctionRegistry::<()>::new());
            let bound = XPath::compile(xpath).unwrap().bind(&registry).unwrap();
            format!("{bound:?}").matches("Binary(And").count()
        };
        assert!(bound("a[contains(., 'x')][@y]") >= 1);
        // An unknown function is treated as possibly numeric → NOT mergeable (stays separate).
        assert_eq!(bound("a[zzz(b)][@y]"), 0);
    }

    #[test]
    fn collapses_double_slash_but_not_a_named_descendant_or_self() {
        use super::collapse_descendant_or_self;
        use crate::xpath::ast::{Axis, NodeTest, Step};

        let named = |n: &str| NodeTest::Name {
            prefix: None,
            local: Some(n.into()),
        };
        // `descendant-or-self::node()/child::foo` (the `//foo` desugaring) collapses to
        // `descendant::foo`.
        let mut steps = vec![
            Step::new(Axis::DescendantOrSelf, NodeTest::AnyNode, Vec::new()),
            Step::new(Axis::Child, named("foo"), Vec::new()),
        ];
        collapse_descendant_or_self(&mut steps);
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].axis, Axis::Descendant);
        assert_eq!(steps[0].test, named("foo"));

        // An explicit `descendant-or-self::x/child::y` (test is not `node()`) is left untouched.
        let mut named_steps = vec![
            Step::new(Axis::DescendantOrSelf, named("x"), Vec::new()),
            Step::new(Axis::Child, named("y"), Vec::new()),
        ];
        collapse_descendant_or_self(&mut named_steps);
        assert_eq!(named_steps.len(), 2);
        assert_eq!(named_steps[0].axis, Axis::DescendantOrSelf);
    }

    #[test]
    fn collapses_adjacent_and_nonadjacent_double_slashes_in_order() {
        use super::collapse_descendant_or_self;
        use crate::xpath::ast::{Axis, NodeTest, Step};

        let step = |axis, name: Option<&str>| {
            Step::new(
                axis,
                name.map_or(NodeTest::AnyNode, |name| NodeTest::Name {
                    prefix: None,
                    local: Some(name.into()),
                }),
                Vec::new(),
            )
        };
        let mut steps = vec![
            step(Axis::DescendantOrSelf, None),
            step(Axis::Child, Some("a")),
            step(Axis::DescendantOrSelf, None),
            step(Axis::Child, Some("b")),
            step(Axis::Child, Some("separator")),
            step(Axis::DescendantOrSelf, None),
            step(Axis::Child, Some("c")),
        ];

        collapse_descendant_or_self(&mut steps);

        assert_eq!(
            steps,
            vec![
                step(Axis::Descendant, Some("a")),
                step(Axis::Descendant, Some("b")),
                step(Axis::Child, Some("separator")),
                step(Axis::Descendant, Some("c")),
            ]
        );
    }

    #[test]
    fn node_set_independent_predicates_allow_collapse() {
        let collapsed = |xpath: &str| {
            let dump = format!("{:?}", XPath::compile(xpath).unwrap());
            !dump.contains("DescendantOrSelf")
        };
        assert!(collapsed("//item[note]"));
        assert!(collapsed("//item[@n < 5]"));
        assert!(collapsed("//item[@a='1'][@b='2']"));
        assert!(!collapsed("//item[1]"));
        assert!(!collapsed("//item[last()]"));
        assert!(!collapsed("//item[$v]"));
        assert!(!collapsed("//item[position() > 1]"));
        assert!(!collapsed("//item[note][2]"));
        assert!(!collapsed("//item[contains(., 'x')]"));
        assert!(!collapsed("//item[(1, 2)[2]]"));
    }

    #[test]
    fn predicates_block_collapse_and_remain_on_their_original_steps() {
        use super::collapse_descendant_or_self;
        use crate::xpath::ast::{Axis, NodeTest, Step};

        let predicate = Expr::Number(1.0);
        let named = |name: &str| NodeTest::Name {
            prefix: None,
            local: Some(name.into()),
        };
        let mut steps = vec![
            Step::new(
                Axis::DescendantOrSelf,
                NodeTest::AnyNode,
                vec![predicate.clone()],
            ),
            Step::new(Axis::Child, named("a"), Vec::new()),
            Step::new(Axis::DescendantOrSelf, NodeTest::AnyNode, Vec::new()),
            Step::new(Axis::Child, named("b"), vec![predicate]),
        ];
        let expected = steps.clone();

        collapse_descendant_or_self(&mut steps);

        assert_eq!(steps, expected);
    }

    #[test]
    fn sec73_optimize_flattens_deep_type_op_chain_iteratively() {
        let mut expr = Expr::Number(1.0);
        for _ in 0..4000 {
            expr = Expr::TypeOp {
                kind: crate::xpath::ast::TypeOpKind::Cast,
                expr: Box::new(expr),
                type_name: compact_str::CompactString::from("integer"),
                occurrence: ' ',
            };
        }
        optimize(&mut expr);
        assert!(matches!(expr, Expr::TypeOp { .. }));
    }
}
