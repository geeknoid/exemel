use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;
use core::ops::RangeInclusive;

use crate::chars::is_ncname;
use crate::dom::Navigator;
use crate::xpath::Value;
use crate::{Error, Position, Result};
use alloc::format;
use alloc::vec;
use core::iter::FusedIterator;
use core::slice;

/// The number of arguments that a custom function accepts.
///
/// [`XPath::bind`](super::XPath::bind) checks each call to a declared function against its arity. It returns an error
/// for a call with the wrong number of arguments, so evaluation never sees such a call.
///
/// # Examples
///
/// ```
/// use exemel::xpath::{FunctionRegistry, Value, XPath};
///
/// let functions = FunctionRegistry::<()>::new().register(
///     "ext:count",
///     1..=2,
///     |_, args, _| Ok(Value::Num(args.len() as f64)),
/// )?;
/// assert!(XPath::compile("ext:count(1)")?.bind(&functions).is_ok());
/// assert!(XPath::compile("ext:count(1, 2)")?.bind(&functions).is_ok());
///
/// // Binding rejects calls outside the declared range.
/// assert!(XPath::compile("ext:count()")?.bind(&functions).is_err());
/// assert!(XPath::compile("ext:count(1, 2, 3)")?.bind(&functions).is_err());
/// # Ok::<(), exemel::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Arity {
    /// Exactly this number of arguments.
    Exactly(usize),
    /// From the first number to the second number of arguments, including both numbers.
    Between(usize, usize),
    /// Any number of arguments, including none.
    Any,
}

impl Arity {
    pub(super) fn accepts(self, count: usize) -> bool {
        match self {
            Self::Exactly(n) => count == n,
            Self::Between(min, max) => (min..=max).contains(&count),
            Self::Any => true,
        }
    }
}

impl From<RangeInclusive<usize>> for Arity {
    fn from(range: RangeInclusive<usize>) -> Self {
        Self::Between(*range.start(), *range.end())
    }
}

type Handler<S> = Arc<
    dyn for<'a> Fn(&S, &[Value], crate::dom::NodeRef<'a, dyn Navigator + 'a>) -> Result<Value>
        + Send
        + Sync,
>;

struct Function<S: ?Sized> {
    name: String,
    arity: Arity,
    handler: Handler<S>,
    #[cfg(feature = "xslt")]
    effect: Option<&'static str>,
}

impl<S: ?Sized> Clone for Function<S> {
    fn clone(&self) -> Self {
        Self {
            name: self.name.clone(),
            arity: self.arity,
            handler: Arc::clone(&self.handler),
            #[cfg(feature = "xslt")]
            effect: self.effect,
        }
    }
}

#[cfg(feature = "xslt")]
type SharedCall<S> =
    for<'a> fn(&S, usize, &[Value], crate::dom::NodeRef<'a, dyn Navigator + 'a>) -> Result<Value>;

#[cfg(feature = "xslt")]
struct SharedRegistry<S: ?Sized> {
    declarations: Arc<[super::FunctionDeclaration]>,
    call: SharedCall<S>,
}

#[cfg(feature = "xslt")]
impl<S: ?Sized> Clone for SharedRegistry<S> {
    fn clone(&self) -> Self {
        Self {
            declarations: Arc::clone(&self.declarations),
            call: self.call,
        }
    }
}

/// A set of custom functions that compiled expressions can call.
///
/// A custom function (also called a host function) is a Rust closure that an expression calls by
/// name. To use custom functions, follow these steps:
///
/// 1. Create a registry with [`FunctionRegistry::new`].
/// 2. Add each function with [`FunctionRegistry::register`].
/// 3. Attach the registry to an expression with [`XPath::bind`](super::XPath::bind).
/// 4. Evaluate the [`BoundXPath`](super::BoundXPath) and give it the host state for that call.
///
/// The type parameter `S` is the host state type. Each handler gets a `&S` from the evaluation
/// call, so one registry can serve many evaluations with different state. The handlers must be
/// `Send + Sync`, but `S` does not have to be.
///
/// Clones share their handlers. Registering another function changes only the returned registry;
/// existing clones and bound expressions keep their declarations.
///
/// A function name is a lexical name: the prefix and the local name as you write them. Function
/// calls match this spelling, not the namespace that a [`Context`](super::Context) binds to the prefix. So
/// `"ext:scale"` and `"other:scale"` are different functions, even when both prefixes have the
/// same URI. Variables use different rules, as [`Context::with_variable`](super::Context::with_variable) describes.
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
///
/// let functions = FunctionRegistry::<String>::new().register(
///     "app:label",
///     Arity::Exactly(0),
///     |label, _, _| Ok(Value::Str(label.clone())),
/// )?;
/// let expression = XPath::compile("concat(app:label(), ': ', /item)")?.bind(&functions)?;
///
/// let doc = Document::parse(StringEventReader::from_str("<item>Tea</item>"))?;
/// let state = String::from("Product");
/// assert_eq!(
///     expression.evaluate_string(doc.root().as_node(), &Context::new(), &state)?,
///     "Product: Tea",
/// );
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
pub struct FunctionRegistry<S: ?Sized> {
    functions: Option<Arc<Vec<Function<S>>>>,
    #[cfg(feature = "xslt")]
    shared: Option<SharedRegistry<S>>,
}

impl<S: ?Sized> Clone for FunctionRegistry<S> {
    fn clone(&self) -> Self {
        Self {
            functions: self.functions.clone(),
            #[cfg(feature = "xslt")]
            shared: self.shared.clone(),
        }
    }
}

impl<S: ?Sized> fmt::Debug for FunctionRegistry<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FunctionRegistry")
            .field("functions", &self.iter().collect::<Vec<_>>())
            .finish()
    }
}

impl<S: ?Sized> Default for FunctionRegistry<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S: ?Sized> FunctionRegistry<S> {
    /// Iterates over registered lexical function names in registration order.
    #[must_use]
    pub fn iter(&self) -> FunctionRegistryIter<'_, S> {
        FunctionRegistryIter {
            functions: self.functions().iter(),
            #[cfg(feature = "xslt")]
            shared: self
                .shared
                .as_ref()
                .map_or([].as_slice(), |shared| shared.declarations.as_ref())
                .iter(),
        }
    }
}

/// Function names in registration order.
pub struct FunctionRegistryIter<'a, S: ?Sized> {
    functions: slice::Iter<'a, Function<S>>,
    #[cfg(feature = "xslt")]
    shared: slice::Iter<'a, super::FunctionDeclaration>,
}

impl<S: ?Sized> Clone for FunctionRegistryIter<'_, S> {
    fn clone(&self) -> Self {
        Self {
            functions: self.functions.clone(),
            #[cfg(feature = "xslt")]
            shared: self.shared.clone(),
        }
    }
}

impl<S: ?Sized> fmt::Debug for FunctionRegistryIter<'_, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FunctionRegistryIter")
            .field("remaining", &self.len())
            .finish_non_exhaustive()
    }
}

impl<'a, S: ?Sized> Iterator for FunctionRegistryIter<'a, S> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        #[cfg(feature = "xslt")]
        if let Some(declaration) = self.shared.next() {
            return Some(declaration.name.as_str());
        }
        self.functions.next().map(|function| function.name.as_str())
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.functions.len();
        #[cfg(feature = "xslt")]
        let len = len + self.shared.len();
        (len, Some(len))
    }
}

impl<S: ?Sized> ExactSizeIterator for FunctionRegistryIter<'_, S> {}
impl<S: ?Sized> FusedIterator for FunctionRegistryIter<'_, S> {}

impl<S: ?Sized> DoubleEndedIterator for FunctionRegistryIter<'_, S> {
    fn next_back(&mut self) -> Option<Self::Item> {
        if let Some(function) = self.functions.next_back() {
            return Some(function.name.as_str());
        }
        #[cfg(feature = "xslt")]
        if let Some(declaration) = self.shared.next_back() {
            return Some(declaration.name.as_str());
        }
        None
    }
}

impl<'a, S: ?Sized> IntoIterator for &'a FunctionRegistry<S> {
    type Item = &'a str;
    type IntoIter = FunctionRegistryIter<'a, S>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<S: ?Sized> IntoIterator for FunctionRegistry<S> {
    type Item = String;
    type IntoIter = vec::IntoIter<String>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
            .map(String::from)
            .collect::<Vec<_>>()
            .into_iter()
    }
}

impl<S: ?Sized> FunctionRegistry<S> {
    /// Returns the number of registered functions.
    #[must_use]
    pub fn len(&self) -> usize {
        self.shared_len() + self.functions().len()
    }

    /// Returns whether no functions are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn functions(&self) -> &[Function<S>] {
        self.functions.as_deref().map_or(&[], Vec::as_slice)
    }

    fn functions_mut(&mut self) -> &mut Vec<Function<S>> {
        Arc::make_mut(self.functions.get_or_insert_with(|| Arc::new(Vec::new())))
    }

    pub(super) fn declaration(&self, name: &str) -> Option<(usize, Arity)> {
        #[cfg(feature = "xslt")]
        if let Some(shared) = &self.shared
            && let Some(slot) = shared.declarations.iter().position(|d| d.name == name)
        {
            return Some((slot, shared.declarations[slot].arity));
        }
        self.functions()
            .iter()
            .enumerate()
            .find_map(|(slot, function)| {
                (function.name == name).then_some((self.shared_len() + slot, function.arity))
            })
    }

    #[cfg_attr(
        not(feature = "xslt"),
        expect(clippy::unused_self, reason = "shared registry storage requires xslt")
    )]
    fn shared_len(&self) -> usize {
        #[cfg(feature = "xslt")]
        if let Some(shared) = &self.shared {
            return shared.declarations.len();
        }
        0
    }

    #[cfg(feature = "xslt")]
    pub(crate) fn shared_declarations(&self) -> Arc<[super::FunctionDeclaration]> {
        assert!(
            self.shared.is_none(),
            "declarations are extracted from an owned registry"
        );
        self.functions()
            .iter()
            .map(|function| super::FunctionDeclaration {
                name: function.name.clone(),
                arity: function.arity,
                effect: function.effect,
            })
            .collect()
    }

    #[cfg(all(feature = "xslt", feature = "std"))]
    pub(crate) fn matches_owned_declarations(
        &self,
        declarations: &[super::FunctionDeclaration],
    ) -> bool {
        self.shared.is_none()
            && self.functions().len() == declarations.len()
            && self
                .functions()
                .iter()
                .zip(declarations)
                .all(|(function, declaration)| {
                    function.name == declaration.name
                        && function.arity == declaration.arity
                        && function.effect == declaration.effect
                })
    }

    #[cfg(feature = "xslt")]
    pub(crate) fn from_shared(
        declarations: Arc<[super::FunctionDeclaration]>,
        call: SharedCall<S>,
    ) -> Self {
        Self {
            functions: None,
            shared: Some(SharedRegistry { declarations, call }),
        }
    }

    #[cfg(feature = "xslt")]
    pub(crate) fn slot_effect(&self, slot: usize) -> Option<&'static str> {
        if let Some(shared) = &self.shared
            && slot < shared.declarations.len()
        {
            return shared.declarations[slot].effect;
        }
        self.functions()[slot - self.shared_len()].effect
    }

    #[cfg(feature = "xslt")]
    pub(crate) fn with_effect(mut self, name: &str, effect: &'static str) -> Self {
        if let Some(shared) = &mut self.shared
            && let Some(slot) = shared.declarations.iter().position(|d| d.name == name)
        {
            Arc::make_mut(&mut shared.declarations)[slot].effect = Some(effect);
            return self;
        }
        let function = self
            .functions_mut()
            .iter_mut()
            .find(|function| function.name == name)
            .expect("effect tags refer to registered functions");
        function.effect = Some(effect);
        self
    }

    #[cfg(feature = "xslt")]
    pub(crate) fn call_slot(
        &self,
        slot: usize,
        host: &S,
        args: &[Value],
        context: crate::dom::NodeRef<'_, dyn Navigator + '_>,
    ) -> Result<Value> {
        self.call(slot, host, args, context)
    }

    pub(super) fn call(
        &self,
        slot: usize,
        host: &S,
        args: &[Value],
        context: crate::dom::NodeRef<'_, dyn Navigator + '_>,
    ) -> Result<Value> {
        #[cfg(feature = "xslt")]
        if let Some(shared) = &self.shared
            && slot < shared.declarations.len()
        {
            return (shared.call)(host, slot, args, context);
        }
        let function = slot
            .checked_sub(self.shared_len())
            .and_then(|slot| self.functions().get(slot))
            .ok_or_else(|| registry_error("bound function slot is unavailable"))?;
        (function.handler)(host, args, context)
    }

    /// Creates an empty registry.
    ///
    /// [`FunctionRegistry::default`] gives the same registry.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::xpath::FunctionRegistry;
    ///
    /// let functions = FunctionRegistry::<()>::new();
    /// assert_eq!(format!("{functions:?}"), "FunctionRegistry { functions: [] }");
    /// ```
    #[must_use]
    pub const fn new() -> Self {
        Self {
            functions: None,
            #[cfg(feature = "xslt")]
            shared: None,
        }
    }

    /// Adds a custom function with a lexical name such as `"app:limit"` or `"total"`.
    ///
    /// The handler gets three inputs: the host state, the argument values, and the context node of
    /// the call. It returns a [`Value`] or an error, and evaluation passes the error to the caller.
    /// Nodes in the returned value must belong to the navigator that evaluation uses. In an expression
    /// that you bind with this registry, the function replaces a built-in function with the same name.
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
    /// let functions = Arc::new(FunctionRegistry::<()>::new().register(
    ///     "app:upper",
    ///     Arity::Exactly(1),
    ///     |_, args, context| {
    ///         let text = args[0].to_string_value(context.document());
    ///         Ok(Value::Str(text.to_uppercase()))
    ///     },
    /// )?);
    /// let upper = XPath::compile("app:upper(/r)")?.bind(&functions)?;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<r>tea</r>"))?;
    /// assert_eq!(upper.evaluate_string(doc.root().as_node(), &Context::new(), &())?, "TEA");
    ///
    /// // Names must be lexical names, and each name can appear only once.
    /// assert!(FunctionRegistry::<()>::new()
    ///     .register("app:a:b", Arity::Any, |_, _, _| Ok(Value::Bool(true)))
    ///     .is_err());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error in these cases:
    ///
    /// - The name is not a lexical name (an `NCName` or `prefix:NCName`).
    /// - The registry already has a function with the same name.
    /// - The arity is [`Arity::Between`] with a first number greater than the second number.
    pub fn register(
        mut self,
        name: impl AsRef<str>,
        arity: impl Into<Arity>,
        handler: impl for<'a> Fn(
            &S,
            &[Value],
            crate::dom::NodeRef<'a, dyn Navigator + 'a>,
        ) -> Result<Value>
        + Send
        + Sync
        + 'static,
    ) -> Result<Self> {
        let name = name.as_ref();
        let arity = arity.into();
        let valid = match name.split_once(':') {
            Some((prefix, local)) => is_ncname(prefix) && is_ncname(local),
            None => is_ncname(name),
        };
        if !valid {
            return Err(registry_error("host function name must be a lexical QName"));
        }
        if self.declaration(name).is_some() {
            return Err(registry_error(&format!(
                "duplicate host function declaration: {name}"
            )));
        }
        if matches!(arity, Arity::Between(min, max) if min > max) {
            return Err(registry_error("invalid host function arity range"));
        }
        self.functions_mut().push(Function {
            name: name.into(),
            arity,
            handler: Arc::new(handler),
            #[cfg(feature = "xslt")]
            effect: None,
        });
        Ok(self)
    }
}

pub(super) fn registry_error(message: &str) -> Error {
    Error::well_formedness(Position::START).with_context(message)
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use core::cell::Cell;

    use super::*;
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;
    use crate::xpath::{BoundXPath, Context, XPath};
    use alloc::format;
    use core::any;

    #[test]
    fn con75_clones_share_programs_and_retain_plain_registry_ownership() {
        let token = Arc::new(1.0);
        let retained = Arc::downgrade(&token);
        let registry = FunctionRegistry::<Host>::new()
            .register("app:value", 0..=0, move |state, _, _| {
                state.calls.set(state.calls.get() + 1);
                Ok(Value::Num(state.multiplier * *token))
            })
            .unwrap();
        let expanded = registry
            .clone()
            .register("app:other", Arity::Exactly(0), |_, _, _| {
                Ok(Value::Bool(true))
            })
            .unwrap();
        assert_eq!(registry.iter().collect::<Vec<_>>(), ["app:value"]);
        assert_eq!(
            (&expanded).into_iter().collect::<Vec<_>>(),
            ["app:value", "app:other"]
        );
        assert_eq!(expanded.len(), 2);
        assert!(!expanded.is_empty());
        drop(expanded);
        let expression = XPath::compile("app:value() + 1").unwrap();
        let reusable = expression.clone();
        assert!(Arc::ptr_eq(&expression.expr, &reusable.expr));
        let bound = expression.bind(&registry).unwrap();
        drop(registry);
        let cloned = bound.clone();
        assert!(Arc::ptr_eq(&bound.xpath, &cloned.xpath));
        assert!(Arc::ptr_eq(&bound.registry, &cloned.registry));
        let doc =
            Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>")).unwrap();
        for (query, value) in [(&bound, 2.0), (&cloned, 7.0)] {
            let host = Host {
                multiplier: value,
                calls: Cell::new(0),
            };
            assert_eq!(
                query
                    .evaluate_number(doc.root().as_node(), &Context::new(), &host)
                    .unwrap(),
                value + 1.0
            );
            assert_eq!(host.calls.get(), 1);
        }
        assert!(retained.upgrade().is_some());
        drop(bound);
        assert!(retained.upgrade().is_some());
        drop(cloned);
        assert!(retained.upgrade().is_none());
    }

    #[test]
    fn con89_inclusive_arity_checks_endpoints_adjacent_counts_and_inversion() {
        let registry = FunctionRegistry::<()>::new()
            .register("app:count", 1..=2, |(), args, _| {
                Ok(Value::Num(args.len() as f64))
            })
            .unwrap();
        let doc =
            Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>")).unwrap();
        for (source, expected) in [("app:count(1)", 1.0), ("app:count(1, 2)", 2.0)] {
            assert_eq!(
                XPath::compile(source)
                    .unwrap()
                    .bind(&registry)
                    .unwrap()
                    .evaluate_number(doc.root().as_node(), &Context::new(), &())
                    .unwrap(),
                expected
            );
        }
        for source in ["app:count()", "app:count(1, 2, 3)"] {
            XPath::compile(source)
                .unwrap()
                .bind(&registry)
                .expect_err("adjacent argument count is outside the inclusive range");
        }
        FunctionRegistry::<()>::new()
            .register("app:count", RangeInclusive::new(2, 1), |(), _, _| {
                Ok(Value::Bool(true))
            })
            .expect_err("inverted inclusive range is rejected");
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn con80_iteration_includes_shared_and_appended_declarations() {
        let declarations = FunctionRegistry::<()>::new()
            .register("shared", Arity::Any, |(), _, _| Ok(Value::Bool(true)))
            .unwrap()
            .shared_declarations();
        let registry =
            FunctionRegistry::<()>::from_shared(declarations, |(), _, _, _| Ok(Value::Bool(true)))
                .register("owned", Arity::Any, |(), _, _| Ok(Value::Bool(false)))
                .unwrap();
        let mut names = registry.iter();
        let mut backwards = names.clone();
        assert_eq!(backwards.next_back(), Some("owned"));
        assert_eq!(backwards.next(), Some("shared"));
        assert_eq!(backwards.len(), 0);
        let mut full_reverse = names.clone();
        assert_eq!(full_reverse.next_back(), Some("owned"));
        assert_eq!(full_reverse.next_back(), Some("shared"));
        assert_eq!(full_reverse.next_back(), None);
        assert_eq!(names.len(), 2);
        assert_eq!(names.next(), Some("shared"));
        assert_eq!(names.len(), 1);
        assert_eq!(names.next(), Some("owned"));
        assert_eq!(names.next(), None);
        assert_eq!(names.next(), None);
        assert_eq!(
            registry.into_iter().collect::<Vec<_>>(),
            ["shared", "owned"]
        );
    }

    struct Host {
        multiplier: f64,
        calls: Cell<usize>,
    }

    #[cfg(all(feature = "xslt", feature = "std"))]
    #[test]
    fn dec10_owned_registry_identity_requires_ownership_length_and_every_effect() {
        let owned = FunctionRegistry::<()>::new()
            .register("one", Arity::Exactly(0), |(), _, _| Ok(Value::Bool(true)))
            .unwrap()
            .register("two", Arity::Exactly(1), |(), _, _| Ok(Value::Bool(false)))
            .unwrap()
            .with_effect("two", "document");
        let declarations = owned.shared_declarations();
        assert!(owned.matches_owned_declarations(&declarations));
        assert!(!owned.matches_owned_declarations(&declarations[..1]));
        let mut changed = declarations.to_vec();
        changed[1].effect = None;
        assert!(!owned.matches_owned_declarations(&changed));
        let shared =
            FunctionRegistry::<()>::from_shared(declarations, |(), _, _, _| Ok(Value::Bool(true)));
        assert!(!shared.matches_owned_declarations(&[]));
        assert!(FunctionRegistry::<()>::new().matches_owned_declarations(&[]));
    }

    #[cfg(all(feature = "xslt", feature = "std"))]
    #[test]
    fn interrupted_campaign_bound_call_variable_admission_does_not_repeat_the_syntax_walk() {
        let registry = Arc::new(
            FunctionRegistry::<()>::new()
                .register("app:read", Arity::Exactly(0), |(), _, _| {
                    Ok(Value::Bool(true))
                })
                .unwrap(),
        );
        let source = format!("app:read(){}", " + 0".repeat(32));
        let bound = XPath::compile(&source).unwrap().bind(&registry).unwrap();
        let (reads, visited) =
            Context::measure_campaign_work("expression-probe", || bound.may_read_variables());
        assert!(reads);
        assert_eq!(
            visited,
            [] as [usize; 0],
            "the binding already recorded that a host call may read variables"
        );
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn interrupted_campaign_binding_classifies_variable_reads_for_prepared_and_owned_syntax() {
        let registry = Arc::new(
            FunctionRegistry::<()>::new()
                .register("app:read", Arity::Exactly(0), |(), _, _| {
                    Ok(Value::Bool(true))
                })
                .unwrap(),
        );
        for prepared in [false, true] {
            for (source, expected) in [
                ("7", false),
                ("$value", true),
                ("app:read()", true),
                ("/r[$value]", true),
            ] {
                let bound = if prepared {
                    crate::xpath::prepared_xpath::PreparedXPath::compile(source)
                        .unwrap()
                        .bind(&registry)
                        .unwrap()
                } else {
                    XPath::compile(source).unwrap().bind(&registry).unwrap()
                };
                assert_eq!(bound.may_read_variables(), expected, "{source}/{prepared}");
                assert_eq!(bound.requires_focused_context(), source == "app:read()");
            }
        }
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn shared_declarations_keep_slots_and_invocation_state_independent() {
        let owned = FunctionRegistry::<Host>::default()
            .register("state", Arity::Exactly(0), |_, _, _| unreachable!())
            .unwrap()
            .with_effect("state", "document");
        let declarations = owned.shared_declarations();
        #[cfg(feature = "std")]
        assert!(owned.matches_owned_declarations(&declarations));
        let registry =
            FunctionRegistry::from_shared(Arc::clone(&declarations), |host: &Host, slot, _, _| {
                assert_eq!(slot, 0);
                host.calls.set(host.calls.get() + 1);
                Ok(Value::Num(host.multiplier))
            })
            .register("tail", Arity::Exactly(0), |_, _, _| Ok(Value::Num(3.0)))
            .unwrap()
            .with_effect("state", "updated-document")
            .with_effect("tail", "tail-effect");
        assert_eq!(registry.slot_effect(0), Some("updated-document"));
        assert_eq!(registry.slot_effect(1), Some("tail-effect"));
        assert_eq!(declarations[0].effect, Some("document"));
        assert_eq!(
            format!("{registry:?}"),
            r#"FunctionRegistry { functions: ["state", "tail"] }"#
        );
        let registry = Arc::new(registry);
        let expression = XPath::compile("concat(state(), ':', tail())")
            .unwrap()
            .bind(&registry)
            .unwrap();
        let doc =
            Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>")).unwrap();
        for multiplier in [2.0, 7.0, 2.0] {
            let host = Host {
                multiplier,
                calls: Cell::new(0),
            };
            assert_eq!(
                expression
                    .evaluate_string(doc.root().as_node(), &Context::new(), &host)
                    .unwrap(),
                format!("{multiplier}:3")
            );
            assert_eq!(host.calls.get(), 1);
        }
        assert!(XPath::compile("state(1)").unwrap().bind(&registry).is_err());
        FunctionRegistry::<Host>::from_shared(declarations, |_, _, _, _| unreachable!())
            .register("state", Arity::Any, |_, _, _| unreachable!())
            .unwrap_err();
    }

    #[test]
    fn calling_an_unregistered_slot_reports_an_error() {
        let registry = FunctionRegistry::<()>::new()
            .register("one", Arity::Exactly(0), |(), _, _| Ok(Value::Num(1.0)))
            .unwrap();
        let doc =
            Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>")).unwrap();
        let context = doc.as_navigator().root();
        assert_eq!(
            registry.call(0, &(), &[], context).unwrap(),
            Value::Num(1.0)
        );
        assert_eq!(
            registry.call(1, &(), &[], context).unwrap_err().context(),
            Some("bound function slot is unavailable")
        );
    }

    #[test]
    fn numeric_override_of_a_builtin_keeps_adjacent_predicates_apart() {
        let registry = Arc::new(
            FunctionRegistry::<()>::new()
                .register("contains", Arity::Exactly(2), |(), _, _| {
                    Ok(Value::Num(2.0))
                })
                .unwrap(),
        );
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            r#"<r><a k="1">x</a><a k="2">x</a><a>x</a></r>"#,
        ))
        .unwrap();
        let source = "/r/a[contains(., 'x')][@k]";
        let select = |xpath: XPath| {
            xpath
                .bind(&registry)
                .unwrap()
                .select_nodes(doc.root().as_node(), &Context::new(), &())
                .unwrap()
        };
        let unoptimized = select(XPath::compile_unoptimized(source).unwrap());
        assert_eq!(unoptimized.len(), 1);
        assert_eq!(select(XPath::compile(source).unwrap()), unoptimized);
    }

    #[test]
    fn bound_xpath_is_send_and_sync_with_a_non_sync_host() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<BoundXPath<Host>>();
        assert_send_sync::<BoundXPath<dyn any::Any>>();
    }

    #[test]
    fn binds_nested_calls_and_reuses_compilation_with_distinct_hosts() {
        let functions = Arc::new(
            FunctionRegistry::<Host>::default()
                .register("scale", Arity::Exactly(1), |host, args, _| {
                    host.calls.set(host.calls.get() + 1);
                    let [Value::Num(n)] = args else {
                        unreachable!("the test passes a numeric argument");
                    };
                    Ok(Value::Num(n * host.multiplier))
                })
                .unwrap(),
        );
        assert_eq!(
            format!("{functions:?}"),
            r#"FunctionRegistry { functions: ["scale"] }"#
        );
        let xpath = XPath::compile("count(/root/item[scale(2) = @n])")
            .unwrap()
            .bind(&functions)
            .unwrap();
        drop(functions);
        let doc = Document::parse(StringEventReader::from_str(
            "<root><item n='4'/><item n='6'/></root>",
        ))
        .unwrap();
        let first = Host {
            multiplier: 2.0,
            calls: Cell::new(0),
        };
        let second = Host {
            multiplier: 3.0,
            calls: Cell::new(0),
        };
        assert_eq!(
            xpath
                .evaluate(
                    crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
                    &Context::new(),
                    &first
                )
                .unwrap(),
            Value::Num(1.0)
        );
        assert_eq!(
            xpath
                .evaluate(
                    crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
                    &Context::new(),
                    &second
                )
                .unwrap(),
            Value::Num(1.0)
        );
        assert_eq!(first.calls.get(), 2);
        assert_eq!(second.calls.get(), 2);
    }

    #[test]
    fn undeclared_calls_stay_lazy_and_declared_arity_is_checked_when_binding() {
        let functions = Arc::new(
            FunctionRegistry::<Host>::new()
                .register("scale", Arity::Exactly(1), |_, _, _| Ok(Value::Num(1.0)))
                .unwrap(),
        );
        let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let host = Host {
            multiplier: 1.0,
            calls: Cell::new(0),
        };
        let xpath = XPath::compile("if (false()) then unknown() else scale(2)")
            .unwrap()
            .bind(&functions)
            .unwrap();
        assert_eq!(
            xpath
                .evaluate(
                    crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
                    &Context::new(),
                    &host
                )
                .unwrap(),
            Value::Num(1.0)
        );
        let unknown = XPath::compile("unknown()")
            .unwrap()
            .bind(&functions)
            .unwrap();
        (unknown.evaluate(
            crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
            &Context::new(),
            &host,
        ))
        .expect_err("expected failure");
        assert!(
            XPath::compile("if (false()) then scale() else 1")
                .unwrap()
                .bind(&functions)
                .is_err()
        );
        (FunctionRegistry::<Host>::new()
            .register("scale", Arity::Any, |_, _, _| Ok(Value::Num(1.0)))
            .unwrap()
            .register("scale", Arity::Any, |_, _, _| Ok(Value::Num(2.0))))
        .expect_err("expected failure");
        (FunctionRegistry::<Host>::new().register("", Arity::Any, |_, _, _| Ok(Value::Num(0.0))))
            .expect_err("expected failure");
        (FunctionRegistry::<Host>::new()
            .register("range", Arity::Between(2, 1), |_, _, _| Ok(Value::Num(0.0))))
        .expect_err("expected failure");
        let ranged = Arc::new(
            FunctionRegistry::<Host>::new()
                .register("range", Arity::Between(1, 2), |_, args, _| {
                    Ok(Value::Num(args.len() as f64))
                })
                .unwrap(),
        );
        assert!(XPath::compile("range()").unwrap().bind(&ranged).is_err());
        assert_eq!(
            XPath::compile("range(1, 2)")
                .unwrap()
                .bind(&ranged)
                .unwrap()
                .evaluate(
                    crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
                    &Context::new(),
                    &host
                )
                .unwrap(),
            Value::Num(2.0)
        );
    }

    #[test]
    fn is_empty_and_registration_error_messages_are_exact() {
        let empty = FunctionRegistry::<()>::new();
        assert!(empty.is_empty());
        let one = empty
            .register("app:one", Arity::Exactly(0), |(), _, _| Ok(Value::Num(1.0)))
            .unwrap();
        assert!(!one.is_empty());

        let bad_name = FunctionRegistry::<()>::new()
            .register("not:a:qname", Arity::Any, |(), _, _| Ok(Value::Num(0.0)))
            .unwrap_err();
        assert_eq!(
            bad_name.context(),
            Some("host function name must be a lexical QName")
        );

        let bad_arity = FunctionRegistry::<()>::new()
            .register("app:bad", Arity::Between(3, 1), |(), _, _| {
                Ok(Value::Num(0.0))
            })
            .unwrap_err();
        assert_eq!(
            bad_arity.context(),
            Some("invalid host function arity range")
        );
    }
}
