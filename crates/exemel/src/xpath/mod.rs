//! Query XML documents with `XPath` expressions.
//!
//! `XPath` is the W3C language that selects nodes and computes values in an XML tree.
//! Compile an expression once with [`XPath::compile`]. Then evaluate it as often as you need,
//! on any number of documents. Evaluation borrows the document and does not change it.
//!
//! Evaluation works on any navigator (a type that implements [`Navigator`]). So one compiled
//! expression works on an editable document (`Document`) and on a read-only document
//! (`ReadOnlyDocument`). The examples use `Document`, which needs the `readwrite-dom` feature.
//! The same code works with `ReadOnlyDocument` and the `readonly-dom` feature.
//! This module needs the `xpath` feature and works with `no_std` plus `alloc`.
//!
//! # Compile once and evaluate many times
//!
//! [`XPath::compile`] parses the expression text and returns a compiled [`XPath`]. It returns an
//! error for a malformed expression. The compiled expression does not borrow the text or a
//! document, so you can keep it and reuse it. To evaluate it, pass a [`NodeRef`] (a borrowed view
//! of one node). That node is the context node, the node where relative paths start. Absolute
//! paths such as `/order/item` start at the root of the document that contains the node.
//!
//! ```
//! # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # #[cfg(feature = "readwrite-dom")]
//! use exemel::dom::Document;
//! # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
//! # use exemel::dom::ReadOnlyDocument as Document;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xpath::XPath;
//!
//! let count = XPath::compile("count(/order/item)")?;
//!
//! let small = Document::parse(StringEventReader::from_str("<order><item/></order>"))?;
//! let large = Document::parse(StringEventReader::from_str(
//!     "<order><item/><item/><item/></order>",
//! ))?;
//! assert_eq!(count.evaluate_number(small.root().as_node())?, 1.0);
//! assert_eq!(count.evaluate_number(large.root().as_node())?, 3.0);
//! # Ok(())
//! # }
//! # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
//! # fn main() {}
//! ```
//!
//! # Choose a result type
//!
//! An `XPath` result is a node-set (a list of nodes in document order), a string, a number, or a
//! boolean. Pick the method that matches the result that you need:
//!
//! | Goal | Method | Result |
//! | --- | --- | --- |
//! | Select nodes | [`XPath::select_nodes`] | The node handles. A result that is not a node-set is an error. |
//! | Get text | [`XPath::evaluate_string`] | Converts any result to a string. |
//! | Test a condition | [`XPath::evaluate_boolean`] | Converts any result to a boolean. |
//! | Calculate a number | [`XPath::evaluate_number`] | Converts any result to a number. |
//! | Inspect the actual type | [`XPath::evaluate`] | Returns a [`Value`]. |
//!
//! Each method has a `_with` variant that takes a [`Context`]. [`XPath::select_nodes`] returns
//! [`NodeHandle`] values (small copyable node identifiers). To read a node, resolve its handle with
//! [`NavigatorExt::node`].
//!
//! ```
//! # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # #[cfg(feature = "readwrite-dom")]
//! use exemel::dom::Document;
//! # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
//! # use exemel::dom::ReadOnlyDocument as Document;
//! use exemel::dom::NavigatorExt;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xpath::XPath;
//!
//! let doc = Document::parse(StringEventReader::from_str(
//!     "<books><book>Dune</book><book>Emma</book></books>",
//! ))?;
//! let root = doc.root().as_node();
//!
//! let books = XPath::compile("/books/book")?.select_nodes(root)?;
//! assert_eq!(books.len(), 2);
//! assert_eq!(doc.node(books[1])?.string_value(), "Emma");
//! assert_eq!(XPath::compile("/books/book[1]")?.evaluate_string(root)?, "Dune");
//! assert!(XPath::compile("/books/book = 'Emma'")?.evaluate_boolean(root)?);
//! assert_eq!(XPath::compile("count(/books/book)")?.evaluate_number(root)?, 2.0);
//! # Ok(())
//! # }
//! # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
//! # fn main() {}
//! ```
//!
//! An empty node-set is a normal result, not an error. [`XPath::select_nodes`] returns an error
//! when the result is a string, a number, or a boolean. For example, `"42"` and
//! `"string(/books)"` give an error, not an empty `Vec`. The other methods convert the result
//! with the [`Value`] rules. An empty node-set converts to `""`, and text that is not a number
//! converts to `NaN`.
//!
//! # Set the context node and the focus
//!
//! Relative paths and `.` start at the node that you pass to evaluation. Absolute paths (`/` and
//! `//`) start at the root of the document that contains that node. To start absolute paths at
//! another node, use [`Context::with_context_root`]. This does not isolate a subtree, because the
//! parent and ancestor axes can still leave it.
//!
//! The focus is the context node, its position, and the size of its node list. The `position()`
//! and `last()` functions return the position and the size. The default position and size are
//! both 1. Predicates set their own focus. To set the focus of the top-level expression, use
//! [`Context::try_with_position`] or [`XPath::evaluate_at`].
//!
//! ```
//! # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # #[cfg(feature = "readwrite-dom")]
//! use exemel::dom::Document;
//! # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
//! # use exemel::dom::ReadOnlyDocument as Document;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xpath::{Context, XPath};
//!
//! let doc = Document::parse(StringEventReader::from_str("<list><item/><item/></list>"))?;
//! let list = doc.document_element().ok_or("missing list")?.as_node();
//! assert_eq!(XPath::compile("item")?.select_nodes(list)?.len(), 2);
//!
//! let focus = XPath::compile("position() = 2 and last() = 3")?;
//! assert!(!focus.evaluate_boolean(list)?);
//! let context = Context::new().try_with_position(2, 3)?;
//! assert!(focus.evaluate_boolean_with(list, &context)?);
//! # Ok(())
//! # }
//! # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
//! # fn main() {}
//! ```
//!
//! # Bind namespace prefixes and variables
//!
//! A [`Context`] holds the namespace prefixes and the variables for an evaluation. An expression
//! uses only the prefixes in its context. It does not read prefixes from the XML. An unprefixed
//! element test matches elements in no namespace, even when the XML declares a default namespace.
//! To match such elements, bind a prefix or call [`Context::with_default_element_namespace`].
//! Unprefixed attribute names always mean no namespace. The `xml` prefix is always bound.
//!
//! ```
//! # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # #[cfg(feature = "readwrite-dom")]
//! use exemel::dom::Document;
//! # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
//! # use exemel::dom::ReadOnlyDocument as Document;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xpath::{Context, Value, XPath};
//!
//! let doc = Document::parse(StringEventReader::from_str(
//!     r#"<books xmlns="urn:books"><book price="12"/><book price="30"/></books>"#,
//! ))?;
//! let root = doc.root().as_node();
//! assert!(XPath::compile("/books/book")?.select_nodes(root)?.is_empty());
//!
//! let context = Context::new()
//!     .with_namespace("b", "urn:books")
//!     .with_variable("limit", Value::Num(20.0));
//! let affordable = XPath::compile("/b:books/b:book[@price <= $limit]")?;
//! assert_eq!(affordable.select_nodes_with(root, &context)?.len(), 1);
//! # Ok(())
//! # }
//! # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
//! # fn main() {}
//! ```
//!
//! Variable names do not include the `$`. A name can be a lexical name or an expanded name. A
//! lexical name is the name as written, such as `"p:limit"`. An expanded name is a namespace URI
//! plus a local name, such as `"{urn:settings}limit"`.
//!
//! A reference with a prefix first looks for its exact lexical name. Then it looks for its
//! expanded name, with the prefixes of the context. A new binding of the
//! same name hides the old one. Each builder method returns an updated context, and a clone keeps
//! all bindings.
//!
//! Handles belong to one navigator. This rule covers the context root, node-set variables,
//! custom function results, and returned handles. A [`Value`] does not own its nodes or keep
//! their document alive. Do not use a handle with another navigator or after you remove its node.
//!
//! # Add custom functions
//!
//! A custom function is an `XPath` function that your application supplies. Declare each function
//! with a name and an [`Arity`] (the allowed argument count) in a [`FunctionRegistry`]. Share the
//! registry through an `Arc`, and attach it to a compiled expression with [`XPath::bind`]. The
//! result is a [`BoundXPath`]. Each handler receives your application state, the evaluated
//! arguments, and the context node.
//!
//! ```
//! # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # #[cfg(feature = "readwrite-dom")]
//! use exemel::dom::Document;
//! # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
//! # use exemel::dom::ReadOnlyDocument as Document;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xpath::{Arity, Context, FunctionRegistry, Value, XPath};
//! use std::sync::Arc;
//!
//! let functions = Arc::new(
//!     FunctionRegistry::<f64>::new()
//!         .register("ext:tax", Arity::Exactly(0), |rate, _, _| Ok(Value::Num(*rate)))?,
//! );
//! let total = XPath::compile("sum(/order/item/@price) * (1 + ext:tax())")?.bind(&functions)?;
//!
//! let doc = Document::parse(StringEventReader::from_str(
//!     r#"<order><item price="10"/><item price="20"/></order>"#,
//! ))?;
//! let tax_rate = 0.1;
//! assert_eq!(total.evaluate_number(doc.root().as_node(), &Context::new(), &tax_rate)?, 33.0);
//! # Ok(())
//! # }
//! # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
//! # fn main() {}
//! ```
//!
//! [`XPath::bind`] returns an error when a call to a declared function has the wrong number of
//! arguments. A call to an undeclared function returns an error only when evaluation reaches it.
//! Function names match lexically (as written). So `"ext:tax"` and `"other:tax"` are different
//! functions, even when both prefixes map to the same URI. A declaration replaces a built-in
//! function of the same name in the bound expression. Handlers must be `Send + Sync`, but the
//! application state does not need to be.
//!
//! # Run a one-time query
//!
//! The free [`evaluate()`] function compiles an expression and evaluates it in one call. It starts
//! at the document element, or at the document root when the document has no element. In
//! contrast, [`XPath::evaluate`] with `doc.root().as_node()` starts at the document root. To
//! reuse an expression, supply a [`Context`], or choose the start node, compile an [`XPath`].
//!
//! ```
//! # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # #[cfg(feature = "readwrite-dom")]
//! use exemel::dom::Document;
//! # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
//! # use exemel::dom::ReadOnlyDocument as Document;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xpath::evaluate;
//!
//! let doc = Document::parse(StringEventReader::from_str("<config><port>8080</port></config>"))?;
//! // The relative path `port` starts at the document element, `config`.
//! let port = evaluate(&doc, "number(port)")?;
//! assert_eq!(port.to_number(&doc), 8080.0);
//! # Ok(())
//! # }
//! # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
//! # fn main() {}
//! ```
//!
//! # Resolve `XPointer` selections
//!
//! `XPointer` is a W3C syntax that selects part of an XML resource, for example in an `XInclude`
//! element. Its `xpointer(...)` scheme contains an `XPath` expression. [`try_resolve_xpointer`]
//! takes that expression without the `xpointer(...)` wrapper, plus a holder node. It keeps only
//! the selected nodes in the holder subtree, and it returns `Ok(None)` when no node remains.
//! It returns an error when compilation or evaluation fails, or when the result is not a node-set.
//! [`resolve_xpointer`] does the same work, but it returns `None` for errors and empty results.
//!
//! The filter applies to the result. Evaluation itself can still visit nodes outside the holder.
//! To reuse an expression or bind prefixes, compile it once and call
//! [`XPath::try_resolve_xpointer_with`]. With the `xinclude` feature,
//! [`resolve_xinclude_selection`] uses these functions to answer an `XInclude` selection request.
//!
//! ```
//! # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # #[cfg(feature = "readwrite-dom")]
//! use exemel::dom::Document;
//! # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
//! # use exemel::dom::ReadOnlyDocument as Document;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xpath::{resolve_xpointer, try_resolve_xpointer};
//!
//! let doc = Document::parse(StringEventReader::from_str(
//!     "<book><chapter id='one'/><chapter id='two'/></book>",
//! ))?;
//! let holder = doc.document_element().ok_or("missing book")?.as_node();
//!
//! let selected = try_resolve_xpointer(holder, "chapter[@id='two']")?.ok_or("no match")?;
//! assert_eq!(selected.len(), 1);
//! assert_eq!(try_resolve_xpointer(holder, "appendix")?, None);
//! assert!(try_resolve_xpointer(holder, "42").is_err());
//! assert_eq!(resolve_xpointer(holder, "42"), None);
//! # Ok(())
//! # }
//! # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
//! # fn main() {}
//! ```
//!
//! [`string_range()`] implements the `XPointer` `string-range()` function. It finds each match of a
//! search string in the text of a subtree and returns one [`XPointerRange`] for each match.
//! Matches do not overlap, and one match can span several text nodes. A range has a start and an
//! end [`XPointerPoint`] (a text node plus a character offset). Offsets count Unicode scalar
//! values (Rust `char` values), not UTF-8 bytes.
//!
//! ```
//! # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # #[cfg(feature = "readwrite-dom")]
//! use exemel::dom::Document;
//! # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
//! # use exemel::dom::ReadOnlyDocument as Document;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xpath::string_range;
//!
//! let doc = Document::parse(StringEventReader::from_str("<p>café and café</p>"))?;
//! let paragraph = doc.document_element().ok_or("missing paragraph")?.as_node();
//!
//! let matches = string_range(paragraph, "café", None, None);
//! assert_eq!(matches.len(), 2);
//! assert_eq!((matches[1].start().offset(), matches[1].end().offset()), (9, 13));
//! # Ok(())
//! # }
//! # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
//! # fn main() {}
//! ```
//!
//! # Supported language
//!
//! The core language is `XPath` 1.0, with its axes, predicates, operators, and core functions.
//! The engine also supports these constructs from later `XPath` versions:
//!
//! - Sequences and ranges, such as `(1, 2)` and `1 to 5`.
//! - The `if`/`then`/`else` and `for`/`return` expressions.
//! - Quantified expressions with `some` and `every`.
//! - Type operators for schema assertions, such as `instance of` and `cast as`.
//!
//! These extensions do not make the engine a full `XPath` 2.0 or 3.x implementation. For example,
//! [`Value::Seq`] converts its first item and does not apply every `XPath` 2.0 rule about item
//! counts. [`Value::Rtf`] holds XML content that an XSLT template creates. XSD validation supplies
//! schema type annotations, and an ordinary `XPath` context has none.
//!
//! ```
//! # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # #[cfg(feature = "readwrite-dom")]
//! use exemel::dom::Document;
//! # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
//! # use exemel::dom::ReadOnlyDocument as Document;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xpath::XPath;
//!
//! let doc = Document::parse(StringEventReader::from_str("<books><book>Dune</book></books>"))?;
//! let root = doc.root().as_node();
//!
//! assert_eq!(XPath::compile("sum(for $n in 1 to 3 return $n * 2)")?.evaluate_number(root)?, 12.0);
//! let size = XPath::compile("if (count(//book) > 1) then 'many' else 'one'")?;
//! assert_eq!(size.evaluate_string(root)?, "one");
//! assert!(XPath::compile("some $b in //book satisfies $b = 'Dune'")?.evaluate_boolean(root)?);
//! # Ok(())
//! # }
//! # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
//! # fn main() {}
//! ```
//!
//! # Limits and errors
//!
//! Each evaluation has a cumulative allowance of 64 MiB for intermediate strings, value copies,
//! and the work to compute string values. This allowance does not measure peak memory use. It does
//! not count your input, the document storage, or memory that custom functions allocate.
//! Evaluation also has built-in work limits. All these limits reset for each evaluation, and they
//! do not limit the work inside a custom function.
//!
//! Compilation and evaluation return [`crate::Error`]. Compilation fails on a syntax error or an
//! unsupported construct. Evaluation fails on an unbound variable, an unknown function, an
//! invalid argument, a custom function error, or an exceeded limit. Do not treat a failed
//! evaluation as an empty selection, because the two results mean different things.
//!
//! ```
//! # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # #[cfg(feature = "readwrite-dom")]
//! use exemel::dom::Document;
//! # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
//! # use exemel::dom::ReadOnlyDocument as Document;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xpath::XPath;
//!
//! let doc = Document::parse(StringEventReader::from_str("<books/>"))?;
//! let root = doc.root().as_node();
//!
//! assert!(XPath::compile("/books[").is_err());
//! assert!(XPath::compile("$limit")?.evaluate(root).is_err());
//! assert!(XPath::compile("ext:missing()")?.evaluate(root).is_err());
//! assert!(XPath::compile("42")?.select_nodes(root).is_err());
//! assert!(XPath::compile("/books/book")?.select_nodes(root)?.is_empty());
//! # Ok(())
//! # }
//! # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
//! # fn main() {}
//! ```
//!
//! # Threads
//!
//! A compiled [`XPath`], a [`BoundXPath`], and a [`Context`] are `Send + Sync`. Threads can share
//! them, for example through an `Arc` or a scoped thread. A [`BoundXPath`] is `Send + Sync` even
//! when its application state type is not, because each evaluation borrows the state.
//!
//! ```
//! # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # #[cfg(feature = "readwrite-dom")]
//! use exemel::dom::Document;
//! # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
//! # use exemel::dom::ReadOnlyDocument as Document;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xpath::{Context, XPath};
//!
//! let doc = Document::parse(StringEventReader::from_str("<books><book/><book/></books>"))?;
//! let count = XPath::compile("count(/books/book)")?;
//! let context = Context::new();
//!
//! std::thread::scope(|scope| {
//!     for _ in 0..2 {
//!         scope.spawn(|| {
//!             let books = count.evaluate_number_with(doc.root().as_node(), &context);
//!             assert_eq!(books.ok(), Some(2.0));
//!         });
//!     }
//! });
//! # Ok(())
//! # }
//! # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
//! # fn main() {}
//! ```
//!
//! # Main types
//!
//! The module has these main types:
//!
//! - [`XPath`]: A compiled expression. Start here.
//! - [`Value`]: An evaluation result with its actual type.
//! - [`Context`]: The namespace prefixes, variables, focus, and optional root for absolute paths.
//! - [`FunctionRegistry`] and [`Arity`]: The declarations of custom functions.
//! - [`BoundXPath`]: A compiled expression with custom functions attached.
//! - [`XPointerRange`] and [`XPointerPoint`]: The text ranges that [`string_range()`] returns.
//!
//! [`Navigator`]: crate::dom::Navigator
//! [`NavigatorExt::node`]: crate::dom::NavigatorExt::node
//! [`NodeHandle`]: crate::dom::NodeHandle
//! [`NodeRef`]: crate::dom::NodeRef
#![cfg_attr(
    feature = "xinclude",
    doc = "[`resolve_xinclude_selection`]: crate::xpath::resolve_xinclude_selection"
)]
#![cfg_attr(
    not(feature = "xinclude"),
    doc = "[`resolve_xinclude_selection`]: #resolve-xpointer-selections"
)]
#![expect(
    clippy::cast_precision_loss,
    clippy::float_cmp,
    reason = "XPath 1.0 numbers are IEEE f64; these casts and equality comparisons are mandated by the spec"
)]

extern crate alloc;

#[cfg(feature = "std")]
extern crate std;

mod ast;
mod bound_xpath;
mod context;
mod eval;
mod evaluate;
#[cfg(feature = "xinclude")]
mod xinclude;
#[cfg(feature = "xinclude")]
#[doc(inline)]
pub use xinclude::resolve_xinclude_selection;
#[cfg(feature = "xslt")]
mod function_declaration;
mod function_registry;
#[cfg(any(feature = "xslt", feature = "schematron"))]
mod matcher_groups;
mod materialization_budget;
mod materialization_counters;
#[cfg(any(feature = "xslt", feature = "schematron"))]
mod name_test_cache;
mod namespace_map;
mod node_types;
mod optimize;

mod parser;
#[cfg(feature = "xslt")]
mod prepared_binding;
#[cfg(feature = "xslt")]
pub(crate) use function_declaration::FunctionDeclaration;
#[cfg(feature = "xslt")]
mod prepared_xpath;
#[cfg(feature = "xslt")]
pub(crate) use prepared_binding::PreparedBinding;
#[cfg(feature = "xslt")]
pub(crate) mod resumable;

mod string_range;
mod tok;
mod translation_table;
mod value;
#[cfg(feature = "xslt")]
mod variable_use;
mod variable_value;
#[expect(
    clippy::module_inception,
    reason = "existing evaluator module nested under the XPath API"
)]
mod xpath;

#[doc(inline)]
pub use bound_xpath::BoundXPath;
#[doc(inline)]
pub use context::Context;
#[doc(inline)]
pub use evaluate::{evaluate, resolve_xpointer, try_resolve_xpointer};
#[doc(inline)]
pub use function_registry::{Arity, FunctionRegistry, FunctionRegistryIter};
#[cfg(any(feature = "xslt", feature = "schematron"))]
pub(crate) use matcher_groups::MatcherGroups;
pub(crate) use materialization_budget::MaterializationBudget;
#[cfg(any(
    feature = "xsd",
    feature = "xslt",
    feature = "schematron",
    all(test, feature = "readwrite-dom")
))]
pub(crate) use namespace_map::SharedNamespaces;
pub(crate) use node_types::{NodeTypes, TypeChain};
#[cfg(feature = "xslt")]
pub(crate) use prepared_xpath::PreparedXPath;
#[doc(inline)]
pub use value::Value;
#[cfg(feature = "xslt")]
pub(crate) use value::number_text;
#[cfg(feature = "xslt")]
pub(crate) use value::string_to_number;
#[cfg(feature = "xslt")]
pub(crate) use variable_use::VariableUse;
#[doc(inline)]
pub use xpath::XPath;

#[doc(inline)]
pub use string_range::{XPointerPoint, XPointerRange, string_range};

#[cfg(all(test, feature = "readwrite-dom"))]
mod optimizer_differential_tests {
    //! A differential harness for the `XPath` optimizer: every rewrite must preserve meaning.
    //!
    //! Shape assertions pin rewrites rather than their semantics. These tests compare optimized and
    //! unoptimized outcomes through the library test seam.
    //!
    //! The relation asserted here is *equality of outcome*, which covers more than the value: node-set
    //! identity and order, `NaN` and `-0` in comparisons, `and`/`or` short-circuiting, and **error
    //! parity** — a rewrite must not turn an erroring expression into a succeeding one, nor the reverse.
    #![expect(
        clippy::unwrap_used,
        clippy::panic,
        clippy::float_cmp,
        reason = "property-test harness"
    )]

    use crate::stream::adapters::StringEventReader;
    use alloc::{format, string::ToString, vec::Vec};
    use bolero::check;
    use exemel::dom::{Document, NodeHandle};
    use exemel::xpath::{Context, Value, XPath};
    use exemel_test_corpus::generate::{xml_document, xpath_expression};

    /// A document exercising every construct the rewrites touch: repeated element names for predicate
    /// merging, attributes for `@x` predicates, mixed content for `text()`, a comment and a PI for the
    /// non-element node tests, and enough sibling repetition that a positional predicate selects
    /// something other than the whole set.
    const FIXED_DOCUMENT: &str = "\
<root x='1' y='2'>\
<a x='1'>one</a>\
<a x='2' y='b'>two</a>\
<a>three</a>\
<b x='1'><a x='1'/><a/></b>\
<!--c--><?pi d?>\
<item><a x='1'>deep</a></item>\
</root>";

    /// Expressions chosen to hit each rewrite the optimizer performs, and each guard it must respect.
    ///
    /// The guarded cases matter more than the rewritten ones: a rewrite that fires where it should not
    /// is the failure mode this file exists for, and the only way to see it is to compare against a
    /// tree the optimizer never touched.
    const EXPRESSIONS: &[&str] = &[
        // Predicate merging, and the positional guard that must stop it.
        "//a[@x][@y]",
        "//a[1][@x]",
        "//a[@x][1]",
        "//a[@x][1][@y]",
        "//a[position()=1][@x]",
        "//a[last()][@x]",
        "//a[@x][last()]",
        "//a[1][2]",
        "//a[@x and @y]",
        "count(//a[1][@x])",
        "count(//a[@x][1])",
        // Descendant-or-self collapsing, and shapes where it must not apply.
        "/descendant-or-self::node()/child::a",
        "//a",
        "/root/descendant-or-self::node()/a",
        "/root//a[1]",
        "(/root//a)[1]",
        "/descendant-or-self::node()/a[1]",
        "//b/a",
        "//b//a",
        // Constant folding, including the values where folding is easy to get wrong.
        "1+2*3",
        "-(3-5)",
        "1 div 0",
        "-1 div 0",
        "0 div 0",
        "number('x')",
        "-0",
        "0 = -0",
        "1 div -0 < 0",
        "number('NaN') = number('NaN')",
        "number('NaN') != number('NaN')",
        "not(number('NaN') < 1)",
        "string(-0)",
        "string(1 div 0)",
        // Short-circuiting: the right operand must not be evaluated when the left decides the answer,
        // and an optimizer that reorders or eagerly folds would change whether an error escapes.
        "false() and (1 div 0 = 0)",
        "true() or (1 div 0 = 0)",
        "false() and //a[undefined-function()]",
        "true() or //a[undefined-function()]",
        "//a[@x] or //a[@y]",
        "//a[@x] and //a[@y]",
        // Node-set comparison, where the value depends on every member.
        "//a = 'one'",
        "//a != 'one'",
        "//@x = '1'",
        "//a/@x = //b/@x",
        "not(//nonexistent = 'one')",
        "not(//nonexistent != 'one')",
        // Variable predicates. A variable's value is unknown statically, so it may be the positional
        // `position()=N` shorthand — which is why `boolean_valued` must treat it conservatively as
        // possibly numeric and refuse to merge it. Nothing else in the suite pins that: classifying a
        // variable as boolean survives every other test in the crate.
        "//a[$one][@x]",
        "//a[@x][$one]",
        "//a[$truth][@x]",
        "//a[$one][$truth]",
        "//a[$one]",
        "//a[$truth]",
        "count(//a[$one][@x])",
        "count(//a[@x][$one])",
        // An explicitly written `descendant-or-self` step is not the `//` desugaring and must not
        // collapse with the step that follows it.
        "/root/descendant-or-self::a/a",
        "count(/root/descendant-or-self::a/a)",
        // Errors, which must stay errors.
        "undefined-function()",
        "count(1, 2)",
        "$unbound",
        // Union, filters and the axes.
        "//a | //b",
        "(//a | //b)[1]",
        "//a[@x] | //a[@y]",
        "count(//a/ancestor::*)",
        "count(//a/following-sibling::*[1])",
        "count(//a/preceding::node())",
        "sum(//@x)",
        "string(//a[3])",
        "concat(//a[1], '-', //a[2])",
        "normalize-space(string(/root))",
    ];

    /// Compare an optimized evaluation against an unoptimized one, failing on any divergence in value,
    /// node-set identity or error behaviour.
    fn assert_agrees(doc: &Document, ctx: NodeHandle, expr: &str) {
        // `$one` is numeric and `$truth` is not, so an expression using either distinguishes a
        // classifier that merges variable predicates from one that refuses to.
        let context = Context::new()
            .with_variable("one", Value::Num(1.0))
            .with_variable("truth", Value::Bool(true));

        let optimized = XPath::compile(expr);
        let plain = XPath::compile_unoptimized(expr);

        match (optimized, plain) {
            (Ok(optimized), Ok(plain)) => {
                let a = optimized.evaluate_with(crate::dom::NodeRef::new(doc, ctx), &context);
                let b = plain.evaluate_with(crate::dom::NodeRef::new(doc, ctx), &context);
                match (a, b) {
                    (Ok(a), Ok(b)) => assert!(
                        values_equal(&a, &b),
                        "optimizer changed the value of {expr:?}: optimized {a:?}, unoptimized {b:?}"
                    ),
                    (Err(a), Err(b)) => assert_eq!(
                        a.to_string(),
                        b.to_string(),
                        "optimizer changed the error of {expr:?}"
                    ),
                    (Ok(a), Err(b)) => {
                        panic!(
                            "optimizer turned an error into a value for {expr:?}: {a:?} (was {b})"
                        )
                    }
                    (Err(a), Ok(b)) => {
                        panic!(
                            "optimizer turned a value into an error for {expr:?}: {a} (was {b:?})"
                        )
                    }
                }
            }
            (Err(_), Err(_)) => {}
            (Ok(_), Err(e)) => panic!("only the unoptimized compile rejected {expr:?}: {e}"),
            (Err(e), Ok(_)) => panic!("only the optimized compile rejected {expr:?}: {e}"),
        }
    }

    /// Value equality that treats `NaN` as equal to itself, so a divergence in the *rewrite* is not
    /// masked by IEEE comparison rules. Node-sets compare by identity and order, not by string value —
    /// a rewrite that returns the right nodes in the wrong order is a defect.
    fn values_equal(left: &Value, right: &Value) -> bool {
        match (left, right) {
            (Value::Nodes(a), Value::Nodes(b)) => a == b,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Num(a), Value::Num(b)) => {
                (a == b && a.is_sign_negative() == b.is_sign_negative())
                    || (a.is_nan() && b.is_nan())
            }
            (Value::Str(a), Value::Str(b)) => a == b,
            (Value::Seq(a), Value::Seq(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| values_equal(x, y))
            }
            (Value::Rtf(a, an), Value::Rtf(b, bn)) => a == b && an == bn,
            _ => false,
        }
    }

    #[test]
    fn optimizing_never_changes_the_outcome_of_a_curated_expression() {
        let doc = Document::parse(StringEventReader::from_str(FIXED_DOCUMENT)).unwrap();

        // Every node is used as a context node in turn, so a rewrite that is only wrong for a
        // non-root focus — a relative path, `position()`, `last()` — is still reached.
        let contexts: Vec<_> = doc.root().as_node().descendants_and_self().collect();
        for expr in EXPRESSIONS {
            for &ctx in &contexts {
                assert_agrees(&doc, ctx.handle(), expr);
            }
        }
    }

    #[test]
    fn optimizing_never_changes_the_outcome_of_a_generated_expression() {
        check!().with_type::<Vec<u8>>().for_each(|seed: &Vec<u8>| {
            let Ok(doc) = Document::parse(StringEventReader::from_str(&(xml_document(seed))))
            else {
                return;
            };
            let Some(ctx) = doc
                .document_element_handle()
                .map(crate::dom::ElementHandle::as_node)
            else {
                return;
            };
            assert_agrees(&doc, ctx, &xpath_expression(seed));
            assert_agrees(&doc, doc.root_handle().as_node(), &xpath_expression(seed));
        });
    }

    /// The seam itself must be honest: `compile_unoptimized` has to actually skip the optimizer, or
    /// every test above degenerates into comparing the optimizer with itself — the exact tautology this
    /// file exists to escape.
    #[test]
    fn the_unoptimized_seam_really_does_skip_the_optimizer() {
        let optimized = format!("{:?}", XPath::compile("1+2*3").unwrap());
        let plain = format!("{:?}", XPath::compile_unoptimized("1+2*3").unwrap());

        assert!(
            optimized.contains("Number(7.0)"),
            "the optimizer no longer constant-folds, so this differential proves nothing: {optimized}"
        );
        assert!(
            !plain.contains("Number(7.0)"),
            "compile_unoptimized folded constants, so it is not skipping the optimizer: {plain}"
        );
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod schema_context_tests {
    //! Regression tests for schema-supplied `XPath` context annotations.
    #![expect(clippy::unwrap_used, reason = "schema context regression tests")]

    use alloc::{string::ToString, sync::Arc};

    use crate::dom::{Document, NodeHandle};

    use super::{Context, NodeTypes, TypeChain, Value, XPath};
    use crate::stream::adapters::StringEventReader;

    fn doc(xml: &str) -> Document {
        Document::parse(StringEventReader::from_str(xml)).unwrap()
    }

    fn root(d: &Document) -> NodeHandle {
        d.root_handle().as_node()
    }

    fn elem(d: &Document) -> NodeHandle {
        d.document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap()
    }

    fn boolean(doc: &Document, expr: &str) -> bool {
        XPath::compile(expr)
            .unwrap()
            .evaluate(crate::dom::NodeRef::new(doc, doc.root_handle().as_node()))
            .unwrap()
            .to_boolean()
    }

    #[test]
    fn context_schema_options_drive_namespace_attributes_and_types() {
        let d = doc(
            r#"<r xmlns="urn:def" xmlns:p="urn:p" p:inherited="outer"><child p:inherited="own"/><child/><item>2008-01-01</item><n>1</n><n>2</n></r>"#,
        );
        let root_el = elem(&d);
        let child = d
            .child_elements(root_el)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let inheriting_child = d
            .child_elements(root_el)
            .map(|element| element.as_node().handle())
            .nth(1)
            .unwrap();
        let item = XPath::compile("/*[local-name()='r']/*[local-name()='item']")
            .unwrap()
            .select_nodes(crate::dom::NodeRef::new(&d, root(&d)))
            .unwrap()[0];
        let ns_ctx = Context::new()
            .with_namespace("p", "urn:p")
            .with_default_element_namespace("urn:def");

        assert_eq!(
            XPath::compile("count(/r/item)")
                .unwrap()
                .evaluate_with(crate::dom::NodeRef::new(&d, root(&d)), &ns_ctx)
                .unwrap()
                .to_number(&d),
            1.0
        );
        assert_eq!(
            XPath::compile("count(//item)")
                .unwrap()
                .evaluate_with(
                    crate::dom::NodeRef::new(&d, root(&d)),
                    &Context::new().with_default_element_namespace("urn:missing")
                )
                .unwrap()
                .to_number(&d),
            0.0
        );

        let inherited = XPath::compile("/*/@p:inherited")
            .unwrap()
            .select_nodes_with(crate::dom::NodeRef::new(&d, root(&d)), &ns_ctx)
            .unwrap();
        let attr_ctx = Context::new()
            .with_namespace("p", "urn:p")
            .with_default_element_namespace("urn:def")
            .with_inherited_attributes(inherited);
        assert_eq!(
            XPath::compile("string(@p:inherited)")
                .unwrap()
                .evaluate_with(crate::dom::NodeRef::new(&d, child), &attr_ctx)
                .unwrap()
                .into_string(&d),
            "own"
        );
        assert_eq!(
            XPath::compile("string(@p:inherited)")
                .unwrap()
                .evaluate_with(crate::dom::NodeRef::new(&d, inheriting_child), &attr_ctx)
                .unwrap()
                .into_string(&d),
            "outer"
        );

        let mut node_types = NodeTypes::default();
        node_types.insert(
            item,
            TypeChain::from(["date", "anyAtomicType", "anySimpleType"]),
        );
        let typed_ctx = Context::new()
            .with_namespace("p", "urn:p")
            .with_default_element_namespace("urn:def")
            .with_node_types(Arc::new(node_types))
            .with_variable("value", Value::Str("2008-01-01".into()))
            .with_value_type(TypeChain::from(["date", "anyAtomicType", "anySimpleType"]));
        assert!(
            XPath::compile("data(/r/item) instance of xs:date")
                .unwrap()
                .evaluate_with(crate::dom::NodeRef::new(&d, root(&d)), &typed_ctx)
                .unwrap()
                .to_boolean()
        );
        assert!(
            XPath::compile("$value instance of xs:date")
                .unwrap()
                .evaluate_with(crate::dom::NodeRef::new(&d, root(&d)), &typed_ctx)
                .unwrap()
                .to_boolean()
        );
        assert!(
            XPath::compile("/r/missing instance of xs:date?")
                .unwrap()
                .evaluate_with(crate::dom::NodeRef::new(&d, root(&d)), &typed_ctx)
                .unwrap()
                .to_boolean()
        );
        assert!(
            !XPath::compile("/r/n instance of xs:integer")
                .unwrap()
                .evaluate_with(crate::dom::NodeRef::new(&d, root(&d)), &typed_ctx)
                .unwrap()
                .to_boolean()
        );
        assert!(
            XPath::compile("/r/n instance of xs:untypedAtomic+")
                .unwrap()
                .evaluate_with(crate::dom::NodeRef::new(&d, root(&d)), &typed_ctx)
                .unwrap()
                .to_boolean()
        );
        assert!(
            !XPath::compile("$other instance of xs:date")
                .unwrap()
                .evaluate_with(
                    crate::dom::NodeRef::new(&d, root(&d)),
                    &Context::new().with_variable("other", Value::Str("2008-01-01".into()))
                )
                .unwrap()
                .to_boolean()
        );
    }

    #[test]
    fn expanded_names_keep_namespace_and_local_parts_independent() {
        let document = doc(
            r#"<r xmlns:p="urn:p" xmlns:q="urn:q" p:name="inherited"><child q:name="own"/><child/></r>"#,
        );
        let root = document
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let namespace_context = Context::new()
            .with_namespace("p", "urn:p")
            .with_namespace("q", "urn:q");
        let inherited = XPath::compile("@p:name")
            .unwrap()
            .select_nodes_with(
                crate::dom::NodeRef::new(&document, root),
                &namespace_context,
            )
            .unwrap();
        let context = namespace_context.with_inherited_attributes(inherited);
        let child = document
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let inheriting_child = document
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .nth(1)
            .unwrap();

        assert_eq!(
            XPath::compile("string(@p:name)")
                .unwrap()
                .evaluate_with(crate::dom::NodeRef::new(&document, child), &context)
                .unwrap()
                .into_string(&document),
            "inherited"
        );
        assert_eq!(
            XPath::compile("string(@p:name)")
                .unwrap()
                .evaluate_with(
                    crate::dom::NodeRef::new(&document, inheriting_child),
                    &context
                )
                .unwrap()
                .into_string(&document),
            "inherited"
        );
    }

    #[test]
    fn typed_sequences_require_every_member_and_preserve_untyped_overrides() {
        let document = doc("<r><date/><text/></r>");
        let root = document
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let date = document
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let text = document
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .nth(1)
            .unwrap();
        let mut types = NodeTypes::default();
        types.insert(
            date,
            TypeChain::from(["date", "anyAtomicType", "anySimpleType"]),
        );
        types.insert(
            text,
            TypeChain::from(["string", "anyAtomicType", "anySimpleType"]),
        );
        let typed_context = Context::new().with_node_types(Arc::new(types));

        assert!(
            !XPath::compile("(/r/date | /r/text) instance of xs:date+")
                .unwrap()
                .evaluate_with(
                    crate::dom::NodeRef::new(&document, document.root_handle().as_node()),
                    &typed_context
                )
                .unwrap()
                .to_boolean()
        );
        assert!(
            XPath::compile("/r/date instance of xs:date")
                .unwrap()
                .evaluate_with(
                    crate::dom::NodeRef::new(&document, document.root_handle().as_node()),
                    &typed_context
                )
                .unwrap()
                .to_boolean()
        );

        let mut overriding_types = NodeTypes::default();
        overriding_types.insert(
            date,
            TypeChain::from(["date", "anyAtomicType", "anySimpleType"]),
        );
        let untyped = Context::new()
            .with_node_types(Arc::new(overriding_types))
            .with_untyped_node(date);
        assert!(
            !XPath::compile("/r/date instance of xs:date")
                .unwrap()
                .evaluate_with(
                    crate::dom::NodeRef::new(&document, document.root_handle().as_node()),
                    &untyped
                )
                .unwrap()
                .to_boolean()
        );
    }

    #[test]
    fn untyped_override_keeps_other_schema_annotations() {
        let document = doc("<r><overridden/><typed/></r>");
        let root = document
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let overridden = document
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let typed_node = document
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .nth(1)
            .unwrap();
        let mut types = NodeTypes::default();
        types.insert(overridden, TypeChain::from(["date", "anyAtomicType"]));
        types.insert(typed_node, TypeChain::from(["date", "anyAtomicType"]));
        let context = Context::new()
            .with_node_types(Arc::new(types))
            .with_untyped_node(overridden);

        assert!(
            !XPath::compile("/r/overridden instance of xs:date")
                .unwrap()
                .evaluate_with(
                    crate::dom::NodeRef::new(&document, document.root_handle().as_node()),
                    &context
                )
                .unwrap()
                .to_boolean()
        );
        assert!(
            XPath::compile("/r/typed instance of xs:date")
                .unwrap()
                .evaluate_with(
                    crate::dom::NodeRef::new(&document, document.root_handle().as_node()),
                    &context
                )
                .unwrap()
                .to_boolean()
        );
    }

    #[test]
    fn typed_cardinality_and_value_type_apply_only_where_declared() {
        let document = doc("<r><a/><b/></r>");
        let root = document
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let a = document
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let b = document
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .nth(1)
            .unwrap();
        let mut types = NodeTypes::default();
        for node in [a, b] {
            types.insert(node, TypeChain::from(["date", "anyAtomicType"]));
        }
        let context = Context::new()
            .with_node_types(Arc::new(types))
            .with_value_type(TypeChain::from(["date", "anyAtomicType"]))
            .with_variable("value", Value::Str("2026-08-26".to_string()))
            .with_variable("other", Value::Str("2026-08-26".to_string()));

        assert!(
            !XPath::compile("(/r/a | /r/b) instance of xs:date")
                .unwrap()
                .evaluate_with(
                    crate::dom::NodeRef::new(&document, document.root_handle().as_node()),
                    &context
                )
                .unwrap()
                .to_boolean()
        );
        assert!(
            XPath::compile("(/r/a | /r/b) instance of xs:date+")
                .unwrap()
                .evaluate_with(
                    crate::dom::NodeRef::new(&document, document.root_handle().as_node()),
                    &context
                )
                .unwrap()
                .to_boolean()
        );
        assert!(
            XPath::compile("$value instance of xs:date")
                .unwrap()
                .evaluate_with(
                    crate::dom::NodeRef::new(&document, document.root_handle().as_node()),
                    &context
                )
                .unwrap()
                .to_boolean()
        );
        assert!(
            !XPath::compile("$other instance of xs:date")
                .unwrap()
                .evaluate_with(
                    crate::dom::NodeRef::new(&document, document.root_handle().as_node()),
                    &context
                )
                .unwrap()
                .to_boolean()
        );
        assert!(
            XPath::compile("$other instance of xs:untypedAtomic")
                .unwrap()
                .evaluate_with(
                    crate::dom::NodeRef::new(&document, document.root_handle().as_node()),
                    &context
                )
                .unwrap()
                .to_boolean()
        );
        assert!(boolean(
            &document,
            "xs:string('2026-08-26') instance of xs:string"
        ));
    }
}
