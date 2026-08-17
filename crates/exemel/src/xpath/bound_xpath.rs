use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem;

use super::ast::Expr;
use super::function_registry::registry_error;
use super::{Context, FunctionRegistry, Value, XPath};
use crate::Result;
use crate::dom::{Navigator, NodeHandle, NodeRef};
use alloc::format;
#[cfg(all(test, feature = "xslt"))]
use core::cell::Cell;

#[cfg(all(test, feature = "xslt"))]
std::thread_local! {
    pub(super) static FOCUSED_CONTEXT_CLONES: Cell<usize> = const { Cell::new(0) };
}

pub(super) fn bind_xpath<S: ?Sized>(
    mut xpath: XPath,
    registry: &FunctionRegistry<S>,
) -> Result<BoundXPath<S>> {
    bind(Arc::make_mut(&mut xpath.expr), registry)?;
    super::optimize::merge_bound_predicates(Arc::make_mut(&mut xpath.expr));
    Ok(BoundXPath {
        #[cfg(feature = "xslt")]
        contains_call: super::resumable::contains_call(&xpath.expr),
        xpath: Arc::new(xpath),
        registry: Arc::new(registry.clone()),
    })
}

#[cfg(feature = "xslt")]
pub(super) fn bind_prepared<S: ?Sized>(
    prepared: &super::prepared_xpath::PreparedXPath,
    registry: &Arc<FunctionRegistry<S>>,
) -> Result<BoundXPath<S>> {
    if prepared
        .functions
        .iter()
        .any(|name| registry.declaration(name).is_some())
    {
        bind_xpath(
            XPath {
                expr: Arc::clone(&prepared.xpath.expr),
                variable_use: prepared.xpath.variable_use.clone(),
            },
            registry,
        )
    } else {
        Ok(BoundXPath {
            xpath: Arc::clone(&prepared.xpath),
            registry: Arc::clone(registry),
            contains_call: false,
        })
    }
}

/// A compiled expression together with a registry of custom functions.
///
/// Create it with [`XPath::bind`]. Each evaluation method takes a context node, a [`Context`],
/// and the host state `&S` for that call. The custom functions get this state. A `BoundXPath` is
/// `Send + Sync` even when `S` is not, because it does not store the host state. It keeps its
/// registry alive.
///
/// [`BoundXPath::select_nodes`] requires a node-set result. The string, boolean, and number
/// methods convert any result type. The context node, and the nodes in arguments and results,
/// must belong to the navigator that you evaluate against.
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
/// use exemel::xpath::{Arity, BoundXPath, Context, FunctionRegistry, Value, XPath};
/// use std::sync::Arc;
///
/// let functions = Arc::new(FunctionRegistry::<f64>::new().register(
///     "app:limit",
///     Arity::Exactly(0),
///     |limit, _, _| Ok(Value::Num(*limit)),
/// )?);
/// let over_limit: BoundXPath<f64> =
///     XPath::compile("/order/item[@price > app:limit()]")?.bind(&functions)?;
///
/// let doc = Document::parse(StringEventReader::from_str(
///     r#"<order><item price="5"/><item price="50"/></order>"#,
/// ))?;
/// let root = doc.root().as_node();
/// let context = Context::new();
///
/// // Each evaluation gives its own host state.
/// assert_eq!(over_limit.select_nodes(root, &context, &10.0)?.len(), 1);
/// assert_eq!(over_limit.select_nodes(root, &context, &1.0)?.len(), 2);
/// assert!(!over_limit.evaluate_boolean(root, &context, &100.0)?);
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
#[derive(Debug)]
pub struct BoundXPath<S: ?Sized> {
    pub(super) xpath: Arc<XPath>,
    pub(super) registry: Arc<FunctionRegistry<S>>,
    #[cfg(feature = "xslt")]
    pub(super) contains_call: bool,
}

impl<S: ?Sized> Clone for BoundXPath<S> {
    fn clone(&self) -> Self {
        Self {
            xpath: Arc::clone(&self.xpath),
            registry: Arc::clone(&self.registry),
            #[cfg(feature = "xslt")]
            contains_call: self.contains_call,
        }
    }
}

impl<S: ?Sized> BoundXPath<S> {
    /// Whether evaluation can observe the context's variable bindings.
    #[cfg(feature = "xslt")]
    pub(crate) fn may_read_variables(&self) -> bool {
        if let Some(usage) = &self.xpath.variable_use {
            return usage.read_all || !usage.references.is_empty();
        }
        self.contains_call || super::resumable::may_read_variables(&self.xpath.expr)
    }

    #[cfg(feature = "xslt")]
    pub(crate) fn variable_use(&self) -> Option<&super::VariableUse> {
        self.xpath.variable_use.as_deref()
    }

    #[cfg(feature = "xslt")]
    pub(crate) fn variable_references(&self) -> Vec<String> {
        if let Some(usage) = &self.xpath.variable_use {
            return usage.references.to_vec();
        }
        super::resumable::variable_references(&self.xpath.expr)
    }

    #[cfg(feature = "xslt")]
    pub(crate) async fn evaluate_resumable(
        &self,
        host: &mut impl super::resumable::Host,
        node: NodeHandle,
        ctx: &Context,
    ) -> Result<Value> {
        super::context::validate_position(ctx.position, ctx.size)?;
        super::resumable::evaluate(
            host,
            &self.xpath.expr,
            self.contains_call,
            node,
            ctx,
            (ctx.position, ctx.size),
        )
        .await
    }

    #[cfg(feature = "xslt")]
    pub(crate) fn requires_focused_context(&self) -> bool {
        self.contains_call
    }

    #[cfg(feature = "xslt")]
    pub(crate) async fn evaluate_resumable_at(
        &self,
        host: &mut impl super::resumable::Host,
        node: NodeHandle,
        ctx: &Context,
        focus: (usize, usize),
    ) -> Result<Value> {
        super::context::validate_position(focus.0, focus.1)?;
        if self.requires_focused_context() {
            let ctx = ctx.clone().with_position(focus.0, focus.1);
            #[cfg(test)]
            FOCUSED_CONTEXT_CLONES.with(|count| count.set(count.get() + 1));
            return self.evaluate_resumable(host, node, &ctx).await;
        }
        super::resumable::evaluate(host, &self.xpath.expr, self.contains_call, node, ctx, focus)
            .await
    }

    #[cfg(feature = "xslt")]
    pub(crate) async fn evaluate_boolean_resumable(
        &self,
        host: &mut impl super::resumable::Host,
        node: NodeHandle,
        ctx: &Context,
    ) -> Result<bool> {
        super::context::validate_position(ctx.position, ctx.size)?;
        super::resumable::evaluate_boolean(
            host,
            &self.xpath.expr,
            self.contains_call,
            node,
            ctx,
            (ctx.position, ctx.size),
        )
        .await
    }

    #[cfg(feature = "xslt")]
    pub(crate) async fn evaluate_boolean_resumable_at(
        &self,
        host: &mut impl super::resumable::Host,
        node: NodeHandle,
        ctx: &Context,
        focus: (usize, usize),
    ) -> Result<bool> {
        super::context::validate_position(focus.0, focus.1)?;
        if self.requires_focused_context() {
            let ctx = ctx.clone().with_position(focus.0, focus.1);
            #[cfg(test)]
            FOCUSED_CONTEXT_CLONES.with(|count| count.set(count.get() + 1));
            return self.evaluate_boolean_resumable(host, node, &ctx).await;
        }
        super::resumable::evaluate_boolean(
            host,
            &self.xpath.expr,
            self.contains_call,
            node,
            ctx,
            focus,
        )
        .await
    }

    /// Evaluates the expression and returns the result as a [`Value`].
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
    /// use exemel::xpath::{Arity, Context, FunctionRegistry, Value, XPath};
    /// use std::sync::Arc;
    ///
    /// let functions = Arc::new(FunctionRegistry::<f64>::new().register(
    ///     "app:limit",
    ///     Arity::Exactly(0),
    ///     |limit, _, _| Ok(Value::Num(*limit)),
    /// )?);
    /// let doc = Document::parse(StringEventReader::from_str(
    ///     r#"<order><item price="5"/><item price="50"/></order>"#,
    /// ))?;
    /// let root = doc.root().as_node();
    /// let limit = XPath::compile("app:limit() * 2")?.bind(&functions)?;
    ///
    /// assert_eq!(limit.evaluate(root, &Context::new(), &7.0)?, Value::Num(14.0));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if evaluation fails or a custom function returns an error.
    pub fn evaluate(
        &self,
        node: NodeRef<'_, impl Navigator + ?Sized>,
        ctx: &Context,
        host: &S,
    ) -> Result<Value> {
        let functions = BoundRuntime {
            registry: &self.registry,
            host,
        };
        self.xpath.evaluate_bound(node, ctx, &functions)
    }

    /// Evaluates the expression with a position and size for this call only.
    ///
    /// The position and size replace the values in `ctx` for this call. All other settings in `ctx`
    /// stay the same.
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
    /// use exemel::xpath::{Arity, Context, FunctionRegistry, Value, XPath};
    /// use std::sync::Arc;
    ///
    /// let functions = Arc::new(FunctionRegistry::<f64>::new().register(
    ///     "app:limit",
    ///     Arity::Exactly(0),
    ///     |limit, _, _| Ok(Value::Num(*limit)),
    /// )?);
    /// let doc = Document::parse(StringEventReader::from_str(
    ///     r#"<order><item price="5"/><item price="50"/></order>"#,
    /// ))?;
    /// let root = doc.root().as_node();
    /// let check = XPath::compile("position() * app:limit()")?.bind(&functions)?;
    ///
    /// assert_eq!(check.evaluate_at(root, &Context::new(), &10.0, 2, 3)?, Value::Num(20.0));
    /// assert!(check.evaluate_at(root, &Context::new(), &10.0, 4, 3).is_err());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if `position` is 0, if `position` is greater than `size`, if evaluation
    /// fails, or if a custom function returns an error.
    pub fn evaluate_at(
        &self,
        node: NodeRef<'_, impl Navigator + ?Sized>,
        ctx: &Context,
        host: &S,
        position: usize,
        size: usize,
    ) -> Result<Value> {
        let functions = BoundRuntime {
            registry: &self.registry,
            host,
        };
        self.xpath
            .evaluate_bound_at(node, ctx, &functions, position, size)
    }

    /// Evaluates the expression and converts the result to a boolean.
    ///
    /// The conversion follows [`Value::to_boolean`].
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
    /// use exemel::xpath::{Arity, Context, FunctionRegistry, Value, XPath};
    /// use std::sync::Arc;
    ///
    /// let functions = Arc::new(FunctionRegistry::<f64>::new().register(
    ///     "app:limit",
    ///     Arity::Exactly(0),
    ///     |limit, _, _| Ok(Value::Num(*limit)),
    /// )?);
    /// let doc = Document::parse(StringEventReader::from_str(
    ///     r#"<order><item price="5"/><item price="50"/></order>"#,
    /// ))?;
    /// let root = doc.root().as_node();
    /// let has_expensive = XPath::compile("//item[@price > app:limit()]")?.bind(&functions)?;
    ///
    /// assert!(has_expensive.evaluate_boolean(root, &Context::new(), &10.0)?);
    /// assert!(!has_expensive.evaluate_boolean(root, &Context::new(), &100.0)?);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if evaluation fails or a custom function returns an error.
    pub fn evaluate_boolean(
        &self,
        node: NodeRef<'_, impl Navigator + ?Sized>,
        ctx: &Context,
        host: &S,
    ) -> Result<bool> {
        self.evaluate_boolean_at(node, ctx, host, ctx.position, ctx.size)
    }

    /// Evaluates the expression as a boolean, with a position and size for this call only.
    ///
    /// The position starts at 1, and the size must be at least the position. All other settings in
    /// `ctx` stay the same.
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
    /// use exemel::xpath::{Arity, Context, FunctionRegistry, Value, XPath};
    /// use std::sync::Arc;
    ///
    /// let functions = Arc::new(FunctionRegistry::<f64>::new().register(
    ///     "app:limit",
    ///     Arity::Exactly(0),
    ///     |limit, _, _| Ok(Value::Num(*limit)),
    /// )?);
    /// let doc = Document::parse(StringEventReader::from_str(
    ///     r#"<order><item price="5"/><item price="50"/></order>"#,
    /// ))?;
    /// let root = doc.root().as_node();
    /// let check = XPath::compile("position() > app:limit()")?.bind(&functions)?;
    ///
    /// assert!(check.evaluate_boolean_at(root, &Context::new(), &1.0, 2, 2)?);
    /// assert!(!check.evaluate_boolean_at(root, &Context::new(), &1.0, 1, 2)?);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if `position` is 0, if `position` is greater than `size`, if evaluation
    /// fails, or if a custom function returns an error.
    pub fn evaluate_boolean_at(
        &self,
        node: NodeRef<'_, impl Navigator + ?Sized>,
        ctx: &Context,
        host: &S,
        position: usize,
        size: usize,
    ) -> Result<bool> {
        let functions = BoundRuntime {
            registry: &self.registry,
            host,
        };
        self.xpath
            .evaluate_bound_boolean_at(node, ctx, &functions, position, size)
    }

    /// Evaluates the expression and returns the selected nodes in document order.
    ///
    /// This method does not convert other result types to a node-set.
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
    /// use exemel::xpath::{Arity, Context, FunctionRegistry, Value, XPath};
    /// use std::sync::Arc;
    ///
    /// let functions = Arc::new(FunctionRegistry::<f64>::new().register(
    ///     "app:limit",
    ///     Arity::Exactly(0),
    ///     |limit, _, _| Ok(Value::Num(*limit)),
    /// )?);
    /// let doc = Document::parse(StringEventReader::from_str(
    ///     r#"<order><item price="5"/><item price="50"/></order>"#,
    /// ))?;
    /// let root = doc.root().as_node();
    /// let cheap = XPath::compile("//item[@price < app:limit()]")?.bind(&functions)?;
    ///
    /// assert_eq!(cheap.select_nodes(root, &Context::new(), &10.0)?.len(), 1);
    ///
    /// let number = XPath::compile("app:limit()")?.bind(&functions)?;
    /// assert!(number.select_nodes(root, &Context::new(), &10.0).is_err());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if evaluation fails, if a custom function returns an error, or if the result
    /// is not a node-set.
    pub fn select_nodes(
        &self,
        node: NodeRef<'_, impl Navigator + ?Sized>,
        ctx: &Context,
        host: &S,
    ) -> Result<Vec<NodeHandle>> {
        self.evaluate(node, ctx, host)?.into_nodes()
    }

    /// Evaluates the expression and converts the result to a string.
    ///
    /// The conversion follows [`Value::into_string`].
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
    /// use exemel::xpath::{Arity, Context, FunctionRegistry, Value, XPath};
    /// use std::sync::Arc;
    ///
    /// let functions = Arc::new(FunctionRegistry::<f64>::new().register(
    ///     "app:limit",
    ///     Arity::Exactly(0),
    ///     |limit, _, _| Ok(Value::Num(*limit)),
    /// )?);
    /// let doc = Document::parse(StringEventReader::from_str(
    ///     r#"<order><item price="5"/><item price="50"/></order>"#,
    /// ))?;
    /// let root = doc.root().as_node();
    /// let label = XPath::compile("concat('limit ', app:limit())")?.bind(&functions)?;
    ///
    /// assert_eq!(label.evaluate_string(root, &Context::new(), &25.0)?, "limit 25");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if evaluation fails or a custom function returns an error.
    pub fn evaluate_string(
        &self,
        node: NodeRef<'_, impl Navigator + ?Sized>,
        ctx: &Context,
        host: &S,
    ) -> Result<String> {
        let doc = node.document();
        let budget = ctx.materialization_budget.clone().unwrap_or_default();
        let ctx = ctx.clone().with_materialization_budget(&budget);
        budget.consume_string(self.evaluate(node, &ctx, host)?, doc)
    }

    /// Evaluates the expression and converts the result to a number.
    ///
    /// The conversion follows [`Value::to_number`]. A result that is not a number gives `NaN`, not an
    /// error.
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
    /// use exemel::xpath::{Arity, Context, FunctionRegistry, Value, XPath};
    /// use std::sync::Arc;
    ///
    /// let functions = Arc::new(FunctionRegistry::<f64>::new().register(
    ///     "app:limit",
    ///     Arity::Exactly(0),
    ///     |limit, _, _| Ok(Value::Num(*limit)),
    /// )?);
    /// let doc = Document::parse(StringEventReader::from_str(
    ///     r#"<order><item price="5"/><item price="50"/></order>"#,
    /// ))?;
    /// let root = doc.root().as_node();
    /// let total = XPath::compile("sum(//@price) - app:limit()")?.bind(&functions)?;
    ///
    /// assert_eq!(total.evaluate_number(root, &Context::new(), &5.0)?, 50.0);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if evaluation fails or a custom function returns an error.
    pub fn evaluate_number(
        &self,
        node: NodeRef<'_, impl Navigator + ?Sized>,
        ctx: &Context,
        host: &S,
    ) -> Result<f64> {
        let doc = node.document();
        let budget = ctx.materialization_budget.clone().unwrap_or_default();
        let ctx = ctx.clone().with_materialization_budget(&budget);
        budget.number(&self.evaluate(node, &ctx, host)?, doc)
    }
}

pub(super) trait BoundFunctions {
    fn call(
        &self,
        slot: usize,
        args: &[Value],
        context: NodeRef<'_, dyn Navigator + '_>,
    ) -> Result<Value>;
}

struct BoundRuntime<'a, S: ?Sized> {
    registry: &'a FunctionRegistry<S>,
    host: &'a S,
}

impl<S: ?Sized> BoundFunctions for BoundRuntime<'_, S> {
    fn call(
        &self,
        slot: usize,
        args: &[Value],
        context: NodeRef<'_, dyn Navigator + '_>,
    ) -> Result<Value> {
        self.registry.call(slot, self.host, args, context)
    }
}

fn bind<S: ?Sized>(expr: &mut Expr, registry: &FunctionRegistry<S>) -> Result<()> {
    let mut pending = Vec::from([expr]);
    while let Some(expr) = pending.pop() {
        if let Expr::Func(name, args) = expr
            && let Some((slot, arity)) = registry.declaration(name)
        {
            if !arity.accepts(args.len()) {
                return Err(registry_error(&format!(
                    "wrong number of arguments for host function '{name}': got {}",
                    args.len()
                )));
            }

            let use_origin = &**name == "current";
            *expr = Expr::BoundFunc(slot, use_origin, mem::take(args));
        }
        match expr {
            Expr::Func(_, args) | Expr::BoundFunc(_, _, args) | Expr::Sequence(args) => {
                pending.extend(args);
            }
            Expr::Path { steps, .. } => {
                for step in steps {
                    pending.extend(&mut step.predicates);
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
                    pending.extend(&mut step.predicates);
                }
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
    Ok(())
}

#[cfg(all(test, feature = "xslt"))]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::*;
    use crate::xpath::Arity;

    #[test]
    fn clone_preserves_contains_call_flag() {
        let registry = Arc::new(
            FunctionRegistry::<()>::new()
                .register("app:flag", Arity::Exactly(0), |(), _, _| {
                    Ok(Value::Bool(true))
                })
                .unwrap(),
        );
        let with_call = XPath::compile("app:flag()")
            .unwrap()
            .bind(&registry)
            .unwrap();
        let without_call = XPath::compile("1 + 2").unwrap().bind(&registry).unwrap();
        let with_call_clone = with_call.clone();
        let without_call_clone = without_call.clone();
        assert!(with_call.contains_call);
        assert!(with_call_clone.contains_call);
        assert!(!without_call.contains_call);
        assert!(!without_call_clone.contains_call);
    }
}
