//! Host-provided XSLT extension functions.

use crate::xpath::{Arity, Value};

/// The declaration of one function that your application gives to a stylesheet.
///
/// A declaration names the function with a namespace URI and a local name. It also gives the
/// number of arguments and an ID. The engine passes the ID to [`ExtensionFunctions::call`], so
/// choose an ID that does not change. Return the declarations from
/// [`ExtensionFunctions::declarations`].
///
/// # Examples
///
/// ```
/// use exemel::xpath::Arity;
/// use exemel::xslt::ExtensionFunction;
///
/// // With `xmlns:host="urn:host"`, the call `host:greet('Ada')` uses the function with ID 1.
/// static DECLARATIONS: [ExtensionFunction<'static>; 2] = [
///     ExtensionFunction { namespace: "urn:host", local: "ready", arity: Arity::Exactly(0), id: 0 },
///     ExtensionFunction { namespace: "urn:host", local: "greet", arity: Arity::Between(1, 2), id: 1 },
/// ];
/// let greet = DECLARATIONS.iter().find(|function| function.local == "greet");
/// assert_eq!(greet.map(|function| function.id), Some(1));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExtensionFunction<'a> {
    /// The namespace URI of the function.
    pub namespace: &'a str,
    /// The local name of the function.
    pub local: &'a str,
    /// The number of arguments that the function accepts.
    pub arity: Arity,
    /// The ID that the engine passes to [`ExtensionFunctions::call`].
    pub id: usize,
}

/// A set of functions that your application gives to the expressions of a stylesheet.
///
/// Give your implementation to [`TransformationOptions::with_functions`]. A stylesheet binds a
/// prefix to the namespace URI of a function. For example, if `host` is bound to `urn:host`, then
/// `host:ready()` calls the `ready` function that you declare in the `urn:host` namespace. The
/// built-in XSLT and EXSLT functions take priority over your functions. The transformer borrows
/// your implementation until the transformation ends.
///
/// If a function cannot run, return an error. The transformation then stops and returns your
/// error unchanged.
///
/// [`TransformationOptions::with_functions`]: crate::xslt::TransformationOptions::with_functions
///
/// # Examples
///
/// ```
/// use exemel::dom::{Document, Navigator, NodeRef};
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xpath::{Arity, Value};
/// use exemel::xslt::{
///     ExtensionFunction, ExtensionFunctions, Stylesheet, TransformationItem, TransformationOptions,
/// };
/// use exemel::{Error, Position};
///
/// struct HostFunctions {
///     available: bool,
/// }
///
/// impl ExtensionFunctions for HostFunctions {
///     fn declarations(&self) -> &[ExtensionFunction<'_>] {
///         static FUNCTIONS: &[ExtensionFunction<'static>] = &[ExtensionFunction {
///             namespace: "urn:host",
///             local: "ready",
///             arity: Arity::Exactly(0),
///             id: 0,
///         }];
///         FUNCTIONS
///     }
///
///     fn call(
///         &self,
///         id: usize,
///         _args: &[Value],
///         _context: NodeRef<'_, dyn Navigator + '_>,
///     ) -> exemel::Result<Option<Value>> {
///         if id != 0 {
///             return Ok(None);
///         }
///         if !self.available {
///             let error = Error::invalid_state(Position::START);
///             return Err(error.with_context("host service unavailable"));
///         }
///         Ok(Some(Value::Bool(true)))
///     }
/// }
///
/// let source = Document::parse(StringEventReader::from_str("<root/>"))?;
/// let stylesheet = Document::parse(StringEventReader::from_str(r#"
///     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
///                     xmlns:host="urn:host">
///       <xsl:output method="text"/>
///       <xsl:template match="/"><xsl:value-of select="host:ready()"/></xsl:template>
///     </xsl:stylesheet>"#))?;
/// let stylesheet = Stylesheet::compile(stylesheet)?.into_result()?;
/// let memory = bytesbuf::mem::GlobalPool::new();
///
/// let host = HostFunctions { available: true };
/// let options = TransformationOptions::new().with_functions(&host);
/// let mut output = Vec::new();
/// for item in stylesheet.transform_with_options(&source, options, &memory) {
///     if let TransformationItem::Output(chunk) = item? {
///         output.extend(chunk.to_vec());
///     }
/// }
/// assert_eq!(output, b"true");
///
/// // If the function fails, the transformation returns the same error.
/// let host = HostFunctions { available: false };
/// let options = TransformationOptions::new().with_functions(&host);
/// let items = stylesheet.transform_with_options(&source, options, &memory);
/// let Err(error) = items.collect::<exemel::Result<Vec<_>>>() else {
///     return Err("the function must fail".into());
/// };
/// assert_eq!(error.context(), Some("host service unavailable"));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub trait ExtensionFunctions {
    /// Returns the namespace, local name, number of arguments, and ID of each function.
    fn declarations(&self) -> &[ExtensionFunction<'_>];

    /// Runs the function with the given ID and returns its value.
    ///
    /// The engine evaluates the arguments before the call. The `context` node is the current context
    /// node of the expression. Return `Ok(Some(value))` with the result of the function. Return
    /// `Ok(None)` to decline the call. In that case, the engine tries its own `node-set` function,
    /// which accepts any namespace. For any other name, the call fails with an unknown-function
    /// error. The built-in XSLT and EXSLT functions take priority over your functions. See the
    /// [trait documentation](ExtensionFunctions) for an example.
    ///
    /// # Errors
    ///
    /// Return an error when the function cannot run. The transformation stops and returns your
    /// error and its source unchanged. To decline a function that is not available, return
    /// `Ok(None)` instead.
    fn call(
        &self,
        id: usize,
        args: &[Value],
        context: crate::dom::NodeRef<'_, dyn crate::dom::Navigator + '_>,
    ) -> crate::Result<Option<Value>>;
}
