//! Compiled `XPath` expression.

#[cfg(feature = "xsd")]
use crate::ExpandedName;
#[cfg(feature = "xsd")]
use crate::NodeKind;
use crate::Result;
use crate::dom::NodeHandle;
use alloc::string::String;
use alloc::sync::Arc;
#[cfg(any(feature = "xslt", feature = "xsd", test))]
use alloc::vec;
use alloc::vec::Vec;

use crate::dom::{Navigator, NavigatorExt};
use crate::xpath::ast::Expr;
#[cfg(any(feature = "xslt", feature = "schematron"))]
use crate::xpath::ast::NodeTest;
#[cfg(any(feature = "xsd", test))]
use crate::xpath::ast::TypeOpKind;
#[cfg(any(feature = "xsd", feature = "xslt", feature = "schematron"))]
use crate::xpath::ast::{Axis, Step};
use crate::xpath::eval::ResolvedTests;
use crate::xpath::optimize::optimize;
use crate::xpath::{Context, Value, eval, parser};
#[cfg(all(test, feature = "xslt", feature = "std"))]
use core::cell::Cell;
#[cfg(feature = "xsd")]
use smallvec::SmallVec;

/// Build the static evaluation context shared by every `evaluate_*` entry point.
pub(super) fn evaluator<'a, N: Navigator + ?Sized>(
    doc: &'a N,
    node: NodeHandle,
    ctx: &'a Context,
    bound_functions: Option<&'a dyn crate::xpath::bound_xpath::BoundFunctions>,
) -> eval::Evaluator<'a, N> {
    eval::Evaluator {
        doc,
        namespaces: ctx.namespace_map(),
        #[cfg(any(feature = "xslt", feature = "schematron"))]
        name_tests: ctx.name_tests.get().map(Arc::as_ref),
        resolved_tests: None,
        variables: &ctx.variables,
        bound_functions,
        work_meter: None,
        origin: node,
        default_element_ns: ctx.default_element_namespace.as_deref(),
        inherited_attributes: ctx.inherited_attributes.as_deref().unwrap_or_default(),
        node_types: ctx.node_types.as_deref(),
        untyped_node: ctx.untyped_node,
        value_type: ctx.value_type.as_deref(),
        context_root: ctx.root_override,
        budget: eval::Budget::for_context(ctx),
    }
}

/// Attach a context's immutable name-test cache without changing function bindings.
// #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "The only defaultable parameter is resolved_tests. None repeats pure resolution with the evaluator's unchanged namespaces; function bindings are carried in the non-Default Evaluator.")]
fn with_resolved_tests<N: Navigator + ?Sized>(
    evaluator: eval::Evaluator<'_, N>,
    resolved_tests: Option<ResolvedTests>,
) -> eval::Evaluator<'_, N> {
    // #[gamma::skip(struct_field.omit, tag = "equivalent", reason = "This field only memoizes resolved step/name tests for this immutable namespace context. Omitting it repeats the same unmetered resolution on the same strings and never changes matching, host calls, retention charges or errors.")]
    eval::Evaluator {
        resolved_tests,
        ..evaluator
    }
}

/// Build a dynamic context with no in-scope range variables.
const fn dyn_ctx<'a>(node: NodeHandle, position: usize, size: usize) -> eval::DynCtx<'a> {
    eval::DynCtx {
        node,
        position,
        size,
        locals: None,
    }
}

/// A compiled `XPath` expression that you can evaluate many times.
///
/// Create it with [`XPath::compile`]. It does not borrow the expression text or a document, so
/// you can keep it and evaluate it against many documents. Each evaluation method takes a
/// [`NodeRef`](crate::dom::NodeRef) from any navigator. That node is the context node, where
/// relative paths start. The methods differ in their result type and in how you set the context:
///
/// - The plain methods, such as [`XPath::evaluate`], use the default [`Context`].
/// - The `_with` methods, such as [`XPath::evaluate_with`], take a [`Context`] with prefixes,
///   variables, and a focus.
/// - The `_at` methods, such as [`XPath::evaluate_at`], set the position and size for one call.
///
/// To add custom functions, call [`XPath::bind`]. An `XPath` is `Send + Sync`, so threads can share
/// one compiled expression. See the [module documentation](crate::xpath) for a survey.
/// Clones share the compiled expression tree; each evaluation has its own state.
///
/// # Examples
///
/// ```
/// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # #[cfg(feature = "readwrite-dom")]
/// use exemel::dom::Document;
/// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
/// # use exemel::dom::ReadOnlyDocument as Document;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xpath::XPath;
///
/// let books = XPath::compile("/library/book")?;
///
/// let doc = Document::parse(StringEventReader::from_str(
///     "<library><book/><book/><magazine/></library>",
/// ))?;
/// assert_eq!(books.select_nodes(doc.root().as_node())?.len(), 2);
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
#[derive(Debug, Clone)]
pub struct XPath {
    pub(super) expr: Arc<Expr>,
    #[cfg(feature = "xslt")]
    pub(super) variable_use: Option<Arc<super::VariableUse>>,
}

#[cfg(all(test, feature = "xslt", feature = "std"))]
std::thread_local! {
    static COMPILATIONS: Cell<usize> = const { Cell::new(0) };
}

#[cfg(any(feature = "xslt", feature = "schematron"))]
type ExpandedPatternName<'a> = (Option<&'a str>, &'a str);
#[cfg(any(feature = "xslt", feature = "schematron"))]
type LiteralAttributePattern<'a> = (ExpandedPatternName<'a>, ExpandedPatternName<'a>, &'a str);

impl XPath {
    /// Charge owned syntax, including spare vector capacity, before retaining a dynamic binding.
    #[cfg(feature = "xslt")]
    pub(crate) fn charge_retained(&self, budget: &super::MaterializationBudget) -> Result<()> {
        use crate::xpath::ast::FuncName;

        fn items<'a>(
            items: &'a Vec<Expr>,
            budget: &super::MaterializationBudget,
            pending: &mut Vec<&'a Expr>,
        ) -> Result<()> {
            budget.charge_repeated(size_of::<Expr>(), items.capacity() - items.len())?;
            pending.extend(items);
            Ok(())
        }

        fn steps<'a>(
            steps: &'a Vec<Step>,
            budget: &super::MaterializationBudget,
            pending: &mut Vec<&'a Expr>,
        ) -> Result<()> {
            budget.charge_repeated(size_of::<Step>(), steps.capacity())?;
            for step in steps {
                match &step.test {
                    NodeTest::Name { prefix, local } => {
                        for name in prefix.iter().chain(local) {
                            budget.charge(name.capacity())?;
                        }
                    }
                    NodeTest::Pi(Some(target)) => budget.charge(target.capacity())?,
                    _ => {}
                }
                items(&step.predicates, budget, pending)?;
            }
            Ok(())
        }

        budget.charge(size_of::<Self>() + 4 * size_of::<usize>())?;
        if let Some(usage) = &self.variable_use {
            budget.charge(size_of::<super::VariableUse>() + 2 * size_of::<usize>())?;
            budget.charge_repeated(size_of::<String>(), usage.references.len())?;
            for name in &usage.references {
                budget.charge(name.capacity())?;
            }
        }
        let mut pending = vec![self.expr.as_ref()];
        while let Some(expr) = pending.pop() {
            budget.charge(size_of::<Expr>())?;
            match expr {
                Expr::Binary(_, a, b)
                | Expr::Union(a, b)
                | Expr::Range(a, b)
                | Expr::SimpleMap(a, b) => pending.extend([&**a, &**b]),
                Expr::For { var, seq, body }
                | Expr::Quantified {
                    var,
                    seq,
                    test: body,
                    ..
                } => {
                    budget.charge(var.capacity())?;
                    pending.extend([&**seq, &**body]);
                }
                Expr::Neg(inner) => pending.push(inner),
                Expr::TypeOp {
                    expr, type_name, ..
                } => {
                    budget.charge(type_name.capacity())?;
                    pending.push(expr);
                }
                Expr::Path { steps: path, .. } => steps(path, budget, &mut pending)?,
                Expr::Filter {
                    primary,
                    predicates,
                    steps: path,
                } => {
                    pending.push(primary);
                    items(predicates, budget, &mut pending)?;
                    steps(path, budget, &mut pending)?;
                }
                Expr::Func(name, args) => {
                    match name {
                        FuncName::Core(_) => {}
                        FuncName::Other(name) => budget.charge(name.capacity())?,
                        FuncName::PreparedTranslate(table) => table.charge_retained(budget)?,
                    }
                    items(args, budget, &mut pending)?;
                }
                Expr::BoundFunc(_, _, args) | Expr::Sequence(args) => {
                    items(args, budget, &mut pending)?;
                }
                Expr::If(a, b, c) => pending.extend([&**a, &**b, &**c]),
                Expr::Literal(text) | Expr::Var(text) => budget.charge(text.capacity())?,
                Expr::Number(_) => {}
            }
        }
        Ok(())
    }

    #[cfg(feature = "schematron")]
    pub(crate) fn bare_element_pattern<'a>(
        &'a self,
        namespace: impl Fn(&str) -> Option<&'a str>,
    ) -> Option<ExpandedPatternName<'a>> {
        let Expr::Path {
            absolute: true,
            steps,
        } = self.expr.as_ref()
        else {
            return None;
        };
        let [
            Step {
                axis: Axis::Descendant,
                test:
                    NodeTest::Name {
                        prefix,
                        local: Some(local),
                    },
                predicates,
                ..
            },
        ] = steps.as_slice()
        else {
            return None;
        };
        if !predicates.is_empty() {
            return None;
        }
        let uri = match prefix {
            Some(prefix) => Some(namespace(prefix)?),
            None => None,
        };
        Some((uri, local))
    }

    /// Recognize only `//name[@name = 'literal']`, which the optimizer compiles to one
    /// `descendant::name[@name = 'literal']` step. Unresolved names stay on the evaluator path,
    /// which owns their error and empty-selection behavior.
    #[cfg(any(feature = "xslt", feature = "schematron"))]
    pub(crate) fn literal_attribute_pattern<'a>(
        &'a self,
        namespace: impl Fn(&str) -> Option<&'a str>,
    ) -> Option<LiteralAttributePattern<'a>> {
        use crate::xpath::ast::BinOp;

        let Expr::Path {
            absolute: true,
            steps,
        } = self.expr.as_ref()
        else {
            return None;
        };
        let [
            Step {
                axis: Axis::Descendant,
                test:
                    NodeTest::Name {
                        prefix: element_prefix,
                        local: Some(element),
                    },
                predicates,
                ..
            },
        ] = steps.as_slice()
        else {
            return None;
        };
        let [Expr::Binary(BinOp::Eq, left, right)] = predicates.as_slice() else {
            return None;
        };
        let (
            Expr::Path {
                absolute: false,
                steps,
            },
            Expr::Literal(value),
        ) = (&**left, &**right)
        else {
            return None;
        };
        let [
            Step {
                axis: Axis::Attribute,
                test:
                    NodeTest::Name {
                        prefix: attribute_prefix,
                        local: Some(attribute),
                    },
                predicates,
                ..
            },
        ] = steps.as_slice()
        else {
            return None;
        };
        if !predicates.is_empty() {
            return None;
        }
        let element_ns = match element_prefix {
            Some(prefix) => Some(namespace(prefix)?),
            None => None,
        };
        let attribute_ns = match attribute_prefix {
            Some(prefix) => Some(namespace(prefix)?),
            None => None,
        };
        Some(((element_ns, element), (attribute_ns, attribute), value))
    }

    /// Compiles an `XPath` expression into a reusable [`XPath`].
    ///
    /// Compilation parses the text and optimizes the expression tree. A simple location path, such
    /// as `/books/book`, takes a faster parse path. The result does not depend on a document.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::xpath::XPath;
    ///
    /// let titles = XPath::compile("/library/book/title")?;
    /// let total = XPath::compile("sum(//item/@price)")?;
    /// assert!(XPath::compile("/library/book[").is_err());
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error for a malformed expression or an unsupported construct.
    pub fn compile(expr: impl AsRef<str>) -> Result<Self> {
        #[cfg(all(test, feature = "xslt", feature = "std"))]
        COMPILATIONS.set(COMPILATIONS.get() + 1);
        let input = expr.as_ref();
        if let Some(expr) = parser::parse_simple_location_path(input) {
            return Ok(Self {
                expr: Arc::new(expr),
                #[cfg(feature = "xslt")]
                variable_use: None,
            });
        }
        let mut expr = parser::parse(input)?;
        optimize(&mut expr);
        Ok(Self {
            expr: Arc::new(expr),
            #[cfg(feature = "xslt")]
            variable_use: None,
        })
    }

    #[cfg(all(test, feature = "xslt", feature = "std"))]
    pub(crate) fn compilation_count() -> usize {
        COMPILATIONS.get()
    }

    /// Attaches the custom functions of a [`FunctionRegistry`](crate::xpath::FunctionRegistry) to
    /// this expression.
    ///
    /// The result is a [`BoundXPath`](crate::xpath::BoundXPath). It keeps a clone of the registry's
    /// shared state, so the registry stays alive as long as the bound expression. Binding checks each call
    /// to a declared function against its [`Arity`](crate::xpath::Arity). A call to an undeclared
    /// function returns an error only when evaluation reaches it.
    ///
    /// # Examples
    ///
    /// This custom function returns a node that the application state holds:
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::dom::NodeHandle;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xpath::{Arity, Context, FunctionRegistry, Value, XPath};
    ///
    /// struct Host {
    ///     here: NodeHandle,
    /// }
    ///
    /// let functions = FunctionRegistry::<Host>::new().register(
    ///     "here",
    ///     Arity::Exactly(0),
    ///     |host, _, _| Ok(Value::Nodes(vec![host.here])),
    /// )?;
    /// let here = XPath::compile("here()")?.bind(&functions)?;
    /// assert!(XPath::compile("here(1)")?.bind(&functions).is_err());
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<root/>"))?;
    /// let host = Host { here: doc.document_element().ok_or("missing root")?.as_node().handle() };
    /// assert_eq!(
    ///     here.evaluate(doc.root().as_node(), &Context::new(), &host)?,
    ///     Value::Nodes(vec![host.here]),
    /// );
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error when a call to a declared function has the wrong number of arguments.
    pub fn bind<S: ?Sized>(
        self,
        registry: &crate::xpath::FunctionRegistry<S>,
    ) -> Result<crate::xpath::BoundXPath<S>> {
        crate::xpath::bound_xpath::bind_xpath(self, registry)
    }

    /// Compile without running the optimizer.
    ///
    /// Used by differential tests to compare optimizer output with an unoptimized tree.
    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(super) fn compile_unoptimized(expr: impl AsRef<str>) -> Result<Self> {
        Ok(Self {
            expr: Arc::new(parser::parse(expr.as_ref())?),
            #[cfg(feature = "xslt")]
            variable_use: None,
        })
    }

    /// Evaluates the expression with `node` as the context node and returns a [`Value`].
    ///
    /// Relative paths start at `node`. Absolute paths start at the root of the document that contains
    /// `node`. The call uses the default [`Context`], so the position and size are both 1. To supply
    /// prefixes, variables, or another focus, use [`XPath::evaluate_with`].
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xpath::{Value, XPath};
    ///
    /// let doc = Document::parse(StringEventReader::from_str(
    ///     "<order><item price='4'/><item price='6'/></order>",
    /// ))?;
    /// let root = doc.root().as_node();
    ///
    /// assert_eq!(XPath::compile("sum(//@price)")?.evaluate(root)?, Value::Num(10.0));
    /// let Value::Nodes(items) = XPath::compile("//item")?.evaluate(root)? else {
    ///     return Err("expected a node-set".into());
    /// };
    /// assert_eq!(items.len(), 2);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error when evaluation fails. Causes include an unbound variable, an invalid
    /// function argument, and an exceeded evaluation limit.
    pub fn evaluate(
        &self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    ) -> Result<Value> {
        self.evaluate_with(node, &Context::new())
    }

    /// Whether the expression depends on the outer dynamic focus: the context item, `position()`, or `last()`.
    /// The context item includes `.` and location paths rooted at the context.
    /// Predicates, a filter's trailing path, and a simple-map's right side establish their own focus and do not count.
    /// This rejects focus references in an `xs:assertion` on a simple type.
    /// Such an assertion binds `$value` but has no context item, position, or size.
    /// Any focus reference is therefore a dynamic error (XSD 1.1 §3.13, XSTS `Assert/assert-simple008/009/010`).
    #[must_use]
    #[cfg(any(feature = "xsd", test))]
    pub(crate) fn references_focus(&self) -> bool {
        expr_references_focus(&self.expr)
    }

    /// The target type local names of every `cast as` / `castable as` operator in the expression.
    /// The target of a cast/castable must be an atomic type, so a schema host can reject a `cast as`
    /// to a complex type it declares. This is a static error (XSTS `typeAlternatives/s3_12ii06`).
    #[must_use]
    #[cfg(any(feature = "xsd", test))]
    pub(crate) fn cast_target_types(&self) -> Vec<&str> {
        let mut out = Vec::new();
        collect_cast_targets(&self.expr, &mut out);
        out
    }

    /// Evaluates the expression with the namespace prefixes, variables, and focus of `ctx`.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xpath::{Context, Value, XPath};
    ///
    /// let doc = Document::parse(StringEventReader::from_str(
    ///     "<catalog xmlns='urn:shop'><product sku='A1'/><product sku='B2'/></catalog>",
    /// ))?;
    /// let context = Context::new()
    ///     .with_namespace("s", "urn:shop")
    ///     .with_variable("sku", Value::Str("B2".into()));
    /// let matches = XPath::compile("count(/s:catalog/s:product[@sku = $sku])")?;
    /// assert_eq!(matches.evaluate_with(doc.root().as_node(), &context)?, Value::Num(1.0));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error when evaluation fails, or when the context root of `ctx` does not belong to
    /// the navigator of `node`. Causes of failure include an unbound variable, an invalid function
    /// argument, and an exceeded evaluation limit.
    pub fn evaluate_with(
        &self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        ctx: &Context,
    ) -> Result<Value> {
        self.evaluate_with_cache(node, ctx, ctx.resolved_tests())
    }

    /// [`Self::evaluate_with`] that also charges every node visit and item to `work_meter`.
    #[cfg(feature = "xslt")]
    pub(crate) fn evaluate_with_work_meter(
        &self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        ctx: &Context,
        work_meter: Option<&dyn Fn(u64) -> Result<()>>,
    ) -> Result<Value> {
        let doc = node.document();
        ctx.validate_source(doc)?;
        let origin = node.handle();
        eval::Evaluator {
            work_meter,
            ..with_resolved_tests(evaluator(doc, origin, ctx, None), ctx.resolved_tests())
        }
        .eval(&self.expr, &dyn_ctx(origin, ctx.position, ctx.size))
    }

    /// [`Self::evaluate_with`] with the name-test cache of the context that the caller passed in,
    /// which `ctx` may be a modified copy of.
    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Only resolved_tests has Default among these parameters. None disables memoization of pure unmetered step-name resolution; every resolution still uses the identical immutable context, so values, charges and errors are unchanged.")]
    fn evaluate_with_cache(
        &self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        ctx: &Context,
        resolved_tests: Option<ResolvedTests>,
    ) -> Result<Value> {
        let doc = node.document();
        ctx.validate_source(doc)?;
        let origin = node.handle();
        with_resolved_tests(evaluator(doc, origin, ctx, None), resolved_tests)
            .eval(&self.expr, &dyn_ctx(origin, ctx.position, ctx.size))
    }

    /// Evaluates the expression with a position and size that apply to this call only.
    ///
    /// The position is 1-based, and the size is the number of items in the focus. The `position()`
    /// and `last()` functions return these values. The other settings of `ctx` stay the same.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xpath::{Context, Value, XPath};
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<list/>"))?;
    /// let root = doc.root().as_node();
    /// let is_last = XPath::compile("position() = last()")?;
    ///
    /// assert_eq!(is_last.evaluate_at(root, &Context::new(), 3, 3)?, Value::Bool(true));
    /// assert_eq!(is_last.evaluate_at(root, &Context::new(), 1, 3)?, Value::Bool(false));
    /// assert!(is_last.evaluate_at(root, &Context::new(), 4, 3).is_err());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error when `position` is 0, when `size` is 0, or when `position` is greater than
    /// `size`. Also returns the errors of [`XPath::evaluate_with`].
    pub fn evaluate_at(
        &self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        ctx: &Context,
        position: usize,
        size: usize,
    ) -> Result<Value> {
        let doc = node.document();
        crate::xpath::context::validate_position(position, size)?;
        ctx.validate_source(doc)?;
        let origin = node.handle();
        with_resolved_tests(evaluator(doc, origin, ctx, None), ctx.resolved_tests())
            .eval(&self.expr, &dyn_ctx(origin, position, size))
    }

    /// Evaluates the expression and converts the result to a boolean with the [`Value::to_boolean`]
    /// rules.
    ///
    /// For example, a non-empty node-set is `true`, and an empty node-set is `false`. Use this method
    /// to test a condition, such as "does the order have an item?".
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xpath::XPath;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<order><item/></order>"))?;
    /// let root = doc.root().as_node();
    ///
    /// assert!(XPath::compile("/order/item")?.evaluate_boolean(root)?);
    /// assert!(!XPath::compile("/order/discount")?.evaluate_boolean(root)?);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the errors of [`XPath::evaluate`].
    pub fn evaluate_boolean(
        &self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    ) -> Result<bool> {
        self.evaluate_boolean_with(node, &Context::new())
    }

    /// Evaluates the expression with `ctx` and converts the result to a boolean.
    ///
    /// The conversion follows the [`Value::to_boolean`] rules.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`XPath::evaluate_with`].
    pub fn evaluate_boolean_with(
        &self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        ctx: &Context,
    ) -> Result<bool> {
        self.evaluate_boolean_at(node, ctx, ctx.position, ctx.size)
    }

    /// Evaluates the expression at a given position and size as a boolean.
    ///
    /// Uses a one-call position and size and converts the result to a boolean.
    /// The position is 1-based, and the size must be positive. The other settings of `ctx` stay the
    /// same. See [`XPath::evaluate_at`] for an example of the focus.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`XPath::evaluate_at`].
    pub fn evaluate_boolean_at(
        &self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        ctx: &Context,
        position: usize,
        size: usize,
    ) -> Result<bool> {
        let doc = node.document();
        crate::xpath::context::validate_position(position, size)?;
        ctx.validate_source(doc)?;
        let origin = node.handle();
        with_resolved_tests(evaluator(doc, origin, ctx, None), ctx.resolved_tests())
            .eval_boolean(&self.expr, &dyn_ctx(origin, position, size))
    }

    /// Evaluates the expression and converts the result to a number with the [`Value::to_number`]
    /// rules.
    ///
    /// A result that does not convert to a number gives `NaN`, not an error. For example, the
    /// string `"abc"` and an empty node-set both give `NaN`.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xpath::XPath;
    ///
    /// let doc = Document::parse(StringEventReader::from_str(
    ///     "<invoice><line>12.5</line><line>7.5</line><note>n/a</note></invoice>",
    /// ))?;
    /// let root = doc.root().as_node();
    ///
    /// assert_eq!(XPath::compile("sum(/invoice/line)")?.evaluate_number(root)?, 20.0);
    /// assert!(XPath::compile("/invoice/note")?.evaluate_number(root)?.is_nan());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the errors of [`XPath::evaluate`].
    pub fn evaluate_number(
        &self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    ) -> Result<f64> {
        self.evaluate_number_with(node, &Context::new())
    }

    /// Evaluates the expression with `ctx` and converts the result to a number.
    ///
    /// The conversion follows the [`Value::to_number`] rules. A failed conversion gives `NaN`.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`XPath::evaluate_with`].
    pub fn evaluate_number_with(
        &self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        ctx: &Context,
    ) -> Result<f64> {
        let doc = node.document();
        ctx.validate_source(doc)?;
        let origin = node.handle();
        // The conversion charges the evaluator's budget: the context's, or a fresh default one.
        let ev = with_resolved_tests(evaluator(doc, origin, ctx, None), ctx.resolved_tests());
        let value = ev.eval(&self.expr, &dyn_ctx(origin, ctx.position, ctx.size))?;
        ev.budget.materialization.number(&value, doc)
    }

    pub(super) fn evaluate_bound(
        &self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        ctx: &Context,
        functions: &dyn crate::xpath::bound_xpath::BoundFunctions,
    ) -> Result<Value> {
        self.evaluate_bound_at(node, ctx, functions, ctx.position, ctx.size)
    }

    pub(super) fn evaluate_bound_at(
        &self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        ctx: &Context,
        functions: &dyn crate::xpath::bound_xpath::BoundFunctions,
        position: usize,
        size: usize,
    ) -> Result<Value> {
        let doc = node.document();
        crate::xpath::context::validate_position(position, size)?;
        ctx.validate_source(doc)?;
        let origin = node.handle();
        let ev = with_resolved_tests(
            evaluator(doc, origin, ctx, Some(functions)),
            ctx.resolved_tests(),
        );
        let dctx = dyn_ctx(origin, position, size);
        ev.eval(&self.expr, &dctx)
    }

    pub(super) fn evaluate_bound_boolean_at(
        &self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        ctx: &Context,
        functions: &dyn crate::xpath::bound_xpath::BoundFunctions,
        position: usize,
        size: usize,
    ) -> Result<bool> {
        let doc = node.document();
        crate::xpath::context::validate_position(position, size)?;
        ctx.validate_source(doc)?;
        let origin = node.handle();
        let ev = with_resolved_tests(
            evaluator(doc, origin, ctx, Some(functions)),
            ctx.resolved_tests(),
        );
        let dctx = dyn_ctx(origin, position, size);
        ev.eval_boolean(&self.expr, &dctx)
    }

    /// Evaluates the expression and returns the selected node handles in document order.
    ///
    /// This method does not convert other result types. An empty node-set is a successful result.
    /// A string, number, boolean, or sequence result is an error. To read a node, resolve its handle
    /// with [`NavigatorExt::node`](crate::dom::NavigatorExt::node).
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::dom::NavigatorExt;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xpath::XPath;
    ///
    /// let doc = Document::parse(StringEventReader::from_str(
    ///     "<books><book>Dune</book><book>Emma</book></books>",
    /// ))?;
    /// let root = doc.root().as_node();
    ///
    /// let books = XPath::compile("/books/book")?.select_nodes(root)?;
    /// assert_eq!(doc.node(books[0])?.string_value(), "Dune");
    /// assert!(XPath::compile("/books/magazine")?.select_nodes(root)?.is_empty());
    /// assert!(XPath::compile("count(/books/book)")?.select_nodes(root).is_err());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error when evaluation fails or when the result is not a node-set.
    pub fn select_nodes(
        &self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    ) -> Result<Vec<NodeHandle>> {
        self.select_nodes_with(node, &Context::new())
    }

    /// Selects nodes inside `holder` with this expression as an `XPointer`, and hides all errors.
    ///
    /// The method keeps only the selected nodes that are `holder` or its descendants. It returns
    /// `None` when evaluation fails, when the result is not a node-set, or when no node remains. To
    /// see the errors, use [`XPath::try_resolve_xpointer`]. Reuse one compiled expression for many
    /// holders. The free [`resolve_xpointer`](crate::xpath::resolve_xpointer) function compiles and
    /// selects in one call.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xpath::XPath;
    ///
    /// let doc = Document::parse(StringEventReader::from_str(
    ///     "<book><chapter><title/></chapter><chapter/></book>",
    /// ))?;
    /// let chapters = XPath::compile("chapter")?;
    /// let titles = XPath::compile("title")?;
    /// let book = doc.document_element().ok_or("missing book")?.as_node();
    ///
    /// assert_eq!(chapters.resolve_xpointer(book).map(|nodes| nodes.len()), Some(2));
    /// assert_eq!(titles.resolve_xpointer(book), None);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn resolve_xpointer(
        &self,
        holder: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    ) -> Option<Vec<NodeHandle>> {
        self.try_resolve_xpointer(holder).ok().flatten()
    }

    /// Selects nodes inside `holder` with this expression as an `XPointer`, and keeps all errors.
    ///
    /// Evaluation is restricted to `holder` and its descendants: ancestors, siblings, host
    /// namespaces, and IDs outside `holder` are not visible to the expression. It returns
    /// `Ok(None)` when no node is selected. `holder` also selects the navigator for evaluation.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xpath::XPath;
    ///
    /// let doc = Document::parse(StringEventReader::from_str(
    ///     "<library><book><title/></book><title/></library>",
    /// ))?;
    /// let book = doc.document_element().ok_or("missing library")?.as_node()
    ///     .first_child().ok_or("missing book")?;
    ///
    /// // `//title` selects two titles, but only one is inside the book.
    /// let selected = XPath::compile("//title")?.try_resolve_xpointer(book)?;
    /// assert_eq!(selected.map(|nodes| nodes.len()), Some(1));
    /// assert!(XPath::compile("'text'")?.try_resolve_xpointer(book).is_err());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error when evaluation fails or when the result is not a node-set.
    pub fn try_resolve_xpointer(
        &self,
        holder: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    ) -> Result<Option<Vec<NodeHandle>>> {
        self.try_resolve_xpointer_with(holder, &Context::new())
    }

    /// Selects nodes inside `holder` with the prefixes, variables, and focus of `ctx`.
    ///
    /// This is [`XPath::try_resolve_xpointer`] with a [`Context`]. It returns `Ok(None)` when no node
    /// remains after the filter.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xpath::{Context, XPath};
    ///
    /// let doc = Document::parse(StringEventReader::from_str(
    ///     "<d:doc xmlns:d='urn:doc'><d:part/><d:part/></d:doc>",
    /// ))?;
    /// let holder = doc.document_element().ok_or("missing doc")?.as_node();
    /// let context = Context::new().with_namespace("x", "urn:doc");
    ///
    /// let parts = XPath::compile("x:part")?.try_resolve_xpointer_with(holder, &context)?;
    /// assert_eq!(parts.map(|nodes| nodes.len()), Some(2));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error when evaluation fails or when the result is not a node-set.
    pub fn try_resolve_xpointer_with(
        &self,
        holder: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        ctx: &Context,
    ) -> Result<Option<Vec<NodeHandle>>> {
        let doc = holder.document();
        let view =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "holder is a live NodeRef borrowing doc immutably, so doc.storage_resolve(holder.handle()) always resolves to Ok(holder.position()) on every valid Navigator.")]
            crate::dom::subtree_navigator::SubtreeNavigator::new(doc, holder.handle())?;
        let isolated_holder = crate::dom::NodeRef::new(&view, holder.handle());
        let selected = self.select_nodes_with(isolated_holder, ctx)?;
        let mut within = Vec::new();
        for retained in selected {
            let node =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "try_resolve_xpointer_with obtains retained handles solely from successful select_nodes_with against the same immutable navigator. All intrinsic node-producing axes use that navigator; variable values are checked by lookup_validated/Value::validate_source before evaluation returns them, and bound-function results are likewise validated. Selection therefore cannot successfully retain a foreign or missing handle on a valid navigator. The final doc.node(retained) always succeeds; propagation versus panic-on-failure changes no output, charge or variable-size work.")]
                doc.node(retained)?;
            if node == holder || node.ancestors().any(|ancestor| ancestor == holder) {
                within.push(retained);
            }
        }
        Ok(if within.is_empty() {
            None
        } else {
            Some(within)
        })
    }

    /// Evaluates the expression with `ctx` and returns the selected node handles in document order.
    ///
    /// The prefixes in the expression use the namespace bindings of `ctx`. See
    /// [`XPath::select_nodes`] for the result rules.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xpath::{Context, Value, XPath};
    ///
    /// let doc = Document::parse(StringEventReader::from_str(
    ///     "<orders><order total='5'/><order total='50'/><order total='500'/></orders>",
    /// ))?;
    /// let context = Context::new().with_variable("min", Value::Num(10.0));
    /// let large = XPath::compile("/orders/order[@total >= $min]")?;
    /// assert_eq!(large.select_nodes_with(doc.root().as_node(), &context)?.len(), 2);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error when evaluation fails or when the result is not a node-set.
    pub fn select_nodes_with(
        &self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        ctx: &Context,
    ) -> Result<Vec<NodeHandle>> {
        self.evaluate_with(node, ctx)?.into_nodes()
    }

    /// [`Self::select_nodes_with`] for callers that usually select one node. A relative
    /// `child::` or `attribute::` step without predicates, such as an identity-constraint field,
    /// selects into inline storage with the same budget charges.
    #[cfg(feature = "xsd")]
    pub(crate) fn select_few_nodes_with(
        &self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        ctx: &Context,
    ) -> Result<SmallVec<[NodeHandle; 1]>> {
        if let Expr::Path {
            absolute: false,
            steps,
        } = self.expr.as_ref()
            && let [
                step @ Step {
                    axis: Axis::Child | Axis::Attribute,
                    predicates,
                    ..
                },
            ] = steps.as_slice()
            && predicates.is_empty()
            && ctx.inherited_attributes.is_none()
        {
            let doc = node.document();
            ctx.validate_source(doc)?;
            return evaluator(doc, node.handle(), ctx, None).single_step_nodes(step);
        }
        self.select_nodes_with(node, ctx).map(SmallVec::from_vec)
    }

    /// The expanded name that this expression selects when it is one predicate-free name step
    /// that selects nodes of `kind`: a `child::` step for [`NodeKind::Element`], an `attribute::`
    /// step for [`NodeKind::Attribute`]. The name is resolved against `doc`'s names and `ctx`'s
    /// prefixes. `Some(None)` means that no node of `doc` can match. `None` for every other
    /// expression and for a context that [`Self::select_few_nodes_with`] would reject for `doc`.
    ///
    /// With [`Self::charge_name_step`], a caller can select such a field from one pass over the
    /// attributes or the children of an element instead of one evaluation per field.
    #[cfg(feature = "xsd")]
    #[expect(
        clippy::option_option,
        reason = "`None` means that the field needs an evaluation and `Some(None)` that no node can match; an enum measured slower on the key-field benchmarks"
    )]
    pub(crate) fn name_step_name(
        &self,
        doc: &(impl Navigator + ?Sized),
        ctx: &Context,
        kind: NodeKind,
    ) -> Option<Option<ExpandedName>> {
        let axis = match kind {
            NodeKind::Element => Axis::Child,
            NodeKind::Attribute => Axis::Attribute,
            _ => return None,
        };
        if let Expr::Path {
            absolute: false,
            steps,
        } = self.expr.as_ref()
            && let [step] = steps.as_slice()
            && step.axis == axis
            && step.predicates.is_empty()
            && ctx.inherited_attributes.is_none()
            && ctx.validate_source(doc).is_ok()
        {
            return evaluator(doc, doc.root().handle(), ctx, None).name_step_name(step);
        }
        None
    }

    /// Charge `ctx` for one evaluation of an expression with a [`Self::name_step_name`] from an
    /// element with `visited` nodes on the step's axis, exactly as
    /// [`Self::select_few_nodes_with`] charges it.
    ///
    /// # Errors
    /// Returns the evaluation depth or work limit error that the evaluation would return.
    #[cfg(feature = "xsd")]
    pub(crate) fn charge_name_step(ctx: &Context, visited: usize) -> Result<()> {
        let budget = eval::Budget::for_context(ctx);
        let _depth = budget.materialization.enter_scoped_evaluation()?;
        budget.charge_visits(visited)
    }

    /// Evaluates the expression and converts the result to a string with the [`Value::into_string`]
    /// rules.
    ///
    /// Unlike [`XPath::select_nodes`], this method accepts every result type. A node-set gives the
    /// string value of its first node, and an empty node-set gives an empty string.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xpath::XPath;
    ///
    /// let doc = Document::parse(StringEventReader::from_str(
    ///     "<book><title>Dune</title><author>Frank Herbert</author></book>",
    /// ))?;
    /// let root = doc.root().as_node();
    ///
    /// assert_eq!(XPath::compile("/book/title")?.evaluate_string(root)?, "Dune");
    /// assert_eq!(XPath::compile("/book/isbn")?.evaluate_string(root)?, "");
    /// assert_eq!(XPath::compile("1 div 4")?.evaluate_string(root)?, "0.25");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the errors of [`XPath::evaluate`].
    pub fn evaluate_string(
        &self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    ) -> Result<String> {
        self.evaluate_string_with(node, &Context::new())
    }

    /// Evaluates the expression with `ctx` and converts the result to a string.
    ///
    /// The conversion follows the [`Value::into_string`] rules.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`XPath::evaluate_with`].
    pub fn evaluate_string_with(
        &self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        ctx: &Context,
    ) -> Result<String> {
        let doc = node.document();
        ctx.validate_source(doc)?;
        let origin = node.handle();
        // The conversion charges the evaluator's budget: the context's, or a fresh default one.
        let ev = with_resolved_tests(evaluator(doc, origin, ctx, None), ctx.resolved_tests());
        let value = ev.eval(&self.expr, &dyn_ctx(origin, ctx.position, ctx.size))?;
        ev.budget.materialization.consume_string(value, doc)
    }
}

/// Collect the target type local names of `cast as` / `castable as` operators into `out`.
///
/// This function uses an explicit worklist (see [`expr_references_focus`]).
/// It pushes children in reverse order so popping visits them left to right and keeps `out` in document order.
#[cfg(any(feature = "xsd", test))]
fn collect_cast_targets<'a>(e: &'a Expr, out: &mut Vec<&'a str>) {
    let mut work: Vec<&'a Expr> = vec![e];
    while let Some(e) = work.pop() {
        match e {
            Expr::TypeOp {
                kind,
                expr,
                type_name,
                ..
            } => {
                if matches!(kind, TypeOpKind::Cast | TypeOpKind::Castable) {
                    out.push(type_name);
                }
                work.push(expr);
            }
            Expr::Func(_, args) | Expr::BoundFunc(_, _, args) | Expr::Sequence(args) => {
                work.extend(args.iter().rev());
            }
            Expr::Filter { primary, .. } | Expr::Neg(primary) => work.push(primary),
            Expr::SimpleMap(a, b)
            | Expr::Binary(_, a, b)
            | Expr::Union(a, b)
            | Expr::Range(a, b)
            | Expr::Quantified {
                seq: a, test: b, ..
            }
            | Expr::For {
                seq: a, body: b, ..
            } => {
                work.push(b);
                work.push(a);
            }
            Expr::If(c, t, f) => {
                work.push(f);
                work.push(t);
                work.push(c);
            }
            Expr::Path { .. } | Expr::Number(_) | Expr::Literal(_) | Expr::Var(_) => {}
        }
    }
}

/// Whether `e` references the outer dynamic focus (see [`XPath::references_focus`]). Descends into
/// subexpressions that share the outer focus, but not into focus-rebinding positions (predicates, a
/// filter's/step's trailing path, a simple-map's right operand).
///
/// This function uses an explicit worklist instead of recursion.
/// A left-deep operator chain's AST depth equals its operator count.
/// The parser accepts far more operators than nesting levels.
#[cfg(any(feature = "xsd", test))]
fn expr_references_focus(e: &Expr) -> bool {
    let mut work: Vec<&Expr> = vec![e];
    while let Some(e) = work.pop() {
        match e {
            // A bare location path is evaluated relative to the context node (a relative path) or
            // its root (an absolute path); either way it needs the focus.
            Expr::Path { .. } => return true,
            // `position()` / `last()` read the context position / size.
            Expr::Func(name, args) => {
                if matches!(&**name, "position" | "last") {
                    return true;
                }
                work.extend(args);
            }
            Expr::BoundFunc(_, _, args) => work.extend(args),
            // A filter's primary shares the outer focus; its predicates and trailing steps rebind
            // it. A simple-map's left operand shares the outer focus; the right is rebound per item.
            Expr::Filter { primary: a, .. }
            | Expr::SimpleMap(a, _)
            | Expr::Neg(a)
            | Expr::TypeOp { expr: a, .. } => work.push(a),
            // `for`/`some`/`every` bind range variables but do not rebind the context item, so both
            // the source sequence and the body/test still see the outer focus.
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
            Expr::If(c, t, f) => {
                work.push(c);
                work.push(t);
                work.push(f);
            }
            Expr::Sequence(items) => work.extend(items),
            Expr::Number(_) | Expr::Literal(_) | Expr::Var(_) => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xpath::ast::BinOp;
    use alloc::boxed::Box;
    #[cfg(feature = "xslt")]
    use alloc::vec;
    #[cfg(feature = "xslt")]
    use compact_str::CompactString;

    #[cfg(feature = "xslt")]
    #[test]
    #[expect(
        clippy::unwrap_used,
        reason = "asserting exact syntax retention failures"
    )]
    fn dec10_retained_syntax_returns_each_nested_charge_failure() {
        use crate::xpath::ast::{FuncName, TypeOpKind};
        use crate::xpath::{MaterializationBudget, VariableUse};
        let header = size_of::<XPath>() + 4 * size_of::<usize>();
        let node = size_of::<Expr>();
        let xpath = |expr| XPath {
            expr: Arc::new(expr),
            variable_use: None,
        };
        let mut spare = Vec::with_capacity(2);
        spare.push(Expr::Number(1.0));
        let cases = [
            (
                XPath {
                    expr: Arc::new(Expr::Number(1.0)),
                    variable_use: Some(Arc::new(VariableUse {
                        references: vec![String::from("reference")].into_boxed_slice(),
                        read_all: false,
                    })),
                },
                header,
            ),
            (
                XPath {
                    expr: Arc::new(Expr::Number(1.0)),
                    variable_use: Some(Arc::new(VariableUse {
                        references: vec![String::from("reference")].into_boxed_slice(),
                        read_all: false,
                    })),
                },
                header + size_of::<String>(),
            ),
            (
                xpath(Expr::TypeOp {
                    kind: TypeOpKind::Treat,
                    expr: Box::new(Expr::Number(1.0)),
                    type_name: "string".into(),
                    occurrence: ' ',
                }),
                header + node,
            ),
            (
                xpath(Expr::For {
                    var: "v".into(),
                    seq: Box::new(Expr::Number(1.0)),
                    body: Box::new(Expr::Number(2.0)),
                }),
                header + node,
            ),
            (
                xpath(Expr::Func(FuncName::from("app:function"), Vec::new())),
                header + node,
            ),
            (
                xpath(Expr::Func(FuncName::from("app:function"), spare)),
                header + node + CompactString::from("app:function").capacity(),
            ),
            (
                xpath(Expr::BoundFunc(0, false, Vec::with_capacity(2))),
                header + node,
            ),
            (
                xpath(Expr::Filter {
                    primary: Box::new(Expr::Number(1.0)),
                    predicates: Vec::new(),
                    steps: vec![Step::new(Axis::Child, NodeTest::AnyNode, Vec::new())],
                }),
                header + node,
            ),
            (
                xpath(Expr::Path {
                    absolute: false,
                    steps: vec![Step::new(
                        Axis::Child,
                        NodeTest::Pi(Some("target".into())),
                        Vec::new(),
                    )],
                }),
                header + node + size_of::<Step>(),
            ),
        ];
        for (expression, allowance) in cases {
            assert_eq!(
                expression
                    .charge_retained(&MaterializationBudget::new(allowance))
                    .unwrap_err()
                    .context(),
                Some("XPath materialization budget exceeded")
            );
        }
    }

    #[cfg(feature = "xslt")]
    #[test]
    #[expect(
        clippy::unwrap_used,
        reason = "asserting partial-budget traversal order"
    )]
    fn dec10_retained_syntax_failure_keeps_the_documented_lifo_child_order() {
        use crate::xpath::MaterializationBudget;
        let short = CompactString::from(String::from("s").repeat(32));
        let long = CompactString::from(String::from("l").repeat(64));
        let spare = long.capacity() - 1;
        assert!(short.capacity() < spare);
        let leaf = || Box::new(Expr::Literal(short.clone()));
        for (expression, name_charge) in [
            (
                Expr::Binary(BinOp::Add, leaf(), Box::new(Expr::Literal(long.clone()))),
                0,
            ),
            (
                Expr::For {
                    var: "v".into(),
                    seq: leaf(),
                    body: Box::new(Expr::Literal(long.clone())),
                },
                CompactString::from("v").capacity(),
            ),
            (Expr::If(leaf(), leaf(), Box::new(Expr::Literal(long))), 0),
        ] {
            let budget = MaterializationBudget::new(
                size_of::<XPath>()
                    + 4 * size_of::<usize>()
                    + 2 * size_of::<Expr>()
                    + name_charge
                    + spare,
            );
            XPath {
                expr: Arc::new(expression),
                variable_use: None,
            }
            .charge_retained(&budget)
            .unwrap_err();
            budget.charge(spare).unwrap();
        }
    }

    #[cfg(feature = "xsd")]
    #[test]
    fn interrupted_campaign_name_step_admission_returns_exhausted_depth_errors() {
        let context = Context::new().with_materialization_budget(
            &crate::xpath::MaterializationBudget::new(0).with_evaluation_depth_limit(0),
        );
        let error = XPath::charge_name_step(&context, 0)
            .expect_err("an exhausted depth allowance is a recoverable error");
        assert_eq!(
            error.context(),
            Some("maximum XPath evaluation depth exceeded")
        );
    }

    #[cfg(all(feature = "schematron", feature = "std"))]
    #[test]
    #[expect(clippy::unwrap_used, reason = "valid XPath fixture expressions")]
    fn interrupted_campaign_bare_element_plans_require_resolved_simple_descendant_names() {
        let expression = XPath::compile("//p:item").unwrap();
        assert_eq!(
            expression.bare_element_pattern(|_| Some("urn:p")),
            Some((Some("urn:p"), "item"))
        );
        assert_eq!(expression.bare_element_pattern(|_| None), None);
        assert_eq!(
            XPath::compile("//item")
                .unwrap()
                .bare_element_pattern(|_| None),
            Some((None, "item"))
        );
        for source in ["item", "//item[1]", "//item/@x", "//*"] {
            assert_eq!(
                XPath::compile(source)
                    .unwrap()
                    .bare_element_pattern(|_| None),
                None
            );
        }
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn retained_syntax_includes_literal_translation_storage() {
        use crate::xpath::MaterializationBudget;
        use crate::xpath::translation_table::TranslationTable;
        use alloc::format;

        // Each literal fits inline, so only the table adds retained storage.
        let baseline = XPath::compile("translate('x', '', 'y')").expect("empty mapping");
        let budget = MaterializationBudget::new(4096);
        baseline.charge_retained(&budget).expect("syntax");
        let headers =
            4096 - budget.remaining() + size_of::<TranslationTable>() + 2 * size_of::<usize>();
        for from in ["abc", "a😀"] {
            let query = XPath::compile(format!("translate('x', '{from}', 'y')")).expect("mapping");
            let error = query
                .charge_retained(&MaterializationBudget::new(headers))
                .expect_err("entries");
            assert_eq!(
                error.context(),
                Some("XPath materialization budget exceeded")
            );
        }
    }

    #[cfg(feature = "xslt")]
    #[test]
    #[expect(
        clippy::unwrap_used,
        reason = "valid retained-syntax fixtures and expected budget errors"
    )]
    fn interrupted_campaign_retained_syntax_charges_exact_headers_names_and_spare_capacity() {
        use crate::xpath::MaterializationBudget;
        fn check(xpath: &XPath, expected: usize) {
            for allowance in 0..=expected {
                let budget = MaterializationBudget::new(allowance);
                let result = xpath.charge_retained(&budget);
                if allowance == expected {
                    result.unwrap();
                    assert_eq!(budget.remaining(), 0);
                } else {
                    assert_eq!(
                        result.unwrap_err().context(),
                        Some("XPath materialization budget exceeded"),
                        "allowance {allowance}/{expected}"
                    );
                }
            }
        }
        let header = size_of::<XPath>() + 4 * size_of::<usize>();
        check(
            &XPath {
                expr: Arc::new(Expr::Number(1.0)),
                variable_use: None,
            },
            header + size_of::<Expr>(),
        );
        let mut predicates = Vec::with_capacity(3);
        predicates.push(Expr::Number(1.0));
        let step = Step::new(
            Axis::Child,
            NodeTest::Name {
                prefix: Some("p".into()),
                local: Some("item".into()),
            },
            Vec::with_capacity(2),
        );
        let NodeTest::Name { prefix, local } = &step.test else {
            unreachable!()
        };
        let names = prefix.as_ref().unwrap().capacity() + local.as_ref().unwrap().capacity();
        let mut steps = Vec::with_capacity(4);
        steps.push(step);
        check(
            &XPath {
                expr: Arc::new(Expr::Filter {
                    primary: Box::new(Expr::Number(7.0)),
                    predicates,
                    steps,
                }),
                variable_use: None,
            },
            header + 7 * size_of::<Expr>() + 4 * size_of::<Step>() + names,
        );
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    #[expect(
        clippy::unwrap_used,
        reason = "valid document fixtures and expected input errors"
    )]
    fn interrupted_campaign_typed_entry_points_reject_foreign_context_handles_without_panicking() {
        let document = crate::dom::Document::new().unwrap();
        let foreign = crate::dom::Document::new().unwrap();
        let context = Context::new().with_context_root(foreign.root_handle().as_node());
        let expression = XPath::compile("1").unwrap();
        let node = document.root().as_node();
        for error in [
            expression.evaluate_at(node, &context, 1, 1).unwrap_err(),
            expression
                .evaluate_boolean_at(node, &context, 1, 1)
                .unwrap_err(),
            expression.evaluate_number_with(node, &context).unwrap_err(),
        ] {
            assert_eq!(error.category(), crate::ErrorCategory::InvalidInput);
        }
        let registry = Arc::new(crate::xpath::FunctionRegistry::<()>::new());
        let bound = expression.bind(&registry).unwrap();
        assert_eq!(
            bound
                .evaluate(node, &context, &())
                .expect_err("foreign root")
                .category(),
            crate::ErrorCategory::InvalidInput
        );
        assert_eq!(
            bound
                .evaluate_boolean(node, &context, &())
                .expect_err("foreign root")
                .category(),
            crate::ErrorCategory::InvalidInput
        );
    }

    #[test]
    #[cfg(any(feature = "xslt", all(feature = "std", feature = "schematron")))]
    fn attribute_predicates_do_not_enter_the_literal_attribute_matcher() {
        let xpath = XPath::compile("//r[@id[1] = 'chosen']").expect("valid XPath");
        assert!(xpath.literal_attribute_pattern(|_| None).is_none());
    }

    #[test]
    #[cfg(feature = "xslt")]
    fn charge_retained_charges_every_owned_part_of_the_syntax() {
        use crate::xpath::MaterializationBudget;
        use crate::xpath::prepared_xpath::PreparedXPath;
        use alloc::format;

        fn charged(xpath: &XPath) -> usize {
            let budget = MaterializationBudget::default();
            let before = budget.remaining();
            xpath.charge_retained(&budget).expect("within budget");
            before - budget.remaining()
        }
        let compiled = |source: &str| charged(&XPath::compile(source).expect("valid XPath"));
        let long = "a_name_too_long_to_be_stored_inline";

        assert!(compiled("-$v") > compiled("$v"));
        assert!(compiled("$v instance of xs:integer") > compiled("$v"));
        assert!(compiled("if (1) then 1 else 1") > compiled("1"));
        assert!(
            compiled(&format!("processing-instruction('{long}')"))
                > compiled("processing-instruction('t')")
        );
        assert!(compiled(&format!("for ${long} in 1 return 1")) > compiled("for $v in 1 return 1"));
        assert!(
            compiled(&format!("some ${long} in 1 satisfies 1"))
                > compiled("some $v in 1 satisfies 1")
        );
        let prepared = PreparedXPath::compile("$v").expect("valid XPath");
        assert!(charged(&prepared.xpath) > compiled("$v"));
    }

    #[test]
    #[cfg(all(feature = "xsd", feature = "readwrite-dom"))]
    fn select_few_nodes_and_name_steps_match_select_nodes_and_its_budget_charges() {
        use crate::U64Cell;
        use crate::dom::NodeRef;
        use crate::xpath::MaterializationBudget;
        use alloc::sync::Arc;

        let doc =
            crate::dom::Document::parse(exemel::stream::adapters::StringEventReader::from_str(
                r#"<r xmlns:p="urn:p" a="1" p:a="2" b="3"><a/>t<b/><a p:a="4"/></r>"#,
            ))
            .expect("valid XML");
        let root = NodeRef::new(
            &doc,
            doc.document_element_handle()
                .map(crate::dom::ElementHandle::as_node)
                .expect("root element"),
        );
        let child = root.children().nth(2).expect("third child");
        let expressions = [
            "@a", "@p:a", "@*", "a", "*", "node()", "text()", "p:a", "@missing", "a[2]", "../a",
            "a | b",
        ];
        let context = |work: &Arc<U64Cell>| {
            Context::new()
                .with_namespace("p", "urn:p")
                .with_materialization_budget(
                    &MaterializationBudget::default()
                        .with_operation_work_budget(Arc::clone(work), "test"),
                )
        };
        let mut name_steps = 0;
        for node in [root, child] {
            for expression in expressions {
                let xpath = XPath::compile(expression).expect("valid XPath");
                let run = |few: bool| {
                    let work = Arc::new(U64Cell::new(1_000));
                    let ctx = context(&work);
                    let nodes = if few {
                        xpath
                            .select_few_nodes_with(node, &ctx)
                            .map(|nodes| nodes.to_vec())
                    } else {
                        xpath.select_nodes_with(node, &ctx)
                    };
                    (nodes.expect("evaluates"), work.get())
                };
                assert_eq!(run(true), run(false), "{expression}");
                assert_eq!(
                    xpath.name_step_name(
                        &doc,
                        &context(&Arc::new(U64Cell::new(1_000))),
                        NodeKind::Text
                    ),
                    None,
                    "{expression} as Text"
                );
                for kind in [NodeKind::Attribute, NodeKind::Element] {
                    let work = Arc::new(U64Cell::new(1_000));
                    let ctx = context(&work);
                    let Some(name) = xpath.name_step_name(&doc, &ctx, kind) else {
                        continue;
                    };
                    name_steps += 1;
                    let candidates: Vec<_> = if kind == NodeKind::Attribute {
                        node.as_element()
                            .into_iter()
                            .flat_map(|element| {
                                element.attributes().map(crate::dom::AttributeRef::as_node)
                            })
                            .collect()
                    } else {
                        node.children().collect()
                    };
                    let selected = candidates
                        .iter()
                        .filter(|candidate| {
                            name.is_some() && candidate.raw_expanded_name_of_kind(kind) == name
                        })
                        .map(|candidate| candidate.handle())
                        .collect();
                    XPath::charge_name_step(&ctx, candidates.len()).expect("charges");
                    assert_eq!(
                        (selected, work.get()),
                        run(false),
                        "{expression} as {kind:?}"
                    );
                }
            }
        }
        // `@a`, `@p:a`, `a`, `p:a` and `@missing` from each of the two nodes.
        assert_eq!(name_steps, 10);
    }

    #[test]
    fn references_focus_detects_outer_focus_use() {
        for expr in [
            ".",
            "position()",
            "last()",
            "foo/bar",
            "/root",
            "1 + position()",
            "if (true()) then . else 2",
        ] {
            assert!(
                XPath::compile(expr)
                    .expect("valid XPath expression")
                    .references_focus(),
                "{expr} should reference focus"
            );
        }
        for expr in [
            "$value",
            "$value castable as xs:date",
            "count($value)",
            "1 + 2",
            "$value/foo",
        ] {
            assert!(
                !XPath::compile(expr)
                    .expect("valid XPath expression")
                    .references_focus(),
                "{expr} should not reference outer focus"
            );
        }
    }

    #[test]
    fn cast_target_types_reports_nested_casts() {
        let xpath = XPath::compile(
            "if ((1 cast as xs:int) = 1) then \
             (for $x in (2 castable as xs:integer) return ($x cast as xs:decimal)) \
             else (some $y in (3 cast as xs:long) satisfies ($y castable as xs:short))",
        )
        .expect("valid XPath expression");
        assert_eq!(
            xpath.cast_target_types(),
            vec!["int", "integer", "decimal", "long", "short"]
        );
    }

    #[test]
    fn union_operands_are_visited_by_cast_and_focus_walkers() {
        let union = Expr::Union(
            Box::new(Expr::TypeOp {
                kind: TypeOpKind::Cast,
                expr: Box::new(Expr::Number(1.0)),
                type_name: String::from("int").into(),
                occurrence: ' ',
            }),
            Box::new(Expr::Number(2.0)),
        );
        let mut types = Vec::new();
        collect_cast_targets(&union, &mut types);
        assert_eq!(types, vec!["int"]);
        assert!(!expr_references_focus(&union));
        let bound = Expr::BoundFunc(
            0,
            false,
            vec![Expr::Func(String::from("position").into(), vec![])],
        );
        assert!(expr_references_focus(&bound));
        assert!(!expr_references_focus(&Expr::BoundFunc(
            0,
            false,
            vec![Expr::Number(1.0)]
        )));
    }

    fn num(n: f64) -> Expr {
        Expr::Number(n)
    }

    fn cast(expr: Expr, ty: &str) -> Expr {
        Expr::TypeOp {
            kind: TypeOpKind::Cast,
            expr: Box::new(expr),
            type_name: String::from(ty).into(),
            occurrence: ' ',
        }
    }

    #[test]
    fn collect_cast_targets_walks_all_shared_focus_expression_shapes() {
        let expr = Expr::Func(
            String::from("f").into(),
            vec![
                Expr::Sequence(vec![cast(Expr::Number(1.0), "int")]),
                Expr::Neg(Box::new(cast(Expr::Number(2.0), "long"))),
                Expr::Binary(
                    BinOp::Add,
                    Box::new(cast(Expr::Number(3.0), "short")),
                    Box::new(Expr::Number(4.0)),
                ),
                Expr::SimpleMap(
                    Box::new(cast(Expr::Number(5.0), "byte")),
                    Box::new(cast(Expr::Number(6.0), "double")),
                ),
                Expr::Range(
                    Box::new(cast(Expr::Number(7.0), "float")),
                    Box::new(cast(Expr::Number(8.0), "decimal")),
                ),
            ],
        );
        let mut out = Vec::new();
        collect_cast_targets(&expr, &mut out);
        assert_eq!(
            out,
            vec!["int", "long", "short", "byte", "double", "float", "decimal"]
        );
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn charge_retained_variable_use_exact_boundaries_and_error_propagation() {
        use crate::xpath::MaterializationBudget;
        use crate::xpath::VariableUse;
        use alloc::sync::Arc;
        use core::mem::size_of;

        let name = String::from("a_long_variable_name_for_heap_capacity");
        let name_cap = name.capacity();
        assert!(name_cap > 0);
        let xpath = XPath {
            expr: Arc::new(Expr::Number(1.0)),
            variable_use: Some(Arc::new(VariableUse {
                read_all: true,
                references: vec![name].into(),
            })),
        };
        let header = size_of::<XPath>() + 4 * size_of::<usize>();
        let usage_header = size_of::<VariableUse>() + 2 * size_of::<usize>();
        let ref_slot = size_of::<String>();
        let expr_cost = size_of::<Expr>();
        let total = header + usage_header + ref_slot + expr_cost + name_cap;

        // Exact allowance succeeds with 0 remaining.
        let exact = MaterializationBudget::new(total);
        xpath.charge_retained(&exact).expect("exact budget");
        assert_eq!(exact.remaining(), 0);

        // One byte short fails.
        assert!(
            xpath
                .charge_retained(&MaterializationBudget::new(total - 1))
                .is_err()
        );

        // Failing specifically at `charge_repeated(size_of::<String>(), ...)` propagates Err.
        assert!(
            xpath
                .charge_retained(&MaterializationBudget::new(header + usage_header))
                .is_err()
        );

        // Failing specifically at `budget.charge(name.capacity())` propagates Err.
        assert!(
            xpath
                .charge_retained(&MaterializationBudget::new(
                    header + usage_header + ref_slot
                ))
                .is_err()
        );
    }

    #[test]
    fn cast_targets_exclude_instance_and_treat_but_visit_every_if_branch() {
        let typed = |kind, ty: &str| Expr::TypeOp {
            kind,
            expr: Box::new(num(1.0)),
            type_name: String::from(ty).into(),
            occurrence: ' ',
        };
        let expr = Expr::If(
            Box::new(typed(TypeOpKind::InstanceOf, "ignored-instance")),
            Box::new(typed(TypeOpKind::Cast, "then-cast")),
            Box::new(typed(TypeOpKind::Castable, "else-castable")),
        );
        let mut out = Vec::new();
        collect_cast_targets(&expr, &mut out);
        assert_eq!(out, vec!["then-cast", "else-castable"]);

        out.clear();
        let treat = Expr::TypeOp {
            kind: TypeOpKind::Treat,
            expr: Box::new(typed(TypeOpKind::Cast, "nested-cast")),
            type_name: String::from("ignored-treat").into(),
            occurrence: ' ',
        };
        collect_cast_targets(&treat, &mut out);
        assert_eq!(out, vec!["nested-cast"]);
    }

    #[test]
    #[cfg(feature = "readwrite-dom")]
    fn dynamic_context_preserves_node_position_and_size_exactly() {
        let doc = crate::dom::Document::parse(
            exemel::stream::adapters::StringEventReader::from_str("<r><a/><b/></r>"),
        )
        .expect("valid XML");
        let node = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .expect("root element");
        let context = dyn_ctx(node, 2, 7);
        assert_eq!(context.node, node);
        assert_eq!(context.position, 2);
        assert_eq!(context.size, 7);
        assert!(context.locals.is_none());
    }

    #[test]
    #[cfg(feature = "readwrite-dom")]
    fn explicit_function_focus_forwards_position_and_size_unchanged() {
        let doc = crate::dom::Document::parse(
            exemel::stream::adapters::StringEventReader::from_str("<r/>"),
        )
        .expect("valid XML");
        let node = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .expect("root element");
        let functions = Arc::new(crate::xpath::FunctionRegistry::<()>::new());
        let xpath = XPath::compile("position() = 4 and last() = 9")
            .expect("valid XPath")
            .bind(&functions)
            .expect("valid binding");
        assert!(
            xpath
                .evaluate_boolean_at(
                    crate::dom::NodeRef::new(&doc, node),
                    &Context::new(),
                    &(),
                    4,
                    9
                )
                .expect("evaluation succeeds")
        );
    }

    #[test]
    fn expr_references_focus_covers_rebinding_and_xpath2_shapes() {
        let focus = Expr::Func(String::from("position").into(), Vec::new());
        assert!(expr_references_focus(&Expr::Neg(Box::new(focus.clone()))));
        assert!(expr_references_focus(&Expr::Sequence(vec![
            Expr::Number(1.0),
            focus.clone()
        ])));
        assert!(expr_references_focus(&Expr::Quantified {
            every: false,
            var: String::from("x").into(),
            seq: Box::new(num(1.0)),
            test: Box::new(focus.clone()),
        }));
        assert!(expr_references_focus(&Expr::For {
            var: String::from("x").into(),
            seq: Box::new(focus.clone()),
            body: Box::new(num(1.0)),
        }));
        assert!(expr_references_focus(&Expr::Range(
            Box::new(num(1.0)),
            Box::new(focus.clone())
        )));
        assert!(!expr_references_focus(&Expr::SimpleMap(
            Box::new(num(1.0)),
            Box::new(focus.clone())
        )));
        assert!(expr_references_focus(&Expr::TypeOp {
            kind: TypeOpKind::Castable,
            expr: Box::new(focus),
            type_name: String::from("int").into(),
            occurrence: '?',
        }));
        assert!(expr_references_focus(&Expr::If(
            Box::new(Expr::Func(String::from("position").into(), Vec::new(),)),
            Box::new(num(1.0)),
            Box::new(num(2.0)),
        )));
        assert!(expr_references_focus(&Expr::Func(
            String::from("outer").into(),
            vec![Expr::Path {
                absolute: false,
                steps: Vec::new(),
            }],
        )));
        assert!(expr_references_focus(&Expr::If(
            Box::new(Expr::Func(String::from("position").into(), Vec::new(),)),
            Box::new(Expr::Func(String::from("last").into(), Vec::new())),
            Box::new(num(2.0)),
        )));
        assert!(expr_references_focus(&Expr::If(
            Box::new(num(0.0)),
            Box::new(num(1.0)),
            Box::new(Expr::Path {
                absolute: false,
                steps: Vec::new(),
            }),
        )));
    }
}
