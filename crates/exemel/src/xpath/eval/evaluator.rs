//! The `XPath` evaluator.

use crate::dom::{LegacyNavigator, NodeSource};
use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::Cell;
use core::cmp::Ordering;
use core::mem;
use core::ops::ControlFlow;

#[cfg(feature = "xsd")]
use crate::ExpandedName;
#[cfg(any(feature = "xslt", feature = "schematron"))]
use crate::SpinCell;
use crate::dom::{NamespaceRef, NodeHandle, NodeRef};
use crate::xpath::ast::{Axis, BinOp, CoreFn, Expr, FuncName, NodeTest, Step, TypeOpKind};
use crate::xpath::context::{VariableBindings, VariableLookup};
#[cfg(any(feature = "xslt", feature = "schematron"))]
use crate::xpath::name_test_cache::NameTestCache;
use crate::xpath::value::{Value, string_to_number};
use crate::xpath::{Context, MaterializationBudget, NodeTypes};
use crate::{Atom, Error, NodeKind, Position, Result, XML_NS_URI, collapse_xml_whitespace};
use core::fmt;

use super::descend_rev_iter::DescendRevIter;
use super::dyn_ctx::{DynCtx, Local};
#[cfg(feature = "xslt")]
use super::evaluated_arguments::EvaluatedArguments;
use super::function_arguments::FunctionArguments;
use super::name_part::NamePart;
use super::resolved_tests::ResolvedTests;
use crate::dom::Navigator;
use crate::dom::NavigatorExt;
use crate::float_math::Float;
use crate::reader::secure_collections::map_with_capacity;
use compact_str::{CompactString, format_compact};
use core::slice;
use smallvec::SmallVec;

/// Upper bound on the number of items an `a to b` range can create.
/// This prevents a hostile range bound from forcing an unbounded allocation.
/// Real `XPath` ranges in XSD assertions are tiny.
const MAX_RANGE_SPAN: f64 = 1_000_000.0;

/// Candidate-node batch size before a multi-context location step is normalized.
///
/// A location step returns a node-set. Matching nodes from several context nodes therefore count as duplicates.
/// Periodic sorting and duplicate removal prevent `//tail/preceding-sibling::item`, for example, from keeping its full cross-product until the step ends.
/// Small walks and single-context walks keep the existing fast path.
const NODESET_COMPACT_INTERVAL: usize = 256;

/// Leading location steps that an existence test walks depth-first, one native stack frame each.
/// The remaining steps of a longer path evaluate as node-sets without recursion.
pub(in crate::xpath) const LAZY_EXISTS_STEPS: usize = 16;

/// Largest right-hand node-set that `=` indexes by string value. It caps the memory of the
/// temporary index for one comparison; larger sets use the pairwise scan instead.
const MAX_EQUALITY_INDEX_NODES: usize = 4096;

/// Cumulative upper bound on the items a single evaluation can create through ranges and
/// iterate through `for`/`some`/`every`/`!`.
///
/// [`MAX_RANGE_SPAN`] limits one range, but nesting can exceed that limit.
/// The Cartesian product of `for $a in 1 to 999999 return (for $b in 1 to 999999 return 1)` is 10¹² items.
/// It exceeded 24 GB of resident memory (RSS) before the operating system killed it.
/// This budget counts every range item created and every range-variable binding across the whole evaluation.
/// It bounds nested iteration by the product, not by each construct.
/// The budget fits any legitimate expression, including a full `1 to 1000000` range and iteration over it.
const MAX_ITERATION_BUDGET: usize = 4_000_000;

/// Cumulative upper bound on the nodes a single evaluation can visit while walking axes and
/// filtering predicates.
///
/// [`MAX_ITERATION_BUDGET`] does not cover traversal. It limits created items based on how much memory a range can allocate.
/// Traversal allocates almost nothing, so it needs a much higher limit.
/// `apply_predicate` evaluates its predicate once per node in the supplied list.
/// A predicate that contains a location path with its own predicate recursively walks a subtree again per node.
/// For a document of `N` nodes and nesting depth `d`, the work is on the order of `N^d`.
/// The parser permits `d` up to `MAX_PARSE_DEPTH = 64`.
/// A ~100-node document and a 30-level `//*[.//*[.//*[…]]]` therefore cause roughly 10²⁹ node visits.
/// This produces no allocation or error, only a stalled thread.
///
/// The limit permits ten full scans of a million-node document.
/// It also permits two hundred scans of the 50 000-node document that `following_and_preceding_axes_do_not_rescan_the_document` builds.
/// No legitimate expression reaches this limit. A hostile expression stops with an error instead of hanging.
/// The local counters apply per `evaluate` call. Hosted evaluations also charge
/// their shared operation allowance.
const MAX_TRAVERSAL_BUDGET: usize = 10_000_000;

/// Bound repeated borrowed string reads even when they allocate no memory.
const MAX_BORROWED_READ_BYTES: usize = 64 * 1024 * 1024;

/// The remaining budgets of one evaluation. A fresh budget starts full.
pub(crate) struct Budget {
    pub(crate) materialization: MaterializationBudget,
    /// Remaining [`MAX_ITERATION_BUDGET`].
    items: Cell<usize>,
    /// Remaining [`MAX_TRAVERSAL_BUDGET`].
    visits: Cell<usize>,
    read_bytes: Cell<usize>,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            materialization: MaterializationBudget::default(),
            items: Cell::new(MAX_ITERATION_BUDGET),
            visits: Cell::new(MAX_TRAVERSAL_BUDGET),
            read_bytes: Cell::new(MAX_BORROWED_READ_BYTES),
        }
    }
}

impl Budget {
    pub(crate) fn for_context(context: &Context) -> Self {
        Self {
            materialization: context.materialization_budget.clone().unwrap_or_default(),
            items: Cell::new(MAX_ITERATION_BUDGET),
            visits: Cell::new(MAX_TRAVERSAL_BUDGET),
            read_bytes: Cell::new(MAX_BORROWED_READ_BYTES),
        }
    }

    /// Charge `n` node visits against the shared work allowance and the remaining traversal
    /// budget.
    ///
    /// # Errors
    /// Returns an error once either allowance is exhausted.
    #[expect(
        clippy::inline_always,
        reason = "fat LTO otherwise outlines this two-counter charge from every axis step"
    )]
    #[inline(always)]
    pub(crate) fn charge_visits(&self, n: usize) -> Result<()> {
        self.materialization.charge_work(n)?;
        self.charge_local_visits(n)
    }

    #[inline]
    fn charge_local_visits(&self, n: usize) -> Result<()> {
        match self.visits.get().checked_sub(n) {
            Some(left) => {
                self.visits.set(left);
                Ok(())
            }
            None => Err(Error::resource_limit(Position::START)
                .with_context("XPath evaluation exceeded its node-traversal budget")),
        }
    }
}

impl fmt::Debug for Budget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Budget(items: {}, visits: {}, read_bytes: {})",
            self.items.get(),
            self.visits.get(),
            self.read_bytes.get()
        )
    }
}

/// Holds the document and static context during evaluation.
pub(crate) struct Evaluator<'a, N: Navigator + ?Sized, V: VariableLookup = VariableBindings> {
    pub(crate) doc: &'a N,
    pub(crate) namespaces: &'a BTreeMap<CompactString, CompactString>,
    #[cfg(any(feature = "xslt", feature = "schematron"))]
    pub(crate) name_tests: Option<&'a SpinCell<NameTestCache>>,
    /// The identity under which name steps keep the resolutions of earlier evaluations through
    /// the same context.
    pub(crate) resolved_tests: Option<ResolvedTests>,
    pub(crate) variables: &'a V,
    pub(crate) bound_functions: Option<&'a dyn crate::xpath::bound_xpath::BoundFunctions>,
    pub(crate) work_meter: Option<&'a dyn Fn(u64) -> Result<()>>,
    pub(crate) origin: NodeHandle,
    /// Default namespace for unprefixed *element* name tests (XSD 1.1 `xpathDefaultNamespace`).
    pub(crate) default_element_ns: Option<&'a str>,
    /// XSD 1.1 inherited attribute nodes (from ancestors), visible on the origin element's
    /// `attribute::` axis for assertion / conditional-type-assignment evaluation.
    pub(crate) inherited_attributes: &'a [NodeHandle],
    /// XSD PSVI type annotations for `instance of`: node -> its schema type's derivation chain
    /// (atomic local names) or `["untypedAtomic"]` for complex or mixed content. Empty for ordinary evaluation.
    pub(crate) node_types: Option<&'a NodeTypes>,
    /// A node whose `node_types` entry is overridden to `untypedAtomic` (the root of an
    /// `xs:assert`, which XSD 1.1 views as untyped while its descendants stay typed).
    pub(crate) untyped_node: Option<NodeHandle>,
    /// The derivation chain of `$value`'s type (for `$value instance of T`), if bound and typed.
    pub(crate) value_type: Option<&'a [&'static str]>,
    /// Root that absolute paths (`/`, `//`) start from instead of the document root.
    /// For `xs:assert`, this is the element under assessment, which confines `//` to its subtree (XSD 1.1 §3.13.4.2).
    /// `None` uses the document root for ordinary evaluation.
    pub(crate) context_root: Option<NodeHandle>,
    /// Remaining [`MAX_ITERATION_BUDGET`] for this evaluation (see [`Evaluator::charge`]).
    pub(crate) budget: Budget,
}

impl<'doc, N: Navigator + ?Sized, V: VariableLookup> Evaluator<'doc, N, V> {
    fn string(&self, value: Value) -> Result<String> {
        self.budget.materialization.consume_string(value, self.doc)
    }

    fn node_cow(&self, node: NodeRef<'doc, N>) -> Result<Cow<'doc, str>> {
        let text = self.budget.materialization.node_cow(node)?;
        if let Cow::Borrowed(borrowed) = &text {
            self.charge_borrowed_bytes(borrowed.len())?;
        }
        Ok(text)
    }

    /// Borrow a node's string value during node-set comparisons, charging `MaterializationBudget`,
    /// `work_meter`, and `read_bytes` without double-charging `work_remaining` beyond what
    /// `MaterializationBudget::node_cow` and `charge_repeated` already account for.
    fn node_cow_comparison(&self, node: NodeRef<'doc, N>) -> Result<Cow<'doc, str>> {
        let text = self.budget.materialization.node_cow(node)?;
        if let Cow::Borrowed(borrowed) = &text {
            if let Some(meter) = self.work_meter {
                meter(borrowed.len() as u64)?;
            }
            let remaining = self
                .budget
                .read_bytes
                .get()
                .checked_sub(borrowed.len())
                .ok_or_else(|| {
                    Error::resource_limit(Position::START)
                        .with_context("XPath evaluation exceeded its borrowed-read byte budget")
                })?;
            self.budget.read_bytes.set(remaining);
        }
        Ok(text)
    }

    fn string_cow<'a>(&'a self, value: &'a Value) -> Result<Cow<'a, str>> {
        match value {
            Value::Seq(items) => items
                .first()
                .map_or(Ok(Cow::Borrowed("")), |first| self.string_cow(first)),
            Value::Nodes(nodes) => nodes.first().map_or_else(
                || Ok(Cow::Borrowed("")),
                |&node| self.node_cow(NodeRef::new(self.doc, node)),
            ),
            _ => self.budget.materialization.string_cow(value, self.doc),
        }
    }

    fn node_string(&self, node: NodeRef<'doc, N>) -> Result<String> {
        self.budget.materialization.node_string(node)
    }

    fn number(&self, value: &Value) -> Result<f64> {
        match value {
            Value::Num(number) => Ok(*number),
            Value::Bool(boolean) => Ok(f64::from(*boolean)),
            Value::Seq(items) => items.first().map_or(Ok(f64::NAN), |item| self.number(item)),
            _ => Ok(string_to_number(self.string_cow(value)?)),
        }
    }

    /// Charge `n` items against this evaluation's iteration budget.
    ///
    /// # Errors
    /// Returns an error once the cumulative total exceeds [`MAX_ITERATION_BUDGET`], which bounds
    /// nested `for`/`to` by their product rather than per construct.
    fn charge(&self, n: usize) -> Result<()> {
        if let Some(meter) = self.work_meter {
            meter(n as u64)?;
        }
        self.budget.materialization.charge_work(n)?;
        match self.budget.items.get().checked_sub(n) {
            Some(left) => {
                self.budget.items.set(left);
                Ok(())
            }
            None => Err(Error::resource_limit(Position::START)
                .with_context("XPath evaluation exceeded its sequence/iteration budget")),
        }
    }

    /// Charge `n` node visits against this evaluation's traversal budget.
    ///
    /// Each axis walk and predicate filter charges the budget once, rather than once per node.
    /// The meter therefore costs one `Cell` update per step per context node, not one per visited node.
    /// This keeps updates outside the inner loop but still bounds cumulative evaluation work, which nested predicates can greatly increase.
    ///
    /// # Errors
    /// Returns an error once the cumulative total exceeds [`MAX_TRAVERSAL_BUDGET`].
    fn charge_visits(&self, n: usize) -> Result<()> {
        if let Some(meter) = self.work_meter {
            meter(n as u64)?;
        }
        self.budget.charge_visits(n)
    }

    fn charge_borrowed_bytes(&self, bytes: usize) -> Result<()> {
        if let Some(meter) = self.work_meter {
            meter(bytes as u64)?;
        }
        self.budget.materialization.charge_work(bytes)?;
        let remaining = self
            .budget
            .read_bytes
            .get()
            .checked_sub(bytes)
            .ok_or_else(|| {
                Error::resource_limit(Position::START)
                    .with_context("XPath evaluation exceeded its borrowed-read byte budget")
            })?;
        self.budget.read_bytes.set(remaining);
        Ok(())
    }
}

impl<'doc, N: Navigator + ?Sized, V: VariableLookup> Evaluator<'doc, N, V> {
    /// Visit the attributes on `node`'s `attribute::` axis in axis order and pass each to `f`.
    /// Visit its own attributes first.
    /// Only for the origin element, then visit XSD 1.1 inherited attributes without a matching own attribute of the same expanded name.
    ///
    /// This visits attributes without collecting them. The frequent predicate path (`item[@id]`) walks `attribute::` once per context node.
    /// Collecting the axis into a `Vec` costs one heap allocation per context node for a list that the caller only iterates.
    /// Names are compared without allocating or interning.
    fn for_each_attribute(
        &self,
        node: NodeRef<'doc, N>,
        f: &mut impl FnMut(NodeRef<'doc, N>) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        let element = node.as_element();
        if let Some(element) = element {
            for attribute in element.attributes() {
                f(attribute.as_node())?;
            }
        }
        if
        // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Iterating an empty inherited-attribute slice has no callbacks, charges or return-value effect.")]
        node.handle() == self.origin && !self.inherited_attributes.is_empty() {
            for (i, &ia) in self.inherited_attributes.iter().enumerate() {
                let ia = NodeRef::new(self.doc, ia);
                let ns = ia.namespace_uri();
                let local = ia.local_name();
                let shadowed = element.is_some_and(|element| {
                    element.attributes().any(|attribute| {
                        attribute.namespace_uri() == ns && Some(attribute.local_name()) == local
                    })
                }) || self.inherited_attributes[..i].iter().any(|&e| {
                    let e = NodeRef::new(self.doc, e);
                    e.namespace_uri() == ns && e.local_name() == local
                });
                if !shadowed {
                    f(ia)?;
                }
            }
        }
        ControlFlow::Continue(())
    }

    /// Whether `axis` can visit the inherited attributes of the origin.
    /// Those are the real attribute nodes of an ancestor, so another context can reach them too.
    fn emits_inherited_attributes(&self, axis: Axis) -> bool {
        axis == Axis::Attribute && !self.inherited_attributes.is_empty()
    }

    /// Collect the attributes visible on `node`'s `attribute::` axis.
    /// Callers use this when they need an owned list.
    /// The frequent per-context-node path uses [`Self::for_each_attribute`] instead.
    #[cfg(all(test, feature = "readwrite-dom"))]
    fn attribute_axis(&self, node: NodeRef<'doc, N>) -> Vec<NodeHandle> {
        let mut out = Vec::new();
        let _ = self.for_each_attribute(node, &mut |a| {
            out.push(a.handle());
            ControlFlow::Continue(())
        });
        out
    }
}

/// A node test pre-resolved against a document's interner (see [`Evaluator::resolve_test`]).
#[derive(Clone)]
pub(super) enum ResolvedTest {
    Any,
    Text,
    Comment,
    Name {
        principal: NodeKind,
        local: LocalTest,
        ns: NsTest,
    },
    /// Needs per-node string work or special handling. Use [`Evaluator::matches`].
    Slow,
}

impl ResolvedTest {
    /// Whether the resolution found a name missing from the interner, so that a later name can
    /// change it.
    pub(super) const fn misses_a_name(&self) -> bool {
        matches!(
            self,
            Self::Name {
                local: LocalTest::Never,
                ..
            } | Self::Name {
                ns: NsTest::Never,
                ..
            }
        )
    }
}

/// The local-name half of a resolved name test.
#[derive(Clone)]
pub(super) enum LocalTest {
    /// `*` matches any local name.
    Wildcard,
    /// A specific interned local name.
    Exact(Atom),
    /// The name is not in the interner, so nothing can match it.
    Never,
}

/// The namespace half of a resolved name test.
#[derive(Clone)]
pub(super) enum NsTest {
    /// Bare `*` matches any namespace, or none.
    Any,
    /// No prefix. The node must have no namespace.
    NoNs,
    /// A specific interned namespace URI.
    Uri(Atom),
    /// The prefix is undeclared or its URI is not interned, so nothing can match.
    Never,
}

/// A function argument evaluated ahead of its string conversion.
enum StringArg<'e> {
    /// A literal argument, borrowed from the expression.
    Literal(&'e str),
    Borrowed(&'e Value),
    Value(Value),
}

impl<'doc, N: Navigator + ?Sized, V: VariableLookup> Evaluator<'doc, N, V> {
    #[cfg(feature = "xslt")]
    pub(in crate::xpath) fn resumable_step_into(
        &self,
        node: NodeRef<'doc, N>,
        step: &Step,
        out: &mut Vec<NodeHandle>,
    ) -> Result<()> {
        let test = self.resolve_step(step);
        self.step_nodes_into::<false>(node, step, &test, out, None)
    }

    #[cfg(feature = "xslt")]
    pub(in crate::xpath) fn charge_resumable_items(&self, count: usize) -> Result<()> {
        self.charge(count)
    }

    #[cfg(feature = "xslt")]
    pub(in crate::xpath) fn charge_resumable_visits(&self, count: usize) -> Result<()> {
        self.charge_visits(count)
    }

    #[cfg(feature = "xslt")]
    pub(in crate::xpath) fn apply_evaluated_neg(&self, value: &Value) -> Result<Value> {
        Ok(Value::Num(-self.number(value)?))
    }

    #[cfg(feature = "xslt")]
    pub(in crate::xpath) fn apply_evaluated_binary(
        &self,
        op: BinOp,
        left_expr: &Expr,
        left: &Value,
        right_expr: &Expr,
        right: &Value,
    ) -> Result<Value> {
        Ok(match op {
            BinOp::Or => Value::Bool(left.to_boolean() || right.to_boolean()),
            BinOp::And => Value::Bool(left.to_boolean() && right.to_boolean()),
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let cmp = match op {
                    BinOp::Eq => CmpOp::Eq,
                    BinOp::Ne => CmpOp::Ne,
                    BinOp::Lt => CmpOp::Lt,
                    BinOp::Le => CmpOp::Le,
                    BinOp::Gt => CmpOp::Gt,
                    _ => CmpOp::Ge,
                };
                let datetime = self.is_datetime_expr(left_expr, left, None)
                    || self.is_datetime_expr(right_expr, right, None);
                Value::Bool(self.compare_typed(cmp, left, right, datetime)?)
            }
            BinOp::ValueEq
            | BinOp::ValueNe
            | BinOp::ValueLt
            | BinOp::ValueLe
            | BinOp::ValueGt
            | BinOp::ValueGe => {
                let cmp = match op {
                    BinOp::ValueEq => CmpOp::Eq,
                    BinOp::ValueNe => CmpOp::Ne,
                    BinOp::ValueLt => CmpOp::Lt,
                    BinOp::ValueLe => CmpOp::Le,
                    BinOp::ValueGt => CmpOp::Gt,
                    _ => CmpOp::Ge,
                };
                let datetime = self.is_datetime_expr(left_expr, left, None)
                    || self.is_datetime_expr(right_expr, right, None);
                Value::Bool(self.value_compare_typed(cmp, left, right, datetime)?)
            }
            BinOp::Add => Value::Num(self.number(left)? + self.number(right)?),
            BinOp::Sub => Value::Num(self.number(left)? - self.number(right)?),
            BinOp::Mul => Value::Num(self.number(left)? * self.number(right)?),
            BinOp::Div | BinOp::Mod => {
                return self.divide_values(left_expr, left, right_expr, right, op == BinOp::Mod);
            }
        })
    }

    #[cfg(feature = "xslt")]
    pub(in crate::xpath) fn apply_evaluated_type_op(
        &self,
        kind: TypeOpKind,
        expr: &Expr,
        value: Value,
        type_name: &str,
        occurrence: char,
        ctx: &DynCtx,
    ) -> Result<Value> {
        self.apply_type_op(kind, expr, value, type_name, occurrence, ctx)
    }

    pub(crate) fn eval(&self, expr: &Expr, ctx: &DynCtx) -> Result<Value> {
        let _depth = self.budget.materialization.enter_scoped_evaluation()?;
        match expr {
            Expr::Number(n) => Ok(Value::Num(*n)),
            Expr::Literal(s) => Ok(Value::Str(self.budget.materialization.copy_string(s)?)),
            Expr::Var(name) => {
                // An in-scope `for`/`some`/`every` range variable shadows a host-supplied variable.
                if let Some(v) = Local::lookup(ctx.locals, name) {
                    return self.budget.materialization.clone_value(v);
                }
                self.lookup_variable(name)
            }
            Expr::Neg(e) => Ok(Value::Num(-self.number(&self.eval(e, ctx)?)?)),
            Expr::Union(..) => self.eval_union_chain(expr, ctx),
            Expr::Binary(op, left, right) => self.eval_binary_chain(*op, left, right, ctx),
            Expr::Path { absolute, steps } => {
                let nodes = self.eval_path(*absolute, steps, ctx)?;
                Ok(Value::Nodes(nodes))
            }
            Expr::Filter {
                primary,
                predicates,
                steps,
            } => self.eval_filter(primary, predicates, steps, ctx),
            Expr::Func(name, args) => self.eval_function(name, args, ctx),
            Expr::BoundFunc(slot, use_origin, args) => {
                let values = args
                    .iter()
                    .map(|arg| self.eval(arg, ctx))
                    .collect::<Result<Vec<_>>>()?;
                let functions = self.bound_functions.ok_or_else(|| {
                    crate::Error::well_formedness(crate::Position::START)
                        .with_context("bound XPath function has no registry")
                })?;
                let result = functions.call(
                    *slot,
                    &values,
                    NodeRef::new(
                        self.doc.as_navigator(),
                        if *use_origin { self.origin } else { ctx.node },
                    ),
                )?;
                result.validate_source(self.doc)?;
                Ok(result)
            }
            Expr::Sequence(items) => {
                let mut out = Vec::new();
                for item in items {
                    let value = self.eval(item, ctx)?;
                    self.flatten_into(value, &mut out, true)?;
                }
                Ok(Value::Seq(out))
            }
            Expr::Range(a, b) => {
                let lo = self.number(&self.eval(a, ctx)?)?;
                let hi = self.number(&self.eval(b, ctx)?)?;
                self.range(lo, hi)
            }
            Expr::If(cond, then, els) => {
                if self.eval_boolean(cond, ctx)? {
                    self.eval(then, ctx)
                } else {
                    self.eval(els, ctx)
                }
            }
            Expr::Quantified {
                every,
                var,
                seq,
                test,
            } => self.eval_quantified(*every, var, seq, test, ctx),
            Expr::For { var, seq, body } => self.eval_for(var, seq, body, ctx),
            Expr::SimpleMap(lhs, rhs) => self.eval_simple_map(lhs, rhs, ctx),
            Expr::TypeOp {
                kind,
                expr,
                type_name,
                occurrence,
            } => self.eval_type_op(*kind, expr, type_name, *occurrence, ctx),
        }
    }

    fn eval_filter(
        &self,
        primary: &Expr,
        predicates: &[Expr],
        steps: &[Step],
        ctx: &DynCtx,
    ) -> Result<Value> {
        if predicates.is_empty() && steps.is_empty() {
            return self.eval(primary, ctx);
        }
        let (mut set, predicates) = match self.variable_primary(primary, ctx)? {
            Some(Value::Nodes(nodes)) => {
                self.filter_variable_nodes(nodes, predicates, ctx.locals)?
            }
            variable => {
                let mut set = match variable {
                    Some(value) => self.budget.materialization.clone_value(value)?,
                    None => self.eval(primary, ctx)?,
                }
                .into_nodes()?;
                self.sort_dedup(&mut set);
                (Cow::Owned(set), predicates)
            }
        };
        for pred in predicates {
            self.apply_predicate(
                set.to_mut(),
                0,
                pred,
                // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "The only changed value is the fourth argument of apply_predicate. That private callee names it _reverse and never reads it; traversal order was established before this call, so changing false to true changes neither results, errors, allocations, visits, nor work charges.")]
                false,
                ctx.locals,
            )?;
        }
        if steps.is_empty() {
            Ok(Value::Nodes(set.into_owned()))
        } else {
            let mut out = Vec::new();
            for &n in set.iter() {
                out.extend(self.walk_steps(NodeRef::new(self.doc, n), steps, ctx.locals)?);
            }
            self.sort_dedup(&mut out);
            Ok(Value::Nodes(out))
        }
    }

    /// Evaluate an `instance of` / `castable as` / `cast as` / `treat as` type operator.
    fn eval_type_op(
        &self,
        kind: TypeOpKind,
        expr: &Expr,
        type_name: &str,
        occurrence: char,
        ctx: &DynCtx,
    ) -> Result<Value> {
        let value = self.eval(expr, ctx)?;
        self.apply_type_op(kind, expr, value, type_name, occurrence, ctx)
    }

    fn apply_type_op(
        &self,
        kind: TypeOpKind,
        expr: &Expr,
        value: Value,
        type_name: &str,
        occurrence: char,
        ctx: &DynCtx,
    ) -> Result<Value> {
        use crate::xpath::ast::TypeOpKind::{Cast, Castable, InstanceOf, Treat};
        match kind {
            Castable => {
                // `castable as T` tests whether the (single) atomized value is a valid lexical form
                // of T; the empty sequence is castable to `T?` but not to `T`.
                let items = value_items(&value, self.doc, &self.budget.materialization)?;
                Ok(Value::Bool(match items.as_slice() {
                    [] => matches!(occurrence, '?' | '*'),
                    [s] => is_castable_to(s, type_name),
                    _ => false,
                }))
            }
            Cast => {
                let s = self.string(value)?;
                if is_castable_to(&s, type_name) {
                    self.budget.materialization.charge(s.len())?;
                    Ok(cast_to(&s, type_name))
                } else {
                    Err(xpath_error(format!("value is not castable to {type_name}")))
                }
            }
            Treat => Ok(value),
            InstanceOf => Ok(Value::Bool(
                self.instance_of(expr, &value, type_name, occurrence, ctx)?,
            )),
        }
    }

    /// An `instance of` test.
    /// For schema-typed nodes or `$value`, each item's XSD PSVI type derivation chain decides the result.
    /// The validator supplies that chain through the context.
    /// Otherwise, exemel approximates the type from the expression's form.
    /// A node atomizes to `xs:untypedAtomic`, and an `xs:T(...)` constructor call yields `xs:T`.
    /// Numeric and string literals take their corresponding types.
    ///
    /// XSD 1.1 assertion examples include `data(d) instance of xs:date`, `$value instance of xs:date`, and `data(.) instance of xs:untypedAtomic`.
    fn instance_of(
        &self,
        expr: &Expr,
        value: &Value,
        type_name: &str,
        occurrence: char,
        ctx: &DynCtx,
    ) -> Result<bool> {
        if let Some(chains) = self.operand_type_chains(expr, ctx)? {
            match chains.len() {
                0 => return Ok(matches!(occurrence, '?' | '*')),
                1 => {}
                _ => {
                    if !matches!(occurrence, '*' | '+') {
                        return Ok(false);
                    }
                }
            }
            return Ok(chains
                .iter()
                .all(|chain| type_chain_matches(chain, type_name)));
        }
        self.instance_of_static(expr, value, type_name, occurrence)
    }

    /// The per-item PSVI type derivation chains of an `instance of` operand.
    /// Returns `None` for operands without schema types, such as literals, constructor calls, or computed values.
    /// In that case, use the static approximation instead. `fn:data(...)` atomization does not change typing.
    fn operand_type_chains(
        &self,
        expr: &Expr,
        ctx: &DynCtx,
    ) -> Result<Option<Vec<&'doc [&'static str]>>> {
        const UNTYPED: &[&str] = &["untypedAtomic"];
        let inner = unwrap_atomization(expr);
        if let Expr::Var(name) = inner {
            // `$value` carries the declared type of the value being validated; other variables are
            // untyped here.
            return Ok(if &**name == "value" {
                self.value_type.map(|c| vec![c])
            } else {
                None
            });
        }
        let node_types = self.node_types.filter(|types| !types.is_empty());
        if node_types.is_none() && self.untyped_node.is_none() {
            return Ok(None);
        }
        Ok(match self.eval(inner, ctx)? {
            Value::Nodes(nodes) => Some(
                nodes
                    .iter()
                    .map(|n| {
                        if self.untyped_node == Some(*n) {
                            return UNTYPED;
                        }
                        node_types
                            .and_then(|types| types.get(n))
                            .map_or(UNTYPED, |chain| &**chain)
                    })
                    .collect(),
            ),
            _ => None,
        })
    }

    /// The static-shape `instance of` fallback used when the operand is not schema-typed.
    fn instance_of_static(
        &self,
        expr: &Expr,
        value: &Value,
        type_name: &str,
        occurrence: char,
    ) -> Result<bool> {
        let items = value_items(value, self.doc, &self.budget.materialization)?;
        // Cardinality: `?`/`*` allow the empty sequence; `+`/`*` allow more than one item.
        match items.len() {
            0 => return Ok(matches!(occurrence, '?' | '*')),
            1 => {}
            _ if matches!(occurrence, '*' | '+') => {}
            _ => return Ok(false),
        }
        // `item()`, `node()`, and the untyped/any atomic types accept any atomic/node item.
        if matches!(
            type_name,
            "item" | "node" | "anyAtomicType" | "anySimpleType" | "untypedAtomic"
        ) {
            // `xs:untypedAtomic` only matches values that are genuinely untyped (node-derived).
            if type_name == "untypedAtomic" {
                return Ok(static_atomic_type(expr) == "untypedAtomic");
            }
            return Ok(true);
        }
        let actual = static_atomic_type(expr);
        // A node-derived (untyped) value is never an instance of a *specific* named atomic type.
        if actual == "untypedAtomic" {
            return Ok(false);
        }
        Ok(actual == type_name || is_castable_to(&items[0], type_name) && actual != "string")
    }

    /// Evaluate a `some`/`every` quantified expression, short-circuiting.
    fn eval_quantified(
        &self,
        every: bool,
        var: &str,
        seq: &Expr,
        test: &Expr,
        ctx: &DynCtx,
    ) -> Result<Value> {
        // `every` is true when no item fails; `some` is true when some item passes. An empty
        // sequence makes `every` vacuously true and `some` false.
        for item in self.eval_sequence_items(seq, ctx)? {
            self.charge(1)?;
            let is_datetime = self.is_datetime_expr(seq, &item, Some(ctx));
            let local = Local {
                name: var,
                value: item,
                is_datetime,
                parent: ctx.locals,
            };
            let inner = DynCtx {
                node: ctx.node,
                position: ctx.position,
                size: ctx.size,
                locals: Some(&local),
            };
            let holds = self.eval_boolean(test, &inner)?;
            if every && !holds {
                return Ok(Value::Bool(false));
            }
            if !every && holds {
                return Ok(Value::Bool(true));
            }
        }
        Ok(Value::Bool(every))
    }

    /// Evaluate an `XPath` 2.0 path or simple map.
    /// Evaluate the left side to a sequence of context nodes.
    /// Then evaluate the right side once per node, with that node as the context item, and join the results.
    /// This supports function-call steps such as `@a/substring-after(., 'x')`.
    fn eval_simple_map(&self, lhs: &Expr, rhs: &Expr, ctx: &DynCtx) -> Result<Value> {
        let nodes = self.eval_to_nodes(lhs, ctx)?;
        let size = nodes.len();
        let mut out = Vec::new();
        for (i, n) in nodes.iter().enumerate() {
            self.charge(1)?;
            let inner = DynCtx {
                node: *n,
                position: i + 1,
                size,
                locals: ctx.locals,
            };
            let value = self.eval(rhs, &inner)?;
            self.flatten_into(value, &mut out, false)?;
        }
        // A single-item sequence is indistinguishable from the item in XPath 2.0; return it directly
        // so node-set/string/number consumers see the scalar (not an opaque Seq).
        Ok(if out.len() == 1 {
            out.into_iter().next().unwrap_or(Value::Seq(Vec::new()))
        } else {
            Value::Seq(out)
        })
    }

    /// Evaluate a `for $v in seq return body`, concatenating per-item results into a sequence.
    fn eval_for(&self, var: &str, seq: &Expr, body: &Expr, ctx: &DynCtx) -> Result<Value> {
        let mut out = Vec::new();
        for item in self.eval_sequence_items(seq, ctx)? {
            self.charge(1)?;
            let is_datetime = self.is_datetime_expr(seq, &item, Some(ctx));
            let local = Local {
                name: var,
                value: item,
                is_datetime,
                parent: ctx.locals,
            };
            let inner = DynCtx {
                node: ctx.node,
                position: ctx.position,
                size: ctx.size,
                locals: Some(&local),
            };
            let value = self.eval(body, &inner)?;
            self.flatten_into(value, &mut out, false)?;
        }
        Ok(Value::Seq(out))
    }

    /// Evaluate an expression to a flat list of sequence items, each containing a single value.
    /// A node-set contributes one single-node item per node. A `Seq` contributes its items. A scalar contributes one item.
    /// `for`/`some`/`every` use this list to bind the range variable per item.
    fn eval_sequence_items(&self, expr: &Expr, ctx: &DynCtx) -> Result<Vec<Value>> {
        let mut out = Vec::new();
        let value = self.eval(expr, ctx)?;
        self.flatten_into(value, &mut out, false)?;
        Ok(out)
    }

    /// Flatten a value into a sequence builder iteratively, charging materialization (and, when
    /// constructing a new sequence literal, iteration) budgets for every emitted item and split
    /// node handle.
    fn flatten_into(&self, value: Value, out: &mut Vec<Value>, charge_items: bool) -> Result<()> {
        let mut stack = SmallVec::<[Value; 1]>::from_buf([value]);
        while let Some(current) = stack.pop() {
            match current {
                Value::Seq(items) => {
                    stack.extend(items.into_iter().rev());
                }
                Value::Nodes(nodes) => {
                    if charge_items {
                        self.charge(nodes.len())?;
                    }
                    if nodes.len() == 1 {
                        self.budget.materialization.charge(size_of::<Value>())?;
                        out.push(Value::Nodes(nodes));
                    } else if
                    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "When nodes is empty, bytes is 0 so charging 0 is a no-op and the push loop runs zero iterations.")]
                    !nodes.is_empty() {
                        let bytes = nodes.len().saturating_mul(
                            size_of::<Value>().saturating_add(size_of::<NodeHandle>()),
                        );
                        self.budget.materialization.charge(bytes)?;
                        for node in nodes {
                            out.push(Value::Nodes(vec![node]));
                        }
                    }
                }
                other => {
                    if charge_items {
                        self.charge(1)?;
                    }
                    self.budget.materialization.charge(size_of::<Value>())?;
                    out.push(other);
                }
            }
        }
        Ok(())
    }

    fn eval_to_nodes(&self, expr: &Expr, ctx: &DynCtx) -> Result<Vec<NodeHandle>> {
        self.eval(expr, ctx)?.into_nodes()
    }

    // ---- binary operators ------------------------------------------------

    /// Evaluate a `a | b | c` union chain.
    ///
    /// The parser builds a left-deep union chain iteratively, so its AST depth equals its operator count.
    /// Flatten the left branch instead of recursing once per operand.
    /// Sort and remove duplicates from the whole chain once, not at every level.
    fn eval_union_chain(&self, expr: &Expr, ctx: &DynCtx) -> Result<Value> {
        let mut rights: SmallVec<[&Expr; 4]> = SmallVec::new();
        let mut cur = expr;
        while let Expr::Union(a, b) = cur {
            rights.push(b);
            // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "The union walk must consume its left spine.")]
            cur = a;
        }
        let mut set = self.eval_to_nodes(cur, ctx)?;
        while let Some(right) = rights.pop() {
            set.extend(self.eval_to_nodes(right, ctx)?);
        }
        self.sort_dedup(&mut set);
        Ok(Value::Nodes(set))
    }

    fn eval_binary_chain<'e>(
        &self,
        mut op: BinOp,
        mut left: &'e Expr,
        mut right: &'e Expr,
        ctx: &DynCtx,
    ) -> Result<Value> {
        // The parser builds `a op b op c` iteratively into a left-deep tree, so its depth is the
        // operator count rather than the (capped) nesting depth. Walk the left spine with an
        // explicit stack, evaluate the leftmost operand, then fold the operators back on in source
        // order — which preserves both the evaluation order and the `and`/`or` short-circuiting of
        // the recursive formulation.
        let mut spine: SmallVec<[(BinOp, &Expr, &Expr); 4]> = SmallVec::new();
        let mut value = loop {
            // The comparison is the leftmost operation, so evaluating it here keeps source order.
            if matches!(op, BinOp::Eq | BinOp::Ne)
                && let Some(result) = self.try_compare_path_literal(op, left, right, ctx)?
            {
                break Value::Bool(result);
            }
            let Expr::Binary(inner, a, b) = left else {
                let operand = self.eval_read(left, ctx)?;
                break self.apply_binary(op, left, &operand, right, ctx)?;
            };
            spine.push((op, left, right));
            // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "The expression walk must consume its left spine.")]
            (op, left, right) = (*inner, &**a, &**b);
        };
        while let Some((op, left, right)) = spine.pop() {
            value = self.apply_binary(op, left, &value, right, ctx)?;
        }
        Ok(value)
    }

    /// Apply one binary operator to an already-evaluated left operand. `left_expr` is that operand's
    /// expression, still needed for the `div`/`mod` static exact-numeric check.
    fn apply_binary(
        &self,
        op: BinOp,
        left_expr: &Expr,
        left: &Value,
        right: &Expr,
        ctx: &DynCtx,
    ) -> Result<Value> {
        match op {
            BinOp::Or => Ok(Value::Bool(
                left.to_boolean() || self.eval_boolean(right, ctx)?,
            )),
            BinOp::And => Ok(Value::Bool(
                left.to_boolean() && self.eval_boolean(right, ctx)?,
            )),
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let cmp = match op {
                    BinOp::Eq => CmpOp::Eq,
                    BinOp::Ne => CmpOp::Ne,
                    BinOp::Lt => CmpOp::Lt,
                    BinOp::Le => CmpOp::Le,
                    BinOp::Gt => CmpOp::Gt,
                    _ => CmpOp::Ge,
                };
                let rv = self.eval_read(right, ctx)?;
                let datetime = self.is_datetime_expr(left_expr, left, Some(ctx))
                    || self.is_datetime_expr(right, &rv, Some(ctx));
                Ok(Value::Bool(self.compare_typed(cmp, left, &rv, datetime)?))
            }
            BinOp::ValueEq
            | BinOp::ValueNe
            | BinOp::ValueLt
            | BinOp::ValueLe
            | BinOp::ValueGt
            | BinOp::ValueGe => {
                let cmp = match op {
                    BinOp::ValueEq => CmpOp::Eq,
                    BinOp::ValueNe => CmpOp::Ne,
                    BinOp::ValueLt => CmpOp::Lt,
                    BinOp::ValueLe => CmpOp::Le,
                    BinOp::ValueGt => CmpOp::Gt,
                    _ => CmpOp::Ge,
                };
                let rv = self.eval_read(right, ctx)?;
                let datetime = self.is_datetime_expr(left_expr, left, Some(ctx))
                    || self.is_datetime_expr(right, &rv, Some(ctx));
                Ok(Value::Bool(
                    self.value_compare_typed(cmp, left, &rv, datetime)?,
                ))
            }
            BinOp::Add => self.apply_arithmetic(left, right, ctx, |x, y| x + y),
            BinOp::Sub => self.apply_arithmetic(left, right, ctx, |x, y| x - y),
            BinOp::Mul => self.apply_arithmetic(left, right, ctx, |x, y| x * y),
            BinOp::Div => self.eval_divide(left_expr, left, right, ctx, false),
            BinOp::Mod => self.eval_divide(left_expr, left, right, ctx, true),
        }
    }

    /// `div`/`mod` with the `XPath` 2.0 exact-numeric division-by-zero rule: dividing an `xs:integer`
    /// or `xs:decimal` by zero raises a dynamic error (only `xs:double`/`xs:float` yield `INF`/`NaN`).
    /// This applies only when the divisor is an explicit `xs:integer`/`xs:decimal…` constructor and the dividend is also exact-numeric.
    /// These constructors require `XPath` 2.0, so plain `n div 0` keeps its `XPath`-1.0 `INF` result.
    /// XSTS `Assert/assert012` tests `100 div xs:integer(@x)` with `@x=0`.
    fn eval_divide(
        &self,
        left: &Expr,
        left_value: &Value,
        right: &Expr,
        ctx: &DynCtx,
        is_mod: bool,
    ) -> Result<Value> {
        let right_value = self.eval_read(right, ctx)?;
        self.divide_values(left, left_value, right, &right_value, is_mod)
    }

    fn divide_values(
        &self,
        left: &Expr,
        left_value: &Value,
        right: &Expr,
        right_value: &Value,
        is_mod: bool,
    ) -> Result<Value> {
        let lhs = self.number(left_value)?;
        let rhs = self.number(right_value)?;
        let right_inner = unwrap_atomization(right);
        if rhs == 0.0
            && is_exact_numeric_type(static_atomic_type(unwrap_atomization(left)))
            && matches!(right_inner, Expr::Func(name, _)
                if constructor_type(name).is_some_and(is_exact_numeric_type))
        {
            return Err(xpath_error(if is_mod {
                "mod by zero (FOAR0001)"
            } else {
                "division by zero (FOAR0001)"
            }));
        }
        Ok(Value::Num(if is_mod { lhs % rhs } else { lhs / rhs }))
    }

    fn apply_arithmetic(
        &self,
        left: &Value,
        right: &Expr,
        ctx: &DynCtx,
        combine: impl FnOnce(f64, f64) -> f64,
    ) -> Result<Value> {
        let lhs = self.number(left)?;
        let rhs = self.number(self.eval_read(right, ctx)?.as_ref())?;
        Ok(Value::Num(combine(lhs, rhs)))
    }

    fn is_datetime_expr(&self, expr: &Expr, value: &Value, ctx: Option<&DynCtx>) -> bool {
        let inner = unwrap_atomization(expr);
        match inner {
            Expr::Func(name, _) => {
                name.core() == Some(CoreFn::CurrentDateTime)
                    || constructor_type(name) == Some("dateTime")
            }
            Expr::TypeOp {
                kind: TypeOpKind::Cast | TypeOpKind::Treat,
                type_name,
                ..
            } => &**type_name == "dateTime",
            Expr::Var(name) => {
                if let Some(local) = ctx.and_then(|c| Local::lookup_binding(c.locals, name)) {
                    return local.is_datetime;
                }
                &**name == "value"
                    && self.value_type.is_some_and(|chain| {
                        chain
                            .iter()
                            .any(|&t| matches!(t, "dateTime" | "dateTimeStamp"))
                    })
            }
            Expr::If(_, then_branch, else_branch) => {
                self.is_datetime_expr(then_branch, value, ctx)
                    || self.is_datetime_expr(else_branch, value, ctx)
            }
            Expr::Sequence(items) => items
                .iter()
                .any(|item| self.is_datetime_expr(item, value, ctx)),
            _ => {
                if let Value::Nodes(nodes) = value
                    && nodes.len() == 1
                    && self
                        .node_types
                        .and_then(|m| m.get(&nodes[0]))
                        .is_some_and(|chain| {
                            chain
                                .iter()
                                .any(|&t| matches!(t, "dateTime" | "dateTimeStamp"))
                        })
                {
                    return true;
                }
                false
            }
        }
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn compare(&self, op: BinOp, a: &Value, b: &Value) -> Result<bool> {
        let cmp = match op {
            BinOp::Eq => CmpOp::Eq,
            BinOp::Ne => CmpOp::Ne,
            BinOp::Lt => CmpOp::Lt,
            BinOp::Le => CmpOp::Le,
            BinOp::Gt => CmpOp::Gt,
            BinOp::Ge => CmpOp::Ge,
            _ => return Ok(false),
        };
        self.compare_typed(cmp, a, b, false)
    }

    fn compare_typed(&self, op: CmpOp, a: &Value, b: &Value, datetime: bool) -> Result<bool> {
        use Value::Nodes;
        // A sequence on either side uses general-comparison semantics: true if *some* pair of
        // members compares true (XPath 2.0 GeneralComp; XSD assertions such as `. = (1 to 10, 20)`).
        if let (Value::Seq(la), Value::Seq(lb)) = (a, b) {
            if let Some(result) = self.try_compare_flat_sequences(op, la, lb, datetime)? {
                return Ok(result);
            }
            for item in la {
                self.charge_visits(1)?;
                if
                // #[gamma::skip(try.propagate_to_unwrap, tag = "timeout", reason = "Panicking instead of propagating sequence comparison errors timed out during mutation testing.")]
                self.compare_typed(op, item, b, datetime)? {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        if let Value::Seq(items) = a {
            for item in items {
                self.charge_visits(1)?;
                if self.compare_typed(op, item, b, datetime)? {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        if let Value::Seq(items) = b {
            for item in items {
                self.charge_visits(1)?;
                if self.compare_typed(op, a, item, datetime)? {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        // Node-set involved: existential comparison.
        if matches!(a, Nodes(_)) || matches!(b, Nodes(_)) {
            return self.compare_nodeset(op.to_general(), a, b, datetime);
        }
        if datetime
            && matches!(a, Value::Str(_) | Value::Rtf(..))
            && matches!(b, Value::Str(_) | Value::Rtf(..))
        {
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Both operands are guarded as Str or Rtf, whose string_cow borrows text directly without a fallible budget charge.")]
            let sa = self.string_cow(a)?;
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Both operands are guarded as Str or Rtf, whose string_cow borrows text directly without a fallible budget charge.")]
            let sb = self.string_cow(b)?;
            if let (Some(ia), Some(ib)) = (parse_datetime_instant(&sa), parse_datetime_instant(&sb))
            {
                return Ok(op.matches(ia.cmp(&ib)));
            }
        }
        Ok(match op {
            CmpOp::Eq | CmpOp::Ne => {
                let eq = if matches!(a, Value::Bool(_)) || matches!(b, Value::Bool(_)) {
                    a.to_boolean() == b.to_boolean()
                } else if matches!(a, Value::Num(_)) || matches!(b, Value::Num(_)) {
                    let (x, y) = (
                        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Sequences and node-sets returned above; number conversion of the remaining scalar Num, Bool, Str and Rtf values cannot fail.")]
                        self.number(a)?,
                        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Sequences and node-sets returned above; number conversion of the remaining scalar Num, Bool, Str and Rtf values cannot fail.")]
                        self.number(b)?,
                    );
                    x == y
                } else {
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The preceding branches exclude sequences, node-sets, booleans and numbers; both remaining Str/Rtf conversions borrow text and cannot fail.")]
                    self.string_cow(a)? == self.string_cow(b)?
                };
                if op == CmpOp::Eq { eq } else { !eq }
            }
            _ => {
                let x =
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Sequences and node-sets returned above; number conversion of each remaining scalar value cannot fail.")]
                    self.number(a)?;
                let y =
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Sequences and node-sets returned above; number conversion of each remaining scalar value cannot fail.")]
                    self.number(b)?;
                op.eval_f64(x, y)
            }
        })
    }

    /// O(N + M) general comparison for homogeneous atomic sequences (`Num` or `Str`).
    #[expect(
        clippy::too_many_lines,
        reason = "mutation-skip annotations expand the formatted line count"
    )]
    fn try_compare_flat_sequences(
        &self,
        op: CmpOp,
        la: &[Value],
        lb: &[Value],
        datetime: bool,
    ) -> Result<Option<bool>> {
        const fn as_num(v: &Value) -> Option<f64> {
            match *v {
                Value::Num(n) => Some(n),
                _ => None,
            }
        }
        fn as_str(v: &Value) -> Option<&str> {
            match v {
                Value::Str(s) => Some(s.as_str()),
                _ => None,
            }
        }
        fn nums(slice: &[Value]) -> impl Iterator<Item = f64> + '_ {
            slice.iter().filter_map(as_num)
        }
        fn strs(slice: &[Value]) -> impl Iterator<Item = &str> + '_ {
            slice.iter().filter_map(as_str)
        }
        if la.is_empty() || lb.is_empty() {
            return Ok(Some(false));
        }
        let all_nums =
            la.iter().all(|v| as_num(v).is_some()) && lb.iter().all(|v| as_num(v).is_some());
        if all_nums {
            self.charge_visits(la.len().saturating_add(lb.len()))?;
            return Ok(Some(match op {
                CmpOp::Eq => {
                    // #[gamma::skip(relational.le_to_lt, tag = "equivalent", reason = "When la.len() == lb.len(), swapping small and large charges the identical materialization bytes and Eq is symmetric.")]
                    let (small, large) = if la.len() <= lb.len() {
                        (la, lb)
                    } else {
                        (lb, la)
                    };
                    self.budget
                        .materialization
                        .charge(small.len().saturating_mul(size_of::<u64>()))?;
                    let mut set = map_with_capacity::<u64, ()>(small.len());
                    for n in nums(small) {
                        if
                        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "NaN bit patterns are disjoint from all non-NaN f64 bit patterns, and the probe below rejects NaN before lookup.")]
                        !n.is_nan() {
                            set.insert(canonical_f64_bits(n), ());
                        }
                    }
                    nums(large).any(|n| {
                        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "The insertion loop excludes NaN, so no NaN bit pattern exists in set and probing a NaN always returns false.")]
                        !n.is_nan() && set.contains_key(&canonical_f64_bits(n))
                    })
                }
                CmpOp::Ne => {
                    if
                    // #[gamma::skip(cond.always_false, iter.any_to_all, logical.or_remove_left, logical.or_remove_right, logical.or_to_and, tag = "equivalent", reason = "Both slices are non-empty and IEEE-754 != is always true for NaN, so the else branch returns true whenever either slice contains NaN.")]
                    nums(la).any(f64::is_nan) || nums(lb).any(f64::is_nan) {
                        true
                    } else {
                        let first = nums(la).next().unwrap_or(f64::NAN);
                        nums(lb).any(|y| y != first)
                            || nums(la)
                                .skip(
                                    // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "NaN was ruled out above, so la[0] == first satisfies x != first == false and skip(0) yields the identical result.")]
                                    1,
                                )
                                .any(|x| x != first)
                    }
                }
                CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge => {
                    compare_numeric_extrema(op, nums(la), nums(lb))
                }
            }));
        }
        let all_strs = !datetime
            && la.iter().all(|v| as_str(v).is_some())
            && lb.iter().all(|v| as_str(v).is_some());
        if all_strs {
            self.charge_visits(la.len().saturating_add(lb.len()))?;
            return Ok(Some(match op {
                CmpOp::Eq => {
                    // #[gamma::skip(relational.le_to_lt, tag = "equivalent", reason = "When la.len() == lb.len(), swapping small and large charges the identical materialization bytes and Eq is symmetric.")]
                    let (small, large) = if la.len() <= lb.len() {
                        (la, lb)
                    } else {
                        (lb, la)
                    };
                    self.budget
                        .materialization
                        .charge(small.len().saturating_mul(size_of::<&str>()))?;
                    let mut set = map_with_capacity::<&str, ()>(small.len());
                    for s in strs(small) {
                        set.insert(s, ());
                    }
                    strs(large).any(|s| set.contains_key(s))
                }
                CmpOp::Ne => {
                    let first = strs(la).next().unwrap_or(
                        // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "la is non-empty and all_strs verified every item is Value::Str, so strs(la).next() is always Some.")]
                        "",
                    );
                    strs(lb).any(|y| y != first)
                        || strs(la)
                            .skip(
                                // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "la[0] equals first, so x != first is false for index 0 and skip(0) yields the identical result.")]
                                1,
                            )
                            .any(|x| x != first)
                }
                CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge => compare_numeric_extrema(
                    op,
                    strs(la).map(string_to_number),
                    strs(lb).map(string_to_number),
                ),
            }));
        }
        Ok(None)
    }

    /// `XPath` 2.0 value comparison (`eq`/`ne`/`lt`/`le`/`gt`/`ge`): a single-item, typed comparison.
    /// An empty operand yields false (the empty sequence in boolean context). Numeric operands
    /// compare numerically. Other operands compare as strings.
    /// String comparison orders the ISO 8601 date/time/dateTime lexical forms correctly.
    /// Thus `$value gt xs:date(@d)` works without a full typed-value model (XSTS Assert/assert010, assert-simple001).
    #[cfg(all(test, feature = "readwrite-dom"))]
    fn value_compare(&self, op: BinOp, a: &Value, b: &Value) -> Result<bool> {
        let cmp = match op {
            BinOp::ValueEq => CmpOp::Eq,
            BinOp::ValueNe => CmpOp::Ne,
            BinOp::ValueLt => CmpOp::Lt,
            BinOp::ValueLe => CmpOp::Le,
            BinOp::ValueGt => CmpOp::Gt,
            BinOp::ValueGe => CmpOp::Ge,
            _ => return Ok(false),
        };
        self.value_compare_typed(cmp, a, b, false)
    }

    fn value_compare_typed(&self, op: CmpOp, a: &Value, b: &Value, datetime: bool) -> Result<bool> {
        if is_empty_seq(a) || is_empty_seq(b) {
            return Ok(false);
        }
        let a = unwrap_single_value(a);
        let b = unwrap_single_value(b);
        if let (Value::Num(na), Value::Num(nb)) = (a, b) {
            return Ok(op.eval_f64(*na, *nb));
        }
        if matches!(a, Value::Num(n) if n.is_nan()) || matches!(b, Value::Num(n) if n.is_nan()) {
            return Ok(op == CmpOp::Ne);
        }
        let sa = self.string_cow(a)?;
        let sb = self.string_cow(b)?;
        if datetime
            && let (Some(ia), Some(ib)) = (parse_datetime_instant(&sa), parse_datetime_instant(&sb))
        {
            return Ok(op.matches(ia.cmp(&ib)));
        }
        let (na, nb) = (string_to_number(&sa), string_to_number(&sb));
        // Compare numerically only when both operands are whitespace-clean numbers. A value carrying
        // surrounding whitespace is a preserve-whiteSpace string (e.g. an xs:string `$value`), which
        // must compare as a string — `"\n  100\n" eq "100"` is false (XSTS ibmData assert_021_2).
        // Numeric-typed values are already whiteSpace-collapsed, so they stay clean and numeric.
        let clean = |s: &str|
            // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Empty strings already parse as NaN and fail the outer numeric guards before this predicate can affect comparison.")]
            !s.is_empty() && s.trim().len() == s.len();
        Ok(
            if !na.is_nan() && !nb.is_nan() && clean(&sa) && clean(&sb) {
                op.eval_f64(na, nb)
            } else {
                op.matches(sa.cmp(&sb))
            },
        )
    }

    fn scan_nodesets(
        &self,
        op: BinOp,
        an: &[NodeHandle],
        bn: &[NodeHandle],
        datetime: bool,
    ) -> Result<bool> {
        for &n1 in an {
            self.charge_visits(1)?;
            let s1 = self.node_cow_comparison(NodeRef::new(self.doc, n1))?;
            for &n2 in bn {
                self.charge_visits(1)?;
                let s2 = self.node_cow_comparison(NodeRef::new(self.doc, n2))?;
                if self.str_pair_typed(op, &s1, &s2, datetime) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn compare_nodesets_ne(&self, an: &[NodeHandle], bn: &[NodeHandle]) -> Result<bool> {
        self.charge_visits(1)?;
        let first = self.node_cow_comparison(NodeRef::new(self.doc, an[0]))?;
        let mut uniform_delta: Option<usize> = None;
        let mut uniform = true;
        for &n2 in bn {
            self.charge_visits(1)?;
            let before = uniform.then(|| self.budget.materialization.remaining());
            let s2 = self.node_cow_comparison(NodeRef::new(self.doc, n2))?;
            if first != s2 {
                return Ok(true);
            }
            if let Some(before) = before {
                let delta = before.saturating_sub(self.budget.materialization.remaining());
                if (delta == 0 || delta == size_of::<NodeHandle>())
                    && uniform_delta.is_none_or(|d| d == delta)
                {
                    uniform_delta = Some(delta);
                } else {
                    // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "bool::default() is false, identical to the literal false.")]
                    uniform = false;
                }
            }
        }
        if !uniform && bn.len() <= 64 {
            return self.scan_nodesets(BinOp::Ne, &an[1..], bn, false);
        }
        let row_delta = if uniform {
            uniform_delta.unwrap_or(
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "bn is non-empty (caller checked bn.is_empty()), so whenever uniform remains true the loop ran at least once and set uniform_delta to Some.")]
                0,
            )
        } else {
            0
        };
        for &n1 in &an[1..] {
            self.charge_visits(1)?;
            let s1 = self.node_cow_comparison(NodeRef::new(self.doc, n1))?;
            if s1 != first {
                if
                // #[gamma::skip(cond.always_true, relational.gt_to_ge, literal.int_increment, tag = "equivalent", reason = "charge_repeated(0, 1) charges 0 bytes (no-op), and nonzero row_delta is size_of::<NodeHandle>() >= 4 > 1.")]
                row_delta > 0 {
                    self.budget.materialization.charge_repeated(row_delta, 1)?;
                }
                return Ok(true);
            }
            if
            // #[gamma::skip(cond.always_true, relational.gt_to_ge, literal.int_increment, tag = "equivalent", reason = "charge_repeated(0, bn.len()) charges 0 bytes (no-op), and nonzero row_delta is size_of::<NodeHandle>() >= 4 > 1.")]
            row_delta > 0 {
                self.budget
                    .materialization
                    .charge_repeated(row_delta, bn.len())?;
            }
        }
        Ok(false)
    }

    fn compare_nodesets_ordered(
        &self,
        op: BinOp,
        an: &[NodeHandle],
        bn: &[NodeHandle],
    ) -> Result<bool> {
        let mut extremum_a: Option<f64> = None;
        for &n1 in an {
            self.charge_visits(1)?;
            let x = string_to_number(self.node_cow_comparison(NodeRef::new(self.doc, n1))?);
            if !x.is_nan() {
                extremum_a = Some(match extremum_a {
                    None => x,
                    Some(cur) if matches!(op, BinOp::Lt | BinOp::Le) => cur.min(x),
                    Some(cur) => cur.max(x),
                });
            }
        }
        let Some(ea) = extremum_a else {
            return Ok(false);
        };
        for &n2 in bn {
            self.charge_visits(1)?;
            let y = string_to_number(self.node_cow_comparison(NodeRef::new(self.doc, n2))?);
            if
            // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "compare_nodesets_ordered is only called for ordered ops (<, <=, >, >=), for which IEEE-754 num_rel(op, ea, NaN) is already false.")]
            !y.is_nan() && num_rel(op, ea, y) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn compare_nodesets(
        &self,
        op: BinOp,
        an: &[NodeHandle],
        bn: &[NodeHandle],
        datetime: bool,
    ) -> Result<bool> {
        if an.is_empty() {
            return Ok(false);
        }
        if bn.is_empty() {
            return self.scan_nodesets(op, an, bn, datetime);
        }
        if op == BinOp::Ne && !datetime {
            return self.compare_nodesets_ne(an, bn);
        }
        if matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) && !datetime {
            return self.compare_nodesets_ordered(op, an, bn);
        }
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Scanning instead of indexing preserves comparison order and logical charges: charge_repeated replays individual charges on failure, and only stable borrowed right strings enter the index.")]
        if datetime
            || (
                // #[gamma::skip(logical.or_remove_left, tag = "timeout", reason = "Dropping the equality-only and small-left guards lets inequality comparisons allocate/probe the equality index and time out.")]
                // #[gamma::skip(logical.or_remove_right, tag = "outofmem", reason = "Removing the range guard permits an unbounded upfront right-string index allocation before budget admission; the nested small-left guard deletion is harmless equivalent earlier indexing.")]
                op != BinOp::Eq
                    || (
                        // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, relational.lt_to_le, relational.lt_to_gt, tag = "equivalent", reason = "Moving the bounded index crossover preserves first-match order and every logical read; charge_repeated replays individual charges when a batch cannot fit.")]
                        an.len() < 32
                    )
                    || (
                        // #[gamma::skip(unary.remove_not, tag = "outofmem", reason = "Inverting index admission allows arbitrarily large right-hand indexes to allocate before logical-budget checks.")]
                        !(
                            // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, tag = "equivalent", reason = "Moving the lower bounded-index crossover preserves comparison and admission order, including incremental replay of failed repeated charges.")]
                            // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "The lowered index crossover admits only right sets of size 0..7, still bounded by 4096. Both first-row scans have identical read order; only borrowed strings with exactly one-handle logical read become keys, and every later index probe replays the same number of reads up to its first match. An empty right set still reads each left node and charges zero repeated right reads. Extra scratch is at most seven keys; time differs by at most that fixed seven-column bound.")]
                            // #[gamma::skip(range.inclusive_to_exclusive, tag = "equivalent", reason = "The exclusive upper bound only sends the 4096-column equality case through scan_nodesets. The first-match result/read order is identical: indexed borrowed one-handle keys use charge_repeated with incremental failure replay. The scan costs at most 4096 comparisons per left node and avoids at most 4096 scratch entries; no logical-budget or error changes.")]
                            8..=
                                // #[gamma::skip(expr.decrement, expr.increment, tag = "equivalent", reason = "Changing the upper crossover only repartitions the 4096/4097-column boundary. Stable one-handle borrowed-string keys replay the naive reads through the first matching column, including partial failures. Results, read order and logical charges agree; private scratch and extra comparisons remain bounded by 4097 columns.")]
                                MAX_EQUALITY_INDEX_NODES
                        )
                            .contains(&bn.len())
                    )
            )
            || !self.doc.storage_has_stable_string_values()
        {
            return self.scan_nodesets(op, an, bn, datetime);
        }
        let (&first, rest) = an
            .split_first()
            .expect("the indexed comparison needs at least 32 left nodes");
        // Bound scratch by the number of borrowed keys, not text size. The keys are document
        // text, so the index uses the randomly seeded map.
        let mut index =
            // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Disabling the optional index keeps the identical first-row reads, then scans the remaining rows. Only stable borrowed one-handle strings could have entered the original index, whose repeated charging reproduces those scans and their first-match/failure order. The right side is bounded to 8..4096, so additional CPU is bounded to 4096 comparisons per left node, and the changed scratch bound is at most 4096 entries.")]
            Some(map_with_capacity::<&str, usize>(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "This -1 changes only the private index capacity hint. bn.len is admitted only in 8..4096, so subtraction cannot underflow. All bn.len candidate keys are still inserted and HashMap grows if required; lookups/read accounting are unchanged. Any added growth is bounded by the fixed 4096-key scratch maximum.")]

            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "This +1 changes only the initial private HashMap capacity, not its inserted keys, lookup order or logical charges. Admission bounds bn.len to 8..4096, so capacity arithmetic cannot overflow and the requested hint is at most 4097. Ordinary HashMap growth preserves all entries; one extra hint entry changes at most one fixed bounded allocation bucket.")]
            bn.len()));
        let mut uniform_delta: Option<usize> = None;
        {
            self.charge_visits(1)?;
            let s1 = self.node_cow_comparison(NodeRef::new(self.doc, first))?;
            for (column, &n2) in bn.iter().enumerate() {
                self.charge_visits(1)?;
                let before = index
                    .as_ref()
                    .map(|_| self.budget.materialization.remaining());
                let s2 = self.node_cow_comparison(NodeRef::new(self.doc, n2))?;
                if s1 == s2 {
                    return Ok(true);
                }
                if let (Some(before), Some(cache)) = (before, index.as_mut()) {
                    let delta = before.saturating_sub(self.budget.materialization.remaining());
                    let delta_ok = (
                        // #[gamma::skip(logical.or_remove_left, tag = "timeout", reason = "Dropping delta == 0 disables the equality index when repeated reads cost zero materialization and times out.")]
                        delta == 0 || delta == size_of::<NodeHandle>()
                    ) && uniform_delta.is_none_or(|d| d == delta);
                    if let Cow::Borrowed(text) = s2
                        && delta_ok
                    {
                        uniform_delta = Some(delta);
                        cache.entry(text).or_insert(column);
                    } else {
                        index = None;
                    }
                }
            }
        }
        let Some(index) = index else {
            return self.scan_nodesets(op, rest, bn, datetime);
        };
        let row_delta = uniform_delta.unwrap_or(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "bn.len() is at least 8 when indexed, so index remaining Some guarantees every column succeeded and set uniform_delta to Some.")]
            0,
        );
        for &node in rest {
            self.charge_visits(1)?;
            let text = self.node_cow_comparison(NodeRef::new(self.doc, node))?;
            let position = index.get(text.as_ref()).copied();
            if
            // #[gamma::skip(cond.always_true, relational.gt_to_ge, literal.int_increment, tag = "equivalent", reason = "charge_repeated(0, prefix) charges 0 bytes (no-op), and nonzero row_delta is size_of::<NodeHandle>() >= 4 > 1.")]
            row_delta > 0 {
                let prefix = position.map_or(bn.len(), |position| position + 1);
                self.budget
                    .materialization
                    .charge_repeated(row_delta, prefix)?;
            }
            if position.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    #[expect(
        clippy::inline_always,
        reason = "keeps this single-caller comparison inline when other navigator instantiations are live"
    )]
    #[inline(always)]
    fn compare_nodeset(&self, op: BinOp, a: &Value, b: &Value, datetime: bool) -> Result<bool> {
        let a_nodes = as_nodes(a);
        let b_nodes = as_nodes(b);
        match (a_nodes, b_nodes) {
            (Some(an), Some(bn)) => self.compare_nodesets(op, an, bn, datetime),
            (Some(nodes), None) | (None, Some(nodes)) => {
                let other = if a_nodes.is_some() { b } else { a };
                let node_left = a_nodes.is_some();
                // A node-set/boolean comparison uses boolean(node-set) as a whole, not a
                // per-node test, so it runs before (and outside) the loop below.
                if let Value::Bool(_) = other {
                    let bl = !nodes.is_empty();
                    let br = other.to_boolean();
                    return Ok(if node_left {
                        eq_ne_bool(op, bl, br)
                    } else {
                        eq_ne_bool(op, br, bl)
                    });
                }
                // The scalar operand is constant across the node-set, so compute its number/string
                // form once outside the loop rather than per node.
                if matches!(other, Value::Num(_)) {
                    let y =
                        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "This operand is explicitly Num, whose numeric conversion returns the stored number without a fallible charge.")]
                        self.number(other)?;
                    for &n in nodes {
                        self.charge_visits(1)?;
                        let x = string_to_number(self.node_cow(NodeRef::new(self.doc, n))?);
                        if if node_left {
                            num_rel(op, x, y)
                        } else {
                            num_rel(op, y, x)
                        } {
                            return Ok(true);
                        }
                    }
                } else {
                    let os =
                        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "General comparison handled sequences and this branch excluded node-sets, numbers and booleans; Str/Rtf text is borrowed without a fallible charge.")]
                        self.string_cow(other)?;
                    for &n in nodes {
                        self.charge_visits(1)?;
                        let ns = self.node_cow(NodeRef::new(self.doc, n))?;
                        if if node_left {
                            self.str_pair_typed(op, &ns, &os, datetime)
                        } else {
                            self.str_pair_typed(op, &os, &ns, datetime)
                        } {
                            return Ok(true);
                        }
                    }
                }
                Ok(false)
            }
            (None, None) => Ok(false),
        }
    }

    #[expect(
        clippy::unused_self,
        reason = "method form for call-site symmetry with the other comparison helpers"
    )]
    fn str_pair(&self, op: BinOp, a: &str, b: &str) -> bool {
        match op {
            BinOp::Eq => a == b,
            BinOp::Ne => a != b,
            _ => num_rel(op, string_to_number(a), string_to_number(b)),
        }
    }

    fn str_pair_typed(&self, op: BinOp, a: &str, b: &str, datetime: bool) -> bool {
        if datetime
            && let (Some(ia), Some(ib)) = (parse_datetime_instant(a), parse_datetime_instant(b))
        {
            return cmp_general_op(op, ia.cmp(&ib));
        }
        self.str_pair(op, a, b)
    }

    /// Evaluate `path = 'literal'` or `path != 'literal'` (either operand order) for a one-step
    /// relative path without building the node-set or copying the literal. `op` is `=` or `!=`.
    ///
    /// Returns `None` for any other operand shape. The result and every charge match the unfused
    /// evaluation in the same order: the operand that comes first is charged first (axis visits for
    /// the path, the literal's bytes as its copy would be), then each node's string value is
    /// compared in document order until one matches. Only axes that yield document order without a
    /// sort qualify, so the comparison order is the node-set order.
    fn try_compare_path_literal(
        &self,
        op: BinOp,
        a: &Expr,
        b: &Expr,
        ctx: &DynCtx,
    ) -> Result<Option<bool>> {
        let (steps, literal, node_left) = match (a, b) {
            (
                Expr::Path {
                    absolute: false,
                    steps,
                },
                Expr::Literal(literal),
            ) => (steps, literal, true),
            (
                Expr::Literal(literal),
                Expr::Path {
                    absolute: false,
                    steps,
                },
            ) => (steps, literal, false),
            _ => return Ok(None),
        };
        let [step] = steps.as_slice() else {
            return Ok(None);
        };
        if !step.predicates.is_empty()
            || !matches!(step.axis, Axis::Attribute | Axis::Child | Axis::SelfAxis)
            || self.emits_inherited_attributes(step.axis)
            || self.node_types.is_some()
        {
            return Ok(None);
        }
        // Both operands would enter evaluation at this same depth, so one check stands for both.
        let _depth = self.budget.materialization.enter_scoped_evaluation()?;
        if !node_left {
            self.budget.materialization.charge(literal.len())?;
        }
        let rt = self.resolve_step(step);
        let mut nodes: SmallVec<[NodeHandle; 4]> = SmallVec::new();
        let mut visited = 0usize;
        self.visit_axis(NodeRef::new(self.doc, ctx.node), step.axis, |n| {
            visited += 1;
            if self.matches_resolved(n, &rt, &step.test, step.axis) {
                nodes.push(n.handle());
            }
        });
        self.charge_visits(visited)?;
        if node_left {
            self.budget.materialization.charge(literal.len())?;
        }
        for &n in &nodes {
            let text = self.node_cow(NodeRef::new(self.doc, n))?;
            if if node_left {
                self.str_pair(op, &text, literal)
            } else {
                self.str_pair(op, literal, &text)
            } {
                return Ok(Some(true));
            }
        }
        Ok(Some(false))
    }

    // ---- paths -----------------------------------------------------------

    pub(in crate::xpath) fn absolute_root(&self, node: NodeHandle) -> Result<NodeHandle> {
        if let Some(root) = self.context_root {
            return Ok(root);
        }
        let mut root = NodeRef::new(self.doc, node);
        loop {
            let Some(parent) = root.parent() else {
                return Ok(root.handle());
            };
            self.charge_visits(1)?;
            root = parent;
        }
    }

    fn eval_path(&self, absolute: bool, steps: &[Step], ctx: &DynCtx) -> Result<Vec<NodeHandle>> {
        let start = if absolute {
            self.absolute_root(ctx.node)?
        } else {
            ctx.node
        };
        self.walk_steps(NodeRef::new(self.doc, start), steps, ctx.locals)
    }

    /// Evaluate a relative one-step path whose forward axis yields document order and whose step
    /// has no predicates, from the origin, without the general path's buffers. It charges the
    /// same evaluation depth and visits as [`Self::eval`] does for that path.
    #[cfg(feature = "xsd")]
    pub(crate) fn single_step_nodes(&self, step: &Step) -> Result<SmallVec<[NodeHandle; 1]>> {
        debug_assert!(
            step.predicates.is_empty() && axis_yields_doc_order(step.axis),
            "the single-step path needs a predicate-free step on a document-order axis"
        );
        debug_assert!(
            !self.emits_inherited_attributes(step.axis),
            "the single-step path cannot emit inherited attributes"
        );
        let _depth = self.budget.materialization.enter_scoped_evaluation()?;
        let rt = self.resolve_test(&step.test, step.axis);
        let mut out = SmallVec::new();
        let mut visited = 0usize;
        self.visit_axis(NodeRef::new(self.doc, self.origin), step.axis, |n| {
            visited += 1;
            if self.matches_resolved(n, &rt, &step.test, step.axis) {
                out.push(n.handle());
            }
        });
        self.charge_visits(visited)?;
        Ok(out)
    }

    /// The expanded name that a predicate-free `child::` or `attribute::` name step selects, or
    /// `Some(None)` when no node of this document can match it. `None` when the test is not one
    /// exact name.
    #[cfg(feature = "xsd")]
    #[expect(
        clippy::option_option,
        reason = "`None` means that the field needs an evaluation and `Some(None)` that no node can match; an enum measured slower on the key-field benchmarks"
    )]
    pub(crate) fn name_step_name(&self, step: &Step) -> Option<Option<ExpandedName>> {
        debug_assert!(
            matches!(step.axis, Axis::Child | Axis::Attribute) && step.predicates.is_empty(),
            "expected a predicate-free child or attribute step"
        );
        match self.resolve_test(&step.test, step.axis) {
            ResolvedTest::Name {
                local: LocalTest::Never,
                ..
            }
            | ResolvedTest::Name {
                ns: NsTest::Never, ..
            } => Some(None),
            ResolvedTest::Name {
                local: LocalTest::Exact(local),
                ns: NsTest::NoNs,
                ..
            } => Some(Some(ExpandedName::no_namespace(local))),
            ResolvedTest::Name {
                local: LocalTest::Exact(local),
                ns: NsTest::Uri(namespace),
                ..
            } => Some(Some(ExpandedName::new(Some(namespace), local))),
            _ => None,
        }
    }

    fn walk_steps(
        &self,
        start: NodeRef<'doc, N>,
        steps: &[Step],
        locals: Option<&Local<'_>>,
    ) -> Result<Vec<NodeHandle>> {
        // `current`/`next` are reused across steps via swap. The first step reads from a stack
        // array so a single starting node needs no heap allocation.
        let start_slice = [start.handle()];
        let mut current: Vec<NodeHandle> = Vec::new();
        let mut next = Vec::new();
        for (idx, step) in steps.iter().enumerate() {
            next.clear();
            let mut compact_at = NODESET_COMPACT_INTERVAL;
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "A one-node prefix is already sorted; compaction only starts with a nonempty batch and still merges and deduplicates that prefix correctly.")]
            let mut sorted_prefix_len = 0usize;
            let mut normalized = false;
            let rt = self.resolve_step(step);
            let single_src;
            let src: &[NodeHandle] = if idx == 0 {
                &start_slice
            } else if let [only] = current[..] {
                // A lone context moves to the stack so its buffer can collect this step's nodes.
                single_src = [only];
                current.clear();
                // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Both candidate vectors are empty here; this swap transfers reusable capacity without changing either vector's contents.")]
                mem::swap(&mut current, &mut next);
                &single_src
            } else {
                &current
            };
            // #[gamma::skip(relational.gt_to_ge, literal.int_decrement, tag = "equivalent", reason = "Treating one context as multiple only adds sorting/compaction; its overlap probe cannot select the multi-sibling shortcut.")]
            let multiple_contexts = src.len() > 1;
            // `axis[1]` on a forward axis contributes at most one node per context, so its
            // candidate count is already bounded by the final node-set cardinality. Compacting it
            // would repeatedly re-sort the distinct results of the early-exit fast path.
            // #[gamma::skip(logical.and_remove_left, logical.and_remove_right, logical.and_to_or, unary.remove_not, call.replace_with_default, call_result.default, tag = "equivalent", reason = "This predicate only chooses when already filtered candidates are sorted/deduplicated; final node-set contents and visit charges are unchanged.")]
            let singleton_position =
                !is_reverse(step.axis) && matches!(leading_position(&step.predicates), Some(1));
            // #[gamma::skip(unary.remove_not, logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "Candidate compaction only changes batching before final sorting/deduplication; it does not change selected nodes or visit charges.")]
            let compact_candidates = multiple_contexts && !singleton_position;
            if step.predicates.is_empty() {
                // No predicates: stream matching axis nodes straight into `next`, avoiding a
                // per-context-node intermediate node-set allocation. A `descendant::name` test
                // can instead binary-search the element-name index (O(candidates) not O(subtree)).
                if self.try_descendant_name_index(src, step.axis, &rt, &mut next)? {
                    // `try_descendant_name_index` charges every inspected candidate (matching or not).
                } else if (
                    // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "With a single context the adjacent-pair overlap probe is empty and immediately declines without changing output or any budget.")]
                    step.axis == Axis::PrecedingSibling && multiple_contexts
                ) && self.try_preceding_sibling_union(src, &rt, &step.test, &mut next)?
                {
                    // The final node-set normalization orders the union.
                } else {
                    // Every node on the parent chain from `frontier` up was already visited by an
                    // earlier context's ancestor walk, so a later walk can stop on reaching it.
                    // Sibling contexts then share one walk instead of repeating it.
                    let mut frontier = None;
                    for &cn in src {
                        let mut visited = 0usize;
                        let node = NodeRef::new(self.doc, cn);
                        if let Some(start) = match step.axis {
                            Axis::Ancestor => node.parent(),
                            Axis::AncestorOrSelf => Some(node),
                            _ => None,
                        } {
                            let mut current = Some(start);
                            while let Some(n) = current
                                && frontier != Some(n.handle())
                            {
                                visited += 1;
                                if self.matches_resolved(n, &rt, &step.test, step.axis) {
                                    next.push(n.handle());
                                }
                                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The ancestor walk must advance to the parent.")]
                                current = n.parent();
                            }
                            frontier = Some(start.handle());
                        } else {
                            self.visit_axis(node, step.axis, |n| {
                                visited += 1;
                                if self.matches_resolved(n, &rt, &step.test, step.axis) {
                                    next.push(n.handle());
                                }
                            });
                        }
                        self.charge_visits(visited)?;
                        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "normalized starts false for every step. In this fixed no-predicate branch, compact_candidates is invariant for the whole source loop. If false, no iteration can assign true, so the selected false assignment is redundant. If true, every iteration unconditionally overwrites normalized with compact_nodeset_candidates immediately after the selected assignment, before any read. Removing the earlier false write therefore changes neither control flow nor effects.")]
                        normalized =
                            // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The selected expression is the boolean literal false. The replacement is bool::default(), which is false; neither expression performs a call or has a side effect.")]
                            false;
                        if compact_candidates {
                            normalized = self.compact_nodeset_candidates(
                                &mut next,
                                &mut compact_at,
                                &mut sorted_prefix_len,
                            );
                        }
                    }
                }
            } else {
                for &cn in src {
                    let cn = NodeRef::new(self.doc, cn);
                    self.step_nodes_into::<true>(cn, step, &rt, &mut next, locals)?;
                    // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "normalized starts false and compact_candidates is fixed for the entire predicate-bearing source loop. With compact_candidates=false no iteration assigns another value. With it true, the immediately following unconditional normalized=compact_nodeset_candidates overwrites the selected false before any read. Thus this redundant false write is unobservable and adds/removes no work beyond the fixed assignment itself.")]
                    normalized =
                        // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The selected expression is the boolean literal false. The replacement is bool::default(), which is false; neither expression performs a call or has a side effect.")]
                        false;
                    if
                    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Running compact_nodeset_candidates when compact_candidates is false only sorts and deduplicates next earlier without changing visit/materialization charges or the final sorted node-set.")]
                    compact_candidates {
                        normalized = self.compact_nodeset_candidates(
                            &mut next,
                            &mut compact_at,
                            &mut sorted_prefix_len,
                        );
                    }
                }
            }
            // A forward axis visited from a single context node yields nodes already in
            // document order with no duplicates, so the sort/dedup is pure overhead there.
            // Inherited attributes belong to ancestors, so they follow the origin's own attributes
            // on the axis but precede them in document order.
            if !normalized
                && (multiple_contexts
                    || !axis_yields_doc_order(step.axis)
                    || self.emits_inherited_attributes(step.axis))
            {
                self.sort_dedup(&mut next);
            }
            mem::swap(&mut current, &mut next);
        }
        if steps.is_empty() {
            current.push(start.handle());
        }
        Ok(current)
    }

    fn try_preceding_sibling_union(
        &self,
        src: &[NodeHandle],
        rt: &ResolvedTest,
        test: &NodeTest,
        out: &mut Vec<NodeHandle>,
    ) -> Result<bool> {
        // A bounded probe avoids grouping or allocating for disjoint parents. Missing overlap
        // here is harmless: the ordinary axis walk still handles every context node.
        let overlaps = src.windows(2).take(8).any(|pair| {
            let first = NodeRef::new(self.doc, pair[0]);
            let second = NodeRef::new(self.doc, pair[1]);
            let parent = first.parent();
            let first_is_child = (
                // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "In an XML document only document roots lack parents, and the following kind guards exclude them; every admitted sibling context already has a parent.")]
                parent.is_some() && parent == second.parent()
            ) && !matches!(
                first.kind(),
                NodeKind::Document | NodeKind::Attribute | NodeKind::Namespace
            );
            // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Normalized document order places attributes and namespaces before their owner's children. A second node sharing the admitted first child's parent must therefore also be a child, not an attribute, namespace or parentless document.")]
            first_is_child
                && !matches!(
                    second.kind(),
                    NodeKind::Document | NodeKind::Attribute | NodeKind::Namespace
                )
        });
        if !overlaps {
            return Ok(false);
        }

        // Consecutive contexts usually share a parent, so the current run of siblings stays out of
        // the map until the parent changes. One parent then needs no map allocation.
        let mut run = None;
        let mut last_per_parent = BTreeMap::new();
        for &node in src {
            let node = NodeRef::new(self.doc, node);
            if matches!(
                node.kind(),
                NodeKind::Document | NodeKind::Attribute | NodeKind::Namespace
            ) {
                continue;
            }
            if let Some(parent) = node.parent() {
                // `src` is in document order; the last sibling covers every earlier sibling's
                // preceding axis. Attribute and namespace contexts have empty sibling axes.
                let parent = parent.position();
                match &mut run {
                    Some((current, last)) if *current == parent => *last = node,
                    _ => {
                        if let Some((previous, last)) = run.replace((parent, node)) {
                            #[cfg(all(test, feature = "std"))]
                            Context::record_campaign_work("sibling-group-insert", 1);
                            last_per_parent.insert(previous, last);
                        }
                    }
                }
            }
        }
        let single = match run {
            Some((parent, last)) if
                // #[gamma::skip(match_guard.always_true, tag = "equivalent", reason = "When last_per_parent is nonempty the mutation changes nothing. When it is empty, the single final run is moved from a one-item Option iterator into a one-entry BTreeMap, then yields that same last node exactly once. Visit/read/error accounting and order agree. Extra allocation/work are bounded to one fixed-size BTreeMap leaf and one insertion/iteration, independent of source cardinality.")]
                !last_per_parent.is_empty() => {
                #[cfg(all(test, feature = "std"))]
                Context::record_campaign_work("sibling-group-insert", 1);
                last_per_parent.insert(parent, last);
                None
            }
            run => run.map(|(_, last)| last),
        };
        for last in last_per_parent.into_values().chain(single) {
            let mut visited = 0;
            self.visit_axis(last, Axis::PrecedingSibling, |node| {
                visited += 1;
                if self.matches_resolved(node, rt, test, Axis::PrecedingSibling) {
                    out.push(node.handle());
                }
            });
            self.charge_visits(visited)?;
        }
        Ok(true)
    }

    /// Normalize an appended candidate batch before it grows further.
    #[inline]
    fn compact_nodeset_candidates(
        &self,
        nodes: &mut Vec<NodeHandle>,
        compact_at: &mut usize,
        sorted_prefix_len: &mut usize,
    ) -> bool {
        if nodes.len() >= *compact_at {
            let suffix_len = {
                let suffix = &mut nodes[*sorted_prefix_len..];
                self.sort_document_order(suffix);
                let mut kept =
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Counting the first sorted item up front skips that identical first comparison; an empty suffix cannot grow via truncate, and unequal slice lengths prevent a false identical-prefix match.")]
                    0usize;
                for read in 0..suffix.len() {
                    if kept == 0 || suffix[read] != suffix[kept - 1] {
                        suffix[kept] = suffix[read];
                        kept += 1;
                    }
                }
                kept
            };
            nodes.truncate(*sorted_prefix_len + suffix_len);
            if
            // #[gamma::skip(cond.always_false, logical.and_remove_left, tag = "equivalent", reason = "Identical-prefix detection is an uncharged fast path for the same in-place sort/dedup; the final slice equality implies equal lengths and the zero-prefix case only truncates an already empty vector.")]
            (
                // #[gamma::skip(logical.and_remove_right, logical.and_to_or, relational.ne_to_eq, literal.int_increment, tag = "equivalent", reason = "The subsequent slice equality implies the suffix-length check; weakening these guards or bypassing the one-item fast path still produces the same in-place deduplication without logical charges.")]
                *sorted_prefix_len != 0
                    && (
                        // #[gamma::skip(relational.eq_to_ne, tag = "equivalent", reason = "Negating this length check only bypasses the identical-prefix optimization; unequal lengths cannot satisfy the subsequent slice equality.")]
                        suffix_len == *sorted_prefix_len
                    )
            ) && nodes[
                    // #[gamma::skip(range.exclusive_to_inclusive, tag = "equivalent", reason = "The enlarged prefix slice is in bounds when equal nonzero batch lengths are checked; its different length bypasses the fast path and uses the same deduplication.")]
                    ..*sorted_prefix_len
                ]
                == nodes[*sorted_prefix_len..]
            {
                nodes.truncate(*sorted_prefix_len);
            } else if *sorted_prefix_len != 0 && suffix_len != 0 {
                let boundary = *sorted_prefix_len;
                match self
                    .doc
                    .document_order(nodes[boundary - 1], nodes[boundary])
                {
                    Ordering::Less => {}
                    Ordering::Equal
                        if
                        // #[gamma::skip(match_guard.always_false, match_guard.always_true, match_guard.negate, relational.eq_to_ne, tag = "equivalent", reason = "document_order returns Equal iff the two handles are identical, and falling back to sort_dedup_unordered produces the identical deduplicated vector.")]
                        nodes[
                            // #[gamma::skip(arith.sub_to_div, expr.increment, literal.int_decrement, tag = "equivalent", reason = "Each of boundary / 1, (boundary - 1) + 1, and boundary - 0 equals boundary, making nodes[boundary] == nodes[boundary] true while document_order == Equal already guarantees nodes[boundary - 1] == nodes[boundary].")]
                            boundary - 1
                        ] == nodes[
                            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Comparing nodes[boundary - 1] against itself keeps the guard true when document_order == Equal, which already guarantees nodes[boundary - 1] == nodes[boundary].")]
                            boundary
                        ] =>
                    {
                        nodes.remove(
                            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "nodes[boundary - 1] and nodes[boundary] are equal handles, so removing either copy produces the identical vector.")]
                            boundary,
                        );
                    }
                    _ => self.sort_dedup_unordered(nodes),
                }
            }
            *sorted_prefix_len = nodes.len();
            *compact_at = nodes.len().saturating_add(NODESET_COMPACT_INTERVAL);
            true
        } else {
            false
        }
    }

    /// Walk `axis` from `node` and call `f` for each node in axis order without allocating an intermediate collection.
    /// `f` returns [`ControlFlow`] so callers can stop early.
    /// The return value is `Break` if and only if `f` stops the walk.
    /// The visit-all, early-stop, and collect helpers ([`Self::visit_axis`], [`Self::axis_any`], [`Self::axis_nodes`]) all use this traversal.
    /// Only the namespace axis uses the allocating [`Self::axis_nodes`], because the document creates those nodes.
    /// The node that the `following`/`preceding` walks start from.
    /// Attribute and namespace nodes are not children of their element.
    /// Both axes therefore start relative to the owner element.
    fn axis_origin(node: NodeRef<'doc, N>) -> NodeRef<'doc, N> {
        if matches!(node.kind(), NodeKind::Attribute | NodeKind::Namespace) {
            node.parent().unwrap_or(node)
        } else {
            node
        }
    }

    /// The `following` axis in document order, without scanning the document.
    /// For the context node and each ancestor, visit every following sibling followed by that sibling's descendants.
    ///
    /// Cost is Θ(nodes visited), not Θ(document size), since it never materializes or filters the
    /// whole document.
    fn walk_following(
        node: NodeRef<'doc, N>,
        f: &mut impl FnMut(NodeRef<'doc, N>) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        // An attribute/namespace node precedes its element's children in document order, so those
        // children follow it; from there the owner element's own walk applies.
        let mut cur = Self::axis_origin(node);
        if cur != node {
            for d in cur.descendants() {
                f(d)?;
            }
        }
        loop {
            let mut sib = cur.next_sibling();
            while let Some(s) = sib {
                f(s)?;
                for d in s.descendants() {
                    f(d)?;
                }
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The following-sibling scan must advance.")]
                sib = s.next_sibling();
            }
            // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "The following-axis walk must stop at a parentless node.")]
            match cur.parent() {
                Some(p) => cur = p,
                None => break,
            }
        }
        ControlFlow::Continue(())
    }

    /// The `preceding` axis in reverse document order (it is a reverse axis): for the context node
    /// and each ancestor, visit every preceding sibling, nearest first.
    /// Visit each sibling's subtree in reverse document order, then the sibling itself.
    /// This excludes ancestors. The cost is Θ(nodes visited). See [`Self::walk_following`].
    ///
    /// Like `walk_following`, this allocates nothing.
    /// [`DescendRevIter`] visits each sibling's subtree backward, one node at a time.
    /// Collecting it first to reverse it stores the whole subtree per sibling.
    fn walk_preceding(
        node: NodeRef<'doc, N>,
        f: &mut impl FnMut(NodeRef<'doc, N>) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        let mut cur = Self::axis_origin(node);
        loop {
            let mut sib = cur.prev_sibling();
            while let Some(s) = sib {
                for d in DescendRevIter::new(s) {
                    f(d)?;
                }
                f(s)?;
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The preceding-sibling scan must advance.")]
                sib = s.prev_sibling();
            }
            // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "The preceding-axis walk must stop at a parentless node.")]
            match cur.parent() {
                Some(p) => cur = p,
                None => break,
            }
        }
        ControlFlow::Continue(())
    }

    fn walk_axis(
        &self,
        node: NodeRef<'doc, N>,
        axis: Axis,
        mut f: impl FnMut(NodeRef<'doc, N>) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        let current = node;
        match axis {
            Axis::Child => {
                for c in current.children() {
                    f(c)?;
                }
            }
            Axis::Descendant => {
                for n in current.descendants() {
                    f(n)?;
                }
            }
            Axis::DescendantOrSelf => {
                f(current)?;
                for n in current.descendants() {
                    f(n)?;
                }
            }
            Axis::SelfAxis => f(current)?,
            Axis::Parent => {
                if let Some(p) = current.parent() {
                    f(p)?;
                }
            }
            Axis::Ancestor => {
                for a in current.ancestors() {
                    f(a)?;
                }
            }
            Axis::AncestorOrSelf => {
                f(current)?;
                for a in current.ancestors() {
                    f(a)?;
                }
            }
            Axis::FollowingSibling => {
                // Empty for an attribute or namespace node: both stores report `None` there, so
                // the loop ends immediately without a kind check. See `Navigator::cursor_next_sibling`.
                let mut cur = current.next_sibling();
                while let Some(n) = cur {
                    f(n)?;
                    // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The following-sibling axis must advance.")]
                    cur = n.next_sibling();
                }
            }
            Axis::PrecedingSibling => {
                let mut cur = current.prev_sibling();
                while let Some(n) = cur {
                    f(n)?;
                    // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The preceding-sibling axis must advance.")]
                    cur = n.prev_sibling();
                }
            }
            Axis::Attribute => self.for_each_attribute(node, &mut f)?,
            Axis::Namespace => {
                if let Some(element) = node.as_element() {
                    // The in-scope walk starts at the nearest declaration, but proximity
                    // positions on this forward axis follow document order (XPath 1.0 §2.4).
                    let mut namespaces: SmallVec<[NodeHandle; 8]> = SmallVec::new();
                    // The in-scope bindings omit an `xmlns=""` undeclaration, which XPath 1.0 §5.4
                    // does not make a namespace node.
                    element.for_each_namespace_in_scope(|namespace| {
                        namespaces.push(namespace.as_node().handle());
                    });
                    self.sort_document_order(&mut namespaces);
                    for namespace in namespaces {
                        f(NodeRef::new(self.doc, namespace))?;
                    }
                }
            }
            Axis::Following => Self::walk_following(node, &mut f)?,
            Axis::Preceding => Self::walk_preceding(node, &mut f)?,
        }
        ControlFlow::Continue(())
    }

    /// Visit every node on `axis` from `node`, in axis order.
    fn visit_axis(&self, node: NodeRef<'doc, N>, axis: Axis, mut f: impl FnMut(NodeRef<'doc, N>)) {
        let _ = self.walk_axis(node, axis, |n| {
            f(n);
            ControlFlow::Continue(())
        });
    }

    /// Fast path for `descendant::name` / `descendant-or-self::name` steps with a concrete element name test.
    /// Use binary search on the document's element-name index to find the subtree range instead of visiting every descendant.
    /// Returns `false` without changing `out` if the step does not qualify or the index is unavailable.
    /// The caller then scans the subtree.
    fn try_descendant_name_index(
        &self,
        src: &[NodeHandle],
        axis: Axis,
        rt: &ResolvedTest,
        out: &mut Vec<NodeHandle>,
    ) -> Result<bool> {
        let ResolvedTest::Name {
            principal,
            local: LocalTest::Exact(atom),
            ns,
        } = rt
        else {
            return Ok(false);
        };
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Resolved name principals follow their step axis: qualifying descendant axes are always Element; other axes decline before index lookup.")]
        *principal != NodeKind::Element {
            return Ok(false);
        }
        let include_self = match axis {
            Axis::Descendant => false,
            Axis::DescendantOrSelf => true,
            _ => return Ok(false),
        };
        if !self.doc.has_element_name_index() {
            return Ok(false);
        }
        let initial_len = out.len();
        for &cn in src {
            let node = self.doc.node(cn).expect("retained selection node");
            let Some(nodes) = node.indexed_descendant_elements(*atom, include_self) else {
                out.truncate(initial_len);
                return Ok(false);
            };
            let count = nodes.len();
            if count == 0 || matches!(ns, NsTest::Never) {
                continue;
            }
            // Charge every indexed candidate before inspecting namespaces so mismatched
            // namespaces cannot scan the index for free.
            self.charge_visits(count)?;
            if
            // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Allowing the bounded capacity hint for multiple contexts changes no selected node, materialization charge or visit count.")]
            src.len() == 1 && !self.reserve_indexed_results(nodes.clone(), ns, out) {
                // #[gamma::skip(loop.continue_to_break, loop.delete_continue, tag = "equivalent", reason = "src.len() == 1 means there is no subsequent iteration, and reserve_indexed_results returned false only after proving no node in nodes satisfies ns_matches.")]
                continue;
            }
            for node in nodes {
                if Self::ns_matches(node, ns) {
                    out.push(node.handle());
                }
            }
        }
        Ok(true)
    }

    // Keep reservation and lookahead out of the per-node traversal.
    #[inline(never)]
    fn reserve_indexed_results(
        &self,
        mut nodes: impl ExactSizeIterator<Item = NodeRef<'doc, N>>,
        ns: &NsTest,
        out: &mut Vec<NodeHandle>,
    ) -> bool {
        let hint = nodes
            .len()
            .min(self.budget.materialization.remaining() / size_of::<NodeHandle>());
        if hint > 0 {
            if
            // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "hint > 0 implies nodes is non-empty and ns_matches(_, NsTest::Any) is always true, so !nodes.any(...) is always false for NsTest::Any.")]
            !matches!(ns, NsTest::Any) && !nodes.any(|node| Self::ns_matches(node, ns)) {
                return false;
            }
            out.reserve_exact(hint);
        }
        true
    }

    /// Whether element `node`'s namespace satisfies the resolved namespace test.
    fn ns_matches(node: NodeRef<'doc, N>, ns: &NsTest) -> bool {
        match ns {
            NsTest::Any => true,
            NsTest::Never => false,
            NsTest::NoNs => node
                .raw_expanded_name_of_kind(NodeKind::Element)
                .is_some_and(|e| e.namespace.is_none()),
            NsTest::Uri(a) => node
                .raw_expanded_name_of_kind(NodeKind::Element)
                .is_some_and(|e| e.namespace == Some(*a)),
        }
    }

    fn step_nodes(
        &self,
        cn: NodeRef<'doc, N>,
        step: &Step,
        rt: &ResolvedTest,
        locals: Option<&Local<'_>>,
    ) -> Result<Vec<NodeHandle>> {
        let mut list = Vec::new();
        self.step_nodes_into::<true>(cn, step, rt, &mut list, locals)?;
        Ok(list)
    }

    /// Append the nodes `step` selects from `cn` to `out`. Resumable callers apply predicates
    /// separately because they can suspend.
    fn step_nodes_into<const PREDICATES: bool>(
        &self,
        cn: NodeRef<'doc, N>,
        step: &Step,
        rt: &ResolvedTest,
        out: &mut Vec<NodeHandle>,
        locals: Option<&Local<'_>>,
    ) -> Result<()> {
        let base = out.len();
        let reverse = is_reverse(step.axis);
        let position = if PREDICATES {
            leading_position(&step.predicates)
        } else {
            None
        };
        // A leading constant positional predicate on a forward axis (`item[k]`) selects the
        // k-th match in document order, so only the first k matching nodes need collecting —
        // stop the axis walk there instead of materializing the whole axis. Reverse axes number
        // from the end, so this shortcut does not apply to them.
        if let (false, Some(k)) = (reverse, position) {
            let mut visited = 0usize;
            self.axis_any(cn, step.axis, |n| {
                visited += 1;
                if self.matches_resolved(n, rt, &step.test, step.axis) {
                    out.push(n.handle());
                }
                out.len() - base >= k
            });
            self.charge_visits(visited)?;
        } else if self.try_descendant_name_index(
            slice::from_ref(&cn.handle()),
            step.axis,
            rt,
            out,
        )? {
            // `try_descendant_name_index` charges every inspected candidate (matching or not).
        } else {
            let mut visited = 0usize;
            self.visit_axis(cn, step.axis, |n| {
                visited += 1;
                if self.matches_resolved(n, rt, &step.test, step.axis) {
                    out.push(n.handle());
                }
            });
            self.charge_visits(visited)?;
        }
        if PREDICATES {
            for pred in &step.predicates {
                self.apply_predicate(out, base, pred, reverse, locals)?;
            }
        }
        Ok(())
    }

    /// Filter `list[base..]` down to the nodes satisfying `pred`, in place.
    ///
    /// A predicate's `position()` is the node's index in the filtered tail.
    /// Moving surviving nodes behind a write cursor is safe because positions come from the read index.
    /// Writes never overtake that index.
    /// An error leaves `list` partly compacted. Callers cannot observe this because they propagate the error and drop the list.
    fn apply_predicate(
        &self,
        list: &mut Vec<NodeHandle>,
        base: usize,
        pred: &Expr,
        _reverse: bool,
        locals: Option<&Local<'_>>,
    ) -> Result<()> {
        let size = list.len() - base;
        // One predicate evaluation per node, so the list length is the cost this filter imposes
        // before any nested path inside `pred` charges its own traversal.
        self.charge_visits(size)?;
        let mut kept = base;
        let mut resolved = [const { None }; LAZY_EXISTS_STEPS];
        for i in 0..size {
            let n = list[base + i];
            let pos = i + 1;
            let ctx = DynCtx {
                node: n,
                position: pos,
                size,
                locals,
            };
            let keep = self.predicate_matches(pred, &ctx, &mut resolved)?;
            if keep {
                list[kept] = n;
                kept += 1;
            }
        }
        list.truncate(kept);
        Ok(())
    }

    /// The nodes of `nodes` that satisfy `pred`, in their order in `nodes`.
    ///
    /// A predicate's `position()` is the node's index in `nodes`, and `last()` is its length.
    fn filter_borrowed(
        &self,
        nodes: &[NodeHandle],
        pred: &Expr,
        locals: Option<&Local<'_>>,
    ) -> Result<Vec<NodeHandle>> {
        let size = nodes.len();
        self.charge_visits(size)?;
        let mut kept = Vec::new();
        let mut resolved = [const { None }; LAZY_EXISTS_STEPS];
        for (i, &n) in nodes.iter().enumerate() {
            let pos = i + 1;
            let ctx = DynCtx {
                node: n,
                position: pos,
                size,
                locals,
            };
            let keep = self.predicate_matches(pred, &ctx, &mut resolved)?;
            if keep {
                kept.push(n);
            }
        }
        Ok(kept)
    }

    fn predicate_matches(
        &self,
        pred: &Expr,
        ctx: &DynCtx,
        resolved: &mut [Option<ResolvedTest>],
    ) -> Result<bool> {
        match pred {
            Expr::Path { absolute, steps } => {
                let _depth = self.budget.materialization.enter_scoped_evaluation()?;
                self.eval_path_exists(*absolute, steps, ctx, resolved)
            }
            Expr::Union(..) => self.eval_boolean(pred, ctx),
            _ => Ok(match self.eval(pred, ctx)? {
                Value::Num(k) => k == ctx.position as f64,
                other => other.to_boolean(),
            }),
        }
    }

    /// Evaluate `expr` in boolean context, preserving boolean `and`/`or` short-circuiting.
    ///
    /// The walk uses an explicit stack for the left branch of an `and`/`or` chain.
    /// The parser builds these chains iteratively, so their AST depth equals the operator count.
    pub(crate) fn eval_boolean(&self, expr: &Expr, ctx: &DynCtx) -> Result<bool> {
        let _depth = self.budget.materialization.enter_scoped_evaluation()?;
        let mut spine: Vec<(BinOp, &Expr)> = Vec::new();
        let mut cur = expr;
        loop {
            // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "A non-boolean expression ends the boolean spine scan.")]
            match cur {
                Expr::Binary(op @ (BinOp::Or | BinOp::And), a, b) => {
                    spine.push((*op, b));
                    // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "The boolean walk must consume its left spine.")]
                    cur = a;
                }
                Expr::Filter {
                    primary,
                    predicates,
                    steps,
                } if predicates.is_empty() && steps.is_empty() => cur = primary,
                _ => break,
            }
        }
        let mut value = match cur {
            // A location-path leaf in boolean context is a pure existence test: its node-set is
            // wanted only for emptiness. `eval_exists` walks depth-first and stops at the first
            // surviving node instead of materializing the whole set (see its contract). A *union*
            // is deliberately excluded: XPath requires every operand of a union to be evaluated —
            // `boolean(/r/a | $missing)` must raise `$missing`'s error even though `/r/a` is
            // non-empty — so a union cannot short-circuit and falls through to full evaluation.
            Expr::Path { .. } => self.eval_exists(cur, ctx)?,
            _ => self.eval_read(cur, ctx)?.to_boolean(),
        };
        while let Some((op, right)) = spine.pop() {
            // Short-circuit exactly as the recursive form does: the right operand is evaluated
            // only when the accumulated left operand does not already decide the result.
            let decided = match op {
                BinOp::Or => value,
                _ => !value,
            };
            if !decided {
                value = self.eval_boolean(right, ctx)?;
            }
        }
        Ok(value)
    }

    /// Whether a location-path expression selects at least one node, computed without materializing
    /// its node-set.
    ///
    /// `to_boolean` on a node-set tests only whether a node exists. The first node found decides the result.
    /// A depth-first walk can therefore stop at the first surviving node instead of building the full set.
    /// This allocates nothing per step.
    /// This method handles only a `Path`. Unions and all other forms use full evaluation.
    /// A union's boolean value requires evaluation of every operand to preserve errors (see [`Self::eval_boolean`]).
    fn eval_exists(&self, expr: &Expr, ctx: &DynCtx) -> Result<bool> {
        match expr {
            Expr::Path { absolute, steps } => {
                let mut resolved = [const { None }; LAZY_EXISTS_STEPS];
                self.eval_path_exists(*absolute, steps, ctx, &mut resolved)
            }
            _ => Ok(self.eval(expr, ctx)?.to_boolean()),
        }
    }

    fn eval_path_exists(
        &self,
        absolute: bool,
        steps: &[Step],
        ctx: &DynCtx,
        resolved: &mut [Option<ResolvedTest>],
    ) -> Result<bool> {
        let start = if absolute {
            self.absolute_root(ctx.node)?
        } else {
            ctx.node
        };
        self.exists_from(NodeRef::new(self.doc, start), steps, resolved, ctx.locals)
    }

    /// Whether some node survives every step of `steps` starting from `start`, found depth-first.
    ///
    /// A location path's final node-set combines all chains that reach the last step from all context nodes.
    /// It is nonempty if and only if one such chain exists.
    /// This method finds that chain without storing a whole step's result.
    /// It skips `sort_dedup` because order and duplicates cannot change whether any node survives.
    ///
    /// # Soundness
    /// In a predicate, `position()` and `last()` refer to the complete node-set that the step produces from its context node.
    /// A step with predicates therefore needs its full per-context-node list before the predicate runs.
    /// Only steps without predicates stream one node at a time and stop early.
    /// Their surviving nodes are exactly their axis matches, independent of one another.
    /// Steps with predicates collect nodes through [`Self::step_nodes`], which the full evaluator also uses.
    /// Their positional semantics are therefore byte-identical.
    ///
    /// The walk resumes depth-first from each surviving node.
    /// `charge_visits` counts exactly the visited nodes.
    /// A walk that stops early does less work and charges less than a full scan, never more.
    /// The streaming path uses the same `visited` count as the collecting path.
    ///
    /// `resolved` holds the tests of the leading steps, resolved on first use and kept for every
    /// later descent. Each step recurses once, so the walk descends only as many steps as
    /// `resolved` holds. The steps past its end evaluate as a whole node-set from each node that
    /// reaches them, which keeps native stack use bounded for a path of any length.
    fn exists_from(
        &self,
        start: NodeRef<'doc, N>,
        steps: &[Step],
        resolved: &mut [Option<ResolvedTest>],
        locals: Option<&Local<'_>>,
    ) -> Result<bool> {
        let Some((step, rest)) = steps.split_first() else {
            // Every step consumed: `start` itself is a surviving node.
            return Ok(true);
        };
        let Some((slot, resolved)) = resolved.split_first_mut() else {
            return Ok(!self.walk_steps(start, steps, locals)?.is_empty());
        };
        let rt = &*slot.get_or_insert_with(|| self.resolve_step(step));
        if step.predicates.is_empty() {
            let mut visited = 0usize;
            let mut result: Result<bool> = Ok(false);
            let _ = self.walk_axis(start, step.axis, |n| {
                visited += 1;
                if !self.matches_resolved(n, rt, &step.test, step.axis) {
                    return ControlFlow::Continue(());
                }
                match self.exists_from(n, rest, resolved, locals) {
                    Ok(false) => ControlFlow::Continue(()),
                    other => {
                        result = other;
                        ControlFlow::Break(())
                    }
                }
            });
            // Charge for what was actually visited, exactly as the collecting axis walk does.
            self.charge_visits(visited)?;
            result
        } else {
            // Positional-safe fallback: materialize this step's full per-context node-set so the
            // predicates see the complete list, then recurse depth-first from each survivor.
            let list = self.step_nodes(start, step, rt, locals)?;
            for n in list {
                if self.exists_from(NodeRef::new(self.doc, n), rest, resolved, locals)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
    }

    /// Iterate `axis` from `node`, returning `true` at the first node for which `pred` holds.
    fn axis_any(
        &self,
        node: NodeRef<'doc, N>,
        axis: Axis,
        mut pred: impl FnMut(NodeRef<'doc, N>) -> bool,
    ) -> bool {
        self.walk_axis(node, axis, |n| {
            if pred(n) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .is_break()
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn axis_nodes(&self, node: NodeRef<'doc, N>, axis: Axis) -> Vec<NodeHandle> {
        match axis {
            Axis::Attribute => self.attribute_axis(node),
            // XPath 1.0 §2.2: the namespace axis is empty unless the context node is an element.
            Axis::Namespace if node.kind() == NodeKind::Element => {
                node.as_element().map_or_else(Vec::new, |element| {
                    element
                        .namespaces_in_scope()
                        .map(|namespace| namespace.as_node().handle())
                        .collect()
                })
            }
            Axis::Namespace => Vec::new(),
            // The tree axes (child/descendant/self/parent/ancestor/siblings/attribute) collect
            // through the shared axis walker.
            _ => {
                let mut v = Vec::new();
                let _ = self.walk_axis(node, axis, |n| {
                    v.push(n.handle());
                    ControlFlow::Continue(())
                });
                v
            }
        }
    }

    // ---- node tests ------------------------------------------------------

    fn matches(&self, node: NodeRef<'doc, N>, test: &NodeTest, axis: Axis) -> bool {
        let kind = node.kind();
        match test {
            NodeTest::AnyNode => true,
            NodeTest::Text => matches!(kind, NodeKind::Text | NodeKind::CData),
            NodeTest::Comment => kind == NodeKind::Comment,
            NodeTest::Pi(target) => {
                kind == NodeKind::ProcessingInstruction
                    && match target {
                        None => true,
                        Some(t) => node
                            .as_processing_instruction()
                            .is_some_and(|pi| pi.target() == &**t),
                    }
            }
            NodeTest::Name { prefix, local } => {
                let principal = match axis {
                    Axis::Attribute => NodeKind::Attribute,
                    Axis::Namespace => NodeKind::Namespace,
                    _ => NodeKind::Element,
                };
                if kind != principal {
                    return false;
                }
                if prefix.is_none() && local.is_none() {
                    return true; // '*'
                }
                if principal == NodeKind::Namespace {
                    // A namespace node's name is its prefix and it has no namespace
                    // URI, so a prefixed name test never matches.
                    if prefix.is_some() {
                        return false;
                    }
                    let node_name = node.as_namespace().map(NamespaceRef::name);
                    return local.as_ref().is_none_or(|l| node_name == Some(&**l));
                }
                let node_local = node.local_name();
                let node_ns = node.namespace_uri();
                let local_ok = match local {
                    None => true,
                    Some(l) => node_local == Some(&**l),
                };
                let ns_ok = match prefix {
                    None if principal == NodeKind::Element => match self.default_element_ns {
                        Some(uri) => node_ns == Some(uri),
                        None => node_ns.is_none(),
                    },
                    None => node_ns.is_none(),
                    Some(p) => match self.namespace_uri_for_prefix(p) {
                        Some(uri) => node_ns == Some(uri),
                        None => false,
                    },
                };
                local_ok && ns_ok
            }
        }
    }

    /// Resolve `step`'s node test, reusing an earlier evaluation's result when the context keeps one.
    #[expect(
        clippy::inline_always,
        reason = "keeps the uncached path a single branch on the per-step hot path"
    )]
    #[inline(always)]
    fn resolve_step(&self, step: &Step) -> ResolvedTest {
        if let Some(tests) = self.resolved_tests
            && matches!(step.test, NodeTest::Name { .. })
            && let Some(source) = self.doc.interner().identity()
        {
            return step
                .resolved
                .get_or_resolve(tests, source, self.doc.interner().len(), || {
                    self.resolve_test(&step.test, step.axis)
                });
        }
        self.resolve_test(&step.test, step.axis)
    }

    /// Resolve a node test against this document's interner and static namespace bindings once per step.
    /// The interner stores shared names as atoms, which are compact identifiers.
    /// Each node then needs only an atom comparison, not name resolution to a `&str` and byte comparison.
    /// Tests that need per-node string work (`processing-instruction('lit')`) or the namespace axis use [`Self::matches`] instead.
    #[inline(never)]
    fn resolve_test(&self, test: &NodeTest, axis: Axis) -> ResolvedTest {
        match test {
            NodeTest::AnyNode => ResolvedTest::Any,
            NodeTest::Text => ResolvedTest::Text,
            NodeTest::Comment => ResolvedTest::Comment,
            NodeTest::Pi(_) => ResolvedTest::Slow,
            NodeTest::Name { prefix, local } => {
                #[cfg(all(test, feature = "std"))]
                Context::record_campaign_work(
                    "step-resolution",
                    local.as_ref().map_or(0, CompactString::len),
                );
                if matches!(axis, Axis::Namespace) {
                    return ResolvedTest::Slow;
                }
                let principal = match axis {
                    Axis::Attribute => NodeKind::Attribute,
                    _ => NodeKind::Element,
                };
                #[cfg(any(feature = "xslt", feature = "schematron"))]
                if let (Some(prefix), Some(cache)) = (prefix.as_deref(), self.name_tests)
                    && let Some(mut cache) = cache.try_borrow_mut()
                {
                    let names = self.doc.interner();
                    if let Some((local_atom, namespace_atom)) =
                        cache.resolve(prefix, local.as_deref(), names, self.namespaces)
                    {
                        return ResolvedTest::Name {
                            principal,
                            local: if local.is_none() {
                                LocalTest::Wildcard
                            } else {
                                local_atom.map_or(LocalTest::Never, LocalTest::Exact)
                            },
                            ns: namespace_atom.map_or(NsTest::Never, NsTest::Uri),
                        };
                    }
                }
                #[cfg(all(test, feature = "std"))]
                Context::record_campaign_work(
                    "uncached-name-resolution",
                    local.as_ref().map_or(0, CompactString::len),
                );
                let local_test = match local {
                    None => LocalTest::Wildcard,
                    // A local name absent from the interner cannot match any node's name.
                    Some(l) => self
                        .doc
                        .interner()
                        .get(l)
                        .map_or(LocalTest::Never, LocalTest::Exact),
                };
                if
                // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Removing the early LocalTest::Never return computes only the namespace test; the returned local test remains Never and every matching/index consumer rejects it regardless of namespace. Additional work is bounded to one immutable namespace-map lookup and one interner lookup per failed step. Neither lookup allocates, invokes host code, charges a budget, or returns an error.")]
                matches!(local_test, LocalTest::Never) {
                    return ResolvedTest::Name {
                        principal,
                        local: local_test,
                        ns: NsTest::Any,
                    };
                }
                let ns = match prefix {
                    None if local.is_none() => NsTest::Any, // bare `*` matches any namespace
                    // An unprefixed element name test uses the default element namespace when one
                    // is set (XSD 1.1 xpathDefaultNamespace), else no namespace. Attribute name
                    // tests are unaffected.
                    None if principal == NodeKind::Element => match self.default_element_ns {
                        Some(uri) => self
                            .doc
                            .interner()
                            .get(uri)
                            .map_or(NsTest::Never, NsTest::Uri),
                        None => NsTest::NoNs,
                    },
                    None => NsTest::NoNs,
                    Some(p) => match self.namespace_uri_for_prefix(p) {
                        Some(uri) => self
                            .doc
                            .interner()
                            .get(uri)
                            .map_or(NsTest::Never, NsTest::Uri),
                        None => NsTest::Never,
                    },
                };
                ResolvedTest::Name {
                    principal,
                    local: local_test,
                    ns,
                }
            }
        }
    }

    fn namespace_uri_for_prefix(&self, prefix: &str) -> Option<&str> {
        if prefix == "xml" {
            Some(XML_NS_URI)
        } else {
            self.namespaces.get(prefix).map(CompactString::as_str)
        }
    }

    /// Look up a host-supplied variable `$name`.
    /// Variable names are `QName`s compared by expanded name.
    /// A prefixed reference can therefore find a binding under its `{uri}local` key even when the declaring prefix differs.
    /// Both prefixes bind the same namespace.
    fn find_variable<'v, T>(
        &'v self,
        name: &str,
        get: impl Fn(&'v V, &str) -> Option<T>,
    ) -> Result<T> {
        if let Some(found) = get(self.variables, name) {
            return Ok(found);
        }
        if let Some((prefix, local)) = name.split_once(':')
            && let Some(uri) = self.namespace_uri_for_prefix(prefix)
            && let Some(found) = get(self.variables, format_compact!("{{{uri}}}{local}").as_str())
        {
            return Ok(found);
        }
        Err(xpath_error(format!("unbound variable '${name}'")))
    }

    /// Look up a host-supplied variable and check that each of its nodes resolves in this source.
    /// A host binding skips the check when it already passed it under this source's validation stamp.
    fn lookup_validated(&self, name: &str) -> Result<&Value> {
        #[cfg(any(feature = "xslt", feature = "xsd"))]
        {
            let (value, validated) = self.find_variable(name, V::get_with_source)?;
            let stamp = self.doc.storage_validation_stamp();
            if let Some(validated) = validated
                && let Some(stamp) = stamp
                && validated.get() == Some(stamp)
            {
                return Ok(value);
            }
            value.validate_source(self.doc)?;
            if let Some(validated) = validated {
                validated.set(stamp);
            }
            Ok(value)
        }
        #[cfg(not(any(feature = "xslt", feature = "xsd")))]
        {
            let value = self.find_variable(name, V::get)?;
            value.validate_source(self.doc)?;
            Ok(value)
        }
    }

    fn lookup_variable(&self, name: &str) -> Result<Value> {
        let value = self.lookup_validated(name)?;
        self.budget.materialization.clone_value(value)
    }

    /// A variable primary's value, borrowed and checked as `eval` checks it before copying.
    fn variable_primary<'a>(
        &'a self,
        primary: &Expr,
        ctx: &'a DynCtx,
    ) -> Result<Option<&'a Value>> {
        let Expr::Var(name) = primary else {
            return Ok(None);
        };
        let _depth = self.budget.materialization.enter_scoped_evaluation()?;
        match Local::lookup(ctx.locals, name) {
            Some(value) => Ok(Some(value)),
            None => self.lookup_validated(name).map(Some),
        }
    }

    /// Start a filter from a variable's node-set, and return the predicates left to apply.
    /// `Value::Nodes` is already in document order without duplicates, so the set needs no sort.
    /// The first predicate filters the borrowed set, so only the nodes it keeps are copied and
    /// charged. A leading `[k]` or `[last()]` takes its node without evaluating the predicate for
    /// each node. The set stays borrowed only when there is no predicate.
    fn filter_variable_nodes<'n, 'p>(
        &self,
        nodes: &'n [NodeHandle],
        predicates: &'p [Expr],
        locals: Option<&Local<'_>>,
    ) -> Result<(Cow<'n, [NodeHandle]>, &'p [Expr])> {
        let Some((first, rest)) = predicates.split_first() else {
            return Ok((Cow::Borrowed(nodes), predicates));
        };
        let kept: Vec<NodeHandle> = if let Some(k) = leading_position(predicates) {
            // The visits that scanning for the k-th node would have charged.
            self.charge_visits(nodes.len())?;
            nodes.get(k - 1).copied().into_iter().collect()
        } else if is_last_call(first) {
            // Only the last node is visited, so a per-record `$all[last()]` costs the same work
            // at any set size.
            self.charge_visits(1)?;
            nodes.last().copied().into_iter().collect()
        } else {
            self.filter_borrowed(nodes, first, locals)?
        };
        self.budget
            .materialization
            .charge(kept.len() * size_of::<NodeHandle>())?;
        Ok((Cow::Owned(kept), rest))
    }

    fn eval_read<'a>(&'a self, expr: &Expr, ctx: &'a DynCtx) -> Result<Cow<'a, Value>> {
        if let Expr::Var(name) = expr {
            let _depth = self.budget.materialization.enter_scoped_evaluation()?;
            let value = match Local::lookup(ctx.locals, name) {
                Some(value) => value,
                None => self.lookup_validated(name)?,
            };
            // Borrowing removes copies, not source checks or their bounded work.
            value.visit_values(|value| match value {
                Value::Nodes(nodes) => self.charge_visits(nodes.len()),
                Value::Seq(items) => self.charge_visits(items.len()),
                Value::Str(text) => self.charge_borrowed_bytes(text.len()),
                Value::Rtf(text, root) => {
                    self.charge_visits(usize::from(root.is_some()))?;
                    self.charge_borrowed_bytes(text.len())
                }
                _ => Ok(()),
            })?;
            Ok(Cow::Borrowed(value))
        } else {
            self.eval(expr, ctx).map(Cow::Owned)
        }
    }

    fn argument_read<'a>(
        &'a self,
        args: &'a (impl FunctionArguments + ?Sized),
        index: usize,
        ctx: &'a DynCtx,
    ) -> Result<Cow<'a, Value>> {
        match args.expression(index) {
            Some(expr) => self.eval_read(expr, ctx),
            None => self.arg(args, index, ctx).map(Cow::Owned),
        }
    }

    fn matches_resolved(
        &self,
        node: NodeRef<'doc, N>,
        rt: &ResolvedTest,
        test: &NodeTest,
        axis: Axis,
    ) -> bool {
        match rt {
            ResolvedTest::Slow => self.matches(node, test, axis),
            ResolvedTest::Any => true,
            ResolvedTest::Text => {
                matches!(node.kind(), NodeKind::Text | NodeKind::CData)
            }
            ResolvedTest::Comment => node.kind() == NodeKind::Comment,
            ResolvedTest::Name {
                principal,
                local,
                ns,
            } => {
                let Some(en) = node.raw_expanded_name_of_kind(*principal) else {
                    return false;
                };
                let local_ok = match local {
                    LocalTest::Wildcard => true,
                    LocalTest::Exact(a) => en.local == *a,
                    LocalTest::Never => false,
                };
                if !local_ok {
                    return false;
                }
                match ns {
                    NsTest::Any => true,
                    NsTest::NoNs => en.namespace.is_none(),
                    NsTest::Uri(a) => en.namespace == Some(*a),
                    NsTest::Never => false,
                }
            }
        }
    }

    fn sort_dedup(&self, v: &mut Vec<NodeHandle>) {
        self.doc.storage_sort_dedup(v);
    }

    /// Normalize candidates known to have received an unsorted axis result.
    fn sort_dedup_unordered(&self, v: &mut Vec<NodeHandle>) {
        self.sort_document_order(v);
        v.dedup();
    }

    /// Sort into document order, with one batch key per node when the source provides one.
    fn sort_document_order(&self, v: &mut [NodeHandle]) {
        if !self.doc.storage_sort_document_order(v) {
            v.sort_by(|&a, &b| self.doc.document_order(a, b));
        }
    }

    // ---- functions -------------------------------------------------------

    fn eval_function(&self, name: &FuncName, args: &[Expr], ctx: &DynCtx) -> Result<Value> {
        let Some(function) = name.core() else {
            return self.eval_named_function(name, args, ctx);
        };
        self.eval_core_function(function, args, ctx)
    }

    #[cfg(feature = "xslt")]
    pub(crate) fn apply_evaluated_core_function(
        &self,
        function: CoreFn,
        values: Vec<Value>,
        ctx: &DynCtx,
    ) -> Result<Value> {
        let _depth = self.budget.materialization.enter_scoped_evaluation()?;
        self.eval_core_function(function, &EvaluatedArguments::new(values), ctx)
    }

    #[cfg(feature = "xslt")]
    pub(crate) fn apply_evaluated_range(&self, left: &Value, right: &Value) -> Result<Value> {
        let _depth = self.budget.materialization.enter_scoped_evaluation()?;
        left.validate_source(self.doc)?;
        let lo = self.number(left)?;
        right.validate_source(self.doc)?;
        self.range(lo, self.number(right)?)
    }

    fn range(&self, lo: f64, hi: f64) -> Result<Value> {
        if lo <= hi {
            let span = hi - lo;
            if !span.is_finite() || span >= MAX_RANGE_SPAN {
                return Err(Error::resource_limit(Position::START)
                    .with_context("XPath range span limit exceeded"));
            }
            let start = Float::trunc(lo);
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "the span is finite, non-negative and below MAX_RANGE_SPAN"
            )]
            let count = (Float::trunc(hi) - start) as usize;
            let len = count.saturating_add(1);
            self.charge(len)?;
            self.budget
                .materialization
                .charge(len.saturating_mul(size_of::<Value>()))?;
            let mut out = Vec::with_capacity(len);
            for i in 0..=count {
                out.push(Value::Num(start + i as f64));
            }
            Ok(Value::Seq(out))
        } else {
            Ok(Value::Seq(Vec::new()))
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive built-in function dispatch keeps every function together"
    )]
    fn eval_core_function(
        &self,
        function: CoreFn,
        args: &(impl FunctionArguments + ?Sized),
        ctx: &DynCtx,
    ) -> Result<Value> {
        if !function.accepts(args.len()) {
            return Err(arity_error(function.name(), args.len()));
        }
        let doc = self.doc;
        Ok(match function {
            CoreFn::True => Value::Bool(true),
            CoreFn::False => Value::Bool(false),
            CoreFn::Not => Value::Bool(!self.arg_boolean(args, 0, ctx)?),
            CoreFn::Boolean => Value::Bool(self.arg_boolean(args, 0, ctx)?),
            CoreFn::Position => Value::Num(ctx.position as f64),
            CoreFn::Last => Value::Num(ctx.size as f64),
            CoreFn::Count => Value::Num(self.count_arg(args, ctx)? as f64),
            CoreFn::String => {
                if args.is_empty() {
                    Value::Str(self.node_string(NodeRef::new(self.doc, ctx.node))?)
                } else {
                    Value::Str(self.string(self.arg(args, 0, ctx)?)?)
                }
            }
            CoreFn::Concat => self.fn_concat(args, ctx)?,
            CoreFn::StartsWith => self.fn_string_predicate(args, ctx, |a, b| a.starts_with(b))?,
            CoreFn::Contains => {
                self.fn_string_predicate(args, ctx, |a, b| find_str(a, b).is_some())?
            }
            CoreFn::SubstringBefore => self.fn_substring_search(args, ctx, false)?,
            CoreFn::SubstringAfter => self.fn_substring_search(args, ctx, true)?,
            CoreFn::Substring => self.fn_substring(args, ctx)?,
            CoreFn::StringLength => {
                let argument = if args.is_empty() {
                    StringArg::Value(Value::Str(
                        self.node_string(NodeRef::new(self.doc, ctx.node))?,
                    ))
                } else {
                    self.string_arg(args, 0, ctx)?
                };
                Value::Num(self.string_arg_cow(&argument)?.chars().count() as f64)
            }
            CoreFn::NormalizeSpace => {
                let argument = if args.is_empty() {
                    StringArg::Value(Value::Str(
                        self.node_string(NodeRef::new(self.doc, ctx.node))?,
                    ))
                } else {
                    self.string_arg(args, 0, ctx)?
                };
                let s = self.string_arg_cow(&argument)?;
                // XPath 1.0: whitespace is the XML `S` set only (space, tab, CR, LF) — exactly the
                // set `collapse_xml_whitespace` trims/collapses on.
                self.budget.materialization.charge(s.len())?;
                Value::Str(collapse_xml_whitespace(&s))
            }
            CoreFn::Translate => self.fn_translate(args, ctx)?,
            CoreFn::Number => {
                if args.is_empty() {
                    Value::Num(string_to_number(
                        self.node_cow(NodeRef::new(doc, ctx.node))?,
                    ))
                } else {
                    Value::Num(self.number(self.argument_read(args, 0, ctx)?.as_ref())?)
                }
            }
            CoreFn::Sum => {
                let argument = self.argument_read(args, 0, ctx)?;
                let total = match &*argument {
                    Value::Nodes(nodes) => sum_numbers(
                        nodes
                            .iter()
                            .map(|&n| self.node_cow(NodeRef::new(doc, n)).map(string_to_number)),
                    )?,
                    Value::Seq(items) => sum_numbers(items.iter().map(|v| self.number(v)))?,
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Nodes and sequences have separate arms; numeric, boolean, string, and RTF values convert here without fallible materialization.")]
                    other => self.number(other)?,
                };
                Value::Num(total)
            }
            CoreFn::Floor => Value::Num(Float::floor(
                self.number(self.argument_read(args, 0, ctx)?.as_ref())?,
            )),
            CoreFn::Ceiling => Value::Num(Float::ceil(
                self.number(self.argument_read(args, 0, ctx)?.as_ref())?,
            )),
            CoreFn::Round => {
                let n = self.number(self.argument_read(args, 0, ctx)?.as_ref())?;
                Value::Num(xpath_round(n))
            }
            CoreFn::LocalName => Value::Str(self.name_arg(args, ctx, NamePart::Local)?),
            CoreFn::NamespaceUri => Value::Str(self.name_arg(args, ctx, NamePart::Namespace)?),
            CoreFn::Name => Value::Str(self.name_arg(args, ctx, NamePart::Full)?),
            CoreFn::Id => self.fn_id(args, ctx)?,
            CoreFn::Lang => self.fn_lang(args, ctx)?,
            CoreFn::Exists => {
                Value::Bool(!is_empty_seq(self.argument_read(args, 0, ctx)?.as_ref()))
            }
            CoreFn::Empty => Value::Bool(is_empty_seq(self.argument_read(args, 0, ctx)?.as_ref())),
            // fn:data atomizes a sequence; for exemel's string-based value model this is a no-op on
            // atomic values and the string-value of a node-set.
            CoreFn::Data => self.fn_data(args, ctx)?,
            // `fn:in-scope-prefixes($element)` — the prefixes of the namespaces in scope on the
            // element (the zero-length string for a default-namespace binding), plus the always in
            // scope `xml` prefix (XSD 1.1 assertions; XSTS ibmData assert/assert_028).
            CoreFn::InScopePrefixes => {
                let node = match self.arg(args, 0, ctx)? {
                    Value::Nodes(v) => v.into_iter().next().unwrap_or(ctx.node),
                    _ => ctx.node,
                };
                self.in_scope_prefixes(NodeRef::new(self.doc, node))?
            }
            CoreFn::EndsWith => self.fn_string_predicate(args, ctx, |a, b| a.ends_with(b))?,
            CoreFn::UpperCase => self.fn_upper_case(args, ctx)?,
            CoreFn::LowerCase => self.fn_lower_case(args, ctx)?,
            CoreFn::Abs => Value::Num(
                self.number(self.argument_read(args, 0, ctx)?.as_ref())?
                    .abs(),
            ),
            // Aggregates over a sequence of numbers (empty sequence → empty for avg/min/max).
            CoreFn::Avg => {
                let mut total = 0.0;
                let count = self.visit_numbers(args, ctx, |number| total += number)?;
                if count == 0 {
                    Value::Seq(Vec::new())
                } else {
                    Value::Num(total / count as f64)
                }
            }
            CoreFn::Min => {
                let mut minimum = f64::INFINITY;
                if self.visit_numbers(args, ctx, |number| minimum = nan_min(minimum, number))? == 0
                {
                    Value::Seq(Vec::new())
                } else {
                    Value::Num(minimum)
                }
            }
            CoreFn::Max => {
                let mut maximum = f64::NEG_INFINITY;
                if self.visit_numbers(args, ctx, |number| maximum = nan_max(maximum, number))? == 0
                {
                    Value::Seq(Vec::new())
                } else {
                    Value::Num(maximum)
                }
            }
            // fn:distinct-values — de-duplicate a sequence by string value (order-preserving).
            CoreFn::DistinctValues => self.fn_distinct_values(args, ctx)?,
            CoreFn::StringJoin => self.fn_string_join(args, ctx)?,
            // fn:current-date/current-dateTime/current-time — the dynamic context's current
            // date/time is implementation-defined. In a no_std engine there is no clock, so a fixed
            // present-day sentinel is used: consistent within an execution (as the spec requires)
            // and chosen to sit after the "past" literal dates and before the "future" ones that XSD
            // assertion test data uses to probe `$value lt current-date()` / `current-date() le @d`.
            CoreFn::CurrentDate => {
                Value::Str(self.budget.materialization.copy_string("2026-01-01")?)
            }
            CoreFn::CurrentDateTime => Value::Str(
                self.budget
                    .materialization
                    .copy_string("2026-01-01T12:00:00")?,
            ),
            CoreFn::CurrentTime => Value::Str(self.budget.materialization.copy_string("12:00:00")?),
        })
    }

    /// `fn:in-scope-prefixes` returns the in-scope namespace prefixes of `node` as a sequence of strings
    /// (the zero-length string for a default-namespace binding), plus the always in-scope `xml`.
    fn in_scope_prefixes(&self, node: NodeRef<'doc, N>) -> Result<Value> {
        let mut out = vec![Value::Str(self.budget.materialization.copy_string("xml")?)];
        for (prefix, _uri) in node
            .as_element()
            .into_iter()
            .flat_map(crate::dom::ElementRef::namespaces_in_scope)
            .filter_map(|namespace| namespace.as_node().raw_namespace_binding())
        {
            let name = prefix.map_or("", |a| self.doc.interner().resolve(a));
            if name == "xml" {
                continue;
            }
            let p = self.budget.materialization.copy_string(name)?;
            out.push(Value::Str(p));
        }
        Ok(Value::Seq(out))
    }

    /// `fn:concat` joins the string-values of all its arguments.
    fn fn_concat(&self, args: &(impl FunctionArguments + ?Sized), ctx: &DynCtx) -> Result<Value> {
        let literal = |index|
            // #[gamma::skip(match_arm.never_matches, tag = "equivalent", reason = "Making the literal probe decline uses the generic concat loop, whose string_arg still borrows literal text while charging its length; push_str charges that same length again. This is the fast path's identical per-literal two-charge order, including incremental charge_repeated failure replay. Concatenation order/text are unchanged. String growth is amortized linear in the same total byte count, with capacity bounded by twice that total plus the fixed minimum allocation, rather than one exact-size allocation.")]
            match args.expression(index) {
            Some(Expr::Literal(text)) =>
                // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Declining the literal probe uses the generic concat loop. For each literal that loop charges its string length and then the same appended length, matching charge_repeated(length, 2), including its ordered failed-charge replay. Text/order and linear bounded String growth are unchanged.")]
                Some(text.as_str()),
            _ => None,
        };
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The generic concat loop charges literal string length followed by appended length, exactly the fast path's charge_repeated(length, 2) with ordered failure replay. Both append every argument in order; only bounded linear String capacity growth replaces one exact reservation.")]
        (
            // #[gamma::skip(range.exclusive_to_inclusive, tag = "equivalent", reason = "The additional missing index makes this literal-only probe decline. The generic concat path performs the identical per-literal two-charge sequence (including failed-charge remainder), concatenates the same ordered arguments and differs only in linear String growth.")]
            0..args.len()
        )
            .all(|index| literal(index).is_some())
        {
            let mut length =
                // #[gamma::skip(literal.int_increment, tag="equivalent", reason="This counter is only a String capacity hint. Literal charges bound its sum before allocation, and push_str below preserves the same text.")]
                0usize;
            for text in (
                // #[gamma::skip(range.exclusive_to_inclusive, tag="equivalent", reason="The extra out-of-range index maps to None in literal and is discarded by filter_map without evaluation or charges.")]
                0..args.len()
            )
                .filter_map(literal)
            {
                self.budget.materialization.charge_repeated(text.len(), 2)?;
                // The literals are all in memory, so their total length cannot overflow.
                // #[gamma::skip(stmt.delete_assign, tag="equivalent", reason="length is only the initial String capacity hint. push_str automatically grows to preserve all literal bytes; charges precede this hint.")]
                length = length.saturating_add(text.len());
            }
            let mut output = String::with_capacity(length);
            for text in (
                // #[gamma::skip(range.exclusive_to_inclusive, tag="equivalent", reason="The extra out-of-range index is None and filter_map discards it, preserving the same text and charges.")]
                0..args.len()
            )
                .filter_map(literal)
            {
                output.push_str(text);
            }
            return Ok(Value::Str(output));
        }
        let mut s = String::new();
        for index in
            // #[gamma::skip(range.exclusive_to_inclusive, tag = "equivalent", reason = "At the added missing argument index, string_arg returns the allocation-free empty string and string_arg_cow/push_str charge zero bytes. Every actual argument and its ordered charges remain unchanged.")]
            0..args.len()
        {
            let argument = self.string_arg(args, index, ctx)?;
            self.budget
                .materialization
                .push_str(&mut s, &self.string_arg_cow(&argument)?)?;
        }
        Ok(Value::Str(s))
    }

    /// Calls a function that is not built in: an `xs:T(...)` constructor, a date-time component
    /// function, or a host function that no registry bound.
    #[inline(never)]
    fn eval_named_function(
        &self,
        name: &str,
        args: &(impl FunctionArguments + ?Sized),
        ctx: &DynCtx,
    ) -> Result<Value> {
        // `xs:T(...)` / `xsd:T(...)` constructor functions: validate the argument's lexical form
        // and return a typed value (a cast failure is a dynamic error, failing the assertion).
        if let Some(ty) = constructor_type(name) {
            if args.len() != 1 {
                return Err(arity_error(name, args.len()));
            }
            let s = self.string(self.arg(args, 0, ctx)?)?;
            if !is_castable_to(&s, ty) {
                return Err(xpath_error(format!("{name}: value is not a valid xs:{ty}")));
            }
            self.budget.materialization.charge(s.len())?;
            return Ok(cast_to(&s, ty));
        }
        // XPath 2.0 F&O date/time component-extraction functions. The argument is a string value:
        // a node's text or the unchanged lexical form an `xs:date`/`xs:dateTime`/`xs:time`
        // constructor returns. Each parses that ISO lexical string, rolls the end-of-day form
        // `24:00:00` over to `00:00:00` of the next day, and returns the requested numeric
        // component (XSTS VC/vc002, vc007; assert tests using `year-from-date` etc.). An
        // unparseable argument yields the empty sequence.
        if let Some(comp) = dt_component_for(name) {
            if args.len() != 1 {
                return Err(arity_error(name, args.len()));
            }
            return Ok(dt_component_value(
                &self.string(self.arg(args, 0, ctx)?)?,
                comp,
            ));
        }
        self.eval_host_function(name, args, ctx)
    }

    #[inline(never)]
    fn fn_upper_case(
        &self,
        args: &(impl FunctionArguments + ?Sized),
        ctx: &DynCtx,
    ) -> Result<Value> {
        let value = self.argument_read(args, 0, ctx)?;
        let s = self.string_cow(&value)?;
        let mut output = String::new();
        for character in s.chars().flat_map(char::to_uppercase) {
            self.budget
                .materialization
                .push_char(&mut output, character)?;
        }
        Ok(Value::Str(output))
    }

    #[inline(never)]
    fn fn_lower_case(
        &self,
        args: &(impl FunctionArguments + ?Sized),
        ctx: &DynCtx,
    ) -> Result<Value> {
        let value = self.argument_read(args, 0, ctx)?;
        let s = self.string_cow(&value)?;
        self.budget
            .materialization
            .charge(s.len().saturating_mul(3))?;
        Ok(Value::Str(s.to_lowercase()))
    }

    #[inline(never)]
    fn fn_data(&self, args: &(impl FunctionArguments + ?Sized), ctx: &DynCtx) -> Result<Value> {
        Ok(match self.arg(args, 0, ctx)? {
            Value::Nodes(nodes) if nodes.len() == 1 => {
                Value::Str(self.node_string(NodeRef::new(self.doc, nodes[0]))?)
            }
            Value::Nodes(nodes) => {
                // A fallible `collect` cannot presize, so the sequence would regrow per doubling.
                let mut items = Vec::with_capacity(nodes.len());
                for &node in &nodes {
                    items.push(Value::Str(self.node_string(NodeRef::new(self.doc, node))?));
                }
                Value::Seq(items)
            }
            other => other,
        })
    }

    #[inline(never)]
    fn fn_distinct_values(
        &self,
        args: &(impl FunctionArguments + ?Sized),
        ctx: &DynCtx,
    ) -> Result<Value> {
        let items = self.arg_items(args, 0, ctx)?;
        // A set, not a linear scan of the values seen so far: `Vec::contains` made this Θ(n²).
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut distinct = Vec::new();
        for value in items {
            if seen.insert(self.budget.materialization.string_value(&value, self.doc)?) {
                distinct.push(value);
            }
        }
        Ok(Value::Seq(distinct))
    }

    #[inline(never)]
    fn fn_string_join(
        &self,
        args: &(impl FunctionArguments + ?Sized),
        ctx: &DynCtx,
    ) -> Result<Value> {
        let items = self.argument_read(args, 0, ctx)?;
        let separator = if
        // #[gamma::skip(cond.always_true, relational.gt_to_ge, tag="equivalent", reason="At the only added arity of one, missing argument1 evaluates to the same allocation-free empty string as the fallback separator. Arity validation excludes zero.")]
        args.len() >
            // #[gamma::skip(literal.int_decrement, tag="equivalent", reason="The added one-argument case reads an absent argument as an allocation-free empty string, identical to the existing empty separator fallback.")]
            1
        {
            match self.string_arg(args, 1, ctx)? {
                StringArg::Literal(text) => Cow::Borrowed(text),
                StringArg::Borrowed(value) => self.string_cow(value)?,
                StringArg::Value(value) => Cow::Owned(self.string(value)?),
            }
        } else {
            Cow::Borrowed("")
        };
        let mut joined = String::new();
        let mut first = true;
        let mut append = |part: &str| -> Result<()> {
            if !first {
                self.budget
                    .materialization
                    .push_str(&mut joined, &separator)?;
            }
            first =
                // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The selected expression is the boolean literal false. The replacement is bool::default(), which is false; neither expression performs a call or has a side effect.")]
                false;
            self.budget.materialization.push_str(&mut joined, part)
        };
        match &*items {
            Value::Nodes(nodes) => {
                for &node in nodes {
                    append(&self.node_cow(NodeRef::new(self.doc, node))?)?;
                }
            }
            Value::Seq(items) => {
                for item in items {
                    append(&self.string_cow(item)?)?;
                }
            }
            item => append(&self.string_cow(item)?)?,
        }
        Ok(Value::Str(joined))
    }

    /// Evaluate an argument to a flat list of atomic items.
    /// A node-set atomizes to its nodes' string-values. A scalar becomes a one-item list.
    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "arg_items is a private helper in this evaluator module. Its only production caller is fn_string_join, which passes literal 0 for i. Shadowing that existing zero with usize::default() therefore leaves precisely the same argument evaluation, allocations, charges, and result in every reachable call.")]
    fn arg_items(
        &self,
        args: &(impl FunctionArguments + ?Sized),
        i: usize,
        ctx: &DynCtx,
    ) -> Result<Vec<Value>> {
        let mut out = Vec::new();
        match self.arg(args, i, ctx)? {
            Value::Seq(items) => out.extend(items),
            Value::Nodes(nodes) => {
                for n in nodes {
                    out.push(Value::Str(self.node_string(NodeRef::new(self.doc, n))?));
                }
            }
            other => out.push(other),
        }
        Ok(out)
    }

    fn visit_numbers(
        &self,
        args: &(impl FunctionArguments + ?Sized),
        ctx: &DynCtx,
        mut visit: impl FnMut(f64),
    ) -> Result<usize> {
        let argument = self.argument_read(args, 0, ctx)?;
        match &*argument {
            Value::Nodes(nodes) => {
                for &node in nodes {
                    visit(string_to_number(
                        self.node_cow(NodeRef::new(self.doc, node))?,
                    ));
                }
                Ok(nodes.len())
            }
            Value::Seq(items) => {
                for item in items {
                    visit(self.number(item)?);
                }
                Ok(items.len())
            }
            value => {
                visit(
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "This arm handles values that are neither Nodes nor Seq. MaterializationBudget::number returns Num/Bool directly, or parses a borrowed Str/Rtf string; none of those branches charges or can return Err. Thus the selected ? cannot observe a failure in this arm.")]
                    self.number(value)?,
                );
                Ok(1)
            }
        }
    }

    /// Evaluate arguments before reporting an undeclared function.
    fn eval_host_function(
        &self,
        name: &str,
        args: &(impl FunctionArguments + ?Sized),
        ctx: &DynCtx,
    ) -> Result<Value> {
        for index in
            // #[gamma::skip(range.exclusive_to_inclusive, tag="equivalent", reason="The additional missing argument evaluates to an empty string without callbacks, allocation or charges; the same undeclared-function error follows.")]
            0..args.len()
        {
            self.arg(args, index, ctx)?;
        }
        Err(xpath_error(format!("undeclared host function '{name}'")))
    }

    /// The cardinality of `count`'s argument.
    ///
    /// A path whose last step has no predicates and uses the child, attribute, or self axis is
    /// counted without materializing its final node-set. Its context nodes are a normalized,
    /// duplicate-free node-set, and those axes reach each node from at most one context, so the
    /// matches are already distinct. The walk visits and charges exactly the nodes that
    /// [`Self::walk_steps`] would.
    fn count_arg(&self, args: &(impl FunctionArguments + ?Sized), ctx: &DynCtx) -> Result<usize> {
        if let Some(Expr::Path { absolute, steps }) = args.expression(0)
            && let Some((last, prefix)) = steps.split_last()
            && last.predicates.is_empty()
            && matches!(last.axis, Axis::Child | Axis::Attribute | Axis::SelfAxis)
            && !self.emits_inherited_attributes(last.axis)
        {
            let start = if *absolute {
                self.absolute_root(ctx.node)?
            } else {
                ctx.node
            };
            let rt = self.resolve_step(last);
            let mut count = 0usize;
            let mut tally = |context: NodeRef<'doc, N>| {
                let mut visited = 0usize;
                self.visit_axis(context, last.axis, |n| {
                    visited += 1;
                    if self.matches_resolved(n, &rt, &last.test, last.axis) {
                        count += 1;
                    }
                });
                self.charge_visits(visited)
            };
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "For empty prefix, walk_steps(start, []) returns exactly the single start handle without visit/materialization/work charges. Its one-element loop therefore performs precisely the same tally as the direct empty-prefix arm, preserving failures and counters. Extra memory/work are bounded to one single-node Vec with its fixed initial capacity and one loop iteration.")]
            prefix.is_empty() {
                tally(NodeRef::new(self.doc, start))?;
            } else {
                for context in self.walk_steps(NodeRef::new(self.doc, start), prefix, ctx.locals)? {
                    tally(NodeRef::new(self.doc, context))?;
                }
            }
            return Ok(count);
        }
        Ok(value_cardinality(
            self.argument_read(args, 0, ctx)?.as_ref(),
        ))
    }

    fn arg(
        &self,
        args: &(impl FunctionArguments + ?Sized),
        i: usize,
        ctx: &DynCtx,
    ) -> Result<Value> {
        args.evaluate(self, i, ctx)
    }

    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "arg_boolean is private to this evaluator module. Its only production callers are the Not and Boolean core-function arms, both passing literal 0. usize::default() is exactly zero, so the selected argument and all evaluation effects are unchanged at every reachable call.")]
    fn arg_boolean(
        &self,
        args: &(impl FunctionArguments + ?Sized),
        i: usize,
        ctx: &DynCtx,
    ) -> Result<bool> {
        args.evaluate_boolean(self, i, ctx)
    }

    /// Evaluate argument `i` ahead of its string conversion. A literal is charged exactly as
    /// evaluating it would charge, but stays borrowed from the expression instead of copied.
    fn string_arg<'e>(
        &'e self,
        args: &'e (impl FunctionArguments + ?Sized),
        i: usize,
        ctx: &'e DynCtx,
    ) -> Result<StringArg<'e>> {
        if let Some(Expr::Literal(text)) = args.expression(i) {
            self.budget.materialization.charge(text.len())?;
            Ok(StringArg::Literal(text))
        } else {
            Ok(match self.argument_read(args, i, ctx)? {
                Cow::Borrowed(value) => StringArg::Borrowed(value),
                Cow::Owned(value) => StringArg::Value(value),
            })
        }
    }

    fn string_arg_cow<'a>(&'a self, arg: &'a StringArg<'_>) -> Result<Cow<'a, str>> {
        match arg {
            StringArg::Literal(text) => Ok(Cow::Borrowed(text)),
            StringArg::Borrowed(value) => self.string_cow(value),
            StringArg::Value(value) => self.string_cow(value),
        }
    }

    fn fn_string_predicate(
        &self,
        args: &(impl FunctionArguments + ?Sized),
        ctx: &DynCtx,
        predicate: impl FnOnce(&str, &str) -> bool,
    ) -> Result<Value> {
        let a = self.string_arg(args, 0, ctx)?;
        let b = self.string_arg(args, 1, ctx)?;
        let a = self.string_arg_cow(&a)?;
        let b = self.string_arg_cow(&b)?;
        Ok(Value::Bool(predicate(a.as_ref(), b.as_ref())))
    }

    fn fn_substring_search(
        &self,
        args: &(impl FunctionArguments + ?Sized),
        ctx: &DynCtx,
        after: bool,
    ) -> Result<Value> {
        let a = self.string_arg(args, 0, ctx)?;
        let b = self.string_arg(args, 1, ctx)?;
        let a = self.string_arg_cow(&a)?;
        let b = self.string_arg_cow(&b)?;
        let Some(index) = find_str(&a, &b) else {
            return Ok(Value::Str(String::new()));
        };
        let substring = if after {
            &a[index + b.len()..]
        } else {
            &a[..index]
        };
        Ok(Value::Str(
            self.budget.materialization.copy_string(substring)?,
        ))
    }

    fn fn_substring(
        &self,
        args: &(impl FunctionArguments + ?Sized),
        ctx: &DynCtx,
    ) -> Result<Value> {
        let value = self.argument_read(args, 0, ctx)?;
        let s = self.string_cow(&value)?;
        let start = self.number(self.argument_read(args, 1, ctx)?.as_ref())?;
        let from = xpath_round(start);
        let to = if args.len() >= 3 {
            let len = self.number(self.argument_read(args, 2, ctx)?.as_ref())?;
            // Per XPath 1.0 §4.2 the start and length are rounded separately, then summed.
            Some(from + xpath_round(len))
        } else {
            None
        };

        // Character positions are 1-based, and `substring` keeps positions `p` with
        // `from <= p < to`. A NaN bound keeps nothing.
        if from.is_nan() || to.is_some_and(f64::is_nan) {
            return Ok(Value::Str(String::new()));
        }
        let start_byte = char_byte_offset(&s, positions_before(from));
        let end_byte = match to {
            Some(to) => {
                let kept = positions_before(to).saturating_sub(positions_before(from));
                start_byte + char_byte_offset(&s[start_byte..], kept)
            }
            None => s.len(),
        };
        Ok(Value::Str(
            if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "end_byte is start_byte plus an offset bounded by the remaining suffix length, or is s.len(); hence start_byte<=end_byte always. Forcing the comparison true changes only the equality case, where copy_string takes an empty slice. Its zero-sized materialization/work charges cannot fail or change counters, String::from(\"\") allocates nothing, and the same empty string is returned.")]

            // #[gamma::skip(relational.lt_to_le, tag = "equivalent", reason = "end_byte is start_byte plus an offset into s[start_byte..], or s.len(), so end_byte is never smaller than start_byte. Changing < to <= only selects copy_string on an empty slice. copy_string charges zero; charge_work(0) preserves every counter and cannot fail, then String::from(\"\") does not allocate and produces the same empty string. No user work callback is invoked by MaterializationBudget::charge_work.")]
            start_byte < end_byte {
                self.budget
                    .materialization
                    .copy_string(&s[start_byte..end_byte])?
            } else {
                String::new()
            },
        ))
    }

    fn fn_translate(
        &self,
        args: &(impl FunctionArguments + ?Sized),
        ctx: &DynCtx,
    ) -> Result<Value> {
        let s_arg = self.string_arg(args, 0, ctx)?;
        let from_arg = self.string_arg(args, 1, ctx)?;
        let to_arg = self.string_arg(args, 2, ctx)?;
        let s = self.string_arg_cow(&s_arg)?;
        let from = self.string_arg_cow(&from_arg)?;
        let to = self.string_arg_cow(&to_arg)?;
        self.budget.materialization.charge(
            from.len()
                .saturating_add(to.len())
                .saturating_mul(size_of::<char>()),
        )?;
        let table = TranslationTable::new(&from, &to);
        let mut out = String::new();
        for character in s.chars() {
            match table.get(character) {
                Translation::Replace(replacement) => self
                    .budget
                    .materialization
                    .push_char(&mut out, replacement)?,
                Translation::Delete => {}
                Translation::Keep => self.budget.materialization.push_char(&mut out, character)?,
            }
        }
        Ok(Value::Str(out))
    }

    fn name_arg(
        &self,
        args: &(impl FunctionArguments + ?Sized),
        ctx: &DynCtx,
        part: NamePart,
    ) -> Result<String> {
        let node = if args.is_empty() {
            Some(ctx.node)
        } else {
            match &*self.argument_read(args, 0, ctx)? {
                Value::Nodes(nodes) => nodes.first().copied(),
                _ => None,
            }
        };
        let Some(node) = node else {
            return Ok(String::new());
        };
        let node = NodeRef::new(self.doc, node);
        match part {
            NamePart::Local => self.budget.materialization.copy_string(
                node.local_name()
                    .or_else(|| node.namespace_node_name())
                    .or_else(|| node.pi_target())
                    .unwrap_or(""),
            ),
            NamePart::Namespace => self
                .budget
                .materialization
                .copy_string(node.namespace_uri().unwrap_or("")),
            NamePart::Full => {
                if let Some(name) = node.raw_qname() {
                    let mut text = String::new();
                    if let Some(prefix) = name.prefix {
                        self.budget
                            .materialization
                            .push_str(&mut text, self.doc.interner().resolve(prefix))?;
                        self.budget.materialization.push_char(&mut text, ':')?;
                    }
                    self.budget
                        .materialization
                        .push_str(&mut text, self.doc.interner().resolve(name.local))?;
                    Ok(text)
                } else {
                    self.budget.materialization.copy_string(
                        node.namespace_node_name()
                            .or_else(|| node.pi_target())
                            .unwrap_or(""),
                    )
                }
            }
        }
    }

    fn fn_id(&self, args: &(impl FunctionArguments + ?Sized), ctx: &DynCtx) -> Result<Value> {
        let arg = self.arg(args, 0, ctx)?;
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        let context_node = self.doc.node(ctx.node).expect("retained source position");
        // Consult the document's ID index (xml:id and declared ID attributes), scoped to the
        // document containing the context node (XPath 1.0 §4.1).
        let mut select = |text: &str| -> Result<()> {
            for token in text.split(is_xpath_space).filter(|part| !part.is_empty()) {
                self.charge_visits(1)?;
                if let Some(node) = context_node.element_by_id(token) {
                    let handle = node.as_node().handle();
                    if
                    // #[gamma::skip(cond.always_true, tag = "timeout", reason = "Skipping ID deduplication pushes duplicate handles and timed out during mutation testing.")]
                    seen.insert(handle) {
                        self.budget
                            .materialization
                            .charge(size_of::<NodeHandle>())?;
                        out.push(handle);
                    }
                }
            }
            Ok(())
        };
        match &arg {
            Value::Nodes(nodes) => {
                for &node in nodes {
                    self.charge_visits(1)?;
                    let text = self.node_cow(NodeRef::new(self.doc, node))?;
                    select(&text)?;
                }
            }
            other => {
                let text = self.string_cow(other)?;
                select(&text)?;
            }
        }
        self.sort_dedup(&mut out);
        Ok(Value::Nodes(out))
    }

    /// `XPath` `lang(string)`: true if the context node's in-scope `xml:lang`
    /// equals the argument or has it as a language prefix (case-insensitive).
    fn fn_lang(&self, args: &(impl FunctionArguments + ?Sized), ctx: &DynCtx) -> Result<Value> {
        let mut want = self.string(self.arg(args, 0, ctx)?)?;
        want.make_ascii_lowercase();
        let mut lang = None;
        for node in self
            .doc
            .node(ctx.node)
            .expect("retained source position")
            .ancestors_and_self()
        {
            if let Some(found) = self.xml_lang(node)? {
                lang = Some(found);
                break;
            }
        }
        match lang {
            Some(mut l) => {
                l.make_ascii_lowercase();
                let is_sub = l.starts_with(&want) && l.as_bytes().get(want.len()) == Some(&b'-');
                Ok(Value::Bool(l == want || is_sub))
            }
            None => Ok(Value::Bool(false)),
        }
    }

    fn xml_lang(&self, node: NodeRef<'doc, N>) -> Result<Option<String>> {
        let Some(element) = node.as_element() else {
            return Ok(None);
        };
        for attribute in element.attributes() {
            if attribute.namespace_uri() == Some(XML_NS_URI) && attribute.local_name() == "lang" {
                return self.node_string(attribute.as_node()).map(Some);
            }
        }
        Ok(None)
    }
}

fn xpath_error(context: impl Into<Box<str>>) -> Error {
    Error::malformed_tag(Position::START).with_context(context)
}

/// A date/time component extracted by the `XPath` 2.0 `*-from-date`/`*-from-dateTime`/`*-from-time`
/// functions.
#[derive(Clone, Copy)]
enum DtComponent {
    Year,
    Month,
    Day,
    Hours,
    Minutes,
    Seconds,
}

/// Map an `XPath` 2.0 component-extraction function name to the component it selects (`None` for any
/// other function name).
fn dt_component_for(name: &str) -> Option<DtComponent> {
    Some(match name {
        "year-from-date" | "year-from-dateTime" => DtComponent::Year,
        "month-from-date" | "month-from-dateTime" => DtComponent::Month,
        "day-from-date" | "day-from-dateTime" => DtComponent::Day,
        "hours-from-time" | "hours-from-dateTime" => DtComponent::Hours,
        "minutes-from-time" | "minutes-from-dateTime" => DtComponent::Minutes,
        "seconds-from-time" | "seconds-from-dateTime" => DtComponent::Seconds,
        _ => return None,
    })
}

/// Strip a trailing XSD timezone (`Z`, or `±HH:MM`) from a date/time lexical string.
fn strip_timezone(s: &str) -> &str {
    if let Some(p) = s.strip_suffix('Z') {
        return p;
    }
    let b = s.as_bytes();
    if s.len() >= 6 {
        let sign = b[s.len() - 6];
        if (sign == b'+' || sign == b'-') && b[s.len() - 3] == b':' {
            return &s[..s.len() - 6];
        }
    }
    s
}

/// Extract a numeric component from an XSD date/`dateTime`/time lexical form as an `XPath` value.
/// Input that cannot be parsed yields the empty sequence (`Value::Seq(vec![])`).
fn dt_component_value(s: &str, comp: DtComponent) -> Value {
    match dt_component(s.trim(), comp) {
        Some(n) => Value::Num(n),
        None => Value::Seq(Vec::new()),
    }
}

fn dt_component(s: &str, comp: DtComponent) -> Option<f64> {
    let s = strip_timezone(s);
    let (date, time) = if let Some((d, t)) = s.split_once('T') {
        (Some(d), Some(t))
    } else if s.contains(':') {
        (None, Some(s))
    } else {
        (Some(s), None)
    };
    let date_parts = || {
        let date = date?;
        let neg = date.starts_with('-');
        let body = if neg { &date[1..] } else { date };
        let mut parts = body.split('-');
        Some((
            neg,
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "A newly created str::split iterator always yields its first part, including for an empty string.")]
            parts.next()?,
            parts.next()?,
            parts.next()?,
        ))
    };
    let time_parts = || {
        let mut parts = time?.split(':');
        Some((
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "A newly created str::split iterator always yields its first part, including for an empty string.")]
            parts.next()?,
            parts.next()?,
            parts.next()?,
        ))
    };
    if time.is_some_and(is_end_of_day) {
        if matches!(
            comp,
            DtComponent::Hours | DtComponent::Minutes | DtComponent::Seconds
        ) {
            return Some(0.0);
        }
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "For date-less time input, date_parts immediately returns None; the later date-component branches return that same None, while time components already returned zero.")]
        if date.is_some() {
            let (neg, year, month, day) = date_parts()?;
            let year: f64 = year.parse().ok()?;
            let (year, month, day) = next_day(
                if neg { -year } else { year },
                month.parse().ok()?,
                day.parse().ok()?,
            )?;
            return Some(match comp {
                DtComponent::Year => year,
                DtComponent::Month => month.into(),
                _ => day.into(),
            });
        }
    }
    match comp {
        DtComponent::Year => {
            let (neg, year, _, _) = date_parts()?;
            let y: f64 = year.parse().ok()?;
            Some(if neg { -y } else { y })
        }
        DtComponent::Month => date_parts()?.2.parse().ok(),
        DtComponent::Day => date_parts()?.3.parse().ok(),
        DtComponent::Hours => time_parts()?.0.parse().ok(),
        DtComponent::Minutes => time_parts()?.1.parse().ok(),
        DtComponent::Seconds => time_parts()?.2.parse().ok(),
    }
}

/// Whether a time lexical form without its timezone is the end-of-day form `24:00:00`.
fn is_end_of_day(time: &str) -> bool {
    let mut parts = time.split(':');
    parts.next() == Some("24")
        && parts.next() == Some("00")
        && parts
            .next()
            .is_some_and(|seconds| seconds.starts_with("00") && seconds.parse::<f64>() == Ok(0.0))
        && parts.next().is_none()
}

/// The calendar day after `year-month-day` in the proleptic Gregorian calendar of XSD 1.1, where
/// year 0 exists. `None` for a month or day outside the calendar.
fn next_day(year: f64, month: u8, day: u8) -> Option<(f64, u8, u8)> {
    let leap = year %
        // #[gamma::skip(literal.float_negate, tag = "equivalent", reason = "Changing the divisor's sign does not change floating remainder.")]
        4.0
        == 0.0
        && (year %
            // #[gamma::skip(literal.float_negate, tag = "equivalent", reason = "Changing the divisor's sign does not change floating remainder.")]
            100.0
            != 0.0
            || year %
                // #[gamma::skip(literal.float_negate, tag = "equivalent", reason = "Changing the divisor's sign does not change floating remainder.")]
                400.0
                == 0.0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    Some(match day {
        0 => return None,
        day if day < days => (year, month, day + 1),
        day if day == days && month == 12 => (year + 1.0, 1, 1),
        day if day == days => (year, month + 1, 1),
        _ => return None,
    })
}

/// The F&O `fn:sum` of numbers: the zero of an empty input is positive.
fn sum_numbers(numbers: impl Iterator<Item = Result<f64>>) -> Result<f64> {
    let mut total = None;
    for number in numbers {
        let number = number?;
        total = Some(total.map_or(number, |total: f64| total + number));
    }
    Ok(total.unwrap_or(0.0))
}

/// The F&O `fn:min` accumulator, where any NaN makes the result NaN.
fn nan_min(minimum: f64, number: f64) -> f64 {
    if minimum.is_nan() || number.is_nan() {
        f64::NAN
    } else {
        minimum.min(number)
    }
}

/// The F&O `fn:max` accumulator, where any NaN makes the result NaN.
fn nan_max(maximum: f64, number: f64) -> f64 {
    if maximum.is_nan() || number.is_nan() {
        f64::NAN
    } else {
        maximum.max(number)
    }
}

/// Maximum number of screened blocks that may fail verification before [`find_str`] switches to
/// linear-time [`str::find`] for the remainder of the haystack.
const MAX_SCREENED_FALSE_POSITIVE_BLOCKS: usize = 8;

/// The byte offset of the first `needle` in `haystack`, like [`str::find`].
/// UTF-8 is self-synchronizing, so a byte match of valid UTF-8 always starts on a character boundary.
///
/// Each block of 64 candidate starts is screened at once by comparing the bytes where the needle's
/// first and last bytes would land. Only a block with a hit is verified start by start. Unlike a
/// frequency-ranked rare-byte prefilter, the screen stays selective on repetitive non-ASCII text.
/// Verifying a block costs at most `64 * needle.len()` byte comparisons, so a needle longer than
/// [`SCREENED_NEEDLE_MAX`] — or a haystack that triggers repeated false-positive block hits — uses
/// the linear-time [`str::find`] instead.
fn find_str(haystack_str: &str, needle_str: &str) -> Option<usize> {
    if
    // #[gamma::skip(relational.gt_to_ge, cond.always_true, tag = "equivalent", reason = "Both substring searches return identical byte offsets; using the linear search for one extra length or all lengths changes no logical charge.")]
    // #[gamma::skip(relational.gt_to_lt, cond.always_false, cond.negate, tag = "timeout", reason = "Forcing the screened search on arbitrarily long needles removes the linear-time safeguard and permits quadratic repeated-prefix scans.")]
    needle_str.len() > SCREENED_NEEDLE_MAX {
        return haystack_str.find(needle_str);
    }
    let (haystack, needle) = (haystack_str.as_bytes(), needle_str.as_bytes());
    let (Some(&first), Some(&last)) = (needle.first(), needle.last()) else {
        return Some(0);
    };
    let last_offset = needle.len() - 1;
    let starts = haystack.len().checked_sub(last_offset)?;
    let heads = &haystack[..starts];
    let tails = &haystack[last_offset..];
    let matches_at = |start: usize| {
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "The remaining full byte-slice equality in matches_at implies both matching endpoint bytes. Relaxing either/both endpoint prechecks cannot admit a nonmatching substring; it only performs an extra complete comparison.")]
        (
            // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "The remaining full byte-slice equality in matches_at implies both matching endpoint bytes. Relaxing either/both endpoint prechecks cannot admit a nonmatching substring; it only performs an extra complete comparison.")]
            // #[gamma::skip(logical.and_to_or, tag = "equivalent", reason = "The remaining full byte-slice equality in matches_at implies both matching endpoint bytes. Relaxing either/both endpoint prechecks cannot admit a nonmatching substring; it only performs an extra complete comparison.")]
            // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "The remaining full byte-slice equality in matches_at implies both matching endpoint bytes. Relaxing either/both endpoint prechecks cannot admit a nonmatching substring; it only performs an extra complete comparison.")]
            heads[start] == first && tails[start] == last
        ) && haystack[start..][..needle.len()] == *needle
    };
    let head_blocks = heads.as_chunks::<SCREEN_BLOCK>().0;
    let tail_blocks = tails.as_chunks::<SCREEN_BLOCK>().0;
    let mut block = 0;
    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Starting false_positives at 1 only hands off to str::find one screened block earlier; find_str is pure/unmetered and returns the identical first match.")]
    let mut false_positives = 0usize;
    while let Some(skipped) =
        first_screened_block(&head_blocks[block..], &tail_blocks[block..], first, last)
    {
        let offset = (block + skipped) * SCREEN_BLOCK;
        if let Some(found) = (offset..offset + SCREEN_BLOCK).find(|&start| matches_at(start)) {
            return Some(found);
        }
        // #[gamma::skip(stmt.delete_assign, literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "Changing the false-positive counter only shifts when find_str hands off to str::find on the remaining suffix; find_str is pure/unmetered and returns the identical first match.")]
        false_positives += 1;
        if
        // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, relational.ge_to_gt, relational.ge_to_le, tag = "equivalent", reason = "Handing off to str::find earlier, later, or never produces the identical first match because every earlier block was screened or searched without a match and find_str is unmetered.")]
        false_positives >= MAX_SCREENED_FALSE_POSITIVE_BLOCKS {
            // #[gamma::skip(arith.add_to_sub, tag = "equivalent", reason = "MAX_SCREENED_FALSE_POSITIVE_BLOCKS is 8 >= 2 so offset >= 7 * SCREEN_BLOCK cannot underflow, and earlier blocks were already verified to contain no match.")]
            let mut tail_start = offset + SCREEN_BLOCK;
            while
            // #[gamma::skip(logical.and_remove_left, relational.lt_to_le, tag = "equivalent", reason = "tail_start <= haystack_str.len() and str::is_char_boundary(len) is always true, so the loop always stops at or before haystack_str.len().")]
            tail_start < haystack_str.len() && !haystack_str.is_char_boundary(tail_start) {
                // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "Failing to advance tail_start to the next UTF-8 character boundary loops indefinitely.")]
                // #[gamma::skip(assign.add_to_sub, tag = "equivalent", reason = "Stepping backward lands on the start of the straddling UTF-8 character inside the already-verified non-matching block, so str::find returns the identical first match.")]
                tail_start += 1;
            }
            return haystack_str[tail_start..]
                .find(needle_str)
                .map(|pos| tail_start + pos);
        }
        // #[gamma::skip(assign.add_to_mul, stmt.delete_assign, arith.add_to_mul, literal.int_decrement, tag = "timeout", reason = "The screened substring search must advance by at least one block.")]
        block += skipped + 1;
    }
    (
        // #[gamma::skip(arith.mul_to_div, tag = "equivalent", reason = "The changed tail-search start moves backward into earlier full blocks. Each earlier block was either screened out by necessary endpoint checks or fully searched without a match; otherwise find_str already returned. Rechecking those starts cannot change the first match and is unmetered.")]
        head_blocks.len() * SCREEN_BLOCK..starts
    )
        .find(|&start| matches_at(start))
}

/// The number of 1-based character positions below `bound`, which is `max(0, ceil(bound - 1))`.
/// An infinite bound saturates.
fn positions_before(bound: f64) -> usize {
    let count = -Float::floor(1.0 - bound);
    if
    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "The alternate branch casts the integral count to usize. Every value excluded by count > 0 (negative, signed zero, or NaN) casts saturatingly to zero, exactly the existing else result; positive values and positive infinity are unchanged.")]

    // #[gamma::skip(relational.gt_to_ge, tag = "equivalent", reason = "The alternate branch casts the integral count to usize. Every value excluded by count > 0 (negative, signed zero, or NaN) casts saturatingly to zero, exactly the existing else result; positive values and positive infinity are unchanged.")]
    count > 0.0 {
        // `as` saturates, so an infinite or huge bound counts every character.
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "the count is positive and integral, and saturation selects every character"
        )]
        let count = count as usize;
        count
    } else {
        0
    }
}

/// The byte offset of the character at 0-based `index` in `s`, or `s.len()` past the last one.
/// Whole blocks of bytes are skipped by counting their character starts, which are the bytes that
/// are not UTF-8 continuation bytes.
fn char_byte_offset(s: &str, index: usize) -> usize {
    #[cfg(all(test, feature = "std"))]
    Context::record_campaign_work("substring-offset", s.len());
    let bytes = s.as_bytes();
    let is_char_start = |byte: u8| byte & 0xC0 != 0x80;
    let mut remaining = index;
    let mut offset = 0;
    for block in bytes.as_chunks::<SCREEN_BLOCK>().0 {
        let starts = usize::from(
            block
                .iter()
                .fold(0u8, |count, &byte| count + u8::from(is_char_start(byte))),
        );
        if
        // #[gamma::skip(relational.gt_to_ge, cond.always_true, tag = "equivalent", reason = "Stopping block counting earlier leaves the same character rank for the exact scalar scan of the remaining bytes.")]
        starts > remaining {
            break;
        }
        remaining -= starts;
        offset += SCREEN_BLOCK;
    }
    bytes[offset..]
        .iter()
        .enumerate()
        .filter(|&(_, &byte)| is_char_start(byte))
        .nth(remaining)
        .map_or(bytes.len(), |(at, _)| offset + at)
}

/// The longest needle that [`find_str`] screens by blocks.
const SCREENED_NEEDLE_MAX: usize = 32;

/// The number of candidate starts that [`find_str`] screens at once.
const SCREEN_BLOCK: usize = 64;

/// The index of the first block where some start has `first` at its head and `last` at its tail.
/// The loop holds no call, so the compiler keeps the screen in vector registers.
#[expect(
    clippy::needless_bitwise_bool,
    reason = "short-circuiting operators become branches that stop a block of bytes from vectorizing"
)]
fn first_screened_block(
    heads: &[[u8; SCREEN_BLOCK]],
    tails: &[[u8; SCREEN_BLOCK]],
    first: u8,
    last: u8,
) -> Option<usize> {
    heads.iter().zip(tails).position(|(head, tail)| {
        head.iter().zip(tail).fold(
            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "This only admits additional candidate blocks to find_str. Every admitted start still passes matches_at full-slice equality, and skipped blocks could not contain a full match. Candidate screening carries no work/materialization charge, so only CPU work changes.")]
            false,
            |hit, (&h, &t)| {
                hit | (
                    // #[gamma::skip(bitwise.and_to_or, tag = "equivalent", reason = "This only admits additional candidate blocks to find_str. Every admitted start still passes matches_at full-slice equality, and skipped blocks could not contain a full match. Candidate screening carries no work/materialization charge, so only CPU work changes.")]
                    (h == first) & (t == last)
                )
            },
        )
    })
}

/// The widest code-point span of a `translate` mapping stored as a directly indexed table.
const DENSE_TRANSLATION_SPAN: u32 = 1024;

/// What `translate` does with one input character.
#[derive(Clone, Copy)]
enum Translation {
    /// The character is not in `from`, so it is copied unchanged.
    Keep,
    /// The character is in `from` and has a replacement in `to`.
    Replace(char),
    /// The character is in `from` past the end of `to`, so it is removed.
    Delete,
}

/// The `translate` mapping of each `from` character. The first occurrence of a repeated `from`
/// character wins.
enum TranslationTable {
    /// Indexed by code-point offset from `low`, for a `from` string over a narrow span.
    Dense { low: u32, entries: Vec<Translation> },
    /// Sorted by character, for a `from` string spread over distant code points.
    Sparse(Vec<(char, Translation)>),
}

impl TranslationTable {
    fn new(from: &str, to: &str) -> Self {
        let mut replacements = to.chars();
        let pairs = from.chars().map(move |character| {
            let translation = replacements
                .next()
                .map_or(Translation::Delete, Translation::Replace);
            (character, translation)
        });
        let (low, high) = from.chars().fold(
            (
                u32::MAX,
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Raising initial high from zero to one affects only nonempty from strings containing exclusively U+0000. Their dense table gains exactly one Translation::Keep slot for U+0001, which previously also fell outside the table and returned Keep. Other characters/from inputs, replacements, duplicates, deletes and sparse admission are unchanged. Extra memory and initialization are bounded to one fixed-size Translation entry.")]
                0,
            ),
            |(low, high), character| {
                (
                    low.min(u32::from(character)),
                    high.max(
                        // #[gamma::skip(expr.increment, tag="equivalent", reason="A Rust char is at most0x10ffff. Adding one only extends the dense table by one unused Keep entry; sparse lookup ignores these bounds.")]
                        u32::from(character),
                    ),
                )
            },
        );
        let span = (high +
            // #[gamma::skip(literal.int_increment, tag="equivalent", reason="An extra table slot starts as Keep and is never assigned unless its character is actually in from. Sparse lookup ignores span.")]
            1)
        .saturating_sub(low);
        if
        // #[gamma::skip(cond.always_true, cond.always_false, cond.negate, relational.le_to_ge, relational.le_to_lt, tag="equivalent", reason="Dense and stable-sorted sparse tables implement the same first-occurrence translation, deletion and Keep fallback. This threshold only chooses the representation; valid char bounds cap the dense span to0x110000 entries.")]
        span <= DENSE_TRANSLATION_SPAN {
            let mut entries = vec![Translation::Keep; span as usize];
            for (character, translation) in pairs {
                if let Some(entry @ Translation::Keep) =
                    entries.get_mut((u32::from(character) - low) as usize)
                {
                    *entry = translation;
                }
            }
            Self::Dense { low, entries }
        } else {
            let mut entries: Vec<_> = pairs.collect();
            entries.sort_by_key(|&(character, _)| character);
            entries.dedup_by_key(|&mut (character, _)| character);
            Self::Sparse(entries)
        }
    }

    fn get(&self, character: char) -> Translation {
        match self {
            Self::Dense { low, entries } => entries
                .get(u32::from(character).wrapping_sub(*low) as usize)
                .copied()
                .unwrap_or(Translation::Keep),
            Self::Sparse(entries) => entries
                .binary_search_by_key(&character, |&(key, _)| key)
                .map_or(Translation::Keep, |index| entries[index].1),
        }
    }
}

/// Rejects a call to a built-in function with an argument count it does not accept.
#[cfg(any(feature = "xslt", all(test, feature = "readwrite-dom")))]
pub(in crate::xpath) fn validate_core_arity(function: Option<CoreFn>, argc: usize) -> Result<()> {
    match function {
        Some(function) if !function.accepts(argc) => Err(arity_error(function.name(), argc)),
        _ => Ok(()),
    }
}

#[cold]
#[inline(never)]
fn arity_error(name: &str, argc: usize) -> Error {
    xpath_error(format!(
        "wrong number of arguments for function '{name}': got {argc}"
    ))
}

fn as_nodes(v: &Value) -> Option<&Vec<NodeHandle>> {
    match v {
        Value::Nodes(n) => Some(n),
        _ => None,
    }
}

/// Whether a value is the empty sequence (an empty `Seq` or empty node-set).
fn is_empty_seq(v: &Value) -> bool {
    match v {
        Value::Seq(items) => items.is_empty(),
        Value::Nodes(nodes) => nodes.is_empty(),
        _ => false,
    }
}

/// The `XPath` 2.0 cardinality (item count) of a value.
/// This is a node-set's node count or a sequence's item count.
/// The empty sequence has count `0`. A single atomic value has count `1`.
fn value_cardinality(v: &Value) -> usize {
    match v {
        Value::Nodes(n) => n.len(),
        Value::Seq(items) => items.len(),
        _ => 1,
    }
}

fn unwrap_single_value(value: &Value) -> &Value {
    let mut current = value;
    while let Value::Seq(items) = current {
        if let [only] = items.as_slice() {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Failing to unwrap the singleton sequence item loops indefinitely.")]
            current = only;
        } else {
            // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "timeout", reason = "Failing to break out of non-singleton sequence unwrapping loops indefinitely.")]
            break;
        }
    }
    current
}

fn canonical_f64_bits(value: f64) -> u64 {
    if value == 0.0 {
        0.0_f64.to_bits()
    } else {
        value.to_bits()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl CmpOp {
    const fn matches(self, ordering: Ordering) -> bool {
        match self {
            Self::Eq => ordering.is_eq(),
            Self::Ne => ordering.is_ne(),
            Self::Lt => ordering.is_lt(),
            Self::Le => ordering.is_le(),
            Self::Gt => ordering.is_gt(),
            Self::Ge => ordering.is_ge(),
        }
    }

    fn eval_f64(self, a: f64, b: f64) -> bool {
        match self {
            Self::Eq => a == b,
            Self::Ne => a != b,
            Self::Lt => a < b,
            Self::Le => a <= b,
            Self::Gt => a > b,
            Self::Ge => a >= b,
        }
    }

    const fn to_general(self) -> BinOp {
        match self {
            Self::Eq => BinOp::Eq,
            Self::Ne => BinOp::Ne,
            Self::Lt => BinOp::Lt,
            Self::Le => BinOp::Le,
            Self::Gt => BinOp::Gt,
            Self::Ge => BinOp::Ge,
        }
    }
}

fn compare_numeric_extrema(
    op: CmpOp,
    la: impl Iterator<Item = f64>,
    lb: impl Iterator<Item = f64>,
) -> bool {
    let mut extremum_a: Option<f64> = None;
    for x in la {
        if !x.is_nan() {
            extremum_a = Some(match extremum_a {
                None => x,
                Some(cur) if matches!(op, CmpOp::Lt | CmpOp::Le) => cur.min(x),
                Some(cur) => cur.max(x),
            });
        }
    }
    let Some(ea) = extremum_a else {
        return false;
    };
    for y in lb {
        if
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "compare_numeric_extrema is only called for ordered ops (<, <=, >, >=), for which IEEE-754 op.eval_f64(ea, NaN) is already false.")]
        !y.is_nan() && op.eval_f64(ea, y) {
            return true;
        }
    }
    false
}

fn cmp_general_op(op: BinOp, ordering: Ordering) -> bool {
    match op {
        BinOp::Eq => ordering.is_eq(),
        BinOp::Ne => ordering.is_ne(),
        BinOp::Lt => ordering.is_lt(),
        BinOp::Le => ordering.is_le(),
        BinOp::Gt => ordering.is_gt(),
        _ => ordering.is_ge(),
    }
}

/// The atomized string items of a value (a node-set's per-node string-values, a sequence's items,
/// or a single scalar).
fn value_items(
    v: &Value,
    doc: &(impl Navigator + ?Sized),
    budget: &MaterializationBudget,
) -> Result<Vec<String>> {
    match v {
        Value::Nodes(nodes) => nodes
            .iter()
            .map(|&n| budget.node_string(crate::dom::NodeRef::new(doc, n)))
            .collect(),
        Value::Seq(items) => items
            .iter()
            .map(|it| budget.string_value(it, doc))
            .collect(),
        other => Ok(vec![budget.string_value(other, doc)?]),
    }
}

/// Remove wrappers around an `instance of` operand that do not change its type.
/// This reaches the node-producing or `$value` subexpression whose PSVI type decides the result.
/// A `Filter` without predicates or steps does not change typing. The parser wraps a primary expression in this form.
/// `fn:data(...)` atomization also does not change typing.
/// Thus `data(child::d[1])` has the type of the node `child::d[1]`.
fn unwrap_atomization(expr: &Expr) -> &Expr {
    match expr {
        Expr::Filter {
            primary,
            predicates,
            steps,
        } if predicates.is_empty() && steps.is_empty() => unwrap_atomization(primary),
        Expr::Func(name, args) if &**name == "data" && args.len() == 1 => {
            unwrap_atomization(&args[0])
        }
        e => e,
    }
}

/// Whether a PSVI type derivation chain (atomic type local names, ur-types last, or
/// `["untypedAtomic"]` for complex/mixed content) satisfies an `instance of` target type. `item`,
/// `node` and the atomic ur-types accept any atomic item. Every other named type must appear in the
/// chain (so a subtype's chain, which includes its ancestors, matches its supertype).
fn type_chain_matches(chain: &[&str], target: &str) -> bool {
    match target {
        "item" | "node" | "anyAtomicType" | "anySimpleType" => true,
        _ => chain.contains(&target),
    }
}

/// The approximate static atomic type name of an expression, used by `instance of`.
/// A node-derived value is `untypedAtomic`. An `xs:T(...)` constructor call is `T`.
/// Literals take their corresponding types. All other expressions are untyped.
fn static_atomic_type(expr: &Expr) -> &'static str {
    match expr {
        Expr::Literal(_) => "string",
        Expr::Number(_) | Expr::Neg(_) => "decimal",
        Expr::Binary(op, _, _) => match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod => "decimal",
            _ => "boolean",
        },
        Expr::Func(name, _) => match constructor_type(name) {
            Some(t) => t,
            None => "untypedAtomic",
        },
        _ => "untypedAtomic",
    }
}

/// Whether a static atomic type name is an exact numeric type (`xs:decimal`/`xs:integer` and derived
/// integer types). This excludes `xs:double`/`xs:float`, for which division by zero yields `INF`/`NaN`.
fn is_exact_numeric_type(t: &str) -> bool {
    matches!(
        t,
        "decimal"
            | "integer"
            | "int"
            | "long"
            | "short"
            | "byte"
            | "nonNegativeInteger"
            | "positiveInteger"
            | "nonPositiveInteger"
            | "negativeInteger"
            | "unsignedLong"
            | "unsignedInt"
            | "unsignedShort"
            | "unsignedByte"
    )
}

/// If `name` is an `xs:`/`xsd:`-prefixed constructor for a built-in atomic type this library knows,
/// return that type's local name as a `'static` string.
fn constructor_type(name: &str) -> Option<&'static str> {
    let (prefix, local) = name.split_once(':')?;
    if prefix != "xs" && prefix != "xsd" {
        return None;
    }
    KNOWN_ATOMIC_TYPES.iter().copied().find(|&t| t == local)
}

/// The built-in atomic type local names exemel's `XPath` 2.0 subset recognizes for `instance of`,
/// `castable as`, `cast as`, and constructor functions.
const KNOWN_ATOMIC_TYPES: &[&str] = &[
    "string",
    "normalizedString",
    "token",
    "anyURI",
    "boolean",
    "decimal",
    "integer",
    "int",
    "long",
    "short",
    "byte",
    "nonNegativeInteger",
    "positiveInteger",
    "nonPositiveInteger",
    "negativeInteger",
    "unsignedLong",
    "unsignedInt",
    "unsignedShort",
    "unsignedByte",
    "double",
    "float",
    "date",
    "dateTime",
    "time",
    "duration",
    "dayTimeDuration",
    "yearMonthDuration",
    "gYear",
    "gYearMonth",
    "gMonth",
    "gMonthDay",
    "gDay",
    "NCName",
    "Name",
    "QName",
];

/// Whether the string `s` is a valid lexical form of the built-in type `type_name` (`s
/// castable as type_name`). Unknown or unmodeled types are always castable.
fn is_castable_to(s: &str, type_name: &str) -> bool {
    let t = s.trim();
    match type_name {
        "boolean" => matches!(t, "true" | "false" | "0" | "1"),
        "integer" => is_lexical_integer(t),
        "int" => is_lexical_integer_subtype(t, IntegerSubtype::Int),
        "long" => is_lexical_integer_subtype(t, IntegerSubtype::Long),
        "short" => is_lexical_integer_subtype(t, IntegerSubtype::Short),
        "byte" => is_lexical_integer_subtype(t, IntegerSubtype::Byte),
        "nonNegativeInteger" => is_lexical_integer_subtype(t, IntegerSubtype::NonNegative),
        "positiveInteger" => is_lexical_integer_subtype(t, IntegerSubtype::Positive),
        "nonPositiveInteger" => is_lexical_integer_subtype(t, IntegerSubtype::NonPositive),
        "negativeInteger" => is_lexical_integer_subtype(t, IntegerSubtype::Negative),
        "unsignedLong" => is_lexical_integer_subtype(t, IntegerSubtype::UnsignedLong),
        "unsignedInt" => is_lexical_integer_subtype(t, IntegerSubtype::UnsignedInt),
        "unsignedShort" => is_lexical_integer_subtype(t, IntegerSubtype::UnsignedShort),
        "unsignedByte" => is_lexical_integer_subtype(t, IntegerSubtype::UnsignedByte),
        "decimal" => is_lexical_decimal(t),
        "double" | "float" => is_lexical_float(t),
        "date" => is_lexical_date(t),
        "dateTime" => is_lexical_datetime(t),
        "time" => is_lexical_time(t),
        "gYear" => is_lexical_gyear(t),
        "gYearMonth" => is_lexical_gyearmonth(t),
        "NCName" | "Name" => is_lexical_ncname(t),
        // string/normalizedString/token/anyURI/untypedAtomic/anyAtomicType, durations, QName, and
        // any g-types not listed above: accepted leniently (avoids false rejections).
        _ => true,
    }
}

/// Cast a lexical string to a typed value: numeric types become a number, everything else a string.
fn cast_to(s: &str, type_name: &str) -> Value {
    match type_name {
        "decimal" | "integer" | "int" | "long" | "short" | "byte" | "nonNegativeInteger"
        | "positiveInteger" | "nonPositiveInteger" | "negativeInteger" | "unsignedLong"
        | "unsignedInt" | "unsignedShort" | "unsignedByte" | "double" | "float" => {
            Value::Num(parse_xsd_number(s.trim()))
        }
        "boolean" => Value::Bool(matches!(s.trim(), "true" | "1")),
        _ => Value::Str(s.into()),
    }
}

fn parse_xsd_number(t: &str) -> f64 {
    // #[gamma::skip(match_arm.never_matches, tag = "equivalent", reason = "Rust f64::from_str parses INF, +INF, -INF, and NaN to the identical INFINITY, NEG_INFINITY, and quiet NAN values.")]
    match t {
        "INF" | "+INF" => f64::INFINITY,
        "-INF" => f64::NEG_INFINITY,
        "NaN" => f64::NAN,
        _ => t.parse::<f64>().unwrap_or(f64::NAN),
    }
}

fn is_lexical_integer(t: &str) -> bool {
    let body = t
        .strip_prefix(
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "str::strip_prefix with a char array treats it as an unordered set of accepted initial characters. Reversing the distinct + and - characters removes exactly the same optional one-character sign.")]
            ['+', '-'],
        )
        .unwrap_or(t);
    !body.is_empty() && body.bytes().all(|b| b.is_ascii_digit())
}

#[derive(Clone, Copy)]
enum IntegerSubtype {
    NonNegative,
    Positive,
    NonPositive,
    Negative,
    UnsignedLong,
    UnsignedInt,
    UnsignedShort,
    UnsignedByte,
    Long,
    Int,
    Short,
    Byte,
}

fn is_lexical_integer_subtype(t: &str, subtype: IntegerSubtype) -> bool {
    if !is_lexical_integer(t) {
        return false;
    }
    let (neg, digits) = if let Some(rest) = t.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = t.strip_prefix('+') {
        (false, rest)
    } else {
        (false, t)
    };
    let trimmed = digits.trim_start_matches('0');
    let is_zero = trimmed.is_empty();
    match subtype {
        IntegerSubtype::NonNegative => !neg || is_zero,
        IntegerSubtype::Positive => !neg && !is_zero,
        IntegerSubtype::NonPositive => neg || is_zero,
        IntegerSubtype::Negative => neg && !is_zero,
        IntegerSubtype::UnsignedLong
        | IntegerSubtype::UnsignedInt
        | IntegerSubtype::UnsignedShort
        | IntegerSubtype::UnsignedByte => {
            if neg && !is_zero {
                return false;
            }
            let max = match subtype {
                IntegerSubtype::UnsignedByte => u64::from(u8::MAX),
                IntegerSubtype::UnsignedShort => u64::from(u16::MAX),
                IntegerSubtype::UnsignedInt => u64::from(u32::MAX),
                _ => u64::MAX,
            };
            is_zero || trimmed.parse::<u64>().is_ok_and(|v| v <= max)
        }
        IntegerSubtype::Long
        | IntegerSubtype::Int
        | IntegerSubtype::Short
        | IntegerSubtype::Byte => {
            let (min, max) = match subtype {
                IntegerSubtype::Byte => (i64::from(i8::MIN), i64::from(i8::MAX)),
                IntegerSubtype::Short => (i64::from(i16::MIN), i64::from(i16::MAX)),
                IntegerSubtype::Int => (i64::from(i32::MIN), i64::from(i32::MAX)),
                _ => (i64::MIN, i64::MAX),
            };
            if is_zero {
                return true;
            }
            let Ok(mag) = trimmed.parse::<u64>() else {
                return false;
            };
            if neg {
                mag <= min.unsigned_abs()
            } else {
                i64::try_from(mag).is_ok_and(|v| v <= max)
            }
        }
    }
}

fn is_lexical_decimal(t: &str) -> bool {
    let body = t
        .strip_prefix(
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "str::strip_prefix with a char array treats it as an unordered set of accepted initial characters. Reversing the distinct + and - characters removes exactly the same optional one-character sign.")]
            ['+', '-'],
        )
        .unwrap_or(t);
    let (int, frac) = body.split_once('.').unwrap_or((body, ""));
    if int.is_empty() && frac.is_empty() {
        return false;
    }
    int.bytes().all(|b| b.is_ascii_digit()) && frac.bytes().all(|b| b.is_ascii_digit())
}

fn is_lexical_float(t: &str) -> bool {
    if matches!(t, "INF" | "+INF" | "-INF" | "NaN") {
        return true;
    }
    let (mantissa, exponent) = match t.split_once(
        // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "str::split_once with a char array matches any char in the set regardless of order.")]
        ['e', 'E'],
    ) {
        Some((m, e)) => (m, Some(e)),
        None => (t, None),
    };
    if !is_lexical_decimal(mantissa) {
        return false;
    }
    exponent.is_none_or(is_lexical_integer)
}

/// Split and validate an optional trailing XSD timezone (`Z`, `+hh:mm`, or `-hh:mm`, capped at `±14:00`).
/// Returns `None` when a timezone suffix is syntactically present but invalid (e.g., `+25:00`, `+14:01`, `+05:60`).
fn split_valid_timezone(t: &str) -> Option<(&str, Option<i32>)> {
    if let Some(rest) = t.strip_suffix('Z') {
        return if rest.is_empty() {
            None
        } else {
            Some((rest, Some(0)))
        };
    }
    let b = t.as_bytes();
    if t.len() > 6 && (b[t.len() - 6] == b'+' || b[t.len() - 6] == b'-') && b[t.len() - 3] == b':' {
        let (head, tz) = t.split_at(t.len() - 6);
        let hh = &tz[1..3];
        let mm = &tz[4..6];
        if !is_two_digit(hh) || !is_two_digit(mm) {
            return None;
        }
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "is_two_digit(hh) above guarantees hh consists of two ASCII digits, so i32::from_str cannot fail.")]
        let h: i32 = hh.parse().ok()?;
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "is_two_digit(mm) above guarantees mm consists of two ASCII digits, so i32::from_str cannot fail.")]
        let m: i32 = mm.parse().ok()?;
        if m > 59 || h > 14 || (h == 14 && m != 0) {
            return None;
        }
        let offset = h * 60 + m;
        let signed = if tz.starts_with('-') { -offset } else { offset };
        return Some((head, Some(signed)));
    }
    Some((t, None))
}

fn is_valid_year_digits(digits: &str) -> bool {
    digits.len() >= 4
        && all_digits(digits)
        && (
            // #[gamma::skip(logical.or_remove_right, tag = "timeout", reason = "Rejecting multi-digit years > 4 digits timed out during mutation testing.")]
            digits.len() == 4 || !digits.starts_with('0')
        )
}

fn is_leap_year_digits(digits: &str) -> bool {
    let mut rem: u32 = 0;
    for byte in digits.bytes() {
        rem = (rem * 10 + u32::from(byte - b'0')) % 400;
    }
    (rem.is_multiple_of(4) && !rem.is_multiple_of(100)) || rem == 0
}

fn gregorian_days_in_month(year_digits: &str, month: u8) -> u8 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year_digits(year_digits) => 29,
        2 => 28,
        _ => 31,
    }
}

fn parse_date_body(body: &str) -> Option<(bool, &str, u8, u8)> {
    let (neg, unsigned) = match body.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, body),
    };
    let mut parts = unsigned.split('-');
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "str::split always yields at least one item, so the first parts.next() is always Some.")]
    let y = parts.next()?;
    let m = parts.next()?;
    let d = parts.next()?;
    if parts.next().is_some() || !is_valid_year_digits(y) || !is_two_digit(m) || !is_two_digit(d) {
        return None;
    }
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "is_two_digit(m) above guarantees two ASCII digits (0..=99), so u8::from_str cannot fail.")]
    let month: u8 = m.parse().ok()?;
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "is_two_digit(d) above guarantees two ASCII digits (0..=99), so u8::from_str cannot fail.")]
    let day: u8 = d.parse().ok()?;
    if !(1..=12).contains(&month) {
        return None;
    }
    let max_day = gregorian_days_in_month(y, month);
    if !(1..=max_day).contains(&day) {
        return None;
    }
    Some((neg, y, month, day))
}

fn parse_time_body(body: &str) -> Option<(u8, u8, u8, &str)> {
    let mut parts = body.split(':');
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "str::split always yields at least one item, so the first parts.next() is always Some.")]
    let h = parts.next()?;
    let m = parts.next()?;
    let s = parts.next()?;
    if parts.next().is_some() || !is_two_digit(h) || !is_two_digit(m) {
        return None;
    }
    let (sec, frac) = match s.split_once('.') {
        Some((sec, frac)) => {
            if
            // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "all_digits returns false on empty strings, so !all_digits(frac) is already true whenever frac.is_empty().")]
            frac.is_empty() || !all_digits(frac) {
                return None;
            }
            (sec, frac)
        }
        None => (s, ""),
    };
    if !is_two_digit(sec) {
        return None;
    }
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "is_two_digit(h) above guarantees two ASCII digits (0..=99), so u8::from_str cannot fail.")]
    let hh: u8 = h.parse().ok()?;
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "is_two_digit(m) above guarantees two ASCII digits (0..=99), so u8::from_str cannot fail.")]
    let mm: u8 = m.parse().ok()?;
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "is_two_digit(sec) above guarantees two ASCII digits (0..=99), so u8::from_str cannot fail.")]
    let ss: u8 = sec.parse().ok()?;
    let normal = hh <= 23 && mm <= 59 && ss <= 59;
    let end_of_day = hh == 24 && mm == 0 && ss == 0 && frac.bytes().all(|b| b == b'0');
    if !(normal || end_of_day) {
        return None;
    }
    Some((hh, mm, ss, frac))
}

/// `YYYY-MM-DD` with an optional leading `-` and optional timezone. The year has at least four digits.
fn is_lexical_date(t: &str) -> bool {
    let Some((body, _)) = split_valid_timezone(t) else {
        return false;
    };
    parse_date_body(body).is_some()
}

fn is_lexical_datetime(t: &str) -> bool {
    let Some((body, _)) = split_valid_timezone(t) else {
        return false;
    };
    let Some((date, time)) = body.split_once('T') else {
        return false;
    };
    parse_date_body(date).is_some() && parse_time_body(time).is_some()
}

/// `hh:mm:ss(.sss)?` with an optional timezone. `24:00:00` is allowed.
fn is_lexical_time(t: &str) -> bool {
    let Some((body, _)) = split_valid_timezone(t) else {
        return false;
    };
    parse_time_body(body).is_some()
}

fn is_lexical_gyear(t: &str) -> bool {
    let Some((body, _)) = split_valid_timezone(t) else {
        return false;
    };
    let unsigned = body.strip_prefix('-').unwrap_or(body);
    is_valid_year_digits(unsigned)
}

fn parse_two_digit(s: &str) -> Option<u8> {
    let [hi, lo] = s.as_bytes() else {
        return None;
    };
    (hi.is_ascii_digit() && lo.is_ascii_digit()).then(|| (hi - b'0') * 10 + (lo - b'0'))
}

fn is_lexical_gyearmonth(t: &str) -> bool {
    let Some((body, _)) = split_valid_timezone(t) else {
        return false;
    };
    let unsigned = body.strip_prefix('-').unwrap_or(body);
    let mut parts = unsigned.split('-');
    let (Some(y), Some(m), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    is_valid_year_digits(y) && parse_two_digit(m).is_some_and(|month| (1..=12).contains(&month))
}

fn days_from_civil(year: i128, month: u8, day: u8) -> i128 {
    let y = year
        - i128::from(
            // #[gamma::skip(relational.le_to_lt, tag = "timeout", reason = "Shifting the civil-calendar February boundary timed out during mutation testing.")]
            month <= 2,
        );
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i128::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 })
        +
        // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "Shifting the civil-calendar day-of-year rounding constant timed out during mutation testing.")]
        2)
        / 5
        + i128::from(day)
        - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parse an XSD `xs:dateTime` lexical value into a normalized UTC instant `(utc_seconds, canonical_frac)`.
/// Timezone-less values use the implicit UTC timezone. `24:00:00` rolls over naturally to the next day.
fn parse_datetime_instant(s: &str) -> Option<(i128, &str)> {
    let t = s.trim();
    let (body, tz_minutes) = split_valid_timezone(t)?;
    let (date, time) = body.split_once('T')?;
    let (neg, year_digits, month, day) = parse_date_body(date)?;
    let (hh, mm, ss, frac) = parse_time_body(time)?;
    let mut year: i128 = year_digits.parse().ok()?;
    if neg {
        year = -year;
    }
    let days = days_from_civil(year, month, day);
    let utc_seconds = days
        .checked_mul(86_400)?
        .checked_add(i128::from(hh) * 3_600 + i128::from(mm) * 60 + i128::from(ss))?
        .checked_sub(i128::from(tz_minutes.unwrap_or(0)) * 60)?;
    Some((utc_seconds, frac.trim_end_matches('0')))
}

fn is_lexical_ncname(t: &str) -> bool {
    let mut chars = t.chars();
    match chars.next() {
        Some(c) if c.is_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// Split a trailing timezone (`Z`, `+hh:mm`, `-hh:mm`) off a date/time lexical form.
#[cfg(all(test, feature = "readwrite-dom"))]
fn split_timezone(t: &str) -> (&str, &str) {
    if let Some(rest) = t.strip_suffix('Z') {
        return (rest, "Z");
    }
    // A timezone offset is the last `+`/`-` that is followed by `hh:mm`; scan from the end.
    if let Some(pos) = t.rfind(['+', '-']) {
        let (head, tz) = t.split_at(pos);
        // Only treat as a timezone if it looks like `±hh:mm` and there is a preceding time/date.
        if !head.is_empty() && tz.len() == 6 && tz.as_bytes()[3] == b':' {
            return (head, tz);
        }
    }
    (t, "")
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn is_two_digit(s: &str) -> bool {
    s.len() == 2 && all_digits(s)
}

fn num_rel(op: BinOp, x: f64, y: f64) -> bool {
    match op {
        BinOp::Lt => x < y,
        BinOp::Le => x <= y,
        BinOp::Gt => x > y,
        BinOp::Ge => x >= y,
        BinOp::Eq => x == y,
        BinOp::Ne => x != y,
        _ => false,
    }
}

fn eq_ne_bool(op: BinOp, a: bool, b: bool) -> bool {
    // #[gamma::skip(match_arm.never_matches, tag = "equivalent", reason = "The Eq/Ne fallback maps bools to exact 0.0/1.0, whose numeric equality/inequality exactly matches bool equality/inequality. No allocation, error, or metered work changes; conversions are constant-size.")]
    match op {
        BinOp::Eq => a == b,
        BinOp::Ne => a != b,
        _ => {
            let (x, y) = (if a { 1.0 } else { 0.0 }, if b { 1.0 } else { 0.0 });
            num_rel(op, x, y)
        }
    }
}

fn is_xpath_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

// #[gamma::skip(fn_value.bool_true, tag = "timeout", reason = "Treating every forward XPath axis as reverse disables early position cutoffs and timed out during mutation testing.")]
fn is_reverse(axis: Axis) -> bool {
    matches!(
        axis,
        Axis::Parent
            | Axis::Ancestor
            | Axis::AncestorOrSelf
            | Axis::PrecedingSibling
            | Axis::Preceding
    )
}

/// If the first predicate is a constant positive-integer position (`[k]`), return `k`.
/// Such a predicate selects the k-th node in axis order, so on a forward axis only the first
/// `k` matches need to be collected. Any predicate referencing `position()`/`last()` is not a
/// bare number and is therefore excluded, keeping `last()` semantics intact.
fn leading_position(preds: &[Expr]) -> Option<usize> {
    match preds.first() {
        Some(Expr::Number(k))
            if *k >= 1.0 && Float::fract(*k) == 0.0 && *k <= usize::MAX as f64 =>
        {
            #[expect(
                clippy::cast_sign_loss,
                clippy::cast_possible_truncation,
                reason = "guarded: k is a positive integer within usize range"
            )]
            Some(*k as usize)
        }
        _ => None,
    }
}

/// Whether `pred` is a call to the core `last()` function, which keeps only the last node.
fn is_last_call(pred: &Expr) -> bool {
    let Expr::Func(name, args) = pred else {
        return false;
    };
    args.is_empty() && matches!(name.core(), Some(CoreFn::Last))
}

/// True for axes that, visited from a single context node, produce nodes strictly in document
/// order with no duplicates. Includes `Axis::Following`, whose scan yields nodes in document
/// order, and excludes `Axis::Preceding` and the other reverse axes.
fn axis_yields_doc_order(axis: Axis) -> bool {
    matches!(
        axis,
        Axis::Child
            | Axis::Descendant
            | Axis::DescendantOrSelf
            | Axis::SelfAxis
            | Axis::Attribute
            | Axis::FollowingSibling
            | Axis::Following
    )
}

/// `fn:round` rounds half toward positive infinity.
///
/// This uses `floor(x)` plus a correction rather than `floor(x + 0.5)`.
/// The latter rounds `0.499_999_999_999_999_94` up to `1`.
/// IEEE-754 double arithmetic cannot represent `0.499_999_999_999_999_94 + 0.5` and rounds it to exactly `1.0`.
///
/// `fn:substring` uses the same rounding for its second and third arguments (`XPath` 1.0 §4.2).
fn xpath_round(n: f64) -> f64 {
    if
    // #[gamma::skip(cond.always_false, logical.or_remove_left, logical.or_remove_right, logical.or_to_and, tag = "equivalent", reason = "The fallback floor-and-correction returns the same XPath NaN, infinities and signed zero; removing this shortcut changes no finite nonzero rounding.")]
    n.is_nan()
        || n.is_infinite()
        || n ==
        // #[gamma::skip(literal.float_to_one, tag = "equivalent", reason = "Changing only the special n == 0 shortcut to n == 1 returns the same 1 for that newly admitted value. Both signed zeros then use floor-and-correction, which returns their original signed zero. NaN/infinity guards and other finite inputs are unchanged.")]
        0.0
    {
        n
    } else if
    // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "The range -0.5..0.0 already includes its -0.5 lower bound. Removing the explicit n == -0.5 disjunct, or replacing that disjunct with n == -0.0, adds/removes no unhandled case: signed zero already returns from the preceding guard.")]
    (-0.5..0.0).contains(&n)
        || n ==
        // #[gamma::skip(literal.float_to_zero, tag = "equivalent", reason = "The range -0.5..0.0 already includes its -0.5 lower bound. Removing the explicit n == -0.5 disjunct, or replacing that disjunct with n == -0.0, adds/removes no unhandled case: signed zero already returns from the preceding guard.")]
        -0.5
    {
        -0.0
    } else {
        let floor = Float::floor(n);
        if n - floor >= 0.5 { floor + 1.0 } else { floor }
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    #![expect(
        clippy::unwrap_used,
        clippy::panic,
        clippy::float_cmp,
        clippy::too_many_lines,
        clippy::assertions_on_result_states,
        clippy::many_single_char_names,
        reason = "test code"
    )]

    use super::*;
    #[cfg(not(feature = "xsd"))]
    use crate::ExpandedName;
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;
    #[cfg(not(any(feature = "xslt", feature = "schematron")))]
    use crate::sync::LockCell;
    use crate::xpath::TypeChain;
    use crate::xpath::parser::parse;
    use alloc::sync::Arc;
    use core::iter;
    use core::ptr;
    use core::result;
    use core::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    #[test]
    fn dec10_late_inherited_attribute_comparisons_decline_the_single_axis_plan() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r inherited='yes'><child/></r>",
        ))
        .unwrap();
        let root = doc.document_element().unwrap();
        let inherited = [root.attributes().next().unwrap().as_node().handle()];
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let mut ev = evaluator(&doc, &namespaces, &variables);
        ev.inherited_attributes = &inherited;
        let ctx = DynCtx {
            node: root
                .as_node()
                .child_elements()
                .next()
                .unwrap()
                .as_node()
                .handle(),
            position: 1,
            size: 1,
            locals: None,
        };
        ev.origin = ctx.node;
        let path = parse("@inherited").unwrap();
        let literal = Expr::Literal("yes".into());
        assert_eq!(
            ev.try_compare_path_literal(BinOp::Eq, &path, &literal, &ctx)
                .unwrap(),
            None
        );
        assert_eq!(
            ev.eval(&parse("@inherited = 'yes'").unwrap(), &ctx)
                .unwrap(),
            Value::Bool(true)
        );
    }

    #[test]
    fn dec10_late_borrowed_filter_retains_exactly_the_selected_handles() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><i/><i/><i/></r>",
        ))
        .unwrap();
        let nodes: Vec<_> = doc
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .map(|node| node.as_node().handle())
            .collect();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let predicates = [Expr::Number(2.0)];
        let bytes = size_of::<NodeHandle>();
        for allowance in [bytes - 1, bytes] {
            let mut ev = evaluator(&doc, &namespaces, &variables);
            ev.budget.materialization = MaterializationBudget::new(allowance);
            let result = ev.filter_variable_nodes(&nodes, &predicates, None);
            if allowance < bytes {
                assert_eq!(
                    result.unwrap_err().context(),
                    Some("XPath materialization budget exceeded")
                );
            } else {
                let (kept, rest) = result.unwrap();
                assert_eq!(&*kept, [nodes[1]]);
                assert_eq!(rest, []);
                assert_eq!(ev.budget.materialization.remaining(), 0);
            }
        }
    }

    #[test]
    fn dec10_late_count_path_avoids_retaining_its_last_axis() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><i/><i/><i/></r>",
        ))
        .unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let mut ev = evaluator(&doc, &namespaces, &variables);
        ev.budget.materialization = MaterializationBudget::new(0);
        let ctx = DynCtx {
            node: doc.document_element().unwrap().as_node().handle(),
            position: 1,
            size: 1,
            locals: None,
        };
        assert_eq!(ev.count_arg(&[parse("i").unwrap()][..], &ctx).unwrap(), 3);
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn dec10_late_numeric_sequence_propagates_split_node_coercion_failure() {
        use super::super::evaluated_arguments::EvaluatedArguments;
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r>4<!--split-->2</r>",
        ))
        .unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let mut ev = evaluator(&doc, &namespaces, &variables);
        ev.budget.materialization = MaterializationBudget::new(1);
        let ctx = DynCtx {
            node: doc.root_handle().as_node(),
            position: 1,
            size: 1,
            locals: None,
        };
        let args = EvaluatedArguments::new(vec![Value::Seq(vec![Value::Nodes(vec![
            doc.document_element().unwrap().as_node().handle(),
        ])])]);
        let mut visited = Vec::new();
        assert_eq!(
            ev.visit_numbers(&args, &ctx, |n| visited.push(n))
                .unwrap_err()
                .context(),
            Some("XPath materialization budget exceeded")
        );
        assert_eq!(visited, [] as [f64; 0]);
    }

    #[test]
    fn dec10_evaluation_returns_every_small_retention_failure_for_atomic_and_node_sequences() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xml:lang='en-US' xmlns:p='urn:p'><i n='2'>42</i><i n='3'>17</i></r>",
        ))
        .unwrap();
        let namespaces = BTreeMap::new();
        let nodes: Vec<_> = doc
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .map(|node| node.as_node().handle())
            .collect();
        let texts: Vec<_> = nodes
            .iter()
            .map(|&node| NodeRef::new(&doc, node).first_child().unwrap().handle())
            .collect();
        let variables = BTreeMap::from([("nodes".into(), Arc::new(Value::Nodes(nodes.clone())))]);
        let ctx = DynCtx {
            node: doc.document_element().unwrap().as_node().handle(),
            position: 1,
            size: 1,
            locals: None,
        };
        for (source, expected) in [
            ("-(i[1])", Value::Num(-42.0)),
            ("i[1] + 1", Value::Num(43.0)),
            ("1 + i[1]", Value::Num(43.0)),
            ("i[1] div i[2]", Value::Num(42.0 / 17.0)),
            ("i[1] to i[2]", Value::Seq(Vec::new())),
            ("i[1] cast as xs:double", Value::Num(42.0)),
            ("i[1] castable as xs:double", Value::Bool(true)),
            ("upper-case(number(i[1]))", Value::Str("42".into())),
            ("lower-case(number(i[1]))", Value::Str("42".into())),
            (
                "translate('abc',number(i[1]),number(i[2]))",
                Value::Str("abc".into()),
            ),
            ("substring-before('a|b','|')", Value::Str("a".into())),
            (
                "data(i)",
                Value::Seq(vec![Value::Str("42".into()), Value::Str("17".into())]),
            ),
            (
                "distinct-values(i)",
                Value::Seq(vec![Value::Str("42".into()), Value::Str("17".into())]),
            ),
            ("string-join(i,'|')", Value::Str("42|17".into())),
            ("sum((i[1], i[2]))", Value::Num(59.0)),
            ("($nodes)[self::i]", Value::Nodes(nodes)),
            ("($nodes)[self::i]/text()", Value::Nodes(texts)),
            ("count(i)", Value::Num(2.0)),
            ("lang('en')", Value::Bool(true)),
        ] {
            let expression = parse(source).unwrap();
            let mut baseline = evaluator(&doc, &namespaces, &variables);
            baseline.budget.materialization = MaterializationBudget::new(1_000_000);
            assert_eq!(
                baseline.eval(&expression, &ctx).unwrap(),
                expected,
                "{source}"
            );
            let used = 1_000_000 - baseline.budget.materialization.remaining();
            for allowance in 0..used {
                let mut ev = evaluator(&doc, &namespaces, &variables);
                ev.budget.materialization = MaterializationBudget::new(allowance);
                assert_eq!(
                    ev.eval(&expression, &ctx).unwrap_err().context(),
                    Some("XPath materialization budget exceeded"),
                    "{source}, allowance {allowance}/{used}",
                );
            }
        }
    }

    #[test]
    fn dec10_core_arity_diagnostics_preserve_the_actual_nonzero_argument_count() {
        assert_eq!(
            validate_core_arity(Some(CoreFn::StringJoin), 4)
                .unwrap_err()
                .context(),
            Some("wrong number of arguments for function 'string-join': got 4"),
        );
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn dec10_scoped_fast_paths_and_namespace_copies_preserve_their_independent_limits() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:p='urn:p'><i/></r>",
        ))
        .unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::from([(
            "nodes".into(),
            Arc::new(Value::Nodes(vec![
                doc.document_element().unwrap().as_node().handle(),
            ])),
        )]);
        let ctx = DynCtx {
            node: doc.document_element().unwrap().as_node().handle(),
            position: 1,
            size: 1,
            locals: None,
        };
        let mut ev = evaluator(&doc, &namespaces, &variables);
        ev.budget.materialization =
            MaterializationBudget::new(usize::MAX).with_evaluation_depth_limit(0);
        assert_eq!(
            ev.variable_primary(&Expr::Var("nodes".into()), &ctx)
                .unwrap_err()
                .context(),
            Some("maximum XPath evaluation depth exceeded")
        );
        assert_eq!(
            ev.apply_evaluated_core_function(
                CoreFn::StringJoin,
                vec![Value::Str("x".into())],
                &ctx
            )
            .unwrap_err()
            .context(),
            Some("maximum XPath evaluation depth exceeded")
        );
        assert_eq!(
            ev.try_compare_path_literal(
                BinOp::Eq,
                &parse("i").unwrap(),
                &Expr::Literal("1".into()),
                &ctx
            )
            .unwrap_err()
            .context(),
            Some("maximum XPath evaluation depth exceeded")
        );
        ev.budget.materialization = MaterializationBudget::new("xml".len());
        assert_eq!(
            ev.in_scope_prefixes(NodeRef::new(&doc, ctx.node))
                .unwrap_err()
                .context(),
            Some("XPath materialization budget exceeded")
        );
        ev.budget.materialization = MaterializationBudget::new(usize::MAX);
        ev.budget.items.set(0);
        assert_eq!(
            ev.eval_simple_map(&Expr::Var("nodes".into()), &Expr::Number(1.0), &ctx)
                .unwrap_err()
                .context(),
            Some("XPath evaluation exceeded its sequence/iteration budget")
        );
        #[cfg(feature = "xsd")]
        {
            ev.budget.visits.set(0);
            let expression = parse("child::*").unwrap();
            let Expr::Path { steps, .. } = &expression else {
                panic!("a child path");
            };
            assert_eq!(
                ev.single_step_nodes(&steps[0]).unwrap_err().context(),
                Some("XPath evaluation exceeded its node-traversal budget")
            );
        }
    }

    #[test]
    fn dec10_filter_primary_and_attached_path_failures_are_returned_at_every_visit_boundary() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><i>one</i><i>two</i></r>",
        ))
        .unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let parent = doc.document_element().unwrap().as_node().handle();
        let predicate = parse("i").unwrap();
        for borrowed in [true, false] {
            let ev = evaluator(&doc, &namespaces, &variables);
            ev.budget.visits.set(2);
            if borrowed {
                assert_eq!(
                    ev.filter_borrowed(&[parent], &predicate, None).unwrap(),
                    [parent]
                );
            } else {
                let mut nodes = vec![parent];
                ev.apply_predicate(&mut nodes, 0, &predicate, false, None)
                    .unwrap();
                assert_eq!(nodes, [parent]);
            }
        }
        let ctx = DynCtx {
            node: doc.root_handle().as_node(),
            position: 1,
            size: 1,
            locals: None,
        };
        let ev = evaluator(&doc, &namespaces, &variables);
        let expected = ev.eval(&parse("missing()").unwrap(), &ctx).unwrap_err();
        assert_eq!(
            ev.eval(&parse("(missing())[1]").unwrap(), &ctx)
                .unwrap_err(),
            expected
        );
        let expression = parse("(/r/i | /r/i)[true()]/text()").unwrap();
        let expected: Vec<_> = doc
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .map(|node| node.as_node().first_child().unwrap().handle())
            .collect();
        let baseline = evaluator(&doc, &namespaces, &variables);
        assert_eq!(
            baseline.eval(&expression, &ctx).unwrap(),
            Value::Nodes(expected)
        );
        let visits = MAX_TRAVERSAL_BUDGET - baseline.budget.visits.get();
        for allowance in 0..visits {
            let ev = evaluator(&doc, &namespaces, &variables);
            ev.budget.visits.set(allowance);
            assert_eq!(
                ev.eval(&expression, &ctx).unwrap_err().context(),
                Some("XPath evaluation exceeded its node-traversal budget")
            );
        }
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn dec10_evaluated_binary_and_range_keep_fallible_numeric_coercions() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r>42</r>",
        ))
        .unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let mut ev = evaluator(&doc, &namespaces, &variables);
        ev.budget.materialization = MaterializationBudget::new(0);
        let nodes = Value::Nodes(vec![doc.document_element().unwrap().as_node().handle()]);
        let number = Value::Num(2.0);
        let expression = Expr::Number(2.0);
        for (left, right, expected) in [
            (false, true, false),
            (true, false, false),
            (true, true, true),
        ] {
            assert_eq!(
                ev.apply_evaluated_binary(
                    BinOp::And,
                    &expression,
                    &Value::Bool(left),
                    &expression,
                    &Value::Bool(right)
                )
                .unwrap(),
                Value::Bool(expected)
            );
        }
        for op in [
            BinOp::Add,
            BinOp::Sub,
            BinOp::Mul,
            BinOp::Eq,
            BinOp::ValueEq,
        ] {
            for (left, right) in [(&nodes, &number), (&number, &nodes)] {
                assert_eq!(
                    ev.apply_evaluated_binary(op, &expression, left, &expression, right)
                        .unwrap_err()
                        .context(),
                    Some("XPath materialization budget exceeded"),
                    "{op:?}"
                );
            }
        }
        for (left, right) in [(&nodes, &number), (&number, &nodes)] {
            assert_eq!(
                ev.apply_evaluated_range(left, right).unwrap_err().context(),
                Some("XPath materialization budget exceeded")
            );
        }
        assert_eq!(
            ev.apply_evaluated_binary(
                BinOp::And,
                &expression,
                &Value::Bool(false),
                &expression,
                &Value::Bool(true),
            )
            .unwrap(),
            Value::Bool(false)
        );
    }

    #[test]
    fn dec10_path_literal_plan_preserves_direction_and_exact_literal_charging() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r n='2'><part>2<!--split-->0</part></r>",
        ))
        .unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let mut ev = evaluator(&doc, &namespaces, &variables);
        let ctx = DynCtx {
            node: doc.document_element().unwrap().as_node().handle(),
            position: 1,
            size: 1,
            locals: None,
        };
        let path = parse("@n").unwrap();
        let literal = Expr::Literal("3".into());
        assert_eq!(
            ev.try_compare_path_literal(BinOp::Lt, &path, &literal, &ctx)
                .unwrap(),
            Some(true)
        );
        assert_eq!(
            ev.try_compare_path_literal(BinOp::Lt, &literal, &path, &ctx)
                .unwrap(),
            Some(false)
        );
        let missing = parse("missing").unwrap();
        for (left, right) in [(&missing, &literal), (&literal, &missing)] {
            ev.budget.materialization = MaterializationBudget::new(1);
            assert_eq!(
                ev.try_compare_path_literal(BinOp::Eq, left, right, &ctx)
                    .unwrap(),
                Some(false)
            );
            assert_eq!(
                ev.budget.materialization.charge(1).unwrap_err().context(),
                Some("XPath materialization budget exceeded")
            );
        }
        ev.budget.materialization = MaterializationBudget::new(0);
        assert_eq!(
            ev.try_compare_path_literal(BinOp::Eq, &literal, &missing, &ctx)
                .unwrap_err()
                .context(),
            Some("XPath materialization budget exceeded")
        );
        let filtered = parse("@n[false()]").unwrap();
        assert_eq!(
            ev.try_compare_path_literal(BinOp::Eq, &filtered, &literal, &ctx)
                .unwrap(),
            None
        );
        let descendant = parse("descendant::r").unwrap();
        assert_eq!(
            ev.try_compare_path_literal(BinOp::Eq, &descendant, &literal, &ctx)
                .unwrap(),
            None
        );
        ev.budget.materialization = MaterializationBudget::new(1);
        let copied_path = parse("part").unwrap();
        assert_eq!(
            ev.try_compare_path_literal(BinOp::Eq, &copied_path, &literal, &ctx)
                .unwrap_err()
                .context(),
            Some("XPath materialization budget exceeded")
        );
        #[cfg(feature = "xslt")]
        {
            ev.budget.materialization =
                MaterializationBudget::new(10).with_evaluation_depth_limit(0);
            assert_eq!(
                ev.try_compare_path_literal(BinOp::Eq, &path, &literal, &ctx)
                    .unwrap_err()
                    .context(),
                Some("maximum XPath evaluation depth exceeded")
            );
        }
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn dec10_preevaluated_string_functions_propagate_conversion_and_append_errors() {
        let doc = Document::new().unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let mut ev = evaluator(&doc, &namespaces, &variables);
        ev.budget.materialization = MaterializationBudget::new(0);
        let ctx = DynCtx {
            node: doc.root_handle().as_node(),
            position: 1,
            size: 1,
            locals: None,
        };
        for argument in [
            Value::Num(7.0),
            Value::Seq(vec![Value::Num(7.0)]),
            Value::Str("x".into()),
            Value::Seq(vec![Value::Str("x".into())]),
        ] {
            assert_eq!(
                ev.fn_string_join(&EvaluatedArguments::new(vec![argument]), &ctx)
                    .unwrap_err()
                    .context(),
                Some("XPath materialization budget exceeded")
            );
        }
        for upper in [false, true] {
            let args = EvaluatedArguments::new(vec![Value::Num(7.0)]);
            let result = if upper {
                ev.fn_upper_case(&args, &ctx)
            } else {
                ev.fn_lower_case(&args, &ctx)
            };
            assert_eq!(
                result.unwrap_err().context(),
                Some("XPath materialization budget exceeded")
            );
        }
        for index in [1, 2] {
            let mut values = vec![
                Value::Str("abc".into()),
                Value::Str("a".into()),
                Value::Str("z".into()),
            ];
            values[index] = Value::Num(7.0);
            assert_eq!(
                ev.fn_translate(&EvaluatedArguments::new(values), &ctx)
                    .unwrap_err()
                    .context(),
                Some("XPath materialization budget exceeded")
            );
        }
    }

    #[test]
    fn dec10_variable_reads_charge_sequences_fragments_and_positional_selections() {
        let doc = Document::new().unwrap();
        let namespaces = BTreeMap::new();
        let mut variables = BTreeMap::new();
        variables.insert(
            "sequence".into(),
            Arc::new(Value::Seq(vec![Value::Num(1.0), Value::Num(2.0)])),
        );
        variables.insert(
            "fragment".into(),
            Arc::new(Value::Rtf(String::new(), Some(doc.root_handle().as_node()))),
        );
        variables.insert("rootless".into(), Arc::new(Value::Rtf(String::new(), None)));
        let ev = evaluator(&doc, &namespaces, &variables);
        let ctx = DynCtx {
            node: doc.root_handle().as_node(),
            position: 1,
            size: 1,
            locals: None,
        };
        ev.budget.visits.set(1);
        assert_eq!(
            ev.eval_read(&Expr::Var("sequence".into()), &ctx)
                .unwrap_err()
                .context(),
            Some("XPath evaluation exceeded its node-traversal budget")
        );
        ev.budget.visits.set(0);
        assert_eq!(
            ev.eval_read(&Expr::Var("fragment".into()), &ctx)
                .unwrap_err()
                .context(),
            Some("XPath evaluation exceeded its node-traversal budget")
        );
        assert_eq!(
            &*ev.eval_read(&Expr::Var("rootless".into()), &ctx).unwrap(),
            &Value::Rtf(String::new(), None)
        );
        let nodes = [doc.root_handle().as_node()];
        for predicate in [Expr::Number(1.0), Expr::Func("last".into(), vec![])] {
            ev.budget.visits.set(0);
            assert_eq!(
                ev.filter_variable_nodes(&nodes, &[predicate], None)
                    .unwrap_err()
                    .context(),
                Some("XPath evaluation exceeded its node-traversal budget")
            );
        }
        ev.budget.visits.set(1);
        assert_eq!(
            ev.filter_variable_nodes(&nodes, &[Expr::Number(1.0)], None)
                .unwrap()
                .0
                .as_ref(),
            nodes
        );
        assert_eq!(
            ev.charge_visits(1).unwrap_err().context(),
            Some("XPath evaluation exceeded its node-traversal budget")
        );
        let binding = Local {
            name: "local",
            value: Value::Nodes(nodes.to_vec()),
            is_datetime: false,
            parent: None,
        };
        let local_context = DynCtx {
            locals: Some(&binding),
            ..ctx
        };
        let mut local_ev = evaluator(&doc, &namespaces, &variables);
        local_ev.budget.materialization = MaterializationBudget::new(0);
        assert_eq!(
            local_ev
                .eval_filter(
                    &Expr::Var("local".into()),
                    &[Expr::Number(2.0)],
                    &[],
                    &local_context
                )
                .unwrap(),
            Value::Nodes(Vec::new())
        );
        let missing = Expr::Var("missing".into());
        let expected = local_ev.eval(&missing, &ctx).unwrap_err();
        assert_eq!(
            local_ev
                .eval_divide(&Expr::Number(1.0), &Value::Num(1.0), &missing, &ctx, false)
                .unwrap_err(),
            expected
        );
        assert_eq!(
            local_ev
                .apply_arithmetic(&Value::Num(1.0), &missing, &ctx, |a, b| a + b)
                .unwrap_err(),
            expected
        );
        assert_eq!(
            local_ev
                .eval(&parse("upper-case($missing)").unwrap(), &ctx)
                .unwrap_err(),
            expected
        );
    }

    #[test]
    fn dec10_last_shortcut_requires_the_name_and_zero_arguments() {
        assert!(is_last_call(&Expr::Func("last".into(), vec![])));
        assert!(!is_last_call(&Expr::Func("position".into(), vec![])));
        assert!(!is_last_call(&Expr::Func(
            "last".into(),
            vec![Expr::Number(1.0)]
        )));
        assert_eq!(
            arity_error("concat", 3).context(),
            Some("wrong number of arguments for function 'concat': got 3")
        );
        assert_eq!(validate_core_arity(Some(CoreFn::StringJoin), 2), Ok(()));
    }

    #[test]
    fn dec10_translation_includes_the_nul_lower_endpoint() {
        let table = TranslationTable::new("\0ab", "xyz");
        assert!(matches!(table.get('\0'), Translation::Replace('x')));
        assert!(matches!(table.get('a'), Translation::Replace('y')));
        assert!(matches!(table.get('b'), Translation::Replace('z')));
        assert!(matches!(table.get('c'), Translation::Keep));
    }

    #[cfg(feature = "std")]
    #[test]
    fn interrupted_campaign_sibling_union_avoids_maps_for_one_parent_and_attribute_only_groups() {
        for (siblings, attributes) in [(2, 1024), (4096, 0)] {
            let xml = format!(
                "<r><p>{}</p>{}</r>",
                "<i/>".repeat(siblings),
                "<g a='x'/>".repeat(attributes)
            );
            let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(&xml))
                .unwrap();
            let root = doc.document_element().unwrap().as_node();
            let children: Vec<_> = root
                .first_child()
                .unwrap()
                .children()
                .map(NodeRef::handle)
                .collect();
            let mut contexts = children.clone();
            for element in root.child_elements().skip(1) {
                contexts.extend(
                    element
                        .attributes()
                        .map(|attribute| attribute.handle().as_node()),
                );
            }
            let context = Context::new();
            let evaluator = crate::xpath::xpath::evaluator(&doc, root.handle(), &context, None);
            let expression = crate::xpath::XPath::compile("preceding-sibling::*").unwrap();
            let Expr::Path { steps, .. } = expression.expr.as_ref() else {
                unreachable!("a single explicit axis remains a path");
            };
            let step = &steps[0];
            let resolved = evaluator.resolve_step(step);
            let mut output = Vec::new();
            let (admitted, insertions) =
                Context::measure_campaign_work("sibling-group-insert", || {
                    evaluator.try_preceding_sibling_union(
                        &contexts,
                        &resolved,
                        &step.test,
                        &mut output,
                    )
                });
            assert!(admitted.unwrap());
            assert_eq!(
                output,
                children[..siblings - 1]
                    .iter()
                    .rev()
                    .copied()
                    .collect::<Vec<_>>()
            );
            assert!(
                insertions.is_empty(),
                "one real parent requires no grouping-map allocation"
            );
        }
    }

    #[test]
    fn interrupted_campaign_path_literal_comparisons_retain_direct_axis_admission() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r a='hit'><i>hit</i></r>",
        ))
        .unwrap();
        let root = doc.document_element().unwrap().as_node();
        let context = Context::new();
        let evaluator = crate::xpath::xpath::evaluator(&doc, root.handle(), &context, None);
        let focus = DynCtx {
            node: root.handle(),
            position: 1,
            size: 1,
            locals: None,
        };
        let literal = Expr::Literal("hit".into());
        for axis in ["@a", "i", "."] {
            let path = crate::xpath::XPath::compile(axis).unwrap();
            assert_eq!(
                evaluator
                    .try_compare_path_literal(BinOp::Eq, &path.expr, &literal, &focus)
                    .unwrap(),
                Some(true),
                "{axis}"
            );
            assert_eq!(
                evaluator
                    .try_compare_path_literal(BinOp::Ne, &literal, &path.expr, &focus)
                    .unwrap(),
                Some(false),
                "{axis}"
            );
        }

        let fallback = crate::xpath::XPath::compile("parent::*").unwrap();
        assert_eq!(
            evaluator
                .try_compare_path_literal(BinOp::Eq, &fallback.expr, &literal, &focus)
                .unwrap(),
            None
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn interrupted_campaign_nan_substring_bounds_do_not_scan_borrowed_text() {
        let xml = format!("<r v='{}'/>", "é".repeat(4096));
        let doc =
            Document::parse(crate::stream::adapters::StringEventReader::from_str(&xml)).unwrap();
        let expression =
            crate::xpath::XPath::compile("substring(/r/@v, 1000000000, number('not-a-number'))")
                .unwrap();
        let (result, offsets) = Context::measure_campaign_work("substring-offset", || {
            expression.evaluate(doc.root().as_node())
        });
        assert_eq!(result.unwrap(), Value::Str(String::new()));
        assert!(
            offsets.is_empty(),
            "NaN already proves that the result is empty"
        );
    }

    #[test]
    fn interrupted_campaign_nodeset_indexes_respect_zero_cost_attributes_and_failed_last_reads() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r left='left' right='right'><b>right</b></r>",
        ))
        .unwrap();
        let root = doc.document_element().unwrap().as_node();
        let attrs: Vec<_> = root
            .as_element()
            .unwrap()
            .attributes()
            .map(|attribute| attribute.handle().as_node())
            .collect();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let mut ev = evaluator(&doc, &namespaces, &variables);
        for allowance in [0, size_of::<NodeHandle>() / 2] {
            ev.budget.materialization = MaterializationBudget::new(allowance);
            assert!(
                !ev.compare_nodesets(BinOp::Eq, &[attrs[0]; 32], &[attrs[1]; 8], false)
                    .unwrap()
            );
            assert_eq!(ev.budget.materialization.remaining(), allowance);
        }
        ev.budget.materialization = MaterializationBudget::new(size_of::<NodeHandle>());
        assert!(
            ev.compare_nodesets(
                BinOp::Eq,
                &[attrs[0]; 32],
                &[root.first_child().unwrap().handle(); 8],
                false,
            )
            .is_err()
        );
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn interrupted_campaign_cached_qualified_name_tests_keep_their_local_component() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:p='urn:p'><p:a/><p:b/></r>",
        ))
        .unwrap();
        let namespaces = BTreeMap::from([("p".into(), "urn:p".into())]);
        let variables = BTreeMap::new();
        let cache = SpinCell::new(NameTestCache::default());
        let mut ev = evaluator(&doc, &namespaces, &variables);
        ev.name_tests = Some(&cache);
        let root = doc.document_element().unwrap().as_node();
        let step = Step::new(
            Axis::Child,
            NodeTest::Name {
                prefix: Some("p".into()),
                local: Some("a".into()),
            },
            vec![],
        );
        assert_eq!(
            ev.walk_steps(root, &[step], None).unwrap(),
            [root.first_child().unwrap().handle()]
        );
    }

    #[test]
    fn interrupted_campaign_preceding_union_declines_attribute_only_probe_overlap() {
        let mut xml = String::from("<r><p a='a'><p0/></p>");
        for _ in 0..8 {
            xml.push_str("<g><n/></g>");
        }
        xml.push_str("<q><n/><n/><n/></q></r>");
        let doc =
            Document::parse(crate::stream::adapters::StringEventReader::from_str(&xml)).unwrap();
        let root = doc.document_element().unwrap().as_node();
        let first = root.first_child().unwrap();
        let mut src = vec![
            first
                .as_element()
                .unwrap()
                .attributes()
                .next()
                .unwrap()
                .handle()
                .as_node(),
            first.first_child().unwrap().handle(),
        ];
        let groups: Vec<_> = root.children().skip(1).collect();
        src.extend(
            groups[..8]
                .iter()
                .map(|group| group.first_child().unwrap().handle()),
        );
        src.extend(groups[8].children().map(NodeRef::handle));
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&doc, &namespaces, &variables);
        ev.budget.visits.set(1);
        assert!(
            !ev.try_preceding_sibling_union(
                &src,
                &ResolvedTest::Any,
                &NodeTest::AnyNode,
                &mut Vec::new()
            )
            .unwrap()
        );
        assert_eq!(ev.budget.visits.get(), 1);
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn interrupted_campaign_evaluated_boolean_values_and_single_argument_join_preserve_results() {
        let doc = Document::new().unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&doc, &namespaces, &variables);
        assert_eq!(
            ev.apply_evaluated_binary(
                BinOp::Or,
                &Expr::Number(1.0),
                &Value::Bool(true),
                &Expr::Number(0.0),
                &Value::Bool(false),
            )
            .unwrap(),
            Value::Bool(true)
        );
        assert_eq!(
            crate::xpath::XPath::compile("string-join(('a', 'b'))")
                .unwrap()
                .evaluate(doc.root().as_node())
                .unwrap(),
            Value::Str("ab".into())
        );
        assert!(validate_core_arity(Some(CoreFn::True), 0).is_ok());
        assert!(validate_core_arity(Some(CoreFn::True), 1).is_err());
    }

    #[test]
    fn interrupted_campaign_predicate_streaming_and_reverse_axes_keep_their_visit_accounting() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a><b><c/></b></a><x/></r>",
        ))
        .unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let mut ev = evaluator(&doc, &namespaces, &variables);
        let root = doc.document_element().unwrap().as_node();
        let mut ancestors = Vec::new();
        let leaf = root
            .first_child()
            .unwrap()
            .first_child()
            .unwrap()
            .first_child()
            .unwrap();
        let reverse = Step::new(Axis::Ancestor, NodeTest::AnyNode, vec![Expr::Number(1.0)]);
        ev.budget.visits.set(16);
        ev.step_nodes_into::<true>(leaf, &reverse, &ResolvedTest::Any, &mut ancestors, None)
            .unwrap();
        assert_eq!(ancestors, [leaf.parent().unwrap().handle()]);
        assert_eq!(ev.budget.visits.get(), 8);
        ev.budget.visits.set(16);
        let child = Step::new(Axis::Child, NodeTest::AnyNode, vec![]);
        assert!(
            ev.exists_from(root, slice::from_ref(&child), &mut [None], None)
                .unwrap()
        );
        assert_eq!(ev.budget.visits.get(), 15);
        ev.budget.materialization = MaterializationBudget::new(0);
        let predicate = Expr::Path {
            absolute: false,
            steps: vec![child],
        };
        assert_eq!(
            ev.filter_borrowed(&[root.handle()], &predicate, None)
                .unwrap(),
            [root.handle()]
        );
        let mut nodes = vec![root.handle()];
        ev.apply_predicate(&mut nodes, 0, &predicate, false, None)
            .unwrap();
        assert_eq!(nodes, [root.handle()]);
        let ctx = DynCtx {
            node: root.handle(),
            position: 1,
            size: 1,
            locals: None,
        };
        assert_eq!(
            ev.count_arg(
                &[Expr::Path {
                    absolute: false,
                    steps: vec![Step::new(Axis::Child, NodeTest::AnyNode, vec![])]
                }][..],
                &ctx,
            )
            .unwrap(),
            2
        );
        ev.budget.materialization = MaterializationBudget::new(size_of::<NodeHandle>());
        ev.budget.visits.set(16);
        let children: Vec<_> = root.children().map(NodeRef::handle).collect();
        let predicates = [Expr::Func("last".into(), vec![])];
        let (last, rest) = ev
            .filter_variable_nodes(&children, &predicates, None)
            .unwrap();
        assert_eq!(&*last, &children[1..]);
        assert_eq!(rest, []);
        assert_eq!(ev.budget.visits.get(), 15);
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn interrupted_campaign_boolean_spines_and_constant_positions_keep_bounded_stack_costs() {
        let doc = Document::new().unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let mut ev = evaluator(&doc, &namespaces, &variables);
        let ctx = DynCtx {
            node: doc.root_handle().as_node(),
            position: 1,
            size: 1,
            locals: None,
        };
        ev.budget.materialization = MaterializationBudget::new(64).with_evaluation_depth_limit(2);
        for expression in [
            Expr::Binary(
                BinOp::Or,
                Box::new(Expr::Literal("yes".into())),
                Box::new(Expr::Number(0.0)),
            ),
            Expr::Filter {
                primary: Box::new(Expr::Literal("yes".into())),
                predicates: vec![],
                steps: vec![],
            },
        ] {
            assert!(ev.eval_boolean(&expression, &ctx).unwrap());
        }
        ev.budget.materialization = MaterializationBudget::new(64);
        let filter = Expr::Filter {
            primary: Box::new(Expr::Path {
                absolute: false,
                steps: vec![Step::new(Axis::SelfAxis, NodeTest::AnyNode, vec![])],
            }),
            predicates: vec![],
            steps: vec![Step::new(Axis::Child, NodeTest::AnyNode, vec![])],
        };
        assert!(!ev.eval_boolean(&filter, &ctx).unwrap());
        for position in [1.0, usize::MAX as f64, f64::MAX] {
            ev.budget.materialization =
                MaterializationBudget::new(size_of::<NodeHandle>()).with_evaluation_depth_limit(1);
            let _caller = ev.budget.materialization.enter_scoped_evaluation().unwrap();
            let predicates = [Expr::Number(position)];
            let nodes = [ctx.node];
            let result = ev.filter_variable_nodes(&nodes, &predicates, None);
            if position == f64::MAX {
                assert_eq!(
                    result.unwrap_err().context(),
                    Some("maximum XPath evaluation depth exceeded")
                );
            } else {
                let (selected, _) = result.unwrap();
                assert_eq!(selected.len(), usize::from(position == 1.0));
            }
        }
    }

    #[test]
    fn interrupted_campaign_shared_charges_and_borrowed_reads_admit_only_the_exact_allowance() {
        let document = Document::new().unwrap();
        let work = Arc::new(crate::U64Cell::new(5));
        let context = Context::new().with_materialization_budget(
            &MaterializationBudget::new(usize::MAX)
                .with_operation_work_budget(Arc::clone(&work), "exact work"),
        );
        let calls = Cell::new(0);
        let meter = |units| {
            calls.set(calls.get() + units);
            Ok(())
        };
        let mut ev = crate::xpath::xpath::evaluator(
            &document,
            document.root_handle().as_node(),
            &context,
            None,
        );
        ev.work_meter = Some(&meter);
        ev.charge(2).unwrap();
        ev.charge_visits(3).unwrap();
        assert_eq!(calls.get(), 5);
        assert_eq!(work.get(), 0);
        assert_eq!(ev.budget.items.get(), MAX_ITERATION_BUDGET - 2);
        assert_eq!(ev.budget.visits.get(), MAX_TRAVERSAL_BUDGET - 3);

        let context = Context::new();
        let ev = crate::xpath::xpath::evaluator(
            &document,
            document.root_handle().as_node(),
            &context,
            None,
        );
        ev.charge_borrowed_bytes(MAX_BORROWED_READ_BYTES).unwrap();
        assert_eq!(
            ev.charge_borrowed_bytes(1).unwrap_err().context(),
            Some("XPath evaluation exceeded its borrowed-read byte budget"),
        );
    }

    #[test]
    fn interrupted_campaign_language_uses_only_the_xml_namespaced_attribute() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r lang='en' xml:lang='fr'><a/></r>",
        ))
        .unwrap();
        let child = document
            .document_element()
            .unwrap()
            .as_node()
            .first_child()
            .unwrap();
        for (expression, expected) in [("lang('en')", false), ("lang('fr')", true)] {
            assert_eq!(
                crate::xpath::XPath::compile(expression)
                    .unwrap()
                    .evaluate(child)
                    .unwrap(),
                Value::Bool(expected),
            );
        }
    }

    #[test]
    fn interrupted_campaign_atomization_keeps_trailing_steps_and_invalid_function_arities() {
        for expression in [
            Expr::Filter {
                primary: Box::new(Expr::Var("node".into())),
                predicates: vec![],
                steps: vec![Step::new(Axis::Child, NodeTest::AnyNode, vec![])],
            },
            Expr::Func("data".into(), vec![Expr::Number(1.0), Expr::Number(2.0)]),
        ] {
            assert!(ptr::eq(
                unwrap_atomization(&expression),
                &raw const expression
            ));
        }
    }

    #[cfg(feature = "xsd")]
    #[test]
    fn interrupted_campaign_inherited_attributes_do_not_disable_the_child_step_plan() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r inherited='value'><child><leaf/></child></r>",
        ))
        .unwrap();
        let root = document.document_element().unwrap();
        let inherited = [root.attributes().next().unwrap().as_node().handle()];
        let child = root.as_node().first_child().unwrap();
        let context = Context::new();
        let mut ev = crate::xpath::xpath::evaluator(&document, child.handle(), &context, None);
        ev.inherited_attributes = &inherited;
        assert_eq!(
            ev.single_step_nodes(&Step::new(Axis::Child, NodeTest::AnyNode, vec![]))
                .unwrap()
                .as_slice(),
            &[child.first_child().unwrap().handle()],
        );
    }

    #[test]
    fn interrupted_campaign_nested_evaluation_preserves_unbound_variable_errors() {
        let document = Document::new().unwrap();
        let context =
            Context::new().with_variable("n", Value::Nodes(vec![document.root_handle().as_node()]));
        for expression in [
            "-$missing",
            "$missing to 2",
            "1 to $missing",
            "if ($missing) then 1 else 2",
            "($missing)[1]",
            "lower-case($missing)",
            "xs:string($missing)",
            "hours-from-time($missing)",
            "data($missing)",
            "ends-with($missing, 'x')",
            "$n[$missing]",
            "$n[1][$missing]",
        ] {
            let error = crate::xpath::XPath::compile(expression)
                .unwrap()
                .evaluate_with(document.root().as_node(), &context)
                .expect_err(expression);
            assert_eq!(
                error.context(),
                Some("unbound variable '$missing'"),
                "{expression}"
            );
        }
    }

    #[test]
    fn interrupted_campaign_coercion_and_output_allocation_failures_remain_errors() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<p:r xmlns:p='urn:p'>123</p:r>",
        ))
        .unwrap();
        let node = document.document_element_handle().unwrap().as_node();
        let handle_bytes = size_of::<NodeHandle>();
        for (expression, limit) in [
            ("-$n", 0),
            ("$n to 2", 0),
            ("1 to $n", 0),
            ("($s)[1]", 0),
            ("$n castable as xs:integer", 0),
            ("string-join($s, true())", 0),
            ("substring($n, 1)", 0),
            ("substring($s, $n)", 0),
            ("substring($s, 1, $n)", 0),
            ("$n div 1", 0),
            ("1 div $n", 0),
            ("string-join($s, $n)", 0),
            ("string-join($q, ',')", 0),
            ("string-join($strings, ',')", 0),
            ("string-join($s, ',')", 0),
            ("string-join($number, ',')", 0),
            ("translate($s, $n, 'x')", 0),
            ("translate($s, 'a', $n)", 0),
            ("sum($n)", 0),
            ("sum($q)", 0),
            ("id($number)", 0),
            ("id($n)", handle_bytes),
            ("xs:string($n)", handle_bytes),
            ("xs:string($s)", 5),
            ("hours-from-time($n)", handle_bytes),
            ("lang($n)", size_of::<NodeHandle>()),
            ("distinct-values($s)", 3),
            ("min($n)", 0),
            ("substring-after($s, 'a')", 0),
            ("name($n)", 0),
            ("name($n)", 1),
            ("name($n)", 2),
        ] {
            let budget = MaterializationBudget::new(limit);
            let context = Context::new()
                .with_variable("s", Value::Str("abc".into()))
                .with_variable("n", Value::Nodes(vec![node]))
                .with_variable("q", Value::Seq(vec![Value::Nodes(vec![node])]))
                .with_variable("strings", Value::Seq(vec![Value::Str("abc".into())]))
                .with_variable("number", Value::Num(1.0))
                .with_materialization_budget(&budget);
            let error = crate::xpath::XPath::compile(expression)
                .unwrap()
                .evaluate_with(document.root().as_node(), &context)
                .expect_err(expression);
            assert_eq!(
                error.category(),
                crate::ErrorCategory::ResourceLimit,
                "{expression}/{limit}"
            );
            assert_eq!(
                error.context(),
                Some("XPath materialization budget exceeded"),
                "{expression}/{limit}"
            );
        }
    }

    #[test]
    fn interrupted_campaign_directional_axis_walks_preserve_each_early_break() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r a='v'><a/><b><d/></b><c/></r>",
        ))
        .unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&doc, &namespaces, &variables);
        let root = doc.document_element().unwrap().as_node();
        let children: Vec<_> = root.children().collect();
        let attribute = root
            .as_element()
            .unwrap()
            .attributes()
            .next()
            .unwrap()
            .as_node();
        for (start, axis, expected) in [
            (children[0], Axis::Following, &["b", "d", "c"][..]),
            (attribute, Axis::Following, &["a", "b", "d", "c"][..]),
            (children[2], Axis::Preceding, &["d", "b", "a"][..]),
        ] {
            let mut visited = Vec::new();
            assert_eq!(
                ev.walk_axis(start, axis, |node| {
                    visited.push(node.local_name().unwrap());
                    ControlFlow::Continue(())
                }),
                ControlFlow::Continue(())
            );
            assert_eq!(visited, expected);
            for stop in 1..=expected.len() {
                let mut visited = Vec::new();
                let result = ev.walk_axis(start, axis, |node| {
                    visited.push(node.local_name().unwrap());
                    if visited.len() == stop {
                        ControlFlow::Break(())
                    } else {
                        ControlFlow::Continue(())
                    }
                });
                assert_eq!(result, ControlFlow::Break(()));
                assert_eq!(visited, expected[..stop]);
            }
        }
    }

    #[test]
    fn interrupted_campaign_private_path_and_type_helpers_propagate_failures() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><i/></r>",
        ))
        .unwrap();
        let root = doc.document_element().unwrap().as_node();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let mut ev = evaluator(&doc, &namespaces, &variables);
        let ctx = DynCtx {
            node: root.handle(),
            position: 1,
            size: 1,
            locals: None,
        };
        let missing = Expr::Var("missing".into());
        let child = || Step::new(Axis::Child, NodeTest::AnyNode, vec![]);
        let absolute = Expr::Path {
            absolute: true,
            steps: vec![],
        };
        ev.budget.visits.set(0);
        assert!(ev.eval_path(true, &[], &ctx).is_err());
        assert!(ev.eval_exists(&absolute, &ctx).is_err());
        assert!(ev.eval_boolean(&absolute, &ctx).is_err());
        assert!(
            ev.filter_borrowed(&[root.handle()], &missing, None)
                .is_err()
        );
        assert!(ev.exists_from(root, &[child()], &mut [], None).is_err());
        assert!(ev.exists_from(root, &[child()], &mut [None], None).is_err());
        ev.budget.visits.set(MAX_TRAVERSAL_BUDGET);
        assert!(ev.eval_exists(&missing, &ctx).is_err());
        assert!(
            ev.filter_borrowed(&[root.handle()], &missing, None)
                .is_err()
        );
        let bad_step = || Step::new(Axis::Child, NodeTest::AnyNode, vec![missing.clone()]);
        let bad_path = Expr::Path {
            absolute: false,
            steps: vec![bad_step()],
        };
        assert!(
            ev.filter_borrowed(&[root.handle()], &bad_path, None)
                .is_err()
        );
        assert!(
            ev.exists_from(root, &[bad_step()], &mut [None], None)
                .is_err()
        );
        assert!(
            ev.exists_from(
                root,
                &[
                    Step::new(
                        Axis::SelfAxis,
                        NodeTest::AnyNode,
                        vec![Expr::Literal("yes".into())]
                    ),
                    bad_step()
                ],
                &mut [None, None],
                None,
            )
            .is_err()
        );
        ev.untyped_node = Some(root.handle());
        let operand = Expr::Neg(Box::new(missing));
        assert!(ev.operand_type_chains(&operand, &ctx).is_err());
        assert!(
            ev.instance_of(&operand, &Value::Num(1.0), "integer", ' ', &ctx)
                .is_err()
        );
        ev.budget.items.set(0);
        assert!(
            ev.eval(
                &Expr::SimpleMap(Box::new(Expr::Number(1.0)), Box::new(Expr::Number(2.0))),
                &ctx,
            )
            .is_err()
        );
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn interrupted_campaign_all_private_entry_points_enforce_shared_stack_headroom() {
        let doc = Document::new().unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let mut ev = evaluator(&doc, &namespaces, &variables);
        ev.budget.materialization = MaterializationBudget::new(0).with_evaluation_depth_limit(0);
        let ctx = DynCtx {
            node: doc.root_handle().as_node(),
            position: 1,
            size: 1,
            locals: None,
        };
        let expression = Expr::Var("unused".into());
        for error in [
            ev.eval_boolean(&expression, &ctx).unwrap_err(),
            ev.eval_read(&expression, &ctx).unwrap_err(),
            ev.apply_evaluated_range(&Value::Num(1.0), &Value::Num(2.0))
                .unwrap_err(),
        ] {
            assert_eq!(
                error.context(),
                Some("maximum XPath evaluation depth exceeded")
            );
        }
        #[cfg(feature = "xsd")]
        assert_eq!(
            ev.single_step_nodes(&Step::new(Axis::Child, NodeTest::AnyNode, vec![]))
                .unwrap_err()
                .context(),
            Some("maximum XPath evaluation depth exceeded")
        );
    }

    #[test]
    fn interrupted_campaign_lexical_guards_check_each_component_not_just_its_width() {
        assert!(is_lexical_decimal("-12.5"));
        assert!(!is_lexical_decimal("x12.5"));
        assert!(!is_lexical_time("12:ab:15"));
        assert!(!is_lexical_time("12:30:15.x"));
        assert!(!is_lexical_datetime("bogusT12:30:15"));
        assert!(!is_two_digit("ab"));
        assert!(!all_digits(""));
        assert!(is_lexical_date("-2020-01-02"));
        assert!(!is_lexical_date("x2020-01-02"));
        assert!(is_lexical_gyearmonth("-2020-01"));
        assert!(!is_lexical_gyearmonth("x2020-01"));
        assert!(!is_lexical_gyearmonth("2020-1"));

        // Value comparison binary operators (`ne`, `lt`, `le`, `gt`, `ge`).
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:p='urn:p'><a>same</a><a>diff</a><b>same</b><e/><f/></r>",
        ))
        .unwrap();
        let namespaces = BTreeMap::from([("p".into(), "urn:p".into())]);
        let variables = BTreeMap::new();
        let mut ev = evaluator(&doc, &namespaces, &variables);
        let root = doc.document_element().unwrap().as_node();
        let ctx = DynCtx {
            node: root.handle(),
            position: 1,
            size: 1,
            locals: None,
        };
        let num1 = Expr::Number(1.0);
        let num2 = Expr::Number(2.0);
        for (op, expected) in [
            (BinOp::ValueNe, true),
            (BinOp::ValueLt, true),
            (BinOp::ValueLe, true),
            (BinOp::ValueGt, false),
            (BinOp::ValueGe, false),
        ] {
            let expr = Expr::Binary(op, Box::new(num1.clone()), Box::new(num2.clone()));
            assert_eq!(ev.eval(&expr, &ctx).unwrap(), Value::Bool(expected));
            #[cfg(feature = "xslt")]
            assert_eq!(
                ev.apply_evaluated_binary(op, &num1, &Value::Num(1.0), &num2, &Value::Num(2.0))
                    .unwrap(),
                Value::Bool(expected)
            );
        }

        // `compare_nodesets_ne` when `s1 != first` with `row_delta > 0` (single text child)
        // and with `row_delta == 0` (empty element, zero materialization delta).
        let children: Vec<_> = root
            .child_elements()
            .map(|e| e.as_node().handle())
            .collect();
        assert!(
            ev.compare_nodesets_ne(&[children[0], children[1]], &[children[2]])
                .unwrap()
        );
        assert!(
            ev.compare_nodesets_ne(&[children[3], children[1]], &[children[4]])
                .unwrap()
        );

        // `resolve_test` falls through when `NameTestCache::resolve` returns `None` (name > 16B).
        #[cfg(any(feature = "xslt", feature = "schematron"))]
        {
            let cache =
                crate::sync::SpinCell::new(crate::xpath::name_test_cache::NameTestCache::default());
            ev.name_tests = Some(&cache);
            let resolved = ev.resolve_test(
                &NodeTest::Name {
                    prefix: Some("p".into()),
                    local: Some("local_name_longer_than_inline_cache_limit".into()),
                },
                Axis::Child,
            );
            assert!(matches!(resolved, ResolvedTest::Name { .. }));
        }
    }

    #[test]
    fn interrupted_campaign_end_of_day_requires_exactly_zero_seconds() {
        assert!(is_end_of_day("24:00:00.0"));
        assert!(is_end_of_day("24:00:00.000"));
        assert!(!is_end_of_day("24:00:00.001"));
        assert!(!is_end_of_day("24:00:0"));
        assert!(!is_end_of_day("24:00:00:00"));
    }

    #[test]
    fn interrupted_campaign_rounding_preserves_negative_integer_and_half_boundaries() {
        for (number, expected) in [(-1.0, -1.0_f64), (-0.75, -1.0), (-0.5, -0.0), (-0.25, -0.0)] {
            assert_eq!(
                xpath_round(number).to_bits(),
                expected.to_bits(),
                "{number}"
            );
        }
    }

    #[test]
    fn interrupted_campaign_screened_search_does_not_read_past_a_false_positive_block() {
        let text = "aXc".repeat(22);
        assert_eq!(find_str(&text, "abc"), None);
        let text = format!("{text}abc");
        assert_eq!(find_str(&text, "abc"), Some(66));
    }

    #[test]
    fn direct_name_tests_keep_wildcard_local_and_namespace_requirements() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:p='urn:p' xmlns:q='urn:q'><p:a/><p:b/><q:a/><a/></r>",
        ))
        .unwrap();
        let namespaces = BTreeMap::from([("p".into(), "urn:p".into())]);
        let variables = BTreeMap::new();
        let evaluator = evaluator(&document, &namespaces, &variables);
        let root = document.document_element_handle().unwrap().as_node();
        let nodes: Vec<_> = NodeRef::new(evaluator.doc, root)
            .child_elements()
            .map(crate::dom::ElementRef::as_node)
            .collect();
        for (prefix, local, expected) in [
            (None, None, [true, true, true, true]),
            (Some("p"), None, [true, true, false, false]),
            (None, Some("a"), [false, false, false, true]),
            (Some("p"), Some("a"), [true, false, false, false]),
        ] {
            let test = NodeTest::Name {
                prefix: prefix.map(Into::into),
                local: local.map(Into::into),
            };
            assert_eq!(
                nodes
                    .iter()
                    .map(|node| evaluator.matches(*node, &test, Axis::Child))
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }

    #[test]
    fn prefix_free_count_needs_no_node_set_materialization_and_starts_at_zero() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a/><a/></r>",
        ))
        .unwrap();
        let root = document.document_element_handle().unwrap().as_node();
        let budget = MaterializationBudget::new(0);
        let context = Context::new().with_materialization_budget(&budget);
        let evaluator = crate::xpath::xpath::evaluator(&document, root, &context, None);
        let focus = DynCtx {
            node: root,
            position: 1,
            size: 1,
            locals: None,
        };
        assert_eq!(
            evaluator.eval(&parse("count(a)").unwrap(), &focus).unwrap(),
            Value::Num(2.0)
        );
    }

    #[test]
    fn preceding_sibling_union_preserves_the_bounded_overlap_probe_work() {
        for prefix in [0, 1, 7, 8] {
            let xml = format!(
                "<r>{}<g><before/><n/><n/></g></r>",
                "<g><n/></g>".repeat(prefix)
            );
            let document =
                Document::parse(crate::stream::adapters::StringEventReader::from_str(&xml))
                    .unwrap();
            let root = document.root_handle().as_node();
            let context = Context::new();
            let evaluator = crate::xpath::xpath::evaluator(&document, root, &context, None);
            let focus = DynCtx {
                node: root,
                position: 1,
                size: 1,
                locals: None,
            };
            let value = evaluator
                .eval(&parse("/r/*/n/preceding-sibling::*").unwrap(), &focus)
                .unwrap();
            let Value::Nodes(nodes) = value else {
                panic!("node-set");
            };
            assert_eq!(nodes.len(), 2);
            let expected_visits = 2 * prefix + if prefix < 8 { 7 } else { 8 };
            assert_eq!(
                MAX_TRAVERSAL_BUDGET - evaluator.budget.visits.get(),
                expected_visits,
                "prefix {prefix}"
            );
        }
    }

    #[test]
    fn preceding_sibling_union_returns_a_refused_traversal_charge() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><g><before/><n/><n/></g></r>",
        ))
        .unwrap();
        let root = document.root_handle().as_node();
        let context = Context::new();
        let evaluator = crate::xpath::xpath::evaluator(&document, root, &context, None);
        evaluator.budget.visits.set(5);
        let focus = DynCtx {
            node: root,
            position: 1,
            size: 1,
            locals: None,
        };
        let error = evaluator
            .eval(&parse("/r/*/n/preceding-sibling::*").unwrap(), &focus)
            .unwrap_err();
        assert_eq!(
            error.context(),
            Some("XPath evaluation exceeded its node-traversal budget")
        );
    }

    #[test]
    fn ancestor_unions_charge_only_the_shared_frontier_once() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a><b/></a></r>",
        ))
        .unwrap();
        let root = document.root_handle().as_node();
        for (axis, expected_visits) in [("ancestor", 7), ("ancestor-or-self", 8)] {
            let context = Context::new();
            let evaluator = crate::xpath::xpath::evaluator(&document, root, &context, None);
            let focus = DynCtx {
                node: root,
                position: 1,
                size: 1,
                locals: None,
            };
            let value = evaluator
                .eval(
                    &parse(&format!("/r/descendant-or-self::*/{axis}::*")).unwrap(),
                    &focus,
                )
                .unwrap();
            let Value::Nodes(nodes) = value else {
                panic!("node-set");
            };
            assert_eq!(nodes.len(), if axis == "ancestor" { 2 } else { 3 });
            assert_eq!(
                MAX_TRAVERSAL_BUDGET - evaluator.budget.visits.get(),
                expected_visits,
                "{axis}"
            );
        }
    }

    #[test]
    fn indexed_descendants_return_a_refused_match_charge() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><b><a/></b></r>",
        ))
        .unwrap();
        let root = document.root_handle().as_node();
        let context = Context::new();
        let evaluator = crate::xpath::xpath::evaluator(&document, root, &context, None);
        evaluator.budget.visits.set(1);
        let focus = DynCtx {
            node: root,
            position: 1,
            size: 1,
            locals: None,
        };
        let error = evaluator
            .eval(&parse("/r/descendant::a").unwrap(), &focus)
            .unwrap_err();
        assert_eq!(
            error.context(),
            Some("XPath evaluation exceeded its node-traversal budget")
        );
    }

    #[test]
    fn general_comparisons_keep_numeric_precedence_and_propagate_nested_node_errors() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a>12</a></r>",
        ))
        .unwrap();
        let root = document.document_element().unwrap().as_node();
        let node = root.child_elements().next().unwrap().as_node().handle();
        let context = Context::new();
        let evaluator = crate::xpath::xpath::evaluator(&document, root.handle(), &context, None);
        assert!(
            evaluator
                .compare(BinOp::Eq, &Value::Str("012".into()), &Value::Num(12.0))
                .unwrap()
        );
        let nodes = Value::Nodes(vec![node]);
        for (left, right) in [
            (nodes.clone(), Value::Num(12.0)),
            (nodes.clone(), Value::Str("12".into())),
            (Value::Seq(vec![nodes.clone()]), Value::Num(12.0)),
            (Value::Num(12.0), Value::Seq(vec![nodes])),
        ] {
            let budget = MaterializationBudget::new(0);
            let context = Context::new().with_materialization_budget(&budget);
            let evaluator =
                crate::xpath::xpath::evaluator(&document, root.handle(), &context, None);
            assert_eq!(
                evaluator
                    .compare(BinOp::Eq, &left, &right)
                    .unwrap_err()
                    .category(),
                crate::ErrorCategory::ResourceLimit
            );
        }
        let budget = MaterializationBudget::new(0);
        let context = Context::new().with_materialization_budget(&budget);
        let evaluator = crate::xpath::xpath::evaluator(&document, root.handle(), &context, None);
        let expression = Expr::Sequence(vec![Expr::Number(1.0), Expr::Number(2.0)]);
        let value = Value::Seq(vec![Value::Num(1.0), Value::Num(2.0)]);
        assert_eq!(
            evaluator
                .instance_of_static(&expression, &value, "int", '*')
                .unwrap_err()
                .category(),
            crate::ErrorCategory::ResourceLimit
        );
    }

    #[cfg(feature = "readonly-dom")]
    #[test]
    fn indexed_comparisons_preserve_the_failed_budget_charge_boundary() {
        let xml = format!(
            "<r>{}{}</r>",
            "<a>left</a>".repeat(33),
            "<b>right</b>".repeat(9)
        );
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str(&xml),
        )
        .unwrap();
        let root = document.document_element().unwrap().as_node();
        let left: Vec<_> = root
            .child_elements()
            .filter(|node| node.local_name() == "a")
            .map(|node| node.as_node().handle())
            .collect();
        let right: Vec<_> = root
            .child_elements()
            .filter(|node| node.local_name() == "b")
            .map(|node| node.as_node().handle())
            .collect();
        let handle_bytes = size_of::<NodeHandle>();
        for left_count in [2, 31, 32, 33] {
            for right_count in [7, 8, 9] {
                let budget = MaterializationBudget::new((right_count + 3) * handle_bytes + 1);
                let context = Context::new().with_materialization_budget(&budget);
                let evaluator =
                    crate::xpath::xpath::evaluator(&document, root.handle(), &context, None);
                let error = evaluator
                    .compare_nodesets(BinOp::Eq, &left[..left_count], &right[..right_count], false)
                    .unwrap_err();
                assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
                assert_eq!(
                    budget.remaining(),
                    1,
                    "{left_count} left, {right_count} right"
                );
            }
        }
        let context = Context::new();
        let evaluator = crate::xpath::xpath::evaluator(&document, root.handle(), &context, None);
        assert!(
            !evaluator
                .compare_nodesets(BinOp::Eq, &[], &right, false)
                .unwrap()
        );
    }

    #[cfg(feature = "readonly-dom")]
    #[test]
    fn path_literal_comparisons_admit_the_compact_exact_read_allowance() {
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<r><a>12</a></r>"),
        )
        .unwrap();
        let root = document.document_element().unwrap().as_node().handle();
        let focus = DynCtx {
            node: root,
            position: 1,
            size: 1,
            locals: None,
        };
        for expression in ["a = '12'", "'12' = a"] {
            let budget = MaterializationBudget::new(size_of::<NodeHandle>() + "12".len());
            let context = Context::new().with_materialization_budget(&budget);
            let evaluator = crate::xpath::xpath::evaluator(&document, root, &context, None);
            assert_eq!(
                evaluator.eval(&parse(expression).unwrap(), &focus).unwrap(),
                Value::Bool(true)
            );
            assert_eq!(budget.remaining(), 0);
        }
    }

    #[test]
    fn character_offsets_cross_full_utf8_blocks_and_stop_inside_them() {
        let input = "éa".repeat(80);
        let expected = input
            .char_indices()
            .map(|(offset, _)| offset)
            .chain(iter::once(input.len()));
        for (index, offset) in expected.enumerate() {
            assert_eq!(char_byte_offset(&input, index), offset, "character {index}");
        }
    }

    #[test]
    fn built_in_functions_propagate_argument_errors() {
        let doc =
            Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>")).unwrap();
        let node = doc.root_handle().as_node();
        let context = Context::new();
        let ev = crate::xpath::xpath::evaluator(&doc, node, &context, None);
        let focus = DynCtx {
            node,
            position: 1,
            size: 1,
            locals: None,
        };
        for expression in [
            "not($missing)",
            "string($missing)",
            "contains('text', $missing)",
            "substring-before('text', $missing)",
            "substring-after($missing, 't')",
            "substring($missing, 1, 2)",
            "substring('text', $missing, 2)",
            "substring('text', 1, $missing)",
            "normalize-space($missing)",
            "number($missing)",
            "floor($missing)",
            "ceiling($missing)",
            "round($missing)",
            "local-name($missing)",
            "namespace-uri($missing)",
            "name($missing)",
            "id($missing)",
            "lang($missing)",
            "in-scope-prefixes($missing)",
            "ends-with('text', $missing)",
            "abs($missing)",
            "avg($missing)",
            "min($missing)",
            "max($missing)",
            "sum($missing)",
            "concat('a', $missing)",
            "translate('abc', $missing, 'x')",
            "translate('abc', 'a', $missing)",
        ] {
            let error = ev.eval(&parse(expression).unwrap(), &focus).unwrap_err();
            assert_eq!(
                error.context(),
                Some("unbound variable '$missing'"),
                "{expression}: {error}"
            );
        }
    }

    #[test]
    fn compact_candidates_merge_a_single_prefix_with_a_different_suffix() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a/><b/><c/></r>",
        ))
        .unwrap();
        let root = document.document_element_handle().unwrap().as_node();
        let context = Context::new();
        let evaluator = crate::xpath::xpath::evaluator(&document, root, &context, None);
        let children: Vec<_> = crate::dom::NodeRef::new(&document, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .collect();
        let mut nodes = vec![children[0], children[1], children[0]];
        let mut threshold = nodes.len();
        let mut prefix = 1;
        assert!(evaluator.compact_nodeset_candidates(&mut nodes, &mut threshold, &mut prefix));
        assert_eq!(nodes, children[..2]);
        assert_eq!(prefix, 2);
        assert_eq!(threshold, 2 + NODESET_COMPACT_INTERVAL);
    }

    #[test]
    fn allocation_failures_return_errors_at_each_small_evaluation_budget() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a>12</a><!--gap--><a>34</a><b>56</b><b>78</b></r>",
        ))
        .unwrap();
        let root = document.root_handle().as_node();
        let expressions = [
            "//a = 12",
            "12 = //a",
            "'12' = //a",
            "//a = '12'",
            "(//a, //b) = //a",
            "//a = (//a, //b)",
            "(//a)[1] eq 12",
            "count(//a/ancestor::*)",
            "count(//a/ancestor-or-self::*)",
            "count(//a/preceding-sibling::*)",
            "//a/preceding-sibling::*/following-sibling::*",
            "(//a, //b) instance of xs:string",
            "substring(string(//a), 1, 1)",
            "concat(//a, //b)",
            "contains(//a, //b)",
            "substring-before(//a, //b)",
            "substring-after(//a, //b)",
            "normalize-space(//a)",
            "translate(//a, '1', 'x')",
            "sum((//a, //b))",
        ];
        for expression in expressions {
            let parsed = parse(expression).unwrap();
            let context = Context::new();
            let evaluator = crate::xpath::xpath::evaluator(&document, root, &context, None);
            let focus = DynCtx {
                node: root,
                position: 1,
                size: 1,
                locals: None,
            };
            let expected = evaluator.eval(&parsed, &focus).unwrap();
            for allowance in 0..=128 {
                let budget = MaterializationBudget::new(allowance);
                let context = Context::new().with_materialization_budget(&budget);
                let evaluator = crate::xpath::xpath::evaluator(&document, root, &context, None);
                match evaluator.eval(&parsed, &focus) {
                    Ok(value) => assert_eq!(value, expected, "{expression}, budget {allowance}"),
                    Err(error) => assert_eq!(
                        error.category(),
                        crate::ErrorCategory::ResourceLimit,
                        "{expression}, budget {allowance}: {error}"
                    ),
                }
            }
        }
    }

    #[test]
    fn inherited_attribute_callbacks_preserve_continue_and_break() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<outer inherited='value'><inner/></outer>",
        ))
        .unwrap();
        let outer = document.document_element().unwrap();
        let root = outer
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .handle();
        let inherited = [outer.attributes().next().unwrap().as_node().handle()];
        let context = Context::new();
        let mut evaluator = crate::xpath::xpath::evaluator(&document, root, &context, None);
        evaluator.inherited_attributes = &inherited;
        let node = crate::dom::NodeRef::new(&document, root);
        let mut seen = 0;
        assert_eq!(
            evaluator.for_each_attribute(node, &mut |_| {
                seen += 1;
                ControlFlow::Continue(())
            }),
            ControlFlow::Continue(())
        );
        assert_eq!(seen, 1);
        assert_eq!(
            evaluator.for_each_attribute(node, &mut |_| ControlFlow::Break(())),
            ControlFlow::Break(())
        );
    }

    #[test]
    fn value_comparisons_preserve_whitespace_on_either_string_operand() {
        let document =
            Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>")).unwrap();
        let root = document.root_handle().as_node();
        let context = Context::new();
        let evaluator = crate::xpath::xpath::evaluator(&document, root, &context, None);
        for (left, right) in [("12", "12 "), (" 12", "12"), ("", "0")] {
            assert!(
                !evaluator
                    .value_compare(
                        BinOp::ValueEq,
                        &Value::Str(left.into()),
                        &Value::Str(right.into())
                    )
                    .unwrap()
            );
        }
    }

    #[test]
    fn timezone_split_rejects_an_offset_without_a_head_or_colon() {
        for lexical in ["+01:00", "2000-01-01+01000", "2000-01-01"] {
            assert_eq!(split_timezone(lexical), (lexical, ""));
        }
        assert_eq!(split_timezone("2000-01-01-03:00"), ("2000-01-01", "-03:00"));
    }

    #[test]
    fn built_in_functions_propagate_conversions_after_variable_argument_lookup() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a>123</a><!--separate text storage--><b>456</b></r>",
        ))
        .expect("document");
        let root = document.document_element_handle().expect("root").as_node();
        let focus = DynCtx {
            node: root,
            position: 1,
            size: 1,
            locals: None,
        };
        let arguments = [parse("$v").expect("argument")];
        for (value, functions) in [
            (
                Value::Num(7.0),
                &[CoreFn::StringLength, CoreFn::NormalizeSpace][..],
            ),
            (Value::Str("text".into()), &[CoreFn::NormalizeSpace][..]),
            (
                Value::Nodes(vec![root]),
                &[
                    CoreFn::Number,
                    CoreFn::Floor,
                    CoreFn::Ceiling,
                    CoreFn::Round,
                    CoreFn::Abs,
                ][..],
            ),
            (
                Value::Seq(vec![Value::Nodes(vec![root])]),
                &[CoreFn::Sum][..],
            ),
        ] {
            let probe_budget = MaterializationBudget::new(4096);
            let probe_context = Context::new()
                .with_variable("v", value.clone())
                .with_materialization_budget(&probe_budget);
            let probe = crate::xpath::xpath::evaluator(&document, root, &probe_context, None);
            let _ = probe
                .argument_read(arguments.as_slice(), 0, &focus)
                .expect("argument lookup");
            let lookup_bytes = 4096 - probe_budget.remaining();
            for &function in functions {
                let budget = MaterializationBudget::new(4096);
                let context = Context::new()
                    .with_variable("v", value.clone())
                    .with_materialization_budget(&budget);
                let evaluator = crate::xpath::xpath::evaluator(&document, root, &context, None);
                budget
                    .charge(budget.remaining() - lookup_bytes)
                    .expect("leave exactly the independently verified argument lookup allowance");
                let error = evaluator
                    .eval_core_function(function, arguments.as_slice(), &focus)
                    .expect_err("conversion budget");
                assert_eq!(
                    error.context(),
                    Some("XPath materialization budget exceeded"),
                    "{function:?}"
                );
            }
        }
    }

    #[test]
    fn end_of_day_rejects_an_out_of_range_december_day() {
        assert_eq!(next_day(2000.0, 12, 32), None);
        assert_eq!(
            dt_component_value("2000-12-32T24:00:00", DtComponent::Month),
            Value::Seq(Vec::new())
        );
        assert_eq!(next_day(2000.0, 12, 31), Some((2001.0, 1, 1)));
    }

    #[test]
    fn built_in_functions_propagate_materialization_limits() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a>123</a><b>456</b></r>",
        ))
        .unwrap();
        let node = doc.document_element_handle().unwrap().as_node();
        let focus = DynCtx {
            node,
            position: 1,
            size: 1,
            locals: None,
        };
        for expression in [
            "string()",
            "string-length()",
            "normalize-space()",
            "number()",
            "in-scope-prefixes(.)",
            "current-date()",
            "current-dateTime()",
            "current-time()",
        ] {
            let context =
                Context::new().with_materialization_budget(&MaterializationBudget::new(0));
            let ev = crate::xpath::xpath::evaluator(&doc, node, &context, None);
            let error = ev.eval(&parse(expression).unwrap(), &focus).unwrap_err();
            assert_eq!(
                error.context(),
                Some("XPath materialization budget exceeded"),
                "{expression}: {error}"
            );
        }
    }

    #[test]
    fn borrowed_string_read_allowance_bounds_repeated_work_without_an_operation_meter() {
        let document =
            Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>")).unwrap();
        let root = document.root_handle().as_node();
        let context = Context::new().with_variable("v", Value::Str("abcd".into()));
        let expression = crate::xpath::XPath::compile("$v = $v").unwrap();
        let focus = DynCtx {
            node: root,
            position: 1,
            size: 1,
            locals: None,
        };
        for allowance in [7, 8] {
            let evaluator = crate::xpath::xpath::evaluator(&document, root, &context, None);
            evaluator.budget.read_bytes.set(allowance);
            let result = evaluator.eval(&expression.expr, &focus);
            if allowance == 8 {
                assert_eq!(result.unwrap(), Value::Bool(true));
                assert_eq!(evaluator.budget.read_bytes.get(), 0);
            } else {
                assert_eq!(
                    result.unwrap_err().context(),
                    Some("XPath evaluation exceeded its borrowed-read byte budget")
                );
                assert_eq!(evaluator.budget.read_bytes.get(), 3);
            }
            assert_eq!(
                evaluator
                    .eval(&expression.expr, &focus)
                    .unwrap_err()
                    .context(),
                Some("XPath evaluation exceeded its borrowed-read byte budget")
            );
        }
    }

    #[test]
    fn find_str_matches_str_find() {
        let mut repetitive = String::new();
        for _ in 0..30 {
            repetitive.push_str("日😀é");
        }
        repetitive.push_str("é分割語🦀");
        let a40 = "a".repeat(40);
        let a200 = "a".repeat(200);
        let block_edge = format!("{}xyz{}", "-".repeat(62), "-".repeat(80));
        let tail_only = format!("{}xyz", "-".repeat(66));
        let false_hit_first = format!("x-z{}xyz{}", "-".repeat(70), "-".repeat(70));
        let haystacks = [
            "",
            "a",
            "ab",
            "xyz",
            a40.as_str(),
            a200.as_str(),
            block_edge.as_str(),
            tail_only.as_str(),
            false_hit_first.as_str(),
            repetitive.as_str(),
        ];
        let needles = [
            "",
            "a",
            "aa",
            "ab",
            "b",
            "xyz",
            "xz",
            "x-z",
            "-x",
            "é",
            "é分割語🦀",
            "😀é日",
            "🦀🦀",
        ];
        for haystack in haystacks {
            for needle in needles {
                assert_eq!(
                    find_str(haystack, needle),
                    haystack.find(needle),
                    "{needle:?} in {haystack:?}"
                );
            }
            assert_eq!(find_str(haystack, &a40), haystack.find(a40.as_str()));
            assert_eq!(find_str(haystack, &a40[..32]), haystack.find(&a40[..32]));
        }
        // A block whose first and last bytes line up at a start that is not a match.
        let decoy = format!("{}x-yz{}", "-".repeat(10), "-".repeat(40));
        assert_eq!(find_str(&decoy, "x-z"), None);
        assert_eq!(find_str(&decoy, "x-y"), Some(10));
    }

    fn evaluator<'a>(
        doc: &'a Document,
        namespaces: &'a BTreeMap<CompactString, CompactString>,
        variables: &'a BTreeMap<CompactString, Arc<Value>>,
    ) -> Evaluator<'a, Document, BTreeMap<CompactString, Arc<Value>>> {
        Evaluator {
            doc,
            namespaces,
            #[cfg(any(feature = "xslt", feature = "schematron"))]
            name_tests: None,
            resolved_tests: None,
            variables,
            bound_functions: None,
            work_meter: None,
            origin: doc.root_handle().as_node(),
            default_element_ns: None,
            inherited_attributes: &[],
            node_types: None,
            untyped_node: None,
            value_type: None,
            context_root: None,
            budget: Budget::default(),
        }
    }

    #[test]
    fn budget_debug_shows_the_remaining_counts() {
        let budget = Budget::default();
        assert_eq!(
            format!("{budget:?}"),
            format!(
                "Budget(items: {MAX_ITERATION_BUDGET}, visits: {MAX_TRAVERSAL_BUDGET}, read_bytes: {MAX_BORROWED_READ_BYTES})"
            )
        );
        budget.items.set(41);
        budget.visits.set(7);
        budget.read_bytes.set(3);
        assert_eq!(
            format!("{budget:?}"),
            "Budget(items: 41, visits: 7, read_bytes: 3)"
        );
    }

    #[test]
    fn bound_function_without_a_registry_reports_an_error() {
        let d = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let ctx = DynCtx {
            node: d.root_handle().as_node(),
            position: 1,
            size: 1,
            locals: None,
        };
        let error = ev
            .eval(&Expr::BoundFunc(0, false, Vec::new()), &ctx)
            .unwrap_err();
        assert_eq!(
            error.context(),
            Some("bound XPath function has no registry")
        );
    }

    #[test]
    fn function_arguments_default_a_missing_argument_to_the_empty_string() {
        let d = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let ctx = DynCtx {
            node: d.root_handle().as_node(),
            position: 1,
            size: 1,
            locals: None,
        };
        let expressions = [Expr::Literal("x".into())];
        assert_eq!(
            expressions.as_slice().evaluate(&ev, 1, &ctx).unwrap(),
            Value::Str(String::new())
        );
        #[cfg(feature = "xslt")]
        {
            let evaluated = EvaluatedArguments::new(vec![Value::Str("x".into())]);
            assert_eq!(
                evaluated.evaluate(&ev, 1, &ctx).unwrap(),
                Value::Str(String::new())
            );
            assert!(evaluated.evaluate_boolean(&ev, 0, &ctx).unwrap());
            assert_eq!(
                evaluated.evaluate(&ev, 0, &ctx).unwrap_err().context(),
                Some("XPath already consumed this function argument")
            );
        }
    }

    #[test]
    fn budget_boundaries_charge_exact_requested_amounts() {
        let d = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);

        ev.budget.items.set(1);
        assert!(ev.charge(1).is_ok());
        assert_eq!(ev.budget.items.get(), 0);
        assert_eq!(
            ev.charge(1).unwrap_err().category(),
            crate::ErrorCategory::ResourceLimit
        );

        ev.budget.visits.set(1);
        assert!(ev.charge_visits(1).is_ok());
        assert_eq!(ev.budget.visits.get(), 0);
        assert_eq!(
            ev.charge_visits(1).unwrap_err().category(),
            crate::ErrorCategory::ResourceLimit
        );
    }

    #[test]
    fn default_budgets_enforce_their_limits_without_materializing_large_inputs() {
        let d = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        for budget in [Budget::default(), Budget::for_context(&Context::new())] {
            let mut ev = evaluator(&d, &namespaces, &variables);
            ev.budget = budget;
            ev.charge(3_000_000).unwrap();
            ev.charge(1_000_000).unwrap();
            assert_eq!(
                ev.charge(1).unwrap_err().context(),
                Some("XPath evaluation exceeded its sequence/iteration budget")
            );
            ev.charge_visits(10_000_000).unwrap();
            assert_eq!(
                ev.charge_visits(1).unwrap_err().context(),
                Some("XPath evaluation exceeded its node-traversal budget")
            );
        }
    }

    #[test]
    fn nested_ranges_share_a_small_iteration_allowance() {
        let d = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let expression =
            parse("count(for $a in 1 to 4 return (for $b in 1 to 3 return 1))").unwrap();
        let focus = DynCtx {
            node: d.root_handle().as_node(),
            position: 1,
            size: 1,
            locals: None,
        };
        for (limit, succeeds) in [(32, true), (31, false)] {
            let ev = evaluator(&d, &namespaces, &variables);
            ev.budget.items.set(limit);
            let result = ev.eval(&expression, &focus);
            if succeeds {
                assert_eq!(result.unwrap(), Value::Num(12.0));
                assert_eq!(ev.budget.items.get(), 0);
            } else {
                let error = result.unwrap_err();
                assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
                assert_eq!(
                    error.context(),
                    Some("XPath evaluation exceeded its sequence/iteration budget")
                );
            }
        }
    }

    #[test]
    fn nested_predicates_share_a_small_traversal_allowance() {
        let d = Document::parse(StringEventReader::from_str("<a><a><a><a/></a></a></a>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let expression = parse("count(//*[count(.//*[count(.//*) > 0]) > 0])").unwrap();
        let focus = DynCtx {
            node: d.root_handle().as_node(),
            position: 1,
            size: 1,
            locals: None,
        };
        let admitted = evaluator(&d, &namespaces, &variables);
        assert_eq!(admitted.eval(&expression, &focus).unwrap(), Value::Num(2.0));
        let charged = MAX_TRAVERSAL_BUDGET - admitted.budget.visits.get();
        assert!(
            charged > 4,
            "nested predicates must charge more than one tree scan"
        );
        for (limit, succeeds) in [(charged, true), (charged - 1, false)] {
            let ev = evaluator(&d, &namespaces, &variables);
            ev.budget.visits.set(limit);
            let result = ev.eval(&expression, &focus);
            if succeeds {
                assert_eq!(result.unwrap(), Value::Num(2.0));
                assert_eq!(ev.budget.visits.get(), 0);
            } else {
                let error = result.unwrap_err();
                assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
                assert_eq!(
                    error.context(),
                    Some("XPath evaluation exceeded its node-traversal budget")
                );
            }
        }
    }

    #[test]
    fn absolute_root_walks_are_budgeted_and_overrides_do_not_walk() {
        let d = Document::parse(StringEventReader::from_str("<r><a><b/></a></r>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let mut ev = evaluator(&d, &namespaces, &variables);
        let b = d
            .cursor_descendants(d.root_handle().as_node())
            .find(|&node| d.local_name(node) == Some("b"))
            .unwrap();
        ev.budget.visits.set(2);
        assert!(ev.absolute_root(b).is_err());
        ev.budget.visits.set(3);
        assert_eq!(ev.absolute_root(b).unwrap(), d.root_handle().as_node());
        assert_eq!(ev.budget.visits.get(), 0);
        ev.context_root = Some(b);
        assert_eq!(ev.absolute_root(b).unwrap(), b);
        assert_eq!(ev.budget.visits.get(), 0);
    }

    #[test]
    fn range_and_axis_fast_paths_charge_exact_work() {
        let d = Document::parse(StringEventReader::from_str("<r><a/><a/><a/></r>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let root = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let ctx = DynCtx {
            node: root,
            position: 1,
            size: 1,
            locals: None,
        };

        ev.budget.items.set(3);
        assert_eq!(
            ev.eval(
                &Expr::Range(Box::new(Expr::Number(2.0)), Box::new(Expr::Number(4.0))),
                &ctx
            )
            .unwrap(),
            Value::Seq(vec![Value::Num(2.0), Value::Num(3.0), Value::Num(4.0)])
        );
        assert_eq!(ev.budget.items.get(), 0);

        ev.budget.visits.set(3);
        let descendant = parse("descendant::a").unwrap();
        assert_eq!(
            ev.eval(&descendant, &ctx).unwrap(),
            Value::Nodes(d.cursor_children(root).collect())
        );
        assert_eq!(ev.budget.visits.get(), 0);

        ev.budget.visits.set(3);
        let child = parse("child::*").unwrap();
        assert_eq!(
            ev.eval(&child, &ctx).unwrap(),
            Value::Nodes(d.cursor_children(root).collect())
        );
        assert_eq!(ev.budget.visits.get(), 0);
    }

    #[test]
    fn positional_axis_early_stop_charges_collected_and_filtered_nodes() {
        let d = Document::parse(StringEventReader::from_str("<r><a/><b/><c/></r>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let root = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let expected = d.cursor_children(root).nth(1).unwrap();
        let step = Step::new(Axis::Child, NodeTest::AnyNode, vec![Expr::Number(2.0)]);

        ev.budget.visits.set(4);
        assert_eq!(
            ev.step_nodes(NodeRef::new(ev.doc, root), &step, &ResolvedTest::Any, None)
                .unwrap(),
            vec![expected]
        );
        assert_eq!(ev.budget.visits.get(), 0);

        let full_step = Step::new(
            Axis::Child,
            NodeTest::AnyNode,
            vec![Expr::Literal(String::from("keep").into())],
        );
        ev.budget.visits.set(6);
        assert_eq!(
            ev.step_nodes(
                NodeRef::new(ev.doc, root),
                &full_step,
                &ResolvedTest::Any,
                None,
            )
            .unwrap()
            .len(),
            3
        );
        assert_eq!(ev.budget.visits.get(), 0);
    }

    #[test]
    fn candidate_compaction_handles_initial_equal_and_distinct_batches() {
        let mut xml = String::from("<r>");
        for _ in 0..256 {
            xml.push_str("<n/>");
        }
        xml.push_str("</r>");
        let d = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let unique: Vec<NodeHandle> = d
            .cursor_children(
                d.document_element_handle()
                    .map(crate::dom::ElementHandle::as_node)
                    .unwrap(),
            )
            .collect();

        let mut below = vec![unique[0]];
        let mut below_at = 2;
        let mut below_prefix = 0;
        assert!(!ev.compact_nodeset_candidates(&mut below, &mut below_at, &mut below_prefix));
        assert_eq!(below, vec![unique[0]]);
        assert_eq!(below_at, 2);
        assert_eq!(below_prefix, 0);

        let mut above = vec![unique[2], unique[1], unique[0]];
        let mut above_at = 2;
        let mut above_prefix = 0;
        assert!(ev.compact_nodeset_candidates(&mut above, &mut above_at, &mut above_prefix));
        assert_eq!(above, unique[..3]);
        assert_eq!(above_prefix, 3);

        let mut nodes: Vec<NodeHandle> = unique[..128]
            .iter()
            .rev()
            .flat_map(|&node| [node, node])
            .collect();
        let mut compact_at = NODESET_COMPACT_INTERVAL;
        let mut sorted_prefix_len = 0;
        assert!(ev.compact_nodeset_candidates(&mut nodes, &mut compact_at, &mut sorted_prefix_len));
        assert_eq!(nodes, unique[..128]);
        assert_eq!(sorted_prefix_len, 128);
        assert_eq!(compact_at, 128 + NODESET_COMPACT_INTERVAL);

        nodes.extend(unique[..128].iter().rev().flat_map(|&node| [node, node]));
        assert!(ev.compact_nodeset_candidates(&mut nodes, &mut compact_at, &mut sorted_prefix_len));
        assert_eq!(nodes, unique[..128]);
        assert_eq!(sorted_prefix_len, 128);
        assert_eq!(compact_at, 128 + NODESET_COMPACT_INTERVAL);

        nodes.extend(unique[128..].iter().rev().flat_map(|&node| [node, node]));
        assert!(ev.compact_nodeset_candidates(&mut nodes, &mut compact_at, &mut sorted_prefix_len));
        assert_eq!(nodes, unique);
        assert_eq!(sorted_prefix_len, 256);
        assert_eq!(compact_at, 256 + NODESET_COMPACT_INTERVAL);
    }

    #[test]
    fn inherited_attribute_shadowing_compares_full_expanded_names() {
        let d = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:p="urn:p" xmlns:q="urn:q" p:name="one" q:name="two"><c/></r>"#,
        ))
        .unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let root = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let inherited: Vec<NodeHandle> = d
            .cursor_attributes(root)
            .filter(|&a| d.local_name(a) == Some("name"))
            .collect();
        let child = d.cursor_children(root).next().unwrap();
        let ev = Evaluator {
            origin: child,
            inherited_attributes: &inherited,
            ..evaluator(&d, &namespaces, &variables)
        };

        let attrs = ev.attribute_axis(NodeRef::new(ev.doc, child));
        assert_eq!(attrs.len(), 2);
        assert_eq!(attrs, inherited);
    }

    #[test]
    fn wide_inherited_attribute_axes_preserve_shadowing_order_and_early_break() {
        use core::fmt::Write as _;

        let mut xml =
            String::from("<r xmlns:p='urn:p' xmlns:q='urn:q' a='outer' p:same='p' q:same='q'");
        for index in 0..32 {
            write!(xml, " n{index}='value'").unwrap();
        }
        xml.push_str("><c a='own' q:same='own-q'/></r>");
        let document =
            Document::parse(crate::stream::adapters::StringEventReader::from_str(&xml)).unwrap();
        assert!(document.storage_has_checked_names());
        let parent = document.document_element().unwrap();
        let child = parent.as_node().child_elements().next().unwrap();
        let mut inherited: Vec<_> = parent
            .attributes()
            .map(|attribute| attribute.as_node().handle())
            .collect();
        inherited.extend_from_within(..);
        let expected: Vec<_> = child
            .attributes()
            .chain(parent.attributes().filter(|attribute| {
                attribute.local_name() != "a" && attribute.namespace_uri() != Some("urn:q")
            }))
            .map(|attribute| attribute.as_node().handle())
            .collect();
        let context = Context::new();
        let mut evaluator =
            crate::xpath::xpath::evaluator(&document, child.as_node().handle(), &context, None);
        evaluator.inherited_attributes = &inherited;
        let mut actual = Vec::new();
        assert_eq!(
            evaluator.for_each_attribute(child.as_node(), &mut |attribute| {
                actual.push(attribute.handle());
                ControlFlow::Continue(())
            }),
            ControlFlow::Continue(())
        );
        assert_eq!(actual, expected);
        actual.clear();
        assert_eq!(
            evaluator.for_each_attribute(child.as_node(), &mut |attribute| {
                actual.push(attribute.handle());
                if actual.len() == 3 {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            }),
            ControlFlow::Break(())
        );
        assert_eq!(actual, expected[..3]);
    }

    #[test]
    fn inherited_attributes_are_counted_once_and_sorted_into_document_order() {
        let d = Document::parse(StringEventReader::from_str(
            r#"<r a="parent"><c b="own"/></r>"#,
        ))
        .unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let root = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let inherited: Vec<NodeHandle> = d.cursor_attributes(root).collect();
        let child = d.cursor_children(root).next().unwrap();
        let ev = Evaluator {
            origin: child,
            inherited_attributes: &inherited,
            ..evaluator(&d, &namespaces, &variables)
        };
        let ctx = DynCtx {
            node: child,
            position: 1,
            size: 1,
            locals: None,
        };
        let eval = |expression: &str| ev.eval(&parse(expression).unwrap(), &ctx).unwrap();

        assert_eq!(eval("count(ancestor-or-self::*/@a)"), Value::Num(1.0));
        assert_eq!(eval("count(ancestor-or-self::*/@a | /..)"), Value::Num(1.0));
        assert_eq!(eval("string(@*)"), Value::Str("parent".into()));
        assert_eq!(eval("string(@*)"), eval("string(@* | /..)"));
    }

    // coverage:off — the assertion's panic arm is test-only.
    #[test]
    fn final_normalization_runs_after_a_small_batch_follows_compaction() {
        let mut xml = String::from("<r><c/>");
        for _ in 0..256 {
            xml.push_str("<item/>");
        }
        xml.push_str("<c/><tail/></r>");
        let d = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let ctx = DynCtx {
            node: d.root_handle().as_node(),
            position: 1,
            size: 1,
            locals: None,
        };

        for expression in ["/r/c/following::*", "/r/c/following::*[true()]"] {
            let Value::Nodes(nodes) = ev.eval(&parse(expression).unwrap(), &ctx).unwrap() else {
                panic!("path must produce nodes");
            };
            assert_eq!(nodes.len(), 258);
            assert!(
                nodes
                    .windows(2)
                    .all(|pair| { d.document_order(pair[0], pair[1]) == Ordering::Less }),
                "{expression}"
            );
        }
    }
    // coverage:on

    #[test]
    fn existence_walk_charges_exact_visits_and_applies_predicates() {
        let d = Document::parse(StringEventReader::from_str("<r><a/><a><b/></a></r>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let ctx = DynCtx {
            node: d
                .document_element_handle()
                .map(crate::dom::ElementHandle::as_node)
                .unwrap(),
            position: 1,
            size: 1,
            locals: None,
        };

        ev.budget.visits.set(3);
        assert!(
            ev.eval_boolean(&parse("child::a/child::b").unwrap(), &ctx)
                .unwrap()
        );
        assert_eq!(ev.budget.visits.get(), 0);

        ev.budget.visits.set(4);
        assert!(
            !ev.eval_boolean(&parse("child::a[false()]/child::b").unwrap(), &ctx)
                .unwrap()
        );
        assert_eq!(ev.budget.visits.get(), 0);
    }

    #[test]
    fn existence_walk_resolves_steps_beyond_its_resolved_prefix() {
        let d = Document::parse(StringEventReader::from_str(
            "<r><a><b><c><d><e><f><g><h><i><j/></i><x><k/></x></h></g></f></e></d></c></b></a></r>",
        ))
        .unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let ctx = DynCtx {
            node: d
                .document_element_handle()
                .map(crate::dom::ElementHandle::as_node)
                .unwrap(),
            position: 1,
            size: 1,
            locals: None,
        };
        for (path, expected) in [
            ("a/b/c/d/e/f/g/h/i/j", true),
            ("a/b/c/d/e/f/g/h/x/k", true),
            ("a/b/c/d/e/f/g/h/i/k", false),
            ("a/b/c/d/e/f/g/h/x/j", false),
            ("a/b/c/d/e/f/g/h/*[2]/k", true),
        ] {
            assert_eq!(
                ev.eval_boolean(&parse(path).unwrap(), &ctx).unwrap(),
                expected,
                "{path}"
            );
        }
    }

    #[test]
    fn filters_keep_a_variable_node_set_in_its_given_order_and_sort_trailing_axis_results() {
        let d =
            Document::parse(StringEventReader::from_str("<r><a><x/></a><b><y/></b></r>")).unwrap();
        let namespaces = BTreeMap::new();
        let root = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let a = d.cursor_children(root).next().unwrap();
        let b = d.cursor_children(root).nth(1).unwrap();
        let x = d.cursor_children(a).next().unwrap();
        let y = d.cursor_children(b).next().unwrap();
        let mut variables = BTreeMap::new();
        variables.insert(
            CompactString::from("nodes"),
            Arc::new(Value::Nodes(vec![y, x, y])),
        );
        let ev = evaluator(&d, &namespaces, &variables);
        let ctx = DynCtx {
            node: root,
            position: 1,
            size: 1,
            locals: None,
        };

        // `Value::Nodes` is documented as already sorted, so a filter does not sort it again.
        let kept = Expr::Filter {
            primary: Box::new(Expr::Var(CompactString::from("nodes"))),
            predicates: vec![Expr::Literal(CompactString::from("keep"))],
            steps: Vec::new(),
        };
        assert_eq!(ev.eval(&kept, &ctx).unwrap(), Value::Nodes(vec![y, x, y]));

        let ancestors = Expr::Filter {
            primary: Box::new(Expr::Var(CompactString::from("nodes"))),
            predicates: vec![Expr::Literal(CompactString::from("keep"))],
            steps: vec![Step::new(Axis::Ancestor, NodeTest::AnyNode, Vec::new())],
        };
        assert_eq!(
            ev.eval(&ancestors, &ctx).unwrap(),
            Value::Nodes(vec![d.root_handle().as_node(), root, a, b])
        );
    }

    #[test]
    fn iteration_constructs_charge_one_item_at_the_exact_boundary() {
        let d = Document::parse(StringEventReader::from_str("<r><a/></r>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let mut ev = evaluator(&d, &namespaces, &variables);
        let ctx = DynCtx {
            node: d
                .document_element_handle()
                .map(crate::dom::ElementHandle::as_node)
                .unwrap(),
            position: 1,
            size: 1,
            locals: None,
        };

        ev.budget.items.set(1);
        assert_eq!(
            ev.eval_quantified(
                false,
                "v",
                &Expr::Number(1.0),
                &Expr::Literal(CompactString::from("yes")),
                &ctx
            )
            .unwrap(),
            Value::Bool(true)
        );
        assert_eq!(ev.budget.items.get(), 0);

        ev.budget.items.set(1);
        let before_simple_map = ev.budget.materialization.remaining();
        assert_eq!(
            ev.eval_simple_map(
                &Expr::Path {
                    absolute: false,
                    steps: Vec::new(),
                },
                &Expr::Number(7.0),
                &ctx
            )
            .unwrap(),
            Value::Num(7.0)
        );
        assert_eq!(ev.budget.items.get(), 0);
        let simple_map_mat = before_simple_map - ev.budget.materialization.remaining();
        assert!(simple_map_mat >= size_of::<Value>());

        ev.budget.items.set(1);
        ev.budget.materialization = MaterializationBudget::new(simple_map_mat - 1);
        let err = ev
            .eval_simple_map(
                &Expr::Path {
                    absolute: false,
                    steps: Vec::new(),
                },
                &Expr::Number(7.0),
                &ctx,
            )
            .unwrap_err();
        assert_eq!(err.category(), crate::ErrorCategory::ResourceLimit);
        ev.budget.materialization = MaterializationBudget::default();

        ev.budget.items.set(1);
        assert_eq!(
            ev.eval_for(
                "v",
                &Expr::Number(1.0),
                &Expr::Var(CompactString::from("v")),
                &ctx
            )
            .unwrap(),
            Value::Seq(vec![Value::Num(1.0)])
        );
        assert_eq!(ev.budget.items.get(), 0);
    }

    #[test]
    fn defensive_private_branches_return_false() {
        let d = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        assert!(
            !ev.compare_nodeset(BinOp::Eq, &Value::Bool(false), &Value::Bool(false), false)
                .expect("bounded values")
        );
        assert!(!num_rel(BinOp::Or, 1.0, 2.0));
    }

    #[test]
    fn xml_lang_reads_the_namespaced_attribute() {
        let without_lang =
            Document::parse(StringEventReader::from_str(r#"<r id="plain"/>"#)).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&without_lang, &namespaces, &variables);
        assert_eq!(
            ev.xml_lang(NodeRef::new(
                ev.doc,
                without_lang
                    .document_element_handle()
                    .map(crate::dom::ElementHandle::as_node)
                    .unwrap()
            ))
            .expect("bounded values"),
            None
        );

        let d = Document::parse(StringEventReader::from_str(r#"<r xml:lang="en-US"/>"#)).unwrap();
        let ev = evaluator(&d, &namespaces, &variables);

        assert_eq!(
            ev.xml_lang(NodeRef::new(
                ev.doc,
                d.document_element_handle()
                    .map(crate::dom::ElementHandle::as_node)
                    .unwrap()
            ))
            .expect("bounded values")
            .as_deref(),
            Some("en-US")
        );
    }

    #[test]
    fn private_axis_helpers_cover_all_axis_arms() {
        let d = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:p="urn:p" id="r" p:att="v"><a><b/><c/></a><d/><e/></r>"#,
        ))
        .unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let r = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let a = d.cursor_children(r).next().unwrap();
        let d_el = d.cursor_children(r).nth(1).unwrap();
        let e = d.cursor_children(r).nth(2).unwrap();
        let b = d.cursor_children(a).next().unwrap();

        assert_eq!(ev.axis_nodes(NodeRef::new(ev.doc, r), Axis::Child).len(), 3);
        assert!(
            ev.axis_nodes(NodeRef::new(ev.doc, r), Axis::Descendant)
                .len()
                >= 4
        );
        assert!(
            ev.axis_nodes(NodeRef::new(ev.doc, r), Axis::DescendantOrSelf)
                .contains(&r)
        );
        assert_eq!(
            ev.axis_nodes(NodeRef::new(ev.doc, a), Axis::SelfAxis),
            vec![a]
        );
        assert_eq!(
            ev.axis_nodes(NodeRef::new(ev.doc, a), Axis::Parent),
            vec![r]
        );
        assert!(
            ev.axis_nodes(NodeRef::new(ev.doc, b), Axis::Ancestor)
                .contains(&a)
        );
        assert!(
            ev.axis_nodes(NodeRef::new(ev.doc, b), Axis::AncestorOrSelf)
                .contains(&b)
        );
        assert_eq!(
            ev.axis_nodes(NodeRef::new(ev.doc, a), Axis::FollowingSibling),
            vec![d_el, e]
        );
        assert_eq!(
            ev.axis_nodes(NodeRef::new(ev.doc, d_el), Axis::PrecedingSibling),
            vec![a]
        );
        assert_ne!(
            (ev.axis_nodes(NodeRef::new(ev.doc, r), Axis::Attribute)).len(),
            0
        );
        assert_ne!(
            (ev.axis_nodes(NodeRef::new(ev.doc, r), Axis::Namespace)).len(),
            0
        );
        assert!(
            ev.axis_nodes(NodeRef::new(ev.doc, a), Axis::Following)
                .contains(&d_el)
        );
        assert!(
            ev.axis_nodes(NodeRef::new(ev.doc, d_el), Axis::Preceding)
                .contains(&a)
        );

        assert!(ev.axis_any(NodeRef::new(ev.doc, r), Axis::Child, |n| n.handle() == a));
        assert!(
            ev.axis_any(NodeRef::new(ev.doc, r), Axis::Descendant, |n| n.handle()
                == b)
        );
        assert!(ev.axis_any(
            NodeRef::new(ev.doc, r),
            Axis::DescendantOrSelf,
            |n| n.handle() == r
        ));
        assert!(ev.axis_any(NodeRef::new(ev.doc, a), Axis::SelfAxis, |n| n.handle() == a));
        assert!(ev.axis_any(NodeRef::new(ev.doc, a), Axis::Parent, |n| n.handle() == r));
        assert!(ev.axis_any(NodeRef::new(ev.doc, b), Axis::Ancestor, |n| n.handle() == a));
        assert!(ev.axis_any(
            NodeRef::new(ev.doc, b),
            Axis::AncestorOrSelf,
            |n| n.handle() == b
        ));
        assert!(ev.axis_any(
            NodeRef::new(ev.doc, a),
            Axis::FollowingSibling,
            |n| n.handle() == d_el
        ));
        assert!(ev.axis_any(
            NodeRef::new(ev.doc, a),
            Axis::FollowingSibling,
            |n| n.handle() == e
        ));
        assert!(!ev.axis_any(NodeRef::new(ev.doc, e), Axis::FollowingSibling, |_| true));
        assert!(ev.axis_any(
            NodeRef::new(ev.doc, d_el),
            Axis::PrecedingSibling,
            |n| n.handle() == a
        ));
        assert!(ev.axis_any(
            NodeRef::new(ev.doc, e),
            Axis::PrecedingSibling,
            |n| n.handle() == a
        ));
        assert!(!ev.axis_any(NodeRef::new(ev.doc, a), Axis::PrecedingSibling, |_| true));
        assert!(ev.axis_any(NodeRef::new(ev.doc, r), Axis::Attribute, |_| true));
        assert!(ev.axis_any(NodeRef::new(ev.doc, r), Axis::Namespace, |_| true));
        assert!(
            ev.axis_any(NodeRef::new(ev.doc, a), Axis::Following, |n| n.handle()
                == d_el)
        );
        assert!(
            ev.axis_any(NodeRef::new(ev.doc, d_el), Axis::Preceding, |n| n.handle()
                == a)
        );

        assert_eq!(leading_position(&[Expr::Number(3.0)]), Some(3));
        let fast = ev
            .step_nodes(
                NodeRef::new(ev.doc, r),
                &Step::new(Axis::Child, NodeTest::AnyNode, vec![Expr::Number(2.0)]),
                &ResolvedTest::Any,
                None,
            )
            .unwrap();
        assert_eq!(fast, vec![d_el]);
    }

    #[test]
    fn private_node_test_helpers_cover_slow_and_resolved_paths() {
        let d = Document::parse(StringEventReader::from_str(r#"<?top data?><r xmlns:p="urn:p" id="r" p:att="v">text<!--c--><?go data?><p:child/></r>"#))
        .unwrap();
        let mut namespaces = BTreeMap::new();
        namespaces.insert(CompactString::from("p"), CompactString::from("urn:p"));
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let r = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let descendants = ev.axis_nodes(NodeRef::new(ev.doc, r), Axis::Descendant);
        let text = descendants
            .iter()
            .copied()
            .find(|&n| d.kind(n) == NodeKind::Text)
            .unwrap();
        let comment = descendants
            .iter()
            .copied()
            .find(|&n| d.kind(n) == NodeKind::Comment)
            .unwrap();
        let pi = descendants
            .iter()
            .copied()
            .find(|&n| d.kind(n) == NodeKind::ProcessingInstruction)
            .unwrap();
        let child = descendants
            .iter()
            .copied()
            .find(|&n| d.local_name(n) == Some("child"))
            .unwrap();
        let attrs = ev.axis_nodes(NodeRef::new(ev.doc, r), Axis::Attribute);
        let plain_attr = attrs
            .iter()
            .copied()
            .find(|&n| d.local_name(n) == Some("id"))
            .unwrap();
        let prefixed_attr = attrs
            .iter()
            .copied()
            .find(|&n| d.local_name(n) == Some("att"))
            .unwrap();
        let ns = ev.axis_nodes(NodeRef::new(ev.doc, r), Axis::Namespace)[0];

        assert!(ev.matches(
            NavigatorExt::node(ev.doc, r).expect("source node"),
            &NodeTest::AnyNode,
            Axis::Child
        ));
        assert!(ev.matches(
            NavigatorExt::node(ev.doc, text).expect("source node"),
            &NodeTest::Text,
            Axis::Child
        ));
        assert!(ev.matches(
            NavigatorExt::node(ev.doc, comment).expect("source node"),
            &NodeTest::Comment,
            Axis::Child
        ));
        assert!(ev.matches(
            NavigatorExt::node(ev.doc, pi).expect("source node"),
            &NodeTest::Pi(None),
            Axis::Child
        ));
        assert!(ev.matches(
            NavigatorExt::node(ev.doc, pi).expect("source node"),
            &NodeTest::Pi(Some(String::from("go").into())),
            Axis::Child
        ));
        assert!(!ev.matches(
            NavigatorExt::node(ev.doc, pi).expect("source node"),
            &NodeTest::Pi(Some(String::from("other").into())),
            Axis::Child
        ));
        assert!(ev.matches(
            NavigatorExt::node(ev.doc, plain_attr).expect("source node"),
            &NodeTest::Name {
                prefix: None,
                local: Some(String::from("id").into()),
            },
            Axis::Attribute
        ));
        assert!(ev.matches(
            NavigatorExt::node(ev.doc, prefixed_attr).expect("source node"),
            &NodeTest::Name {
                prefix: Some(String::from("p").into()),
                local: Some(String::from("att").into()),
            },
            Axis::Attribute
        ));
        assert!(!ev.matches(
            NavigatorExt::node(ev.doc, r).expect("source node"),
            &NodeTest::Name {
                prefix: None,
                local: Some(String::from("id").into()),
            },
            Axis::Attribute
        ));
        assert!(!ev.matches(
            NavigatorExt::node(ev.doc, r).expect("source node"),
            &NodeTest::Name {
                prefix: None,
                local: None,
            },
            Axis::Attribute
        ));
        assert!(ev.matches(
            NavigatorExt::node(ev.doc, ns).expect("source node"),
            &NodeTest::Name {
                prefix: None,
                local: None,
            },
            Axis::Namespace
        ));
        assert!(ev.matches(
            NavigatorExt::node(ev.doc, ns).expect("source node"),
            &NodeTest::Name {
                prefix: None,
                local: Some(String::from("p").into()),
            },
            Axis::Namespace
        ));
        assert!(!ev.matches(
            NavigatorExt::node(ev.doc, ns).expect("source node"),
            &NodeTest::Name {
                prefix: Some(String::from("p").into()),
                local: Some(String::from("p").into()),
            },
            Axis::Namespace
        ));
        assert!(ev.matches(
            NavigatorExt::node(ev.doc, child).expect("source node"),
            &NodeTest::Name {
                prefix: Some(String::from("p").into()),
                local: Some(String::from("child").into()),
            },
            Axis::Child
        ));
        assert!(ev.matches(
            NavigatorExt::node(ev.doc, child).expect("source node"),
            &NodeTest::Name {
                prefix: Some(String::from("p").into()),
                local: None,
            },
            Axis::Child
        ));
        assert!(!ev.matches(
            NavigatorExt::node(ev.doc, child).expect("source node"),
            &NodeTest::Name {
                prefix: Some(String::from("missing").into()),
                local: Some(String::from("child").into()),
            },
            Axis::Child
        ));

        let local = d.interner().get("r").unwrap();
        let resolved = ResolvedTest::Name {
            principal: NodeKind::Element,
            local: LocalTest::Exact(local),
            ns: NsTest::NoNs,
        };
        assert!(ev.matches_resolved(
            NavigatorExt::node(ev.doc, r).expect("source node"),
            &resolved,
            &NodeTest::Name {
                prefix: None,
                local: Some(String::from("r").into()),
            },
            Axis::Child
        ));
        let never_ns = ResolvedTest::Name {
            principal: NodeKind::Element,
            local: LocalTest::Wildcard,
            ns: NsTest::Never,
        };
        assert!(!ev.matches_resolved(
            NavigatorExt::node(ev.doc, r).expect("source node"),
            &never_ns,
            &NodeTest::AnyNode,
            Axis::Child
        ));
        assert!(Evaluator::<_>::ns_matches(
            NodeRef::new(ev.doc, r),
            &NsTest::Any
        ));
        assert!(!Evaluator::<_>::ns_matches(
            NodeRef::new(ev.doc, r),
            &NsTest::Never
        ));
    }

    #[test]
    fn pure_comparison_and_axis_helpers_pin_exact_values() {
        // `num_rel` covers every relational operator, including the `Ne` arm.
        assert!(num_rel(BinOp::Ne, 1.0, 2.0));
        assert!(!num_rel(BinOp::Ne, 1.0, 1.0));
        assert!(num_rel(BinOp::Lt, 1.0, 2.0));
        assert!(num_rel(BinOp::Ge, 2.0, 1.0));
        assert!(num_rel(BinOp::Ge, 2.0, 2.0));

        // `eq_ne_bool` `Eq`/`Ne` arms.
        assert!(eq_ne_bool(BinOp::Eq, true, true));
        assert!(!eq_ne_bool(BinOp::Eq, true, false));
        assert!(eq_ne_bool(BinOp::Ne, true, false));
        assert!(!eq_ne_bool(BinOp::Ne, true, true));

        // `is_reverse` classifies each axis exactly.
        assert!(is_reverse(Axis::Parent));
        assert!(is_reverse(Axis::Ancestor));
        assert!(is_reverse(Axis::PrecedingSibling));
        assert!(!is_reverse(Axis::Child));
        assert!(!is_reverse(Axis::Following));

        // `axis_yields_doc_order` for a forward vs reverse axis.
        assert!(axis_yields_doc_order(Axis::Child));
        assert!(axis_yields_doc_order(Axis::Following));
        assert!(!axis_yields_doc_order(Axis::Parent));
        assert!(!axis_yields_doc_order(Axis::Preceding));

        // `leading_position`: only a bare positive integer `[k]` qualifies.
        assert_eq!(leading_position(&[Expr::Number(3.0)]), Some(3));
        assert_eq!(leading_position(&[Expr::Number(0.0)]), None);
        assert_eq!(leading_position(&[Expr::Number(1.5)]), None);
        assert_eq!(
            leading_position(&[Expr::Literal(String::from("x").into())]),
            None
        );
    }

    #[test]
    fn core_function_arity_is_enforced_per_function() {
        for (name, min, max) in [
            ("last", 0, Some(0)),
            ("position", 0, Some(0)),
            ("true", 0, Some(0)),
            ("false", 0, Some(0)),
            ("current-date", 0, Some(0)),
            ("current-dateTime", 0, Some(0)),
            ("current-time", 0, Some(0)),
            ("count", 1, Some(1)),
            ("id", 1, Some(1)),
            ("lang", 1, Some(1)),
            ("boolean", 1, Some(1)),
            ("not", 1, Some(1)),
            ("sum", 1, Some(1)),
            ("floor", 1, Some(1)),
            ("ceiling", 1, Some(1)),
            ("round", 1, Some(1)),
            ("exists", 1, Some(1)),
            ("empty", 1, Some(1)),
            ("data", 1, Some(1)),
            ("upper-case", 1, Some(1)),
            ("lower-case", 1, Some(1)),
            ("abs", 1, Some(1)),
            ("avg", 1, Some(1)),
            ("min", 1, Some(1)),
            ("max", 1, Some(1)),
            ("distinct-values", 1, Some(1)),
            ("local-name", 0, Some(1)),
            ("namespace-uri", 0, Some(1)),
            ("name", 0, Some(1)),
            ("string", 0, Some(1)),
            ("string-length", 0, Some(1)),
            ("normalize-space", 0, Some(1)),
            ("number", 0, Some(1)),
            ("concat", 2, None),
            ("starts-with", 2, Some(2)),
            ("contains", 2, Some(2)),
            ("substring-before", 2, Some(2)),
            ("substring-after", 2, Some(2)),
            ("ends-with", 2, Some(2)),
            ("substring", 2, Some(3)),
            ("translate", 3, Some(3)),
            ("string-join", 1, Some(2)),
        ] {
            let function = CoreFn::from_name(name).expect("known core function");
            for argc in 0..=4 {
                let result = validate_core_arity(Some(function), argc);
                if argc >= min && max.is_none_or(|max| argc <= max) {
                    assert_eq!(result, Ok(()), "{name}({argc} arguments)");
                } else {
                    assert_eq!(
                        result,
                        Err(Error::malformed_tag(Position::START).with_context(format!(
                            "wrong number of arguments for function '{name}': got {argc}"
                        ))),
                    );
                }
            }
        }
    }

    #[test]
    fn compare_and_str_pair_distinguish_node_set_and_boolean_operands() {
        let d = Document::parse(StringEventReader::from_str(
            "<r><n>1</n><n>2</n><n>3</n></r>",
        ))
        .unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let r = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let ns: Vec<NodeHandle> = d.cursor_children(r).collect();

        // A node-set/number `=` is an existential test (some `n` equals 3), not a whole-set coercion
        // (which would compare only the first node's value, `1`).
        assert!(
            ev.compare(BinOp::Eq, &Value::Nodes(ns), &Value::Num(3.0))
                .expect("bounded values")
        );
        let one = Value::Nodes(vec![d.cursor_children(r).next().unwrap()]);
        assert!(
            ev.compare(BinOp::Lt, &Value::Num(0.0), &one)
                .expect("bounded values")
        );
        assert!(
            ev.compare(BinOp::Lt, &one, &Value::Num(2.0))
                .expect("bounded values")
        );
        // A boolean operand forces boolean coercion: `true() = 2` is `true = boolean(2)` = true, not
        // the numeric `1 = 2`.
        assert!(
            ev.compare(BinOp::Eq, &Value::Bool(true), &Value::Num(2.0))
                .expect("bounded values")
        );
        // A number-vs-string `=` coerces the STRING to a number (`1.0 = number("1.0")`), not the
        // number to a string (`"1" = "1.0"`, which would be false).
        assert!(
            ev.compare(
                BinOp::Eq,
                &Value::Num(1.0),
                &Value::Str(String::from("1.0"))
            )
            .expect("bounded values")
        );
        // `str_pair` `Ne` on equal non-numeric strings is a string comparison (false), not a numeric
        // `NaN != NaN` (which would be true).
        assert!(!ev.str_pair(BinOp::Ne, "x", "x"));
    }

    #[test]
    fn eval_boolean_filter_with_predicates_is_not_reduced_to_its_primary() {
        let d = Document::parse(StringEventReader::from_str("<r><a/></r>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let r = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let ctx = DynCtx {
            node: r,
            position: 1,
            size: 1,
            locals: None,
        };
        // `(/r/a)[false()]` is an empty node-set (false); it must NOT collapse to its primary
        // `/r/a` (non-empty, true) just because the filter has no trailing steps.
        let expr = parse("(/r/a)[false()]").unwrap();
        assert!(!ev.eval_boolean(&expr, &ctx).unwrap());
    }

    #[test]
    fn descendant_name_index_fast_path_is_taken_only_for_descendant_axes() {
        let d = Document::parse(StringEventReader::from_str("<r><a/><b><a/></b></r>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let r = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let atom = d.interner().get("a").unwrap();
        let rt = ResolvedTest::Name {
            principal: NodeKind::Element,
            local: LocalTest::Exact(atom),
            ns: NsTest::Any,
        };

        // `descendant::a` qualifies for the element-name-index fast path and collects both `<a>`.
        let mut out = Vec::new();
        assert!(
            ev.try_descendant_name_index(&[r], Axis::Descendant, &rt, &mut out)
                .unwrap()
        );
        assert_eq!(out.len(), 2);
        // `descendant-or-self::a` qualifies too.
        let mut out2 = Vec::new();
        assert!(
            ev.try_descendant_name_index(&[r], Axis::DescendantOrSelf, &rt, &mut out2)
                .unwrap()
        );
        // A non-descendant axis does not qualify: the fast path declines (slow path is used).
        let mut out3 = Vec::new();
        assert!(
            !ev.try_descendant_name_index(&[r], Axis::Child, &rt, &mut out3)
                .unwrap()
        );

        let root_atom = d.interner().get("r").unwrap();
        let root_rt = ResolvedTest::Name {
            principal: NodeKind::Element,
            local: LocalTest::Exact(root_atom),
            ns: NsTest::Any,
        };
        let mut descendants = Vec::new();
        assert!(
            ev.try_descendant_name_index(&[r], Axis::Descendant, &root_rt, &mut descendants)
                .unwrap()
        );
        assert_eq!((descendants).len(), 0);
        let mut descendants_or_self = Vec::new();
        assert!(
            ev.try_descendant_name_index(
                &[r],
                Axis::DescendantOrSelf,
                &root_rt,
                &mut descendants_or_self
            )
            .unwrap()
        );
        assert_eq!(descendants_or_self, vec![r]);
    }

    #[test]
    fn private_type_and_lexical_helpers_pin_xpath2_semantics() {
        let d = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let ctx = DynCtx {
            node: d.root_handle().as_node(),
            position: 1,
            size: 1,
            locals: None,
        };
        let mut node_types = NodeTypes::default();
        node_types.insert(
            d.root_handle().as_node(),
            TypeChain::from(["untypedAtomic"]),
        );
        let typed_ev = Evaluator {
            node_types: Some(&node_types),
            ..evaluator(&d, &namespaces, &variables)
        };
        assert!(
            typed_ev
                .operand_type_chains(&Expr::Number(1.0), &ctx)
                .expect("bounded values")
                .is_none()
        );

        assert!(
            ev.value_compare(BinOp::ValueLt, &Value::Num(1.0), &Value::Num(2.0))
                .expect("bounded values")
        );
        assert!(
            ev.value_compare(
                BinOp::ValueEq,
                &Value::Str(String::from("a")),
                &Value::Str(String::from("a"))
            )
            .expect("bounded values")
        );
        assert!(
            !ev.value_compare(BinOp::Add, &Value::Num(1.0), &Value::Num(1.0))
                .expect("bounded values")
        );
        assert!(
            !ev.value_compare(
                BinOp::Add,
                &Value::Str(String::from("a")),
                &Value::Str(String::from("a"))
            )
            .expect("bounded values")
        );

        assert!(is_empty_seq(&Value::Nodes(Vec::new())));
        assert_eq!(
            value_items(
                &Value::Seq(vec![Value::Str(String::from("a")), Value::Num(2.0)]),
                &d,
                &MaterializationBudget::default(),
            )
            .expect("bounded values"),
            vec![String::from("a"), String::from("2")]
        );
        assert!(type_chain_matches(&["derived"], "item"));
        assert!(type_chain_matches(&["derived"], "derived"));
        assert!(!type_chain_matches(&["derived"], "other"));
        assert!(
            ev.instance_of_static(
                &Expr::Sequence(Vec::new()),
                &Value::Seq(Vec::new()),
                "string",
                '?'
            )
            .expect("bounded values")
        );
        assert!(
            !ev.instance_of_static(
                &Expr::Sequence(vec![Expr::Number(1.0), Expr::Number(2.0)]),
                &Value::Seq(vec![Value::Num(1.0), Value::Num(2.0)]),
                "decimal",
                ' '
            )
            .expect("bounded values")
        );
        assert!(
            !ev.instance_of_static(
                &Expr::Path {
                    absolute: false,
                    steps: Vec::new()
                },
                &Value::Str(String::from("node-derived")),
                "string",
                ' '
            )
            .expect("bounded values")
        );
        assert!(
            ev.instance_of_static(&Expr::Number(1.0), &Value::Num(1.0), "double", ' ')
                .expect("bounded values")
        );
        assert!(
            !ev.instance_of_static(
                &Expr::Literal(String::from("2026-08-26").into()),
                &Value::Str(String::from("2026-08-26")),
                "date",
                ' '
            )
            .expect("bounded values")
        );

        assert_eq!(
            static_atomic_type(&Expr::Literal(String::from("x").into())),
            "string"
        );
        assert_eq!(
            static_atomic_type(&Expr::Binary(
                BinOp::Add,
                Box::new(Expr::Number(1.0)),
                Box::new(Expr::Number(2.0))
            )),
            "decimal"
        );
        assert_eq!(
            static_atomic_type(&Expr::Binary(
                BinOp::Eq,
                Box::new(Expr::Number(1.0)),
                Box::new(Expr::Number(1.0))
            )),
            "boolean"
        );
        assert_eq!(
            static_atomic_type(&Expr::Func(String::from("xs:int").into(), Vec::new())),
            "int"
        );
        assert_eq!(
            static_atomic_type(&Expr::Func(String::from("unknown").into(), Vec::new())),
            "untypedAtomic"
        );

        for ty in [
            "int",
            "long",
            "short",
            "byte",
            "nonNegativeInteger",
            "positiveInteger",
            "nonPositiveInteger",
            "negativeInteger",
            "unsignedLong",
            "unsignedInt",
            "unsignedShort",
            "unsignedByte",
        ] {
            assert!(is_exact_numeric_type(ty));
        }
        assert_eq!(constructor_type("not-xs:int"), None);

        assert!(is_castable_to("+1.5", "decimal"));
        assert!(!is_castable_to(".", "decimal"));
        assert!(is_castable_to("2008-07-28T13:45:59Z", "dateTime"));
        assert!(!is_castable_to("2008-07-28", "dateTime"));
        assert!(is_castable_to("13:45:59-05:00", "time"));
        assert!(!is_castable_to("13:45", "time"));
        assert!(is_castable_to("-2008Z", "gYear"));
        assert!(!is_castable_to("year", "gYear"));
        assert!(is_castable_to("2008-07+05:00", "gYearMonth"));
        assert!(!is_castable_to("2008", "gYearMonth"));
        assert!(is_castable_to("name_1", "NCName"));
        assert!(!is_castable_to("1name", "NCName"));
        assert!(is_castable_to("anything", "duration"));
        assert_eq!(split_timezone("2008-01-01Z"), ("2008-01-01", "Z"));
        assert_eq!(
            split_timezone("2008-01-01T00:00:00-05:00"),
            ("2008-01-01T00:00:00", "-05:00")
        );

        assert!(matches!(
            dt_component_value("not a date", DtComponent::Year),
            Value::Seq(v) if v.is_empty()
        ));
        assert_eq!(strip_timezone("+0:00"), "+0:00");
        assert_eq!(strip_timezone("+00:00"), "");
        assert_eq!(strip_timezone("1+00:00"), "1");
        assert_eq!(dt_component("2008-01-01", DtComponent::Year), Some(2008.0));
        assert_eq!(
            dt_component("-2008-01-01", DtComponent::Year),
            Some(-2008.0)
        );
        assert_eq!(dt_component("13:45:59", DtComponent::Hours), Some(13.0));
        assert_eq!(dt_component("2008-01-01", DtComponent::Hours), None);
        assert_eq!(dt_component("13:45:59", DtComponent::Year), None);
        assert!(dt_component_for("unknown").is_none());
    }

    #[test]
    fn date_components_reject_missing_and_non_numeric_parts_without_panicking() {
        for source in [
            "",
            "2008",
            "2008-01",
            "2008T24:00:00",
            "2008-01T24:00:00",
            "bad-01-01T24:00:00",
            "2008-bad-01T24:00:00",
            "2008-01-badT24:00:00",
        ] {
            for component in [DtComponent::Year, DtComponent::Month, DtComponent::Day] {
                assert_eq!(dt_component(source, component), None, "{source}");
            }
        }
        for (source, component) in [
            ("24:00:00", DtComponent::Year),
            ("24:00:00", DtComponent::Month),
            ("24:00:00", DtComponent::Day),
            ("12:", DtComponent::Seconds),
            ("dateT", DtComponent::Minutes),
            ("12:bad:", DtComponent::Minutes),
        ] {
            assert_eq!(dt_component(source, component), None, "{source}");
        }
    }

    #[test]
    fn end_of_day_obeys_gregorian_centuries_and_year_boundaries() {
        for (year, month, day, expected) in [
            (2007.0, 2, 28, (2007.0, 3, 1)),
            (2008.0, 2, 28, (2008.0, 2, 29)),
            (2008.0, 2, 29, (2008.0, 3, 1)),
            (1900.0, 2, 28, (1900.0, 3, 1)),
            (2000.0, 2, 28, (2000.0, 2, 29)),
            (2000.0, 2, 29, (2000.0, 3, 1)),
            (2008.0, 12, 30, (2008.0, 12, 31)),
            (2008.0, 12, 31, (2009.0, 1, 1)),
            (-1.0, 12, 31, (0.0, 1, 1)),
        ] {
            assert_eq!(next_day(year, month, day), Some(expected));
        }
        for (month, day) in [(2, 30), (12, 0), (13, 1)] {
            assert_eq!(next_day(2008.0, month, day), None);
        }
    }

    #[test]
    fn bce_end_of_day_preserves_the_signed_year_and_advances_the_date() {
        for (source, month, day) in [
            ("-2008-07-28T24:00:00Z", 7.0, 29.0),
            ("-2008-02-28T24:00:00+05:00", 2.0, 29.0),
        ] {
            assert_eq!(dt_component(source, DtComponent::Year), Some(-2008.0));
            assert_eq!(dt_component(source, DtComponent::Month), Some(month));
            assert_eq!(dt_component(source, DtComponent::Day), Some(day));
            for component in [
                DtComponent::Hours,
                DtComponent::Minutes,
                DtComponent::Seconds,
            ] {
                assert_eq!(dt_component(source, component), Some(0.0));
            }
        }
    }

    #[test]
    fn default_namespace_and_unshadowed_inherited_attributes_match() {
        let d = Document::parse(StringEventReader::from_str(
            r#"<r xmlns="urn:def" xmlns:p="urn:p" p:inherited="outer"><child/><plain/></r>"#,
        ))
        .unwrap();
        let mut namespaces = BTreeMap::new();
        namespaces.insert(CompactString::from("p"), CompactString::from("urn:p"));
        let variables = BTreeMap::new();
        let r = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let child = d.cursor_children(r).next().unwrap();
        let inherited = d.cursor_attributes(r).next().unwrap();
        let inherited_attrs = [inherited];
        let ev = Evaluator {
            origin: child,
            default_element_ns: Some("urn:def"),
            inherited_attributes: &inherited_attrs,
            ..evaluator(&d, &namespaces, &variables)
        };

        assert!(ev.matches(
            NavigatorExt::node(ev.doc, r).expect("source node"),
            &NodeTest::Name {
                prefix: None,
                local: Some(String::from("r").into())
            },
            Axis::Child
        ));
        assert!(ev.matches(
            NavigatorExt::node(ev.doc, inherited).expect("source node"),
            &NodeTest::Name {
                prefix: Some(String::from("p").into()),
                local: Some(String::from("inherited").into())
            },
            Axis::Attribute
        ));
        let no_default_ev = evaluator(&d, &namespaces, &variables);
        assert!(!no_default_ev.matches(
            NavigatorExt::node(no_default_ev.doc, r).expect("source node"),
            &NodeTest::Name {
                prefix: None,
                local: Some(String::from("r").into())
            },
            Axis::Child
        ));
        assert_eq!(
            ev.axis_nodes(NodeRef::new(ev.doc, child), Axis::Attribute),
            vec![inherited]
        );
        assert_eq!(
            (ev.axis_nodes(
                NodeRef::new(ev.doc, d.root_handle().as_node()),
                Axis::Parent
            ))
            .len(),
            0
        );
        let ns = ev.axis_nodes(NodeRef::new(ev.doc, r), Axis::Namespace)[0];
        assert!(ev.matches(
            NavigatorExt::node(ev.doc, ns).expect("source node"),
            &NodeTest::Name {
                prefix: None,
                local: None
            },
            Axis::Namespace
        ));
        assert!(
            matches!(ev.in_scope_prefixes(NodeRef::new(ev.doc, r)).expect("bounded values"), Value::Seq(v) if v.len() >= 2)
        );
    }

    #[test]
    fn attribute_axis_does_not_apply_inherited_attributes_to_non_origin_nodes() {
        let d = Document::parse(StringEventReader::from_str(
            r#"<r attr="outer"><child/></r>"#,
        ))
        .unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let r = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let child = d.cursor_children(r).next().unwrap();
        let inherited = d.cursor_attributes(r).next().unwrap();
        let inherited_attrs = [inherited];
        let ev = Evaluator {
            origin: r,
            inherited_attributes: &inherited_attrs,
            ..evaluator(&d, &namespaces, &variables)
        };

        // `child` is not the origin, so the (non-empty) inherited-attribute list must not leak onto
        // it even though the guard's other half (`inherited_attributes.is_empty()`) is false.
        assert_eq!((ev.attribute_axis(NodeRef::new(ev.doc, child))).len(), 0);
    }

    #[test]
    fn attribute_axis_only_shadows_inherited_attributes_of_the_same_expanded_name() {
        // Own attribute shares the inherited one's local name but not its namespace: not shadowed.
        let d = Document::parse(StringEventReader::from_str(r#"<root xmlns:p="urn:p" xmlns:q="urn:q"><r q:inherited="own"/><donor p:inherited="donor"/></root>"#))
        .unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let root = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let r = d.cursor_children(root).next().unwrap();
        let donor = d.cursor_children(root).nth(1).unwrap();
        let donor_attr = d.cursor_attributes(donor).next().unwrap();
        let inherited_attrs = [donor_attr];
        let ev = Evaluator {
            origin: r,
            inherited_attributes: &inherited_attrs,
            ..evaluator(&d, &namespaces, &variables)
        };
        let axis = ev.attribute_axis(NodeRef::new(ev.doc, r));
        assert_eq!(axis.len(), 2);
        assert!(axis.contains(&donor_attr));

        // Own attribute shares the inherited one's namespace but not its local name: not shadowed.
        let d2 = Document::parse(StringEventReader::from_str(
            r#"<root xmlns:p="urn:p"><r p:shared="own"/><donor p:other="donor"/></root>"#,
        ))
        .unwrap();
        let root2 = d2
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let r2 = d2.cursor_children(root2).next().unwrap();
        let donor2 = d2.cursor_children(root2).nth(1).unwrap();
        let donor_attr2 = d2.cursor_attributes(donor2).next().unwrap();
        let inherited_attrs2 = [donor_attr2];
        let ev2 = Evaluator {
            origin: r2,
            inherited_attributes: &inherited_attrs2,
            ..evaluator(&d2, &namespaces, &variables)
        };
        let axis2 = ev2.attribute_axis(NodeRef::new(ev2.doc, r2));
        assert_eq!(axis2.len(), 2);
        assert!(axis2.contains(&donor_attr2));

        // Two inherited attributes with the same expanded name represent the same XSD attribute
        // use. The first one wins and the duplicate must not appear twice on the axis.
        let d3 = Document::parse(StringEventReader::from_str(
            r#"<root xmlns:p="urn:p"><r/><first p:shared="one"/><second p:shared="two"/></root>"#,
        ))
        .unwrap();
        let root3 = d3
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let r3 = d3.cursor_children(root3).next().unwrap();
        let first = d3.cursor_children(root3).nth(1).unwrap();
        let second = d3.cursor_children(root3).nth(2).unwrap();
        let first_attr = d3.cursor_attributes(first).next().unwrap();
        let second_attr = d3.cursor_attributes(second).next().unwrap();
        let inherited_attrs3 = [first_attr, second_attr];
        let ev3 = Evaluator {
            origin: r3,
            inherited_attributes: &inherited_attrs3,
            ..evaluator(&d3, &namespaces, &variables)
        };
        assert_eq!(
            ev3.attribute_axis(NodeRef::new(ev3.doc, r3)),
            vec![first_attr]
        );
    }

    #[test]
    fn existence_helper_falls_back_for_non_path_expressions() {
        let d = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let ctx = DynCtx {
            node: d.root_handle().as_node(),
            position: 1,
            size: 1,
            locals: None,
        };

        assert!(
            ev.eval_exists(&Expr::Literal(String::from("present").into()), &ctx)
                .unwrap()
        );
        assert!(!ev.eval_exists(&Expr::Number(0.0), &ctx).unwrap());
    }

    #[test]
    fn range_excludes_a_span_at_or_beyond_the_cap_and_computes_the_right_count() {
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let d = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let ev = evaluator(&d, &namespaces, &variables);
        let r = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let ctx = DynCtx {
            node: r,
            position: 1,
            size: 1,
            locals: None,
        };

        // `hi - lo` is a small span (well within the cap), but `hi + lo` is not: only `-` is the
        // correct span computation.
        let small_span = parse("500000 to 500003").unwrap();
        assert!(matches!(
            ev.eval(&small_span, &ctx),
            Ok(Value::Seq(v)) if v.len() == 4
        ));

        // `hi - lo` is a small span, but `hi / lo` reaches the cap: only `-` is correct here too.
        let div_trap = parse("0.001 to 1000");
        assert!(matches!(
            ev.eval(&div_trap.unwrap(), &ctx),
            Ok(Value::Seq(v)) if v.len() == 1001
        ));

        let maximum = parse("1 to 1000000").unwrap();
        assert!(matches!(
            ev.eval(&maximum, &ctx),
            Ok(Value::Seq(v)) if v.len() == 1_000_000
        ));

        let boundary = parse("0 to 1000000").unwrap();
        assert_eq!(
            ev.eval(&boundary, &ctx).unwrap_err().category(),
            crate::ErrorCategory::ResourceLimit
        );
        let descending = parse("1 to 0").unwrap();
        assert_eq!(ev.eval(&descending, &ctx).unwrap(), Value::Seq(vec![]));

        // `count`/`start` arithmetic: a small, easily hand-checked range.
        let small = parse("2 to 5").unwrap();
        assert_eq!(
            ev.eval(&small, &ctx).unwrap(),
            Value::Seq(vec![
                Value::Num(2.0),
                Value::Num(3.0),
                Value::Num(4.0),
                Value::Num(5.0),
            ])
        );
    }

    #[test]
    fn instance_of_static_cardinality_guard_only_allows_multiple_items_for_star_or_plus() {
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let d = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let ev = evaluator(&d, &namespaces, &variables);
        let expr = Expr::Literal(String::from("x").into());
        let two_items = Value::Seq(vec![
            Value::Str(String::from("x")),
            Value::Str(String::from("x")),
        ]);

        // Two items, no cardinality modifier: must not be an instance (would need `?`/`*` for zero,
        // or `+`/`*` for more than one).
        assert!(
            !ev.instance_of_static(&expr, &two_items, "string", ' ')
                .expect("bounded values")
        );

        // Two items, `+` modifier (one-or-more): matching type must be an instance.
        assert!(
            ev.instance_of_static(&expr, &two_items, "string", '+')
                .expect("bounded values")
        );
    }

    #[test]
    fn instance_of_static_untyped_atomic_only_matches_genuinely_untyped_values() {
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let d = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let ev = evaluator(&d, &namespaces, &variables);
        // A string literal's static type is "string", not "untypedAtomic".
        let expr = Expr::Literal(String::from("x").into());
        let value = Value::Str(String::from("x"));
        assert!(
            !ev.instance_of_static(&expr, &value, "untypedAtomic", ' ')
                .expect("bounded values")
        );
    }

    #[test]
    fn instance_of_static_final_check_requires_both_exact_type_and_safe_cross_cast() {
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let d = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let ev = evaluator(&d, &namespaces, &variables);

        // `actual == type_name`: an exact-type string always matches, regardless of castability.
        let lit_expr = Expr::Literal(String::from("hello").into());
        let str_value = Value::Str(String::from("hello"));
        assert!(
            ev.instance_of_static(&lit_expr, &str_value, "string", ' ')
                .expect("bounded values")
        );

        // Neither the exact type nor a safe (non-"string") cast: a decimal-typed number is not
        // castable to `xs:boolean`, so this must be false, not vacuously true.
        let num_expr = Expr::Number(5.0);
        let num_value = Value::Num(5.0);
        assert!(
            !ev.instance_of_static(&num_expr, &num_value, "boolean", ' ')
                .expect("bounded values")
        );
    }

    #[test]
    fn eval_simple_map_numbers_each_context_item_starting_at_one() {
        let d = Document::parse(StringEventReader::from_str("<r><a/><b/><c/></r>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let r = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let ctx = DynCtx {
            node: r,
            position: 1,
            size: 1,
            locals: None,
        };
        let expr = parse("child::*/position()").unwrap();
        assert_eq!(
            ev.eval(&expr, &ctx).unwrap(),
            Value::Seq(vec![Value::Num(1.0), Value::Num(2.0), Value::Num(3.0)])
        );
    }

    #[test]
    fn value_compare_treats_the_empty_sequence_operand_as_never_equal() {
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let d = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let ev = evaluator(&d, &namespaces, &variables);
        // Both operands' string-values are empty ("" from an empty seq, and a literal ""), so a
        // buggy `&&` short-circuit that skips the early return would wrongly compare them equal.
        assert!(
            !ev.value_compare(
                BinOp::ValueEq,
                &Value::Seq(vec![]),
                &Value::Str(String::new())
            )
            .expect("bounded values")
        );
        for empty in [Value::Seq(vec![]), Value::Nodes(vec![])] {
            for comparison in [
                BinOp::ValueEq,
                BinOp::ValueNe,
                BinOp::ValueLt,
                BinOp::ValueGt,
            ] {
                assert!(
                    !ev.value_compare(comparison, &Value::Str(String::new()), &empty)
                        .expect("right empty operand")
                );
                assert!(
                    !ev.value_compare(comparison, &empty, &Value::Str(String::new()))
                        .expect("left empty operand")
                );
            }
        }
    }

    #[test]
    fn value_compare_treats_a_whitespace_padded_operand_as_non_numeric() {
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let d = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let ev = evaluator(&d, &namespaces, &variables);
        // " 100 " parses numerically but carries surrounding whitespace, so it must compare as a
        // string against "100" (and differ), not numerically (and match).
        assert!(
            !ev.value_compare(
                BinOp::ValueEq,
                &Value::Str(String::from(" 100 ")),
                &Value::Str(String::from("100"))
            )
            .expect("bounded values")
        );
    }

    #[test]
    fn value_compare_treats_numerically_equal_but_textually_different_clean_strings_as_numbers() {
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let d = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let ev = evaluator(&d, &namespaces, &variables);
        // "1.0" and "1" are both clean (unpadded) numeric strings, so they must compare
        // numerically (equal), not as strings (unequal).
        assert!(
            ev.value_compare(
                BinOp::ValueEq,
                &Value::Str(String::from("1.0")),
                &Value::Str(String::from("1"))
            )
            .expect("bounded values")
        );
    }

    #[test]
    fn value_compare_only_takes_the_numeric_branch_when_both_operands_are_numbers() {
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let d = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let ev = evaluator(&d, &namespaces, &variables);
        // "!" is non-numeric (NaN); string comparison against "9" is `true` for `lt` (`!` < `9`
        // ASCII-wise), but the (buggy) numeric comparison `NaN < 9` is always `false`.
        assert!(
            ev.value_compare(
                BinOp::ValueLt,
                &Value::Str(String::from("!")),
                &Value::Str(String::from("9"))
            )
            .expect("bounded values")
        );
        // Same shape, mirrored: "9" is numeric, "!" is not; string `gt` is `true` ("9" > "!"
        // ASCII-wise), but `9 > NaN` is always `false`.
        assert!(
            ev.value_compare(
                BinOp::ValueGt,
                &Value::Str(String::from("9")),
                &Value::Str(String::from("!"))
            )
            .expect("bounded values")
        );
    }

    #[test]
    fn value_compare_lt_and_gt_are_strict_for_both_numeric_and_string_operands() {
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let d = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let ev = evaluator(&d, &namespaces, &variables);
        // Equal numeric operands: strict `<`/`>` must be false.
        assert!(
            !ev.value_compare(
                BinOp::ValueLt,
                &Value::Str(String::from("5")),
                &Value::Str(String::from("5"))
            )
            .expect("bounded values")
        );
        assert!(
            !ev.value_compare(
                BinOp::ValueGt,
                &Value::Str(String::from("5")),
                &Value::Str(String::from("5"))
            )
            .expect("bounded values")
        );
        // Equal non-numeric operands: strict `<`/`>` must be false in the string branch too.
        assert!(
            !ev.value_compare(
                BinOp::ValueLt,
                &Value::Str(String::from("abc")),
                &Value::Str(String::from("abc"))
            )
            .expect("bounded values")
        );
        assert!(
            !ev.value_compare(
                BinOp::ValueGt,
                &Value::Str(String::from("abc")),
                &Value::Str(String::from("abc"))
            )
            .expect("bounded values")
        );
    }

    #[test]
    fn walk_steps_sorts_and_dedups_nodes_from_overlapping_context_nodes() {
        let d = Document::parse(StringEventReader::from_str("<r><a><b/></a></r>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let r = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let a = d.cursor_children(r).next().unwrap();
        let b = d.cursor_children(a).next().unwrap();
        let ctx = DynCtx {
            node: b,
            position: 1,
            size: 1,
            locals: None,
        };
        // `ancestor-or-self::*` from `b` is `[b, a, r]`; `child::*` from each yields `b`'s own
        // child (none), `a`'s child `b`, and `r`'s child `a` — `a` and `b` both occur twice without
        // the final sort/dedup.
        let expr = parse("ancestor-or-self::*/child::*").unwrap();
        assert_eq!(ev.eval(&expr, &ctx).unwrap(), Value::Nodes(vec![a, b]));
    }

    #[test]
    fn walk_steps_sorts_a_single_reverse_order_axis_into_document_order() {
        let d = Document::parse(StringEventReader::from_str("<r><a/><b/><c/></r>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let r = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let mut children = d.cursor_children(r);
        let a = children.next().unwrap();
        let b = children.next().unwrap();
        let c = children.next().unwrap();
        let ctx = DynCtx {
            node: c,
            position: 1,
            size: 1,
            locals: None,
        };
        // `preceding-sibling::*`'s natural traversal order from `c` is nearest-first (`[b, a]`); a
        // single context node must still be sorted into document order (`[a, b]`).
        let expr = parse("preceding-sibling::*").unwrap();
        assert_eq!(ev.eval(&expr, &ctx).unwrap(), Value::Nodes(vec![a, b]));
        let filtered = parse("preceding-sibling::*[true()]").unwrap();
        assert_eq!(ev.eval(&filtered, &ctx).unwrap(), Value::Nodes(vec![a, b]));
    }

    // coverage:off -- test-only node-set shape assertion must fail for a non-node result.
    #[test]
    fn walk_steps_compacts_duplicate_reverse_axis_candidates() {
        let mut xml = String::from("<r>");
        for _ in 0..128 {
            xml.push_str("<item/>");
        }
        for _ in 0..128 {
            xml.push_str("<tail/>");
        }
        xml.push_str("</r>");
        let d = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let ctx = DynCtx {
            node: d.root_handle().as_node(),
            position: 1,
            size: 1,
            locals: None,
        };

        let expr = parse("//tail/preceding-sibling::item").unwrap();
        let Value::Nodes(nodes) = ev.eval(&expr, &ctx).unwrap() else {
            panic!("location path must produce a node-set");
        };
        assert_eq!(nodes.len(), 128);
        assert!(
            nodes.capacity() <= NODESET_COMPACT_INTERVAL * 2,
            "duplicate reverse-axis candidates retained too much capacity: {}",
            nodes.capacity()
        );
        assert!(
            nodes
                .windows(2)
                .all(|pair| { d.document_order(pair[0], pair[1]) == Ordering::Less }),
            "result must remain a document-order node-set"
        );
    }
    // coverage:on

    #[test]
    fn preceding_sibling_union_walks_once_per_parent_for_a_few_contexts() {
        let d = Document::parse(StringEventReader::from_str(
            "<r><a/><b><x/><y/><z/></b><c/><d/></r>",
        ))
        .unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let node = |name: &str| {
            d.cursor_descendants(d.root_handle().as_node())
                .find(|&n| d.local_name(n) == Some(name))
                .unwrap()
        };
        let ctx = DynCtx {
            node: node("r"),
            position: 1,
            size: 1,
            locals: None,
        };
        let eval = |source| ev.eval(&parse(source).unwrap(), &ctx).unwrap();

        // Four child visits, then one walk from `d` instead of one walk per context.
        ev.budget.visits.set(7);
        assert_eq!(
            eval("*/preceding-sibling::*"),
            Value::Nodes(["a", "b", "c"].map(node).to_vec())
        );
        assert_eq!(ev.budget.visits.get(), 0);

        // The contexts return to `r` after `b`'s children, and `d` still covers `a`, `b`, and `c`.
        ev.budget.visits.set(12);
        assert_eq!(
            eval("descendant::*/preceding-sibling::*"),
            Value::Nodes(["a", "b", "x", "y", "c"].map(node).to_vec())
        );
        assert_eq!(ev.budget.visits.get(), 0);

        ev.budget.visits.set(100);
        assert_eq!(
            eval("b/*[position() > 1]/preceding-sibling::*"),
            Value::Nodes(["x", "y"].map(node).to_vec())
        );
    }

    #[test]
    fn path_literal_comparison_matches_and_charges_like_its_operands() {
        let d = Document::parse(StringEventReader::from_str(
            r#"<r kind="match"><v>a</v><v>b<i/>c</v><w kind="other"/></r>"#,
        ))
        .unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let mut ev = evaluator(&d, &namespaces, &variables);
        let ctx = DynCtx {
            node: d
                .document_element_handle()
                .map(crate::dom::ElementHandle::as_node)
                .unwrap(),
            position: 1,
            size: 1,
            locals: None,
        };
        let cases = [
            ("@kind", "match"),
            ("@missing", "match"),
            ("v", "a"),
            ("v", "bc"),
            ("v", "z"),
            ("self::*", "abc"),
            (".", "x"),
            ("w/@kind", "other"),
        ];
        for (path, literal) in cases {
            let quoted = format!("'{literal}'");
            for (op, symbol) in [(BinOp::Eq, "="), (BinOp::Ne, "!=")] {
                for (left, right) in [(path, quoted.as_str()), (quoted.as_str(), path)] {
                    let source = format!("{left} {symbol} {right}");
                    let expr = parse(&source).unwrap();
                    let cost = || {
                        (
                            ev.budget.materialization.remaining(),
                            ev.budget.visits.get(),
                        )
                    };
                    let before = cost();
                    let fused = ev.eval(&expr, &ctx).unwrap();
                    let middle = cost();
                    let left_value = ev.eval(&parse(left).unwrap(), &ctx).unwrap();
                    let right_value = ev.eval(&parse(right).unwrap(), &ctx).unwrap();
                    let expected = ev.compare(op, &left_value, &right_value).unwrap();
                    let after = cost();
                    assert_eq!(fused, Value::Bool(expected), "{source}");
                    assert_eq!(ev.eval_boolean(&expr, &ctx).unwrap(), expected, "{source}");
                    assert_eq!(
                        (before.0 - middle.0, before.1 - middle.1),
                        (middle.0 - after.0, middle.1 - after.1),
                        "{source}"
                    );
                }
            }
        }
        assert_eq!(
            ev.eval(&parse("v[. = 'bc']").unwrap(), &ctx).unwrap(),
            ev.eval(&parse("v[2]").unwrap(), &ctx).unwrap()
        );

        // The operand that comes first is charged first.
        ev.budget.materialization = MaterializationBudget::new(1);
        ev.budget.visits.set(0);
        for (source, error) in [
            ("'ab' = v", "XPath materialization budget exceeded"),
            (
                "v = 'ab'",
                "XPath evaluation exceeded its node-traversal budget",
            ),
        ] {
            let result = ev.eval(&parse(source).unwrap(), &ctx);
            assert_eq!(result.unwrap_err().context(), Some(error), "{source}");
        }
    }

    #[test]
    fn axis_nodes_namespace_is_empty_for_a_non_element_node() {
        let d = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:p="urn:p">text</r>"#,
        ))
        .unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let r = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let text = d.cursor_children(r).next().unwrap();
        assert_eq!(
            (ev.axis_nodes(NodeRef::new(ev.doc, text), Axis::Namespace)).len(),
            0
        );
    }

    #[test]
    fn matches_default_element_ns_does_not_apply_to_an_attribute_name_test() {
        let d = Document::parse(StringEventReader::from_str(
            r#"<r xmlns="urn:def" attr="v"/>"#,
        ))
        .unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let r = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let attr = d.cursor_attributes(r).next().unwrap();
        let ev = Evaluator {
            default_element_ns: Some("urn:def"),
            ..evaluator(&d, &namespaces, &variables)
        };
        // The attribute is unprefixed and carries no namespace; the default *element* namespace
        // must not be applied to it.
        assert!(ev.matches(
            NavigatorExt::node(ev.doc, attr).expect("source node"),
            &NodeTest::Name {
                prefix: None,
                local: Some(String::from("attr").into())
            },
            Axis::Attribute
        ));
    }

    #[test]
    fn resolve_test_default_element_ns_does_not_apply_to_an_attribute_name_test() {
        let d = Document::parse(StringEventReader::from_str(
            r#"<r xmlns="urn:def" attr="v"/>"#,
        ))
        .unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = Evaluator {
            default_element_ns: Some("urn:def"),
            ..evaluator(&d, &namespaces, &variables)
        };
        let test = NodeTest::Name {
            prefix: None,
            local: Some(String::from("attr").into()),
        };
        assert!(matches!(
            ev.resolve_test(&test, Axis::Attribute),
            ResolvedTest::Name {
                principal: NodeKind::Attribute,
                ns: NsTest::NoNs,
                ..
            }
        ));
    }

    #[test]
    fn sort_dedup_sorts_a_reverse_order_set_into_document_order() {
        let d = Document::parse(StringEventReader::from_str("<r><a/><b/><c/></r>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let r = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let mut children = d.cursor_children(r);
        let a = children.next().unwrap();
        let b = children.next().unwrap();
        let c = children.next().unwrap();
        let mut v = vec![c, b, a];
        ev.sort_dedup(&mut v);
        assert_eq!(v, vec![a, b, c]);
    }

    // coverage:off -- test-only fixture-shape assertion must reject any missing child.
    #[test]
    fn compact_nodeset_candidates_normalizes_partial_overlap() {
        let d =
            Document::parse(StringEventReader::from_str("<r><a/><b/><c/><d/><e/></r>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let r = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let children: Vec<_> = d.cursor_children(r).collect();
        let [a, b, c, d_node, e] = children.as_slice() else {
            panic!("test document must have five children");
        };
        let mut nodes = vec![*a, *c, *e, *b, *c, *d_node];
        let mut compact_at = nodes.len();
        let mut sorted_prefix_len = 3;

        assert!(ev.compact_nodeset_candidates(&mut nodes, &mut compact_at, &mut sorted_prefix_len));

        assert_eq!(nodes, vec![*a, *b, *c, *d_node, *e]);
        assert_eq!(sorted_prefix_len, nodes.len());
    }
    // coverage:on

    // coverage:off -- test-only result-shape assertion must fail for a non-node result.
    #[test]
    fn exists_treats_an_empty_node_set_and_an_empty_seq_as_absent() {
        let d = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let r = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let ctx = DynCtx {
            node: r,
            position: 1,
            size: 1,
            locals: None,
        };
        let nodes_expr = parse("exists(child::nonexistent)").unwrap();
        assert!(matches!(ev.eval(&nodes_expr, &ctx), Ok(Value::Bool(false))));
        let seq_expr = parse("exists(2 to 1)").unwrap();
        assert!(matches!(ev.eval(&seq_expr, &ctx), Ok(Value::Bool(false))));
    }

    #[test]
    fn string_join_defaults_the_separator_when_omitted() {
        let d = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let r = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let ctx = DynCtx {
            node: r,
            position: 1,
            size: 1,
            locals: None,
        };
        let expr = parse(r#"string-join(("a", "b"))"#).unwrap();
        assert!(matches!(
            ev.eval(&expr, &ctx),
            Ok(Value::Str(s)) if &*s == "ab"
        ));
    }

    #[test]
    fn current_functions_share_the_same_date_and_time() {
        let d = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let r = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let ctx = DynCtx {
            node: r,
            position: 1,
            size: 1,
            locals: None,
        };
        let current = |function| {
            ev.eval(&parse(function).unwrap(), &ctx)
                .unwrap()
                .to_string_value(&d)
        };
        let datetime = current("current-dateTime()");
        let (date, time) = datetime.split_once('T').expect("dateTime lexical form");
        assert_eq!(current("current-date()"), date);
        assert_eq!(current("current-time()"), time);
        assert_eq!(current("current-dateTime()"), datetime);
    }

    #[test]
    fn fn_lang_requires_a_subtag_boundary_not_just_a_prefix_match() {
        let d = Document::parse(StringEventReader::from_str(r#"<r xml:lang="xy-us"/>"#)).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let r = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let ctx = DynCtx {
            node: r,
            position: 1,
            size: 1,
            locals: None,
        };
        // "xy-us" does not start with "en" at all: must not match.
        let expr = parse("lang('en')").unwrap();
        assert!(matches!(ev.eval(&expr, &ctx), Ok(Value::Bool(false))));

        let d2 =
            Document::parse(StringEventReader::from_str(r#"<r xml:lang="english"/>"#)).unwrap();
        let ev2 = evaluator(&d2, &namespaces, &variables);
        let r2 = d2
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let ctx2 = DynCtx {
            node: r2,
            position: 1,
            size: 1,
            locals: None,
        };
        // "english" starts with "en" but the following character is 'g', not '-': must not match.
        let expr2 = parse("lang('en')").unwrap();
        assert!(matches!(ev2.eval(&expr2, &ctx2), Ok(Value::Bool(false))));
    }

    #[test]
    fn xml_lang_requires_both_the_xml_namespace_and_the_lang_local_name() {
        let d =
            Document::parse(StringEventReader::from_str(r#"<r xml:space="preserve"/>"#)).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let r = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        // `xml:space` matches the namespace but not the local name "lang": must not be picked up.
        assert_eq!(
            ev.xml_lang(NodeRef::new(ev.doc, r))
                .expect("bounded values"),
            None
        );
    }

    #[test]
    fn validate_core_arity_string_join_rejects_zero_arguments() {
        assert!(validate_core_arity(CoreFn::from_name("string-join"), 0).is_err());
    }

    #[test]
    fn is_empty_seq_recognizes_an_empty_seq_value() {
        assert!(is_empty_seq(&Value::Seq(vec![])));
    }

    #[test]
    fn unwrap_atomization_does_not_unwrap_a_filter_with_predicates() {
        let filter = Expr::Filter {
            primary: Box::new(Expr::Literal(String::from("x").into())),
            predicates: vec![Expr::Number(1.0)],
            steps: vec![],
        };
        assert!(matches!(unwrap_atomization(&filter), Expr::Filter { .. }));
    }

    #[test]
    fn flatten_and_atomization_helpers_preserve_single_node_shape() {
        let d = Document::parse(StringEventReader::from_str("<r><a/></r>")).unwrap();
        let node = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        let mut out = Vec::new();
        ev.flatten_into(Value::Nodes(vec![node]), &mut out, false)
            .unwrap();
        assert_eq!(out, vec![Value::Nodes(vec![node])]);
        assert_eq!(value_cardinality(&Value::Str(String::from("one"))), 1);

        let primary = Expr::Path {
            absolute: false,
            steps: Vec::new(),
        };
        let filter = Expr::Filter {
            primary: Box::new(primary.clone()),
            predicates: Vec::new(),
            steps: Vec::new(),
        };
        assert_eq!(unwrap_atomization(&filter), &primary);

        let data = Expr::Func("data".into(), vec![primary.clone()]);
        assert_eq!(unwrap_atomization(&data), &primary);
    }

    #[test]
    fn is_exact_numeric_type_rejects_non_numeric_type_names() {
        assert!(!is_exact_numeric_type("string"));
    }

    #[test]
    fn is_castable_to_boolean_and_double_reject_non_lexical_forms() {
        assert!(!is_castable_to("garbage", "boolean"));
        assert!(!is_castable_to("garbage", "double"));
    }

    #[test]
    fn cast_to_numeric_and_boolean_types_produce_typed_values_not_strings() {
        assert!(matches!(cast_to("42", "integer"), Value::Num(n) if n == 42.0));
        assert!(matches!(cast_to("true", "boolean"), Value::Bool(true)));
    }

    #[test]
    fn is_lexical_decimal_requires_digits_on_both_sides_of_the_guard_and_the_dot() {
        // Leading dot, empty integer part: still a valid decimal.
        assert!(is_lexical_decimal(".5"));
        // Non-digit fractional part: not a valid decimal.
        assert!(!is_lexical_decimal("5.a"));
    }

    #[test]
    fn is_lexical_datetime_requires_both_the_date_and_time_parts_to_be_valid() {
        assert!(!is_lexical_datetime("2020-01-01Tbogus"));
    }

    #[test]
    fn is_lexical_time_requires_every_component_to_be_individually_valid() {
        // Hour is a single digit: invalid even though minutes/seconds are fine.
        assert!(!is_lexical_time("1:30:15"));
        // Seconds are a single digit before the dot: invalid even though hour/minute are fine.
        assert!(!is_lexical_time("12:30:1.5"));
    }

    #[test]
    fn is_two_digit_rejects_wrong_length_and_non_digit_strings() {
        assert!(!is_two_digit("abc"));
        assert!(!is_two_digit("123"));
    }

    #[derive(Default)]
    struct OrderProbe {
        comparisons: AtomicUsize,
        index_reads: AtomicUsize,
        sorts: SpinCell<Vec<usize>>,
        forward_sort: bool,
    }

    #[cfg(feature = "std")]
    #[test]
    fn path_predicates_resolve_each_step_once_for_all_candidates() {
        let xml = format!("<r>{}</r>", "<i id='present'/>".repeat(128));
        let document =
            Document::parse(crate::stream::adapters::StringEventReader::from_str(&xml)).unwrap();
        let query = crate::xpath::XPath::compile("/r/i[@id]").unwrap();
        let (value, resolutions) = Context::measure_campaign_work("step-resolution", || {
            query.evaluate(document.root().as_node()).unwrap()
        });
        let expected: Vec<_> = document
            .document_element()
            .unwrap()
            .as_node()
            .children()
            .map(NodeRef::handle)
            .collect();
        assert_eq!(value, Value::Nodes(expected));
        assert_eq!(resolutions.len(), 3);
    }

    #[test]
    fn monotonic_candidate_batches_sort_only_the_new_suffix() {
        let xml = format!("<r>{}</r>", "<g><i/></g>".repeat(4096));
        let document =
            Document::parse(crate::stream::adapters::StringEventReader::from_str(&xml)).unwrap();
        let root = document.document_element().unwrap().as_node();
        let probe = OrderProbe {
            forward_sort: true,
            ..OrderProbe::default()
        };
        let provider = PartialNameIndex(&document, false, false, Some(&probe));
        let context = Context::new();
        let ev = crate::xpath::xpath::evaluator(
            &provider,
            document.root_handle().as_node(),
            &context,
            None,
        );
        let result = ev
            .walk_steps(
                NodeRef::new(&provider, root.handle()),
                &[
                    Step::new(Axis::Child, NodeTest::AnyNode, vec![]),
                    Step::new(
                        Axis::Child,
                        NodeTest::AnyNode,
                        vec![Expr::Func("true".into(), vec![])],
                    ),
                ],
                None,
            )
            .unwrap();
        let expected: Vec<_> = root
            .children()
            .flat_map(NodeRef::children)
            .map(NodeRef::handle)
            .collect();
        assert_eq!(result, expected);
        assert!(
            probe
                .sorts
                .try_borrow_mut()
                .unwrap()
                .iter()
                .all(|&length| length <= NODESET_COMPACT_INTERVAL)
        );
    }

    #[test]
    fn indexed_descendant_predicates_keep_per_context_positions_and_partial_index_fallback() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:p='urn:p'><g><i id='a'/><other/><p:i/><i id='b'/></g>\
             <g><i id='c'/><i id='d'/></g></r>",
        ))
        .unwrap();
        let root = document.document_element().unwrap().as_node();
        let name = ExpandedName::no_namespace(document.interner().get("i").unwrap());
        let items: Vec<_> = root
            .descendants()
            .filter(|node| node.raw_expanded_name() == Some(name))
            .map(NodeRef::handle)
            .collect();
        let probe = OrderProbe::default();
        let provider = PartialNameIndex(&document, true, false, Some(&probe));
        for (expression, selected) in [
            ("descendant::i[@id]", vec![0, 1, 2, 3]),
            ("descendant::i[position() = last()]", vec![3]),
            ("g/descendant::i[last()]", vec![1, 3]),
            ("g/descendant-or-self::i[@id]", vec![0, 1, 2, 3]),
            ("//i[1]", vec![0, 2]),
            ("descendant::i[@id][2]", vec![1]),
        ] {
            let query = crate::xpath::XPath::compile(expression).unwrap();
            let expected = Value::Nodes(selected.into_iter().map(|index| items[index]).collect());
            assert_eq!(query.evaluate(root).unwrap(), expected, "{expression}");
            assert_eq!(
                query
                    .evaluate(NodeRef::new(&provider, root.handle()))
                    .unwrap(),
                expected,
                "{expression}"
            );
        }
        assert!(probe.index_reads.load(AtomicOrdering::Relaxed) > 0);
    }

    /// A document that claims an element-name index but answers it only for an element with no
    /// preceding sibling.
    struct PartialNameIndex<'a>(&'a Document, bool, bool, Option<&'a OrderProbe>);

    #[test]
    fn interrupted_campaign_candidate_compaction_bounds_retained_cross_products_and_avoids_resorting()
     {
        let xml = format!("<r>{}</r>", "<i/>".repeat(512));
        let document =
            Document::parse(crate::stream::adapters::StringEventReader::from_str(&xml)).unwrap();
        let root = document.document_element().unwrap().as_node();
        let probe = OrderProbe {
            forward_sort: true,
            ..OrderProbe::default()
        };
        let provider = PartialNameIndex(&document, false, false, Some(&probe));
        let context = Context::new();
        let ev = crate::xpath::xpath::evaluator(
            &provider,
            document.root_handle().as_node(),
            &context,
            None,
        );
        for predicates in [vec![], vec![Expr::Func("true".into(), vec![])]] {
            probe.sorts.try_borrow_mut().unwrap().clear();
            let result = ev
                .walk_steps(
                    NodeRef::new(&provider, root.handle()),
                    &[
                        Step::new(Axis::Child, NodeTest::AnyNode, vec![]),
                        Step::new(Axis::Preceding, NodeTest::AnyNode, predicates),
                    ],
                    None,
                )
                .unwrap();
            let expected: Vec<_> = root.children().take(511).map(NodeRef::handle).collect();
            assert_eq!(result, expected);
            assert!(
                result.capacity() <= 2048,
                "retained capacity {}",
                result.capacity()
            );
            assert!(
                *probe.sorts.try_borrow_mut().unwrap().last().unwrap() > result.len(),
                "already compacted result was sorted again"
            );
        }
    }

    #[test]
    fn interrupted_campaign_singleton_steps_keep_linear_ordering_work_and_trust_provider_sorts() {
        let xml = format!("<r>{}</r>", "<p><i/></p>".repeat(4096));
        let document =
            Document::parse(crate::stream::adapters::StringEventReader::from_str(&xml)).unwrap();
        let root = document.document_element().unwrap().as_node();
        let probe = OrderProbe::default();
        let provider = PartialNameIndex(&document, false, false, Some(&probe));
        let context = Context::new();
        let ev = crate::xpath::xpath::evaluator(
            &provider,
            document.root_handle().as_node(),
            &context,
            None,
        );
        let result = ev
            .walk_steps(
                NodeRef::new(&provider, root.handle()),
                &[
                    Step::new(Axis::Child, NodeTest::AnyNode, vec![]),
                    Step::new(Axis::Child, NodeTest::AnyNode, vec![Expr::Number(1.0)]),
                ],
                None,
            )
            .unwrap();
        assert_eq!(result.len(), 4096);
        assert!(
            probe.comparisons.load(AtomicOrdering::Relaxed) <= 4160,
            "ordering comparisons {}",
            probe.comparisons.load(AtomicOrdering::Relaxed)
        );

        let probe = OrderProbe {
            forward_sort: true,
            ..OrderProbe::default()
        };
        let provider = PartialNameIndex(&document, false, false, Some(&probe));
        let ev = crate::xpath::xpath::evaluator(
            &provider,
            document.root_handle().as_node(),
            &context,
            None,
        );
        let mut reversed: Vec<_> = result.iter().rev().copied().collect();
        ev.sort_document_order(&mut reversed);
        assert_eq!(reversed, result);
        assert_eq!(probe.comparisons.load(AtomicOrdering::Relaxed), 0);
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn interrupted_campaign_template_groups_propagate_owned_attribute_errors() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><item kind='a'/></r>",
        ))
        .unwrap();
        let provider = PartialNameIndex(&document, false, true, None);
        let plan = crate::xpath::matcher_groups::MatcherGroups::templates(
            8,
            (0..8).map(|i| (i, (None, "item"), Some(((None, "kind"), "a")))),
        );
        let root = NodeRef::new(&provider, document.root_handle().as_node());
        let probe = MaterializationBudget::new(10_000);
        let matches = plan.collect(root, &probe).unwrap().unwrap();
        assert!(
            matches
                .iter()
                .all(|nodes| nodes.as_ref().unwrap().len() == 1)
        );
        let metadata = 10_000 - probe.remaining() - 1 - 8 * size_of::<NodeHandle>();
        assert_eq!(
            plan.collect(root, &MaterializationBudget::new(metadata))
                .unwrap_err()
                .category(),
            crate::ErrorCategory::ResourceLimit,
        );
    }

    #[test]
    fn interrupted_campaign_fallback_ordering_sorts_when_the_provider_declines() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a/><b/><c/></r>",
        ))
        .unwrap();
        let provider = PartialNameIndex(&document, false, false, None);
        let context = Context::new();
        let ev = crate::xpath::xpath::evaluator(
            &provider,
            document.root_handle().as_node(),
            &context,
            None,
        );
        let expected: Vec<_> = document
            .document_element()
            .unwrap()
            .as_node()
            .children()
            .map(NodeRef::handle)
            .collect();
        let mut reversed: Vec<_> = expected.iter().rev().copied().collect();
        ev.sort_document_order(&mut reversed);
        assert_eq!(reversed, expected);
    }

    #[test]
    fn interrupted_campaign_index_reservation_respects_remaining_handle_bytes() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a/><a/><a/></r>",
        ))
        .unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let mut ev = evaluator(&doc, &namespaces, &variables);
        ev.budget.materialization = MaterializationBudget::new(size_of::<NodeHandle>());
        #[expect(
            clippy::needless_collect,
            reason = "reservation requires ExactSizeIterator, which the navigator does not expose"
        )]
        let nodes: Vec<_> = doc
            .document_element()
            .unwrap()
            .as_node()
            .children()
            .collect();
        let mut output = Vec::new();
        assert!(ev.reserve_indexed_results(nodes.into_iter(), &NsTest::Any, &mut output));
        assert_eq!(output.capacity(), 1);
        assert_eq!(output, []);
        assert_eq!(
            ev.budget.materialization.remaining(),
            size_of::<NodeHandle>()
        );
    }

    impl crate::dom::NodeStorage for PartialNameIndex<'_> {
        fn local_len(&self) -> usize {
            self.0.storage_len()
        }
        fn local_resolve(
            &self,
            handle: NodeHandle,
        ) -> result::Result<usize, crate::dom::NodeAccessError> {
            self.0.storage_resolve(handle)
        }
        fn local_handle(&self, position: usize) -> NodeHandle {
            self.0.storage_handle(position)
        }
        fn local_root(&self) -> usize {
            self.0.storage_root()
        }
        fn local_kind(&self, c: usize) -> NodeKind {
            self.0.storage_kind(c)
        }
        fn local_parent(&self, c: usize) -> Option<usize> {
            self.0.storage_parent(c)
        }
        fn local_first_child(&self, c: usize) -> Option<usize> {
            self.0.storage_first_child(c)
        }
        fn local_next_sibling(&self, c: usize) -> Option<usize> {
            self.0.storage_next_sibling(c)
        }
        fn local_prev_sibling(&self, c: usize) -> Option<usize> {
            self.0.storage_prev_sibling(c)
        }
        fn local_first_attribute(&self, c: usize) -> Option<usize> {
            self.0.storage_first_attribute(c)
        }
        fn local_next_attribute(&self, c: usize) -> Option<usize> {
            self.0.storage_next_attribute(c)
        }
        fn local_first_namespace(&self, c: usize) -> Option<usize> {
            self.0.storage_first_namespace(c)
        }
        fn local_next_namespace(&self, c: usize) -> Option<usize> {
            self.0.storage_next_namespace(c)
        }
        fn local_same_node(&self, a: usize, b: usize) -> bool {
            self.0.storage_same_node(a, b)
        }
        fn local_document_order(&self, a: usize, b: usize) -> Ordering {
            if let Some(probe) = self.3 {
                probe.comparisons.fetch_add(1, AtomicOrdering::Relaxed);
            }
            self.0.storage_document_order(a, b)
        }
        fn local_sort_document_order(&self, handles: &mut [NodeHandle]) -> bool {
            if let Some(probe) = self.3 {
                probe.sorts.try_borrow_mut().unwrap().push(handles.len());
                if probe.forward_sort {
                    return self.0.storage_sort_document_order(handles);
                }
            }
            false
        }
        fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
            self.0.storage_expanded_name(c)
        }
        fn local_qname(&self, c: usize) -> Option<crate::QName> {
            self.0.storage_qname(c)
        }
        fn local_string_value(&self, c: usize) -> Cow<'_, str> {
            let text = NodeSource::storage_string_value(self.0, c);
            if self.2
                && matches!(
                    self.0.storage_kind(c),
                    NodeKind::Attribute | NodeKind::Text | NodeKind::CData
                )
            {
                Cow::Owned(text.into_owned())
            } else {
                text
            }
        }
        fn local_interner(&self) -> &crate::Interner {
            self.0.interner()
        }
        fn local_pi_target(&self, c: usize) -> Option<&str> {
            self.0.storage_pi_target(c)
        }
        fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
            self.0.storage_namespace_node_name(c)
        }
        fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)> {
            self.0.storage_namespace_binding(c)
        }
        fn local_has_element_name_index(&self) -> bool {
            self.1
        }
        fn local_descendant_elements_named(
            &self,
            c: usize,
            name: Atom,
            include_self: bool,
        ) -> Option<crate::dom::SourceNodes<'_>> {
            if let Some(probe) = self.3 {
                probe.index_reads.fetch_add(1, AtomicOrdering::Relaxed);
            }
            if self.0.storage_prev_sibling(c).is_some() {
                return None;
            }
            self.0
                .storage_descendant_elements_named(c, name, include_self)
        }
    }

    #[test]
    fn interrupted_campaign_owned_descendant_text_reserves_its_bytes_before_returning() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r>owned text</r>",
        ))
        .unwrap();
        let provider = PartialNameIndex(&document, false, true, None);
        let root = NodeRef::new(
            &provider,
            document.document_element_handle().unwrap().as_node(),
        );
        let handle_bytes = size_of::<NodeHandle>();
        for limit in [handle_bytes, handle_bytes + "owned text".len()] {
            let budget = MaterializationBudget::new(limit);
            let result = budget.node_cow(root);
            if limit == handle_bytes {
                assert_eq!(
                    result.unwrap_err().category(),
                    crate::ErrorCategory::ResourceLimit
                );
            } else {
                assert_eq!(result.unwrap(), "owned text");
                assert_eq!(budget.remaining(), 0);
            }
        }
    }

    #[cfg(all(feature = "schematron", feature = "std"))]
    #[test]
    fn rule_matcher_owned_attribute_reads_return_budget_errors_for_each_owner_path() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><item kind='a'/></r>",
        ))
        .unwrap();
        let provider = PartialNameIndex(&document, false, true, None);
        for multiple in [false, true] {
            let owners = (0..8)
                .map(|index| usize::from(multiple && index >= 4))
                .collect::<Vec<_>>()
                .into_boxed_slice();
            let plan = crate::xpath::matcher_groups::MatcherGroups::rules(
                owners,
                (0..8).map(|index| (index, (None, "item"), Some(((None, "kind"), "a")))),
            );
            let probe = MaterializationBudget::new(10_000);
            let result = plan
                .collect_rules(
                    NodeRef::new(&provider, document.root_handle().as_node()),
                    &probe,
                    |_| true,
                )
                .unwrap()
                .unwrap();
            assert_eq!(result[0].as_ref().unwrap().len(), 1);
            if multiple {
                assert_eq!(result[4].as_ref().unwrap().len(), 1);
            }
            let spent = 10_000 - probe.remaining();
            let metadata = spent - (if multiple { 2 } else { 1 }) * size_of::<NodeHandle>() - 1;
            for limit in [metadata, spent - 1] {
                let error = plan
                    .collect_rules(
                        NodeRef::new(&provider, document.root_handle().as_node()),
                        &MaterializationBudget::new(limit),
                        |_| true,
                    )
                    .unwrap_err();
                assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
            }
        }
    }

    #[test]
    fn a_missing_name_index_answer_discards_partial_indexed_results() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><x><a/></x><x><a/><b><a/></b></x></r>",
        ))
        .unwrap();
        let partial = PartialNameIndex(&document, true, false, None);
        let context = Context::new();
        let contexts: Vec<_> = NodeRef::new(
            &partial,
            document.document_element_handle().unwrap().as_node(),
        )
        .child_elements()
        .map(|element| element.as_node().handle())
        .collect();
        let indexed = crate::xpath::xpath::evaluator(
            &partial,
            document.root_handle().as_node(),
            &context,
            None,
        );
        let step = Step::new(
            Axis::Descendant,
            NodeTest::Name {
                prefix: None,
                local: Some("a".into()),
            },
            Vec::new(),
        );
        let resolved = indexed.resolve_step(&step);
        let original = document.root_handle().as_node();
        let mut candidates = vec![original];
        assert!(
            !indexed
                .try_descendant_name_index(&contexts, Axis::Descendant, &resolved, &mut candidates)
                .unwrap()
        );
        assert_eq!(candidates, [original]);
        let expression = crate::xpath::XPath::compile("/r/x/descendant::a").unwrap();
        let root = document.root_handle().as_node();
        let focus = DynCtx {
            node: root,
            position: 1,
            size: 1,
            locals: None,
        };
        let expected = crate::xpath::xpath::evaluator(&document, root, &context, None)
            .eval(&expression.expr, &focus)
            .unwrap();
        let actual = crate::xpath::xpath::evaluator(&partial, root, &context, None)
            .eval(&expression.expr, &focus)
            .unwrap();
        let Value::Nodes(nodes) = &actual else {
            panic!("a location path selects nodes");
        };
        assert_eq!(nodes.len(), 3);
        assert_eq!(actual, expected);
    }

    #[test]
    fn unadvertised_name_indexes_do_not_bypass_the_traversal_work() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><x><b><a/></b></x></r>",
        ))
        .unwrap();
        let provider = PartialNameIndex(&document, false, false, None);
        let root = document.root_handle().as_node();
        let context = Context::new();
        let evaluator = crate::xpath::xpath::evaluator(&provider, root, &context, None);
        let focus = DynCtx {
            node: root,
            position: 1,
            size: 1,
            locals: None,
        };
        let value = evaluator
            .eval(&parse("/r/x/descendant::a").unwrap(), &focus)
            .unwrap();
        let Value::Nodes(nodes) = value else {
            panic!("node-set");
        };
        assert_eq!(nodes.len(), 1);
        assert_eq!(MAX_TRAVERSAL_BUDGET - evaluator.budget.visits.get(), 4);
    }

    #[test]
    fn num_rel_lt_is_strict() {
        assert!(!num_rel(BinOp::Lt, 2.0, 2.0));
    }

    #[test]
    fn xpath_round_rounds_positive_half_up_not_toward_negative_zero() {
        assert_eq!(xpath_round(0.5), 1.0);
    }

    #[test]
    fn sec50_nodeset_and_sequence_comparisons_use_linear_visits() {
        use core::fmt::Write as _;
        let mut xml = String::from("<r>");
        for i in 0..200 {
            let _ = write!(xml, "<a k='a{i}'>{i}</a><b k='b{i}'>{i}</b>");
        }
        xml.push_str("</r>");
        let d =
            Document::parse(crate::stream::adapters::StringEventReader::from_str(&xml)).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let root = d.root_handle().as_node();
        let ctx = DynCtx {
            node: root,
            position: 1,
            size: 1,
            locals: None,
        };
        for expr_src in [
            "/r/a/@k = /r/b/@k",
            "/r/a != /r/b",
            "/r/a < /r/b",
            "/r/a > /r/b",
            "(1 to 300) = (301 to 600)",
            "(1 to 300) != (1 to 300)",
            "(301 to 600) < (1 to 300)",
        ] {
            let ev = evaluator(&d, &namespaces, &variables);
            let parsed = parse(expr_src).unwrap();
            let _ = ev.eval(&parsed, &ctx).unwrap();
            let used = MAX_TRAVERSAL_BUDGET - ev.budget.visits.get();
            assert!(
                used < 3000,
                "{expr_src} used {used} visits (expected linear O(N + M))"
            );
        }
    }

    #[test]
    fn sec51_id_range_translate_and_sequence_charge_materialization() {
        let d = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a xml:id='x'/><b xml:id='y'/><refs>x x x x y y</refs></r>",
        ))
        .unwrap();
        let root = d.root().as_node();
        // `id()` charges per unique matched handle and visits per token.
        let one_handle = MaterializationBudget::new(size_of::<NodeHandle>() * 2 - 1);
        let ctx = Context::new().with_materialization_budget(&one_handle);
        let err = crate::xpath::XPath::compile("id('x x x y')")
            .unwrap()
            .evaluate_with(root, &ctx)
            .unwrap_err();
        assert_eq!(err.category(), crate::ErrorCategory::ResourceLimit);

        // `range` charges MaterializationBudget for emitted Value items.
        let small = MaterializationBudget::new(size_of::<Value>() * 2);
        let ctx = Context::new().with_materialization_budget(&small);
        let err = crate::xpath::XPath::compile("1 to 10")
            .unwrap()
            .evaluate_with(root, &ctx)
            .unwrap_err();
        assert_eq!(err.category(), crate::ErrorCategory::ResourceLimit);

        // `translate` fails cleanly against a small MaterializationBudget without upfront OOM.
        let tiny = MaterializationBudget::new(64);
        let ctx = Context::new()
            .with_variable("big", Value::Str("a".repeat(10_000)))
            .with_materialization_budget(&tiny);
        let err = crate::xpath::XPath::compile("translate($big, 'a', 'b')")
            .unwrap()
            .evaluate_with(root, &ctx)
            .unwrap_err();
        assert_eq!(err.category(), crate::ErrorCategory::ResourceLimit);
    }

    #[test]
    fn sec71_work_meter_observes_borrowed_reads_and_find_str_fallback_is_utf8_safe() {
        let d = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<d>aaaaaaaaaa</d>",
        ))
        .unwrap();
        let charged = Cell::new(0u64);
        let meter = |units: u64| {
            charged.set(charged.get() + units);
            Ok(())
        };
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let mut ev = evaluator(&d, &namespaces, &variables);
        ev.work_meter = Some(&meter);
        let parsed = parse("string-length(/d/text())").unwrap();
        let ctx = DynCtx {
            node: d.root_handle().as_node(),
            position: 1,
            size: 1,
            locals: None,
        };
        assert_eq!(ev.eval(&parsed, &ctx).unwrap(), Value::Num(10.0));
        assert!(charged.get() >= 10, "work_meter charged {}", charged.get());

        // Exercise `find_str` prefilter fallback across >8 false-positive 64-byte blocks with a
        // multi-byte UTF-8 character straddling the exact 512-byte fallback boundary.
        let mut haystack = "a".repeat(511);
        haystack.push('é');
        haystack.push_str("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaba");
        let needle = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaba";
        assert_eq!(
            find_str(&haystack, needle),
            haystack.find(needle),
            "fallback must locate needle after multi-byte UTF-8 boundary"
        );
        let missing = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaacb";
        assert_eq!(find_str(&haystack, missing), None);
    }

    #[test]
    fn node_cow_comparison_enforces_borrowed_read_byte_budget() {
        use crate::ErrorCategory;

        let d = Document::parse(StringEventReader::from_str("<r>abcdef</r>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);
        ev.budget.read_bytes.set(2);
        let err = ev
            .node_cow_comparison(d.document_element().unwrap().as_node())
            .unwrap_err();
        assert_eq!(err.category(), ErrorCategory::ResourceLimit);
        assert_eq!(
            err.context(),
            Some("XPath evaluation exceeded its borrowed-read byte budget")
        );
    }

    #[test]
    fn cor127_schema_typed_datetime_node_compares_by_instant_not_raw_literal() {
        let d = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><ts>2026-01-01T12:00:00Z</ts></r>",
        ))
        .unwrap();
        let ts = d
            .document_element()
            .unwrap()
            .as_node()
            .first_child()
            .unwrap()
            .handle();
        let mut node_types = NodeTypes::default();
        node_types.insert(ts, TypeChain::from(["dateTime"]));
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let mut ev = evaluator(&d, &namespaces, &variables);
        ev.node_types = Some(&node_types);
        let ctx = DynCtx {
            node: d.root_handle().as_node(),
            position: 1,
            size: 1,
            locals: None,
        };
        let eq_expr = parse("/r/ts = '2026-01-01T14:00:00+02:00'").unwrap();
        assert_eq!(ev.eval(&eq_expr, &ctx).unwrap(), Value::Bool(true));
        let lt_expr = parse("/r/ts < '2026-01-01T13:00:00-01:00'").unwrap();
        assert_eq!(ev.eval(&lt_expr, &ctx).unwrap(), Value::Bool(true));
    }

    struct UnstableStringNavigator<'a>(&'a Document);

    impl crate::dom::NodeStorage for UnstableStringNavigator<'_> {
        fn local_len(&self) -> usize {
            self.0.storage_len()
        }
        fn local_resolve(
            &self,
            handle: NodeHandle,
        ) -> core::result::Result<usize, crate::dom::NodeAccessError> {
            self.0.storage_resolve(handle)
        }
        fn local_handle(&self, position: usize) -> NodeHandle {
            self.0.storage_handle(position)
        }
        fn local_root(&self) -> usize {
            self.0.storage_root()
        }
        fn local_kind(&self, c: usize) -> NodeKind {
            self.0.storage_kind(c)
        }
        fn local_parent(&self, c: usize) -> Option<usize> {
            self.0.storage_parent(c)
        }
        fn local_first_child(&self, c: usize) -> Option<usize> {
            self.0.storage_first_child(c)
        }
        fn local_next_sibling(&self, c: usize) -> Option<usize> {
            self.0.storage_next_sibling(c)
        }
        fn local_prev_sibling(&self, c: usize) -> Option<usize> {
            self.0.storage_prev_sibling(c)
        }
        fn local_first_attribute(&self, c: usize) -> Option<usize> {
            self.0.storage_first_attribute(c)
        }
        fn local_next_attribute(&self, c: usize) -> Option<usize> {
            self.0.storage_next_attribute(c)
        }
        fn local_first_namespace(&self, c: usize) -> Option<usize> {
            self.0.storage_first_namespace(c)
        }
        fn local_next_namespace(&self, c: usize) -> Option<usize> {
            self.0.storage_next_namespace(c)
        }
        fn local_same_node(&self, a: usize, b: usize) -> bool {
            self.0.storage_same_node(a, b)
        }
        fn local_document_order(&self, a: usize, b: usize) -> Ordering {
            self.0.storage_document_order(a, b)
        }
        fn local_expanded_name(&self, c: usize) -> Option<crate::ExpandedName> {
            self.0.storage_expanded_name(c)
        }
        fn local_qname(&self, c: usize) -> Option<crate::QName> {
            self.0.storage_qname(c)
        }
        fn local_string_value(&self, c: usize) -> Cow<'_, str> {
            self.0.storage_string_value(c)
        }
        fn local_interner(&self) -> &crate::Interner {
            self.0.interner()
        }
        fn local_pi_target(&self, c: usize) -> Option<&str> {
            self.0.storage_pi_target(c)
        }
        fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
            self.0.storage_namespace_node_name(c)
        }
        fn local_namespace_binding(&self, c: usize) -> Option<(Option<crate::Atom>, crate::Atom)> {
            self.0.storage_namespace_binding(c)
        }
    }

    #[test]
    fn node_cow_string_cow_number_and_borrowed_bytes_accounting() {
        let d = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a>abcd</a><b>efgh</b></r>",
        ))
        .unwrap();
        let root = d.document_element().unwrap().as_node();
        let a = root.first_child().unwrap().handle();
        let b = root.first_child().unwrap().next_sibling().unwrap().handle();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();

        // Failing work_meter propagates error from node_cow_comparison.
        let fail_meter = |_: u64| -> Result<()> {
            Err(Error::resource_limit(Position::START).with_context("meter-limit"))
        };
        let mut ev_fail = evaluator(&d, &namespaces, &variables);
        ev_fail.work_meter = Some(&fail_meter);
        assert!(ev_fail.node_cow_comparison(NodeRef::new(&d, a)).is_err());

        // Recording work_meter observes exact borrowed length in node_cow_comparison and charge_borrowed_bytes.
        let recorded = Cell::new(0u64);
        let rec_meter = |n: u64| -> Result<()> {
            recorded.set(recorded.get() + n);
            Ok(())
        };
        let mut ev = evaluator(&d, &namespaces, &variables);
        ev.work_meter = Some(&rec_meter);
        ev.budget.read_bytes.set(20);
        let text = ev.node_cow_comparison(NodeRef::new(&d, a)).unwrap();
        assert_eq!(text.as_ref(), "abcd");
        assert_eq!(ev.budget.read_bytes.get(), 16);
        assert_eq!(recorded.get(), 4);

        recorded.set(0);
        ev.charge_borrowed_bytes(5).unwrap();
        assert_eq!(recorded.get(), 5);
        assert_eq!(ev.budget.read_bytes.get(), 11);

        // string_cow: Seq, empty Seq, and multi-node Nodes.
        let seq_node = Value::Seq(vec![Value::Nodes(vec![a])]);
        assert_eq!(ev.string_cow(&seq_node).unwrap().as_ref(), "abcd");
        assert_eq!(ev.budget.read_bytes.get(), 7);
        assert_eq!(ev.string_cow(&Value::Seq(vec![])).unwrap().as_ref(), "");
        assert_eq!(
            ev.string_cow(&Value::Nodes(vec![a, b])).unwrap().as_ref(),
            "abcd"
        );

        // number: Bool and Seq arms must not fall through to string_to_number("true") -> NaN.
        assert_eq!(ev.number(&Value::Bool(true)).unwrap(), 1.0);
        assert_eq!(ev.number(&Value::Bool(false)).unwrap(), 0.0);
        assert_eq!(
            ev.number(&Value::Seq(vec![Value::Bool(true)])).unwrap(),
            1.0
        );
        assert!(ev.number(&Value::Seq(vec![])).unwrap().is_nan());
    }

    #[test]
    fn binary_eval_sequences_types_for_quantified_and_flatten_into() {
        let d = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a>42</a><b/></r>",
        ))
        .unwrap();
        let root = d.document_element().unwrap().as_node();
        let a = root.first_child().unwrap().handle();
        let b = root.first_child().unwrap().next_sibling().unwrap().handle();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ctx = DynCtx {
            node: root.handle(),
            position: 1,
            size: 1,
            locals: None,
        };

        // Sequence error propagation and item-budget charging.
        let ev = evaluator(&d, &namespaces, &variables);
        assert!(ev.eval(&parse("($missing, 1)").unwrap(), &ctx).is_err());
        let ev_items = evaluator(&d, &namespaces, &variables);
        ev_items.budget.items.set(1);
        assert!(ev_items.eval(&parse("(1, 2)").unwrap(), &ctx).is_err());

        // InstanceOf propagates materialization failure on node read.
        let mut ev_zero = evaluator(&d, &namespaces, &variables);
        ev_zero.budget.materialization = MaterializationBudget::new(0);
        assert!(
            ev_zero
                .eval(&parse("a instance of xs:integer").unwrap(), &ctx)
                .is_err()
        );

        // Simple map propagates flatten_into budget failure.
        let simple_map =
            Expr::SimpleMap(Box::new(parse("a").unwrap()), Box::new(Expr::Number(2.0)));
        let ev_sm = evaluator(&d, &namespaces, &variables);
        ev_sm.budget.items.set(0);
        assert!(ev_sm.eval(&simple_map, &ctx).is_err());
        ev_sm.budget.items.set(1);
        assert_eq!(ev_sm.eval(&simple_map, &ctx).unwrap(), Value::Num(2.0));
        assert_eq!(ev_sm.budget.items.get(), 0);

        // Quantified & for expressions propagate local datetime typing, and apply_binary handles
        // left-only / right-only datetime expressions plus ValueGt strictness.
        let ev = evaluator(&d, &namespaces, &variables);
        for expr in [
            "for $d in xs:dateTime('2020-01-01T00:00:00Z') return (some $x in $d satisfies $x = '2020-01-01T01:00:00+01:00')",
            "for $d in xs:dateTime('2020-01-01T00:00:00Z') return (for $y in $d return $y = '2020-01-01T01:00:00+01:00')",
            "for $d in xs:dateTime('2020-01-01T00:00:00Z') return ('2020-01-01T01:00:00+01:00' = $d)",
            "for $d in xs:dateTime('2020-01-01T00:00:00Z') return ($d eq '2020-01-01T01:00:00+01:00')",
            "for $d in xs:dateTime('2020-01-01T00:00:00Z') return ('2020-01-01T01:00:00+01:00' eq $d)",
        ] {
            assert_eq!(
                ev.eval(&parse(expr).unwrap(), &ctx).unwrap(),
                Value::Seq(vec![Value::Bool(true)]),
                "{expr}"
            );
        }
        assert_eq!(
            ev.eval(&parse("1 gt 1").unwrap(), &ctx).unwrap(),
            Value::Bool(false)
        );
        assert_eq!(
            ev.eval(&parse("2 gt 1").unwrap(), &ctx).unwrap(),
            Value::Bool(true)
        );

        #[cfg(feature = "xslt")]
        let dt_expr = parse("xs:dateTime('2020-01-01T00:00:00Z')").unwrap();
        #[cfg(feature = "xslt")]
        let lit_expr = parse("'2020-01-01T01:00:00+01:00'").unwrap();
        #[cfg(feature = "xslt")]
        let z = Value::Str("2020-01-01T00:00:00Z".into());
        #[cfg(feature = "xslt")]
        let p1 = Value::Str("2020-01-01T01:00:00+01:00".into());
        #[cfg(feature = "xslt")]
        let n1 = Value::Num(1.0);
        #[cfg(feature = "xslt")]
        let n2 = Value::Num(2.0);
        #[cfg(feature = "xslt")]
        assert_eq!(
            ev.apply_evaluated_binary(BinOp::Gt, &lit_expr, &n1, &lit_expr, &n1)
                .unwrap(),
            Value::Bool(false)
        );
        #[cfg(feature = "xslt")]
        assert_eq!(
            ev.apply_evaluated_binary(BinOp::ValueEq, &lit_expr, &n2, &lit_expr, &n1)
                .unwrap(),
            Value::Bool(false)
        );
        #[cfg(feature = "xslt")]
        assert_eq!(
            ev.apply_evaluated_binary(BinOp::ValueGt, &lit_expr, &n1, &lit_expr, &n1)
                .unwrap(),
            Value::Bool(false)
        );
        #[cfg(feature = "xslt")]
        assert_eq!(
            ev.apply_evaluated_binary(BinOp::Eq, &dt_expr, &z, &lit_expr, &p1)
                .unwrap(),
            Value::Bool(true)
        );
        #[cfg(feature = "xslt")]
        assert_eq!(
            ev.apply_evaluated_binary(BinOp::Eq, &lit_expr, &p1, &dt_expr, &z)
                .unwrap(),
            Value::Bool(true)
        );
        #[cfg(feature = "xslt")]
        assert_eq!(
            ev.apply_evaluated_binary(BinOp::ValueEq, &dt_expr, &z, &lit_expr, &p1)
                .unwrap(),
            Value::Bool(true)
        );
        #[cfg(feature = "xslt")]
        assert_eq!(
            ev.apply_evaluated_binary(BinOp::ValueEq, &lit_expr, &p1, &dt_expr, &z)
                .unwrap(),
            Value::Bool(true)
        );

        // Direct flatten_into: charge_items true/false for Nodes and scalar, and singleton Nodes charge.
        let mut out = Vec::new();
        let ev_f = evaluator(&d, &namespaces, &variables);
        ev_f.budget.items.set(1);
        assert!(
            ev_f.flatten_into(Value::Nodes(vec![a, b]), &mut out, true)
                .is_err()
        );
        ev_f.budget.items.set(2);
        out.clear();
        ev_f.flatten_into(Value::Nodes(vec![a, b]), &mut out, true)
            .unwrap();
        assert_eq!(ev_f.budget.items.get(), 0);
        assert_eq!(out.len(), 2);

        ev_f.budget.items.set(0);
        out.clear();
        ev_f.flatten_into(Value::Nodes(vec![a, b]), &mut out, false)
            .unwrap();
        assert_eq!(out.len(), 2);

        let mut ev_single = evaluator(&d, &namespaces, &variables);
        ev_single.budget.materialization = MaterializationBudget::new(size_of::<Value>());
        out.clear();
        ev_single
            .flatten_into(Value::Nodes(vec![a]), &mut out, false)
            .unwrap();
        assert_eq!(out.len(), 1);

        let ev_scalar = evaluator(&d, &namespaces, &variables);
        ev_scalar.budget.items.set(0);
        assert!(
            ev_scalar
                .flatten_into(Value::Num(1.0), &mut out, true)
                .is_err()
        );
        ev_scalar.budget.items.set(1);
        out.clear();
        ev_scalar
            .flatten_into(Value::Num(1.0), &mut out, true)
            .unwrap();
        assert_eq!(ev_scalar.budget.items.get(), 0);
    }

    #[test]
    fn is_datetime_expr_and_typed_sequence_comparisons() {
        let d = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><ts>2020-01-01T00:00:00Z</ts></r>",
        ))
        .unwrap();
        let root = d.document_element().unwrap().as_node();
        let ts = root.first_child().unwrap().handle();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let mut node_types = NodeTypes::default();
        node_types.insert(ts, TypeChain::from(["custom", "dateTime"]));
        let value_dt = TypeChain::from(["custom", "dateTime"]);
        let value_str = TypeChain::from(["string"]);

        let mut ev = evaluator(&d, &namespaces, &variables);
        ev.node_types = Some(&node_types);
        let dummy = Value::Str("2020-01-01T00:00:00Z".into());
        let local_dt = Local {
            name: "dt",
            value: Value::Num(0.0),
            is_datetime: true,
            parent: None,
        };
        let local_plain = Local {
            name: "plain",
            value: Value::Num(0.0),
            is_datetime: false,
            parent: Some(&local_dt),
        };
        let ctx_loc = DynCtx {
            node: root.handle(),
            position: 1,
            size: 1,
            locals: Some(&local_plain),
        };

        assert!(ev.is_datetime_expr(&parse("current-dateTime()").unwrap(), &dummy, None));
        assert!(!ev.is_datetime_expr(&parse("string('x')").unwrap(), &dummy, None));
        assert!(ev.is_datetime_expr(
            &parse("'2020-01-01T00:00:00Z' cast as xs:dateTime").unwrap(),
            &dummy,
            None
        ));
        assert!(!ev.is_datetime_expr(
            &parse("'2020-01-01T00:00:00Z' cast as xs:string").unwrap(),
            &dummy,
            None
        ));
        assert!(ev.is_datetime_expr(
            &parse("'2020-01-01T00:00:00Z' treat as xs:dateTime").unwrap(),
            &dummy,
            None
        ));
        assert!(!ev.is_datetime_expr(
            &parse("'2020-01-01T00:00:00Z' treat as xs:string").unwrap(),
            &dummy,
            None
        ));
        assert!(ev.is_datetime_expr(&parse("$dt").unwrap(), &dummy, Some(&ctx_loc)));
        assert!(!ev.is_datetime_expr(&parse("$plain").unwrap(), &dummy, Some(&ctx_loc)));
        assert!(!ev.is_datetime_expr(&parse("$dt").unwrap(), &dummy, None));

        ev.value_type = Some(&value_dt);
        assert!(ev.is_datetime_expr(&parse("$value").unwrap(), &dummy, None));
        assert!(!ev.is_datetime_expr(&parse("$other").unwrap(), &dummy, None));
        ev.value_type = Some(&value_str);
        assert!(!ev.is_datetime_expr(&parse("$value").unwrap(), &dummy, None));
        ev.value_type = None;

        assert!(ev.is_datetime_expr(
            &parse("if (true()) then xs:dateTime('2020-01-01T00:00:00Z') else 'a'").unwrap(),
            &dummy,
            None
        ));
        assert!(ev.is_datetime_expr(
            &parse("if (true()) then 'a' else xs:dateTime('2020-01-01T00:00:00Z')").unwrap(),
            &dummy,
            None
        ));
        assert!(!ev.is_datetime_expr(
            &parse("if (true()) then 'a' else 'b'").unwrap(),
            &dummy,
            None
        ));
        assert!(ev.is_datetime_expr(
            &parse("('a', xs:dateTime('2020-01-01T00:00:00Z'))").unwrap(),
            &dummy,
            None
        ));
        assert!(!ev.is_datetime_expr(&parse("('a', 'b')").unwrap(), &dummy, None));
        assert!(ev.is_datetime_expr(&parse("ts").unwrap(), &Value::Nodes(vec![ts]), None));
        assert!(!ev.is_datetime_expr(
            &parse("r").unwrap(),
            &Value::Nodes(vec![root.handle()]),
            None
        ));

        // compare_typed: visit charging for fallback Seq vs Seq, Seq vs scalar, scalar vs Seq,
        // and datetime fast-path guards (string_cow bypasses materialization for Num vs Str).
        let seq_f = Value::Seq(vec![Value::Bool(false)]);
        let seq_t = Value::Seq(vec![Value::Bool(true)]);
        let seq_ff = Value::Seq(vec![Value::Bool(false), Value::Bool(false)]);

        let ev_ct = evaluator(&d, &namespaces, &variables);
        ev_ct.budget.visits.set(0);
        assert!(
            ev_ct
                .compare_typed(
                    CmpOp::Eq,
                    &Value::Seq(vec![Value::Num(1.0)]),
                    &Value::Seq(vec![Value::Num(2.0)]),
                    false
                )
                .is_err()
        );

        for fail_visits in [0usize, 2, 3] {
            ev_ct.budget.visits.set(fail_visits);
            assert!(
                ev_ct
                    .compare_typed(CmpOp::Eq, &seq_ff, &seq_t, false)
                    .is_err()
            );
        }
        ev_ct.budget.visits.set(4);
        assert!(
            !ev_ct
                .compare_typed(CmpOp::Eq, &seq_ff, &seq_t, false)
                .unwrap()
        );
        assert_eq!(ev_ct.budget.visits.get(), 0);

        ev_ct.budget.visits.set(1);
        assert!(
            ev_ct
                .compare_typed(CmpOp::Eq, &seq_ff, &Value::Bool(true), false)
                .is_err()
        );
        ev_ct.budget.visits.set(2);
        assert!(
            !ev_ct
                .compare_typed(CmpOp::Eq, &seq_ff, &Value::Bool(true), false)
                .unwrap()
        );
        assert_eq!(ev_ct.budget.visits.get(), 0);

        ev_ct.budget.visits.set(1);
        assert!(
            ev_ct
                .compare_typed(CmpOp::Eq, &Value::Bool(true), &seq_ff, false)
                .is_err()
        );
        ev_ct.budget.visits.set(2);
        assert!(
            !ev_ct
                .compare_typed(CmpOp::Eq, &Value::Bool(true), &seq_ff, false)
                .unwrap()
        );
        assert_eq!(ev_ct.budget.visits.get(), 0);
        ev_ct.budget.visits.set(2);
        assert!(
            !ev_ct
                .compare_typed(CmpOp::Eq, &seq_f, &seq_t, false)
                .unwrap()
        );
        assert_eq!(ev_ct.budget.visits.get(), 0);

        let z = Value::Str("2020-01-01T00:00:00Z".into());
        let p1 = Value::Str("2020-01-01T01:00:00+01:00".into());
        assert!(!ev.compare_typed(CmpOp::Eq, &z, &p1, false).unwrap());
        assert!(ev.compare_typed(CmpOp::Eq, &z, &p1, true).unwrap());
        let mut ev_zero = evaluator(&d, &namespaces, &variables);
        ev_zero.budget.materialization = MaterializationBudget::new(0);
        assert!(
            ev_zero
                .compare_typed(CmpOp::Eq, &Value::Num(1.0), &Value::Str("1".into()), true)
                .unwrap()
        );
        assert!(
            ev_zero
                .compare_typed(CmpOp::Eq, &Value::Str("1".into()), &Value::Num(1.0), true)
                .unwrap()
        );

        // value_compare_typed NaN short-circuit for Num vs Str and Str vs Num.
        assert!(
            !ev.value_compare_typed(
                CmpOp::Eq,
                &Value::Num(f64::NAN),
                &Value::Str("NaN".into()),
                false
            )
            .unwrap()
        );
        assert!(
            !ev.value_compare_typed(
                CmpOp::Eq,
                &Value::Str("NaN".into()),
                &Value::Num(f64::NAN),
                false
            )
            .unwrap()
        );
        assert!(
            ev.value_compare_typed(
                CmpOp::Ne,
                &Value::Num(f64::NAN),
                &Value::Str("NaN".into()),
                false
            )
            .unwrap()
        );
    }

    #[test]
    fn try_compare_flat_sequences_bounds_budgets_and_ne_logic() {
        let d =
            Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>")).unwrap();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();
        let ev = evaluator(&d, &namespaces, &variables);

        let n1 = [Value::Num(1.0)];
        let n11 = [Value::Num(1.0), Value::Num(1.0)];
        let n12 = [Value::Num(1.0), Value::Num(2.0)];
        let nums_112 = [Value::Num(1.0), Value::Num(1.0), Value::Num(2.0)];
        let n123 = [Value::Num(1.0), Value::Num(2.0), Value::Num(3.0)];
        let s_a = [Value::Str("a".into())];
        let s_aab = [
            Value::Str("a".into()),
            Value::Str("a".into()),
            Value::Str("b".into()),
        ];
        let s_bcd = [
            Value::Str("b".into()),
            Value::Str("c".into()),
            Value::Str("d".into()),
        ];
        let mixed = [Value::Num(1.0), Value::Str("a".into())];

        // Empty sequences return Some(false) for both Eq and Ne; mixed sequences return None.
        assert_eq!(
            ev.try_compare_flat_sequences(CmpOp::Eq, &[], &n1, false)
                .unwrap(),
            Some(false)
        );
        assert_eq!(
            ev.try_compare_flat_sequences(CmpOp::Eq, &n1, &[], false)
                .unwrap(),
            Some(false)
        );
        assert_eq!(
            ev.try_compare_flat_sequences(CmpOp::Ne, &[], &n1, false)
                .unwrap(),
            Some(false)
        );
        assert_eq!(
            ev.try_compare_flat_sequences(CmpOp::Ne, &n12, &[], false)
                .unwrap(),
            Some(false)
        );
        assert_eq!(
            ev.try_compare_flat_sequences(CmpOp::Eq, &mixed, &n1, false)
                .unwrap(),
            None
        );
        assert_eq!(
            ev.try_compare_flat_sequences(CmpOp::Eq, &n1, &mixed, false)
                .unwrap(),
            None
        );
        assert_eq!(
            ev.try_compare_flat_sequences(CmpOp::Eq, &s_a, &mixed, false)
                .unwrap(),
            None
        );
        assert_eq!(
            ev.try_compare_flat_sequences(CmpOp::Eq, &mixed, &s_a, false)
                .unwrap(),
            None
        );

        // Exact visit charging (la.len() + lb.len()).
        ev.budget.visits.set(3);
        assert_eq!(
            ev.try_compare_flat_sequences(CmpOp::Eq, &n1, &n12, false)
                .unwrap(),
            Some(true)
        );
        assert_eq!(ev.budget.visits.get(), 0);
        ev.budget.visits.set(2);
        assert!(
            ev.try_compare_flat_sequences(CmpOp::Eq, &n1, &n12, false)
                .is_err()
        );
        ev.budget.visits.set(3);
        assert_eq!(
            ev.try_compare_flat_sequences(CmpOp::Eq, &s_a, &s_aab[..2], false)
                .unwrap(),
            Some(true)
        );
        assert_eq!(ev.budget.visits.get(), 0);
        ev.budget.visits.set(2);
        assert!(
            ev.try_compare_flat_sequences(CmpOp::Eq, &s_a, &s_aab[..2], false)
                .is_err()
        );

        // Smaller side determines materialization charge for both numeric and string Eq.
        let mut ev_num = evaluator(&d, &namespaces, &variables);
        ev_num.budget.materialization = MaterializationBudget::new(size_of::<u64>());
        assert_eq!(
            ev_num
                .try_compare_flat_sequences(CmpOp::Eq, &n1, &n123, false)
                .unwrap(),
            Some(true)
        );
        ev_num.budget.materialization = MaterializationBudget::new(size_of::<u64>());
        assert_eq!(
            ev_num
                .try_compare_flat_sequences(CmpOp::Eq, &n123, &n1, false)
                .unwrap(),
            Some(true)
        );
        ev_num.budget.materialization = MaterializationBudget::new(0);
        assert!(
            ev_num
                .try_compare_flat_sequences(CmpOp::Eq, &n1, &n123, false)
                .is_err()
        );

        let mut ev_str = evaluator(&d, &namespaces, &variables);
        ev_str.budget.materialization = MaterializationBudget::new(size_of::<&str>());
        assert_eq!(
            ev_str
                .try_compare_flat_sequences(CmpOp::Eq, &s_a, &s_bcd, false)
                .unwrap(),
            Some(false)
        );
        ev_str.budget.materialization = MaterializationBudget::new(size_of::<&str>());
        assert_eq!(
            ev_str
                .try_compare_flat_sequences(CmpOp::Eq, &s_bcd, &s_a, false)
                .unwrap(),
            Some(false)
        );
        ev_str.budget.materialization = MaterializationBudget::new(0);
        assert!(
            ev_str
                .try_compare_flat_sequences(CmpOp::Eq, &s_a, &s_bcd, false)
                .is_err()
        );

        // Ne logic: distinct element on left vs right, all-equal, and NaN cases.
        let ev_ne = evaluator(&d, &namespaces, &variables);
        assert_eq!(
            ev_ne
                .try_compare_flat_sequences(CmpOp::Ne, &n1, &n11, false)
                .unwrap(),
            Some(false)
        );
        assert_eq!(
            ev_ne
                .try_compare_flat_sequences(CmpOp::Ne, &n1, &n12, false)
                .unwrap(),
            Some(true)
        );
        assert_eq!(
            ev_ne
                .try_compare_flat_sequences(CmpOp::Ne, &n12, &n1, false)
                .unwrap(),
            Some(true)
        );
        assert_eq!(
            ev_ne
                .try_compare_flat_sequences(CmpOp::Ne, &nums_112, &n1, false)
                .unwrap(),
            Some(true)
        );
        assert_eq!(
            ev_ne
                .try_compare_flat_sequences(CmpOp::Ne, &s_aab, &s_a, false)
                .unwrap(),
            Some(true)
        );
        assert_eq!(
            ev_ne
                .try_compare_flat_sequences(CmpOp::Ne, &s_a, &s_aab, false)
                .unwrap(),
            Some(true)
        );
        assert_eq!(
            ev_ne
                .try_compare_flat_sequences(CmpOp::Ne, &s_a, &s_aab[..2], false)
                .unwrap(),
            Some(false)
        );
    }

    #[test]
    fn nodeset_comparisons_cover_ne_ordered_indexed_and_fallback_paths() {
        let mut xml = String::from("<r a='x'>");
        for i in 0..32 {
            let _ = core::fmt::Write::write_fmt(&mut xml, format_args!("<a id='{i}'>a{i}</a>"));
        }
        for i in 0..65 {
            let _ = core::fmt::Write::write_fmt(&mut xml, format_args!("<b>b{i}</b>"));
        }
        xml.push_str("<e1>x</e1><e2>x</e2><e3>y</e3><e4/><e5/><c>x<!--c-->y</c><c2>xy</c2><c3><!--c-->z</c3>");
        xml.push_str("<dt1>2020-01-01T00:00:00Z</dt1><dt2>2020-01-01T01:00:00+01:00</dt2>");
        xml.push_str("<dt3>2020-01-01T<!--c-->00:00:00Z</dt3><dt4>2020-01-01T02:00:00Z</dt4>");
        xml.push_str(
            "<n1>-5</n1><n2>-1</n2><n3>bad</n3><n4>1</n4><n5>10</n5><n6>20</n6><n7>5</n7>",
        );
        xml.push_str("</r>");

        let d =
            Document::parse(crate::stream::adapters::StringEventReader::from_str(&xml)).unwrap();
        let root = d.document_element().unwrap().as_node();
        let attr_a = root
            .as_element()
            .unwrap()
            .attributes()
            .next()
            .unwrap()
            .as_node()
            .handle();
        let by_name = |name: &str| -> Vec<NodeHandle> {
            root.child_elements()
                .filter(|el| el.qname().local == name)
                .map(|el| el.as_node().handle())
                .collect()
        };
        let as_32 = by_name("a");
        let bs_65 = by_name("b");
        let e1 = by_name("e1")[0];
        let e2 = by_name("e2")[0];
        let e3 = by_name("e3")[0];
        let e4 = by_name("e4")[0];
        let e5 = by_name("e5")[0];
        let c_split = by_name("c")[0];
        let c_plain = by_name("c2")[0];
        let c_comment_borrowed = by_name("c3")[0];
        let dt1 = by_name("dt1")[0];
        let dt2 = by_name("dt2")[0];
        let dt3 = by_name("dt3")[0];
        let dt4 = by_name("dt4")[0];
        let neg_five = by_name("n1")[0];
        let neg_one = by_name("n2")[0];
        let nan_node = by_name("n3")[0];
        let pos_one = by_name("n4")[0];
        let pos_ten = by_name("n5")[0];
        let pos_twenty = by_name("n6")[0];
        let pos_five = by_name("n7")[0];
        let h = size_of::<NodeHandle>();
        let namespaces = BTreeMap::new();
        let variables = BTreeMap::new();

        // scan_nodesets datetime and visit error propagation.
        let ev = evaluator(&d, &namespaces, &variables);
        assert!(ev.scan_nodesets(BinOp::Eq, &[dt1], &[dt2], true).unwrap());
        let ev_scan0 = evaluator(&d, &namespaces, &variables);
        ev_scan0.budget.visits.set(0);
        assert!(
            ev_scan0
                .scan_nodesets(BinOp::Eq, &[dt1], &[dt2], false)
                .is_err()
        );

        // compare_nodesets_ne: visit bounds, read_bytes error, uniform delta H / 0, mixed delta,
        // non-uniform > H, threshold 64 vs 65, datetime=false on fallback, and row_delta=0 on >64.
        let ev_ne = evaluator(&d, &namespaces, &variables);
        ev_ne.budget.visits.set(0);
        assert!(ev_ne.compare_nodesets_ne(&[e1, e2], &[e1, e2]).is_err());
        ev_ne.budget.visits.set(1);
        assert!(ev_ne.compare_nodesets_ne(&[e1, e2], &[e1, e2]).is_err());
        ev_ne.budget.visits.set(3);
        assert!(ev_ne.compare_nodesets_ne(&[e1, e2], &[e1, e2]).is_err());

        let ev_rb = evaluator(&d, &namespaces, &variables);
        ev_rb.budget.read_bytes.set(3); // e1(1) + e1(1) + e2(1) = 3, then an[1]=e2 fails
        assert!(ev_rb.compare_nodesets_ne(&[e1, e2], &[e1, e2]).is_err());

        // Uniform delta = H, equal strings -> 4 visits and exact 6*H materialization.
        let mut ev_u = evaluator(&d, &namespaces, &variables);
        ev_u.budget.visits.set(4);
        ev_u.budget.materialization = MaterializationBudget::new(6 * h);
        assert!(!ev_u.compare_nodesets_ne(&[e1, e2], &[e1, e2]).unwrap());
        assert_eq!(ev_u.budget.visits.get(), 0);
        assert_eq!(ev_u.budget.materialization.remaining(), 0);
        ev_u.budget.visits.set(10);
        ev_u.budget.materialization = MaterializationBudget::new(6 * h - 1);
        assert!(ev_u.compare_nodesets_ne(&[e1, e2], &[e1, e2]).is_err());

        // Uniform delta = H, mismatch on an[1] -> charges charge_repeated(H, 1) -> exact 5*H.
        ev_u.budget.visits.set(10);
        ev_u.budget.materialization = MaterializationBudget::new(5 * h);
        assert!(ev_u.compare_nodesets_ne(&[e1, e3], &[e1, e2]).unwrap());
        assert_eq!(ev_u.budget.materialization.remaining(), 0);
        ev_u.budget.materialization = MaterializationBudget::new(5 * h - 1);
        assert!(ev_u.compare_nodesets_ne(&[e1, e3], &[e1, e2]).is_err());

        // Uniform delta = 0 (<e4/>, <e5/>) -> 4 visits (not 6).
        let ev_d0 = evaluator(&d, &namespaces, &variables);
        ev_d0.budget.visits.set(4);
        assert!(!ev_d0.compare_nodesets_ne(&[e4, e5], &[e4, e5]).unwrap());
        assert_eq!(ev_d0.budget.visits.get(), 0);

        // Mixed deltas ([attr_a (0), e1 (H)]) -> !uniform -> fallback scan_nodesets (6 visits).
        let ev_mix = evaluator(&d, &namespaces, &variables);
        ev_mix.budget.visits.set(6);
        assert!(
            !ev_mix
                .compare_nodesets_ne(&[e1, e2], &[attr_a, e1])
                .unwrap()
        );
        assert_eq!(ev_mix.budget.visits.get(), 0);

        // Non-uniform delta > H (<c>x<!--c-->y</c>) -> fallback scan_nodesets (4 visits, not 3).
        let ev_big = evaluator(&d, &namespaces, &variables);
        ev_big.budget.visits.set(4);
        assert!(
            !ev_big
                .compare_nodesets_ne(&[c_plain, c_plain], &[c_split])
                .unwrap()
        );
        assert_eq!(ev_big.budget.visits.get(), 0);

        // Fallback scan_nodesets passes datetime = false (dt1 vs dt2 are distinct strings).
        assert!(ev.compare_nodesets_ne(&[dt1, dt2], &[dt3]).unwrap());

        // !uniform boundary at bn.len() == 64 (fallback -> 130 visits) vs 65 (fast -> 67 visits, 0 row_delta).
        let mut bn64 = vec![attr_a];
        bn64.resize(64, e1);
        let ev_at_64 = evaluator(&d, &namespaces, &variables);
        ev_at_64.budget.visits.set(130);
        assert!(!ev_at_64.compare_nodesets_ne(&[e1, e2], &bn64).unwrap());
        assert_eq!(ev_at_64.budget.visits.get(), 0);

        // Place delta=H before delta=0 so uniform_delta stays Some(H) while uniform becomes false,
        // proving row_delta is 0 rather than uniform_delta.
        let mut bn65 = vec![e1; 64];
        bn65.push(attr_a);
        let mut ev_over_64 = evaluator(&d, &namespaces, &variables);
        ev_over_64.budget.visits.set(67);
        let mat_budget = 66 * h; // e1 (H) + 64*e1 (64*H) + attr_a (0) + e2 (H) + 0 row_delta
        ev_over_64.budget.materialization = MaterializationBudget::new(mat_budget);
        assert!(!ev_over_64.compare_nodesets_ne(&[e1, e2], &bn65).unwrap());
        assert_eq!(ev_over_64.budget.visits.get(), 0);
        assert_eq!(ev_over_64.budget.materialization.remaining(), 0);

        // compare_nodesets_ordered: negative numbers, NaN, max-extremum, Ge boundary, visit & read budgets.
        assert!(
            !ev.compare_nodesets_ordered(BinOp::Gt, &[neg_five], &[neg_one])
                .unwrap()
        );
        assert!(
            ev.compare_nodesets_ordered(BinOp::Gt, &[pos_one, pos_ten], &[pos_five])
                .unwrap()
        );
        assert!(
            ev.compare_nodesets_ordered(BinOp::Ge, &[pos_five], &[pos_five])
                .unwrap()
        );
        let ev_ord = evaluator(&d, &namespaces, &variables);
        ev_ord.budget.visits.set(1);
        assert!(
            !ev_ord
                .compare_nodesets_ordered(BinOp::Lt, &[nan_node], &[pos_one])
                .unwrap()
        );
        assert_eq!(ev_ord.budget.visits.get(), 0);
        ev_ord.budget.visits.set(0);
        assert!(
            ev_ord
                .compare_nodesets_ordered(BinOp::Lt, &[pos_ten, pos_twenty], &[pos_one, pos_twenty])
                .is_err()
        );
        ev_ord.budget.visits.set(3);
        assert!(
            ev_ord
                .compare_nodesets_ordered(BinOp::Lt, &[pos_ten, pos_twenty], &[pos_one, pos_five])
                .is_err()
        );
        ev_ord.budget.visits.set(4);
        assert!(
            !ev_ord
                .compare_nodesets_ordered(BinOp::Lt, &[pos_ten, pos_twenty], &[pos_one, pos_five])
                .unwrap()
        );
        assert_eq!(ev_ord.budget.visits.get(), 0);
        let ev_ord_rb = evaluator(&d, &namespaces, &variables);
        ev_ord_rb.budget.read_bytes.set(0);
        assert!(
            ev_ord_rb
                .compare_nodesets_ordered(BinOp::Lt, &[pos_ten], &[pos_one])
                .is_err()
        );
        ev_ord_rb.budget.read_bytes.set(2);
        assert!(
            ev_ord_rb
                .compare_nodesets_ordered(BinOp::Lt, &[pos_ten], &[pos_one])
                .is_err()
        );

        // compare_nodesets: datetime Ne/Lt, non-datetime Lt, datetime 32x8 Eq, UnstableNav 32x8 Eq,
        // 2x8 Eq, indexed 32x8 visits (40), mixed-delta 32x8 fallback (288), and exact visit failures.
        assert!(
            !ev.compare_nodesets(BinOp::Ne, &[dt1], &[dt2], true)
                .unwrap()
        );
        assert!(
            !ev.compare_nodesets(BinOp::Lt, &[dt1], &[dt2], true)
                .unwrap()
        );
        assert!(
            ev.compare_nodesets(BinOp::Lt, &[dt1], &[dt4], true)
                .unwrap()
        );
        let ev_lt = evaluator(&d, &namespaces, &variables);
        ev_lt.budget.visits.set(4);
        assert!(
            !ev_lt
                .compare_nodesets(
                    BinOp::Lt,
                    &[pos_ten, pos_twenty],
                    &[pos_one, pos_five],
                    false
                )
                .unwrap()
        );
        assert_eq!(ev_lt.budget.visits.get(), 0);

        let dt_32 = vec![dt1; 32];
        let dt_8 = vec![dt2; 8];
        assert!(ev.compare_nodesets(BinOp::Eq, &dt_32, &dt_8, true).unwrap());

        let unstable = UnstableStringNavigator(&d);
        let ev_unstable = Evaluator {
            doc: &unstable,
            namespaces: &namespaces,
            #[cfg(any(feature = "xslt", feature = "schematron"))]
            name_tests: None,
            resolved_tests: None,
            variables: &variables,
            bound_functions: None,
            work_meter: None,
            origin: d.root_handle().as_node(),
            default_element_ns: None,
            inherited_attributes: &[],
            node_types: None,
            untyped_node: None,
            value_type: None,
            context_root: None,
            budget: Budget::default(),
        };
        ev_unstable.budget.visits.set(288);
        assert!(
            !ev_unstable
                .compare_nodesets(BinOp::Eq, &as_32, &bs_65[..8], false)
                .unwrap()
        );
        assert_eq!(ev_unstable.budget.visits.get(), 0);

        let ev_small = evaluator(&d, &namespaces, &variables);
        ev_small.budget.visits.set(18);
        assert!(
            !ev_small
                .compare_nodesets(BinOp::Eq, &as_32[..2], &bs_65[..8], false)
                .unwrap()
        );
        assert_eq!(ev_small.budget.visits.get(), 0);

        let ev_idx = evaluator(&d, &namespaces, &variables);
        ev_idx.budget.visits.set(40);
        assert!(
            !ev_idx
                .compare_nodesets(BinOp::Eq, &as_32, &bs_65[..8], false)
                .unwrap()
        );
        assert_eq!(ev_idx.budget.visits.get(), 0);
        for fail_visits in [0usize, 1, 9] {
            ev_idx.budget.visits.set(fail_visits);
            assert!(
                ev_idx
                    .compare_nodesets(BinOp::Eq, &as_32, &bs_65[..8], false)
                    .is_err()
            );
        }

        let mut bn_mixed_8 = vec![e4]; // delta = 0
        bn_mixed_8.extend_from_slice(&bs_65[..7]); // delta = H
        let ev_fallback = evaluator(&d, &namespaces, &variables);
        ev_fallback.budget.visits.set(288);
        assert!(
            !ev_fallback
                .compare_nodesets(BinOp::Eq, &as_32, &bn_mixed_8, false)
                .unwrap()
        );
        assert_eq!(ev_fallback.budget.visits.get(), 0);

        // Uniform delta = 2*H (borrowed text after a comment) must still decline the indexed path.
        let bn_delta2_8 = vec![c_comment_borrowed; 8];
        let ev_delta2 = evaluator(&d, &namespaces, &variables);
        ev_delta2.budget.visits.set(288);
        assert!(
            !ev_delta2
                .compare_nodesets(BinOp::Eq, &as_32, &bn_delta2_8, false)
                .unwrap()
        );
        assert_eq!(ev_delta2.budget.visits.get(), 0);

        // compare_nodeset (node-set vs Num and node-set vs Str) exact visit accounting.
        let ev_nodeset = evaluator(&d, &namespaces, &variables);
        ev_nodeset.budget.visits.set(2);
        assert!(
            !ev_nodeset
                .compare_nodeset(
                    BinOp::Eq,
                    &Value::Nodes(vec![pos_one, pos_five]),
                    &Value::Num(99.0),
                    false
                )
                .unwrap()
        );
        assert_eq!(ev_nodeset.budget.visits.get(), 0);
        ev_nodeset.budget.visits.set(1);
        assert!(
            ev_nodeset
                .compare_nodeset(
                    BinOp::Eq,
                    &Value::Nodes(vec![pos_one, pos_five]),
                    &Value::Num(99.0),
                    false
                )
                .is_err()
        );
        ev_nodeset.budget.visits.set(2);
        assert!(
            !ev_nodeset
                .compare_nodeset(
                    BinOp::Eq,
                    &Value::Nodes(vec![e1, e2]),
                    &Value::Str("zzz".into()),
                    false
                )
                .unwrap()
        );
        assert_eq!(ev_nodeset.budget.visits.get(), 0);
        ev_nodeset.budget.visits.set(1);
        assert!(
            ev_nodeset
                .compare_nodeset(
                    BinOp::Eq,
                    &Value::Nodes(vec![e1, e2]),
                    &Value::Str("zzz".into()),
                    false
                )
                .is_err()
        );

        // try_compare_path_literal handles untyped comparisons and bails out when node_types are active.
        let path_e1 = parse("e1").unwrap();
        let lit_x = Expr::Literal("x".into());
        let ctx = DynCtx {
            node: root.handle(),
            position: 1,
            size: 1,
            locals: None,
        };
        assert_eq!(
            ev.try_compare_path_literal(BinOp::Eq, &path_e1, &lit_x, &ctx)
                .unwrap(),
            Some(true)
        );
        let mut ev_typed = evaluator(&d, &namespaces, &variables);
        let node_types = NodeTypes::default();
        ev_typed.node_types = Some(&node_types);
        assert_eq!(
            ev_typed
                .try_compare_path_literal(BinOp::Eq, &path_e1, &lit_x, &ctx)
                .unwrap(),
            None
        );
    }

    #[test]
    fn traversal_predicates_builtins_find_str_and_numeric_helpers() {
        let d = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:p='urn:p'><a id='x'/><b id='y'/><p:x/><i/><i/><i/><j/><ref xml:id='first'>first</ref><ref xml:id='second'>second</ref><empty/></r>",
        ))
        .unwrap();
        let root = d.document_element().unwrap().as_node();
        let children: Vec<NodeHandle> = root
            .child_elements()
            .map(|el| el.as_node().handle())
            .collect();
        let (a_h, b_h, px_h) = (children[0], children[1], children[2]);
        let ref_first = children[7];
        let ref_second = children[8];
        let empty_el = children[9];
        let namespaces = BTreeMap::new();
        let mut variables = BTreeMap::new();
        variables.insert("nodes".into(), Arc::new(Value::Nodes(vec![a_h, b_h])));
        variables.insert("refs".into(), Arc::new(Value::Nodes(vec![ref_first])));
        variables.insert(
            "empty_refs".into(),
            Arc::new(Value::Nodes(vec![empty_el, empty_el])),
        );
        let ctx = DynCtx {
            node: root.handle(),
            position: 1,
            size: 1,
            locals: None,
        };

        // compact_nodeset_candidates: suffix_len == 0, suffix_len == 1 unsorted, and boundary dedup.
        let ev = evaluator(&d, &namespaces, &variables);
        let mut v0 = vec![a_h];
        let (mut compact_at, mut prefix) = (1, 1);
        assert!(ev.compact_nodeset_candidates(&mut v0, &mut compact_at, &mut prefix));
        assert_eq!(v0, vec![a_h]);

        let mut v1 = vec![b_h, a_h];
        let (mut compact_at, mut prefix) = (2, 1);
        assert!(ev.compact_nodeset_candidates(&mut v1, &mut compact_at, &mut prefix));
        assert_eq!(v1, vec![a_h, b_h]);

        let mut vdup = vec![a_h, b_h, b_h];
        let (mut compact_at, mut prefix) = (3, 2);
        assert!(ev.compact_nodeset_candidates(&mut vdup, &mut compact_at, &mut prefix));
        assert_eq!(vdup, vec![a_h, b_h]);

        // try_descendant_name_index: NsTest::Never skips visits, count == 0 skips work_meter and continues.
        let atom_x = d.interner().get("x").unwrap();
        let rt_never = ResolvedTest::Name {
            principal: NodeKind::Element,
            local: LocalTest::Exact(atom_x),
            ns: NsTest::Never,
        };
        let rt_any = ResolvedTest::Name {
            principal: NodeKind::Element,
            local: LocalTest::Exact(atom_x),
            ns: NsTest::Any,
        };
        let calls = Cell::new(0usize);
        let count_meter = |_: u64| -> Result<()> {
            calls.set(calls.get() + 1);
            Ok(())
        };
        let mut ev_idx = evaluator(&d, &namespaces, &variables);
        ev_idx.work_meter = Some(&count_meter);
        ev_idx.budget.visits.set(10);
        let mut out = Vec::new();
        assert!(
            ev_idx
                .try_descendant_name_index(&[root.handle()], Axis::Descendant, &rt_never, &mut out)
                .unwrap()
        );
        assert_eq!(ev_idx.budget.visits.get(), 10);
        assert_eq!(out, []);

        calls.set(0);
        assert!(
            ev_idx
                .try_descendant_name_index(
                    &[a_h, root.handle()],
                    Axis::Descendant,
                    &rt_any,
                    &mut out
                )
                .unwrap()
        );
        assert_eq!(out, vec![px_h]);
        assert_eq!(calls.get(), 1);

        // reserve_indexed_results: hint == 0 returns true; hint > 0 with mismatched ns returns false.
        let mut ev_res = evaluator(&d, &namespaces, &variables);
        ev_res.budget.materialization = MaterializationBudget::new(0);
        out.clear();
        assert!(ev_res.reserve_indexed_results(
            core::iter::once(NodeRef::new(&d, px_h)),
            &NsTest::NoNs,
            &mut out
        ));
        ev_res.budget.materialization = MaterializationBudget::new(64);
        assert!(!ev_res.reserve_indexed_results(
            core::iter::once(NodeRef::new(&d, px_h)),
            &NsTest::NoNs,
            &mut out
        ));

        // step_nodes_into::<false> / resumable_step_into ignores leading positional predicate;
        // step_nodes_into::<true> propagates visit failure on the positional early-stop path.
        let step_i1 = Step::new(
            Axis::Child,
            NodeTest::Name {
                prefix: None,
                local: Some("i".into()),
            },
            vec![Expr::Number(1.0)],
        );
        assert_eq!(leading_position(&step_i1.predicates), Some(1));
        let resolved = ev.resolve_step(&step_i1);
        out.clear();
        ev.step_nodes_into::<false>(root, &step_i1, &resolved, &mut out, None)
            .unwrap();
        assert_eq!(out.len(), 3);
        #[cfg(feature = "xslt")]
        out.clear();
        #[cfg(feature = "xslt")]
        ev.resumable_step_into(root, &step_i1, &mut out).unwrap();
        #[cfg(feature = "xslt")]
        assert_eq!(out.len(), 3);
        let ev_v0 = evaluator(&d, &namespaces, &variables);
        ev_v0.budget.visits.set(0);
        out.clear();
        assert!(
            ev_v0
                .step_nodes_into::<true>(root, &step_i1, &resolved, &mut out, None)
                .is_err()
        );

        // filter_variable_nodes + filter_borrowed forward local bindings into predicates.
        assert_eq!(
            ev.eval(
                &parse("for $k in 'y' return $nodes[@id = $k]").unwrap(),
                &ctx
            )
            .unwrap(),
            Value::Seq(vec![Value::Nodes(vec![b_h])])
        );

        // predicate_matches enforces scoped depth for Path and Union predicates.
        let mut ev_depth_zero = evaluator(&d, &namespaces, &variables);
        ev_depth_zero.budget.materialization =
            MaterializationBudget::default().with_evaluation_depth_limit(0);
        assert!(
            ev_depth_zero
                .predicate_matches(&parse("i").unwrap(), &ctx, &mut [const { None }; 4])
                .is_err()
        );
        let mut ev_depth_two = evaluator(&d, &namespaces, &variables);
        ev_depth_two.budget.materialization =
            MaterializationBudget::default().with_evaluation_depth_limit(2);
        assert!(
            ev_depth_two
                .predicate_matches(&parse("i | j").unwrap(), &ctx, &mut [])
                .is_err()
        );

        // range with INF to INF (span = NaN) hits the range span limit error.
        let err = ev
            .eval(&parse("(1 div 0) to (1 div 0)").unwrap(), &ctx)
            .unwrap_err();
        assert_eq!(err.context(), Some("XPath range span limit exceeded"));

        // count_arg on empty path returns 0 and charges exact visited child count.
        let empty_args = [parse("missing").unwrap()];
        let ev_cnt = evaluator(&d, &namespaces, &variables);
        ev_cnt.budget.visits.set(children.len());
        assert_eq!(ev_cnt.count_arg(empty_args.as_slice(), &ctx).unwrap(), 0);
        assert_eq!(ev_cnt.budget.visits.get(), 0);

        // fn_id: document-order sort and exact visit charges for string and node-set inputs.
        assert_eq!(
            ev.eval(&parse("id('second first')").unwrap(), &ctx)
                .unwrap(),
            Value::Nodes(vec![ref_first, ref_second])
        );
        let ev_id = evaluator(&d, &namespaces, &variables);
        ev_id.budget.visits.set(2);
        assert_eq!(
            ev_id
                .eval(&parse("id('first second')").unwrap(), &ctx)
                .unwrap(),
            Value::Nodes(vec![ref_first, ref_second])
        );
        assert_eq!(ev_id.budget.visits.get(), 0);
        ev_id.budget.visits.set(1);
        assert!(
            ev_id
                .eval(&parse("id('first second')").unwrap(), &ctx)
                .is_err()
        );

        ev_id.budget.visits.set(2);
        assert_eq!(
            ev_id
                .eval(&parse("id($empty_refs)").unwrap(), &ctx)
                .unwrap(),
            Value::Nodes(vec![])
        );
        assert_eq!(ev_id.budget.visits.get(), 0);
        ev_id.budget.visits.set(1);
        assert!(
            ev_id
                .eval(&parse("id($empty_refs)").unwrap(), &ctx)
                .is_err()
        );
        ev_id.budget.visits.set(1);
        assert!(ev_id.eval(&parse("id($refs)").unwrap(), &ctx).is_err());

        // find_str tail fallback offset after 8 false-positive blocks.
        let mut hay = String::new();
        for _ in 0..8 {
            hay.push_str("aZZZb");
            hay.push_str(&"x".repeat(59));
        }
        hay.push_str("zzz");
        hay.push_str("aXXXb");
        assert_eq!(find_str(&hay, "aXXXb"), Some(8 * 64 + 3));

        // canonical_f64_bits, compare_numeric_extrema NaN short-circuit, and cmp_general_op.
        assert_eq!(canonical_f64_bits(0.0), 0.0_f64.to_bits());
        assert_eq!(canonical_f64_bits(-0.0), 0.0_f64.to_bits());
        assert_eq!(canonical_f64_bits(1.0), 1.0_f64.to_bits());
        assert_eq!(canonical_f64_bits(2.0), 2.0_f64.to_bits());

        let pulls = Cell::new(0usize);
        let lb = [1.0, 2.0]
            .into_iter()
            .inspect(|_| pulls.set(pulls.get() + 1));
        assert!(!compare_numeric_extrema(
            CmpOp::Lt,
            [f64::NAN].into_iter(),
            lb
        ));
        assert_eq!(pulls.get(), 0);

        for (op, expected) in [
            (BinOp::Eq, [false, true, false]),
            (BinOp::Ne, [true, false, true]),
            (BinOp::Lt, [true, false, false]),
            (BinOp::Le, [true, true, false]),
            (BinOp::Gt, [false, false, true]),
            (BinOp::Ge, [false, true, true]),
        ] {
            assert_eq!(cmp_general_op(op, Ordering::Less), expected[0]);
            assert_eq!(cmp_general_op(op, Ordering::Equal), expected[1]);
            assert_eq!(cmp_general_op(op, Ordering::Greater), expected[2]);
        }
    }

    #[test]
    fn lexical_date_time_and_calendar_helpers() {
        // is_lexical_integer_subtype
        assert!(is_lexical_integer_subtype("+5", IntegerSubtype::Positive));
        assert!(is_lexical_integer_subtype(
            "+5",
            IntegerSubtype::NonNegative
        ));
        assert!(!is_lexical_integer_subtype("+0", IntegerSubtype::Positive));
        assert!(is_lexical_integer_subtype(
            "+0",
            IntegerSubtype::NonPositive
        ));
        assert!(!is_lexical_integer_subtype("-5", IntegerSubtype::Positive));
        assert!(!is_lexical_integer_subtype("5", IntegerSubtype::Negative));
        assert!(!is_lexical_integer_subtype("0", IntegerSubtype::Positive));
        assert!(is_lexical_integer_subtype("0", IntegerSubtype::NonNegative));
        assert!(is_lexical_integer_subtype(
            "-0",
            IntegerSubtype::NonPositive
        ));
        assert!(!is_lexical_integer_subtype("-0", IntegerSubtype::Negative));
        assert!(is_lexical_integer_subtype("-5", IntegerSubtype::Negative));
        assert!(is_lexical_integer_subtype(
            "-5",
            IntegerSubtype::NonPositive
        ));
        assert!(!is_lexical_integer_subtype(
            "-5",
            IntegerSubtype::NonNegative
        ));
        assert!(is_lexical_integer_subtype(
            "-2147483648",
            IntegerSubtype::Int
        ));
        assert!(!is_lexical_integer_subtype(
            "-2147483649",
            IntegerSubtype::Int
        ));

        // is_lexical_float
        assert!(is_lexical_float("1E2"));
        assert!(!is_lexical_float("1x2"));
        assert!(!is_lexical_float("1\x002"));
        assert!(!is_lexical_float("1e+bad"));

        // split_valid_timezone
        assert_eq!(split_valid_timezone("Z"), None);
        assert_eq!(split_valid_timezone("aZ"), Some(("a", Some(0))));
        assert_eq!(split_valid_timezone("+01:00"), Some(("+01:00", None)));
        assert_eq!(split_valid_timezone("a+01:00"), Some(("a", Some(60))));
        assert_eq!(split_valid_timezone("a+xx:00"), None);
        assert_eq!(split_valid_timezone("a+01:xx"), None);
        assert_eq!(split_valid_timezone("a+xx:xx"), None);
        assert_eq!(split_valid_timezone("a++1:00"), None);
        assert_eq!(split_valid_timezone("a+01:+1"), None);
        assert_eq!(split_valid_timezone("a+01:59"), Some(("a", Some(119))));
        assert_eq!(split_valid_timezone("a+01:60"), None);
        assert_eq!(split_valid_timezone("a+14:00"), Some(("a", Some(840))));
        assert_eq!(split_valid_timezone("a+14:01"), None);

        // is_leap_year_digits & gregorian_days_in_month
        assert!(is_leap_year_digits("00"));
        assert!(is_leap_year_digits("1000000000"));
        assert!(is_leap_year_digits("0004"));
        assert!(!is_leap_year_digits("0001"));
        assert!(!is_leap_year_digits("0100"));
        assert!(is_leap_year_digits("0400"));
        assert!(!is_leap_year_digits("0399"));
        assert_eq!(gregorian_days_in_month("2023", 1), 31);
        assert_eq!(gregorian_days_in_month("2023", 2), 28);
        assert_eq!(gregorian_days_in_month("2024", 2), 29);
        assert_eq!(gregorian_days_in_month("2023", 4), 30);
        assert_eq!(gregorian_days_in_month("2023", 6), 30);
        assert_eq!(gregorian_days_in_month("2023", 9), 30);
        assert_eq!(gregorian_days_in_month("2023", 11), 30);

        // parse_date_body, parse_time_body, parse_two_digit, is_lexical_gyearmonth
        assert_eq!(parse_date_body("2020-01"), None);
        assert_eq!(parse_date_body("2020-01-01-99"), None);
        assert_eq!(parse_date_body("2020-1-01"), None);
        assert_eq!(parse_date_body("2020-01-1"), None);
        assert_eq!(parse_date_body("2020-01-00"), None);

        assert_eq!(parse_time_body("01:02:03:04"), None);
        assert_eq!(parse_time_body("01:2:03"), None);
        assert_eq!(parse_time_body("12:60:00"), None);
        assert_eq!(parse_time_body("12:00:60"), None);
        assert_eq!(parse_time_body("12:59:59"), Some((12, 59, 59, "")));
        assert_eq!(parse_time_body("23:00:00"), Some((23, 0, 0, "")));
        assert_eq!(parse_time_body("25:00:00"), None);
        assert_eq!(parse_time_body("24:00:00.000"), Some((24, 0, 0, "000")));
        assert_eq!(parse_time_body("24:00:00.001"), None);
        assert_eq!(parse_time_body("24:00:00.xxx"), None);
        assert_eq!(parse_time_body("24:00:00.\0"), None);

        assert_eq!(parse_two_digit("1"), None);
        assert_eq!(parse_two_digit("a1"), None);
        assert_eq!(parse_two_digit("1a"), None);
        assert_eq!(parse_two_digit("42"), Some(42));
        assert!(!is_lexical_gyearmonth("2020-00"));

        // days_from_civil exact Unix epoch days across centuries, leap years, negative eras, and every month.
        for (y, m, d, expected) in [
            (1970, 1, 1, 0),
            (1970, 2, 28, 58),
            (1970, 3, 1, 59),
            (1970, 12, 31, 364),
            (1969, 12, 31, -1),
            (2000, 2, 29, 11_016),
            (2000, 3, 1, 11_017),
            (2001, 1, 1, 11_323),
            (2100, 3, 1, 47_541),
            (2400, 3, 1, 157_114),
            (0, 1, 1, -719_528),
            (0, 3, 1, -719_468),
            (-400, 3, 1, -865_565),
            (2023, 1, 1, 19_358),
            (2023, 2, 1, 19_389),
            (2023, 3, 1, 19_417),
            (2023, 4, 1, 19_448),
            (2023, 5, 1, 19_478),
            (2023, 6, 1, 19_509),
            (2023, 7, 1, 19_539),
            (2023, 8, 1, 19_570),
            (2023, 9, 1, 19_601),
            (2023, 10, 1, 19_631),
            (2023, 11, 1, 19_662),
            (2023, 12, 1, 19_692),
        ] {
            assert_eq!(days_from_civil(y, m, d), expected, "{y}-{m:02}-{d:02}");
        }

        // parse_datetime_instant: validation errors, negative years, exact UTC arithmetic, and checked overflows.
        assert_eq!(parse_datetime_instant("2020-01-01T00:00:00+99:00"), None);
        assert_eq!(parse_datetime_instant("2020-13-01T00:00:00Z"), None);
        assert_eq!(parse_datetime_instant("2020-01-01T25:00:00Z"), None);
        assert_eq!(
            parse_datetime_instant("9999999999999999999999999999999999999999-01-01T00:00:00Z"),
            None
        );
        assert_eq!(
            parse_datetime_instant("-2020-01-01T00:00:00Z"),
            Some((days_from_civil(-2020, 1, 1) * 86_400, ""))
        );
        assert_eq!(parse_datetime_instant("1970-01-01T00:00:00"), Some((0, "")));
        assert_eq!(
            parse_datetime_instant("1970-01-02T03:04:05.1200+02:00"),
            Some((86_400 + 3 * 3600 + 4 * 60 + 5 - 120 * 60, "12"))
        );
        assert_eq!(
            parse_datetime_instant("5391559471918239497011222876596-04-18T16:02:07Z"),
            Some((i128::MAX, ""))
        );
        assert_eq!(
            parse_datetime_instant("5391559471918239497011222876596-04-19T00:00:00Z"),
            None
        );
        assert_eq!(
            parse_datetime_instant("5391559471918239497011222876596-04-18T16:02:08Z"),
            None
        );
        assert_eq!(
            parse_datetime_instant("5391559471918239497011222876596-04-18T16:02:07-00:01"),
            None
        );

        // num_rel Le strictness
        assert!(num_rel(BinOp::Le, 1.0, 2.0));
        assert!(!num_rel(BinOp::Le, 2.0, 1.0));
    }
}
// coverage:on
