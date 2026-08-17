//! Static and dynamic evaluation context.

#[cfg(any(feature = "xslt", feature = "schematron"))]
use crate::SpinCell;
use crate::dom::NodeHandle;
use crate::dom::NodeSource;
use crate::{Error, OnceSlot, Position, Result, SyncCell, XML_NS_URI};
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
#[cfg(any(
    feature = "xsd",
    all(test, any(feature = "readwrite-dom", feature = "std"))
))]
use alloc::vec::Vec;

use super::eval::ResolvedTests;
#[cfg(any(feature = "xslt", feature = "schematron"))]
use super::name_test_cache::NameTestCache;
use super::namespace_map::NamespaceMap;
#[cfg(any(feature = "xslt", feature = "xsd"))]
use super::variable_value::ValidatedSource;
use super::variable_value::VariableValue;
use crate::xpath::{MaterializationBudget, NodeTypes, TypeChain, Value};
use alloc::format;
use compact_str::CompactString;

/// Shared groups of host-variable bindings that cannot change.
/// Lookup searches these groups, called frames, from the newest scope to the oldest.
///
/// A new binding allocates only its own frame. Every inherited frame remains shared.
/// The cost to extend a host context per evaluation does not depend on the number or size of inherited values.
#[derive(Clone, Debug, Default)]
pub(super) struct VariableBindings {
    head: Option<Arc<VariableFrame>>,
}

#[derive(Debug)]
struct VariableFrame {
    name: CompactString,
    value: VariableValue,
    parent: Option<Arc<Self>>,
}

impl Drop for VariableFrame {
    fn drop(&mut self) {
        let mut current = self.parent.take();
        while let Some(frame) = current {
            let Ok(mut frame) = Arc::try_unwrap(frame) else {
                break;
            };
            current = frame.parent.take();
        }
    }
}

/// Internal lookup interface for host-variable bindings.
pub(super) trait VariableLookup {
    /// Look up a binding by its expanded variable name.
    fn get(&self, name: &str) -> Option<&Value>;

    /// Look up a binding with its record of the source it last passed the handle check against.
    /// Only host bindings keep that record.
    #[cfg(any(feature = "xslt", feature = "xsd"))]
    fn get_with_source(&self, name: &str) -> Option<(&Value, Option<&ValidatedSource>)> {
        self.get(name).map(|value| (value, None))
    }
}

impl VariableBindings {
    fn push(&mut self, name: impl AsRef<str>, value: Value) {
        self.push_value(name, VariableValue::Owned(value));
    }

    #[cfg(any(feature = "xslt", feature = "xsd"))]
    fn push_shared(&mut self, name: impl AsRef<str>, value: Arc<Value>) {
        self.push_value(
            name,
            VariableValue::Shared(value, ValidatedSource::default()),
        );
    }

    fn push_value(&mut self, name: impl AsRef<str>, value: VariableValue) {
        self.head = Some(Arc::new(VariableFrame {
            name: name.as_ref().into(),
            value,
            parent: self.head.take(),
        }));
    }
}

impl VariableBindings {
    fn find(&self, name: &str) -> Option<&VariableValue> {
        let mut frame = self.head.as_deref();
        while let Some(current) = frame {
            if current.name == name {
                return Some(&current.value);
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "An unresolved binding must advance to its parent scope.")]
            frame = current.parent.as_deref();
        }
        None
    }
}

impl VariableLookup for VariableBindings {
    fn get(&self, name: &str) -> Option<&Value> {
        self.find(name).map(VariableValue::as_value)
    }

    #[cfg(any(feature = "xslt", feature = "xsd"))]
    fn get_with_source(&self, name: &str) -> Option<(&Value, Option<&ValidatedSource>)> {
        self.find(name)
            .map(|value| (value.as_value(), value.validated_source()))
    }
}

impl VariableLookup for BTreeMap<CompactString, Arc<Value>> {
    fn get(&self, name: &str) -> Option<&Value> {
        self.get(name).map(Arc::as_ref)
    }
}

/// The settings that an evaluation uses besides the context node.
///
/// A context holds four kinds of settings:
///
/// - Namespace prefixes that name tests and variable names can use.
/// - Variables that the expression reads as `$name`.
/// - The focus: the context position and size that `position()` and `last()` return.
/// - Two extensions: a namespace for unprefixed element names, and a start node for absolute paths.
///
/// [`Context::new`] gives a context with no bindings. Its position and size are both 1. Each
/// builder method takes the context by value and returns the changed context. A clone keeps its
/// own copy of the bindings, so a change to the clone does not change the original. A context is
/// `Send + Sync`, so threads can share one context.
///
/// Node handles in variables and in the context root must belong to the navigator that you
/// evaluate against. Evaluation returns an error when a handle does not belong to it.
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
///     r#"<r xmlns:book="urn:books"><book:item/><book:item/></r>"#,
/// ))?;
///
/// // The prefix in the expression does not need to match the prefix in the XML.
/// let context = Context::new().with_namespace("b", "urn:books");
/// let items = XPath::compile("//b:item")?;
/// assert_eq!(items.select_nodes_with(doc.root().as_node(), &context)?.len(), 2);
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
#[derive(Clone, Debug)]
pub struct Context {
    pub(super) materialization_budget: Option<MaterializationBudget>,
    /// Namespace bindings. `None` means no bindings, so a default context allocates nothing.
    pub(super) namespaces: Option<Arc<NamespaceMap>>,
    #[cfg(any(feature = "xslt", feature = "schematron"))]
    pub(super) name_tests: OnceSlot<Arc<SpinCell<NameTestCache>>>,
    /// The identity under which name steps keep their resolutions for this context. Taken by the
    /// second evaluation, so a context used once replaces no step's resolution. Clones share it
    /// until their namespace bindings change.
    resolved_tests: OnceSlot<Option<ResolvedTests>>,
    evaluated: SyncCell<bool>,
    /// Bound variables.
    ///
    /// Bindings form a shared chain of frames. Cloning a context shares all inherited bindings.
    /// Adding a binding allocates only its new frame.
    pub(super) variables: VariableBindings,
    pub(super) position: usize,
    pub(super) size: usize,
    /// The default namespace for *unprefixed element* name tests (XSD 1.1
    /// `xpathDefaultNamespace`). `None` means the `XPath` 1.0 default (no namespace).
    pub(super) default_element_namespace: Option<CompactString>,
    /// XSD 1.1 inherited attributes are attribute nodes on ancestor elements marked `inheritable`.
    /// They appear on the origin element's `attribute::` axis for `xs:assert` and conditional type assignment expressions.
    /// This collection is empty for ordinary evaluation.
    pub(super) inherited_attributes: Option<Arc<[NodeHandle]>>,
    /// XSD post-schema-validation infoset (PSVI) type annotations for `instance of`.
    /// Each node maps to its schema type's derivation chain: atomic type local names, with ur-types last.
    /// Complex or mixed content maps to `["untypedAtomic"]`.
    /// This map is empty for ordinary, non-schema evaluation, where node operands stay untyped.
    ///
    /// Like [`Self::variables`], this map uses shared ownership.
    /// The map holds one entry per node assessed so far.
    /// Without sharing, a host that evaluates an expression per element copies the growing map for every element.
    /// XSD 1.1 evaluates `xs:assert` this way. Copying makes the cost quadratic in document size.
    /// `None` means no annotations, so a default context allocates nothing.
    pub(super) node_types: Option<Arc<NodeTypes>>,
    /// A node whose entry in [`Self::node_types`] uses an `untypedAtomic` override.
    /// XSD 1.1 gives the assertion root an untyped view while its descendants keep their PSVI types (§3.13.4.2).
    /// The override avoids an edited copy of the map, so [`Self::node_types`] remains shareable.
    pub(super) untyped_node: Option<NodeHandle>,
    /// The derivation chain of the type bound to `$value` in an XSD 1.1 assertion (used by
    /// `$value instance of T`). `None` means that `$value` is absent or untyped.
    pub(super) value_type: Option<TypeChain>,
    /// Overrides the tree root that an absolute path (`/`, `//`) starts from.
    /// XSD 1.1 evaluates an `xs:assert` against a tree rooted at the element under assessment.
    /// This confines `/` and `//` to that element's subtree (§3.13.4.2).
    /// `None` uses the document root, as in ordinary `XPath` semantics.
    pub(super) root_override: Option<NodeHandle>,
    #[cfg(all(test, feature = "readwrite-dom"))]
    constructed_by_new: bool,
}

impl Default for Context {
    fn default() -> Self {
        Self {
            materialization_budget: None,
            namespaces: None,
            #[cfg(any(feature = "xslt", feature = "schematron"))]
            name_tests: OnceSlot::new(),
            resolved_tests: OnceSlot::new(),
            evaluated: SyncCell::new(false),
            variables: VariableBindings::default(),
            position: 1,
            size: 1,
            default_element_namespace: None,
            inherited_attributes: None,
            node_types: None,
            untyped_node: None,
            value_type: None,
            root_override: None,
            #[cfg(all(test, feature = "readwrite-dom"))]
            constructed_by_new: false,
        }
    }
}

impl Context {
    /// The namespace bindings, empty when none were added.
    pub(super) fn namespace_map(&self) -> &BTreeMap<CompactString, CompactString> {
        static EMPTY: BTreeMap<CompactString, CompactString> = BTreeMap::new();
        self.namespaces.as_deref().map_or(&EMPTY, |map| map)
    }

    pub(super) fn resolved_tests(&self) -> Option<ResolvedTests> {
        match self.resolved_tests.get() {
            Some(tests) => *tests,
            None if self.evaluated.replace(true) => {
                *self.resolved_tests.get_or_init(ResolvedTests::new)
            }
            None => None,
        }
    }

    pub(super) fn validate_source(
        &self,
        source: &(impl crate::dom::Navigator + ?Sized),
    ) -> crate::Result<()> {
        for node in self.root_override.into_iter().chain(self.untyped_node) {
            source.storage_resolve(node)?;
        }
        source
            .storage_validate_handles(self.inherited_attributes.as_deref().unwrap_or_default())?;
        Ok(())
    }

    pub(crate) fn with_materialization_budget(mut self, budget: &MaterializationBudget) -> Self {
        self.materialization_budget = Some(budget.clone());
        self
    }

    /// Creates a context with no bindings.
    ///
    /// The position and size are both 1, so `position()` and `last()` return 1. No namespace prefix
    /// is bound except `xml`, and no variable is bound. [`Context::default`] gives the same context.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::xpath::Context;
    ///
    /// let context = Context::new();
    /// assert_eq!(context.position(), 1);
    /// assert_eq!(context.size(), 1);
    /// assert_eq!(context.namespace("b"), None);
    /// assert!(context.context_root().is_none());
    /// ```
    #[must_use]
    pub fn new() -> Self {
        #[cfg(not(all(test, feature = "readwrite-dom")))]
        {
            Self::default()
        }
        #[cfg(all(test, feature = "readwrite-dom"))]
        {
            Self {
                constructed_by_new: true,
                ..Self::default()
            }
        }
    }

    /// Binds a namespace prefix to a namespace URI.
    ///
    /// Name tests such as `b:item` and variable names such as `$b:limit` use these bindings. The
    /// expression uses these bindings only, not the prefixes that the XML declares. A new binding for
    /// a prefix replaces the earlier binding. The `xml` prefix always resolves to the XML namespace.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::xpath::Context;
    ///
    /// let context = Context::new()
    ///     .with_namespace("b", "urn:old")
    ///     .with_namespace("b", "urn:books");
    /// assert_eq!(context.namespace("b"), Some("urn:books"));
    /// assert_eq!(
    ///     context.namespace("xml"),
    ///     Some("http://www.w3.org/XML/1998/namespace"),
    /// );
    /// ```
    #[must_use]
    pub fn with_namespace(mut self, prefix: impl AsRef<str>, uri: impl AsRef<str>) -> Self {
        #[cfg(any(feature = "xslt", feature = "schematron"))]
        drop(self.name_tests.take());
        self.resolved_tests = OnceSlot::new();
        Arc::make_mut(self.namespaces.get_or_insert_with(Arc::default))
            .insert(prefix.as_ref(), uri.as_ref());
        self
    }

    #[cfg(any(
        feature = "xsd",
        feature = "xslt",
        feature = "schematron",
        all(test, feature = "readwrite-dom")
    ))]
    pub(crate) fn with_shared_namespaces(mut self, namespaces: &super::SharedNamespaces) -> Self {
        #[cfg(any(feature = "xslt", feature = "schematron"))]
        drop(self.name_tests.take());
        self.resolved_tests = OnceSlot::new();
        self.namespaces = Some(Arc::new(NamespaceMap::Shared(Arc::clone(namespaces))));
        self
    }

    #[cfg(any(feature = "xslt", feature = "schematron"))]
    pub(crate) fn enable_name_test_cache(&self) {
        self.name_tests
            .get_or_init(|| Arc::new(SpinCell::new(NameTestCache::default())));
    }

    /// Take the resolved-test identity now, so that clones made afterward share it.
    #[cfg(any(feature = "xslt", feature = "schematron"))]
    pub(crate) fn enable_resolved_test_cache(&self) {
        self.resolved_tests.get_or_init(ResolvedTests::new);
    }

    /// The resolved-test identity, if the context took one, without taking one.
    #[cfg(feature = "xslt")]
    pub(super) fn existing_resolved_tests(&self) -> Option<ResolvedTests> {
        self.resolved_tests.get().copied().flatten()
    }

    /// Sets the namespace for element name tests that have no prefix.
    ///
    /// By default, a name test with no prefix, such as `item`, selects elements in no namespace. This
    /// is true even when the XML declares a default namespace. This extension makes such tests select
    /// elements in `uri` instead. It changes element tests only, and attribute tests do not change.
    /// An empty `uri` selects elements in no namespace.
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
    ///     r#"<order xmlns="urn:orders"><item/><item/></order>"#,
    /// ))?;
    /// let items = XPath::compile("/order/item")?;
    ///
    /// // The elements are in the `urn:orders` namespace, so the plain name test finds nothing.
    /// assert!(items.select_nodes(doc.root().as_node())?.is_empty());
    ///
    /// let context = Context::new().with_default_element_namespace("urn:orders");
    /// assert_eq!(items.select_nodes_with(doc.root().as_node(), &context)?.len(), 2);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn with_default_element_namespace(mut self, uri: impl AsRef<str>) -> Self {
        self.resolved_tests = OnceSlot::new();
        self.default_element_namespace = Some(uri.as_ref().into());
        self
    }

    /// Provide XSD 1.1 inherited attribute nodes, from ancestor elements marked `inheritable`.
    ///
    /// Assertion and conditional type assignment expressions see them on the origin element's `attribute::` axis.
    #[must_use]
    #[cfg(any(feature = "xsd", all(test, feature = "readwrite-dom")))]
    pub(crate) fn with_inherited_attributes(mut self, attrs: Vec<NodeHandle>) -> Self {
        self.inherited_attributes = Some(attrs.into());
        self
    }

    /// Supply schema-assigned node types for `instance of` expressions.
    ///
    /// PSVI annotations describe types assigned during XSD validation.
    /// Map each node to its type followed by its base types, ending with the fundamental XSD types.
    /// Use atomic type local names, or `["untypedAtomic"]` for complex or mixed content.
    ///
    /// Pass the map in an [`Arc`] to share one annotation set across evaluations without copying it.
    #[must_use]
    #[cfg(any(feature = "xsd", all(test, feature = "readwrite-dom")))]
    pub(crate) fn with_node_types(mut self, types: Arc<NodeTypes>) -> Self {
        self.node_types = Some(types);
        self
    }

    /// Override `node`'s annotation to `untypedAtomic`, leaving the rest of
    /// [`Self::with_node_types`] intact. XSD 1.1 gives the root of an `xs:assert` an untyped view
    /// while its descendants keep their PSVI types (§3.13.4.2).
    #[must_use]
    #[cfg(any(feature = "xsd", all(test, feature = "readwrite-dom")))]
    pub(crate) fn with_untyped_node(mut self, node: NodeHandle) -> Self {
        self.untyped_node = Some(node);
        self
    }

    /// Provide the derivation chain of the type bound to `$value` (for `$value instance of T`).
    #[must_use]
    #[cfg(any(feature = "xsd", all(test, feature = "readwrite-dom")))]
    pub(crate) fn with_value_type(mut self, chain: TypeChain) -> Self {
        self.value_type = Some(chain);
        self
    }

    /// Sets the node where absolute paths such as `/` and `//x` start.
    ///
    /// By default, absolute paths start at the root of the document that contains the context node.
    /// This extension makes them start at `node` instead. The `node` handle must belong to the
    /// navigator that you evaluate against. This setting is not an isolation boundary. The `parent`
    /// and `ancestor` axes can still reach nodes outside the subtree.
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
    ///     "<r><a><x/></a><b><x/><x/></b></r>",
    /// ))?;
    /// let a = XPath::compile("/r/a")?.select_nodes(doc.root().as_node())?;
    /// let a = *a.first().ok_or("no a element")?;
    ///
    /// let all_x = XPath::compile("//x")?;
    /// assert_eq!(all_x.select_nodes(doc.root().as_node())?.len(), 3);
    ///
    /// let context = Context::new().with_context_root(a);
    /// assert_eq!(all_x.select_nodes_with(doc.root().as_node(), &context)?.len(), 1);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn with_context_root(mut self, node: NodeHandle) -> Self {
        self.root_override = Some(node);
        self
    }

    /// Binds a variable that the expression reads as `$name`.
    ///
    /// Give the name without the leading `$`. A new binding with the same name hides the earlier
    /// binding. The name can be a lexical name, such as `"limit"` or `"p:limit"`. It can also be an
    /// expanded name, such as `"{urn:settings}limit"`. To find `$p:limit`, evaluation first looks for
    /// the exact name `p:limit`. Then it looks for the expanded name that the context binds `p` to.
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
    ///     "<r><n>1</n><n>5</n><n>9</n></r>",
    /// ))?;
    /// let context = Context::new()
    ///     .with_namespace("s", "urn:settings")
    ///     .with_variable("{urn:settings}limit", Value::Num(4.0));
    ///
    /// let big = XPath::compile("count(//n[. > $s:limit])")?;
    /// assert_eq!(big.evaluate_number_with(doc.root().as_node(), &context)?, 2.0);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn with_variable(mut self, name: impl AsRef<str>, value: Value) -> Self {
        self.variables.push(name, value);
        self
    }

    #[cfg(any(feature = "xslt", feature = "xsd"))]
    pub(crate) fn with_shared_variable(mut self, name: impl AsRef<str>, value: Arc<Value>) -> Self {
        #[cfg(all(test, feature = "std"))]
        Self::record_campaign_work("shared-variable-bind", name.as_ref().len());
        self.variables.push_shared(name, value);
        self
    }

    /// Sets the context position and size that `position()` and `last()` return.
    ///
    /// A host such as XSLT takes these values from the current node list. The position starts at 1,
    /// and the size is the number of items in the list. If the values come from input that you do not
    /// control, use [`Context::try_with_position`], which returns an error instead of a panic.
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
    /// let doc = Document::parse(StringEventReader::from_str("<r/>"))?;
    /// let is_last = XPath::compile("position() = last()")?;
    ///
    /// let context = Context::new().with_position(3, 3);
    /// assert!(is_last.evaluate_boolean_with(doc.root().as_node(), &context)?);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Panics
    ///
    /// Panics if `position` is 0, if `size` is 0, or if `position` is greater than `size`.
    #[must_use]
    pub fn with_position(mut self, position: usize, size: usize) -> Self {
        assert!(
            position >= 1 && position <= size,
            "XPath context position must be between 1 and size"
        );
        self.position = position;
        self.size = size;
        self
    }

    /// Sets the context position and size, and returns an error for an invalid pair.
    ///
    /// This method is the same as [`Context::with_position`], but it does not panic.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::xpath::Context;
    ///
    /// let context = Context::new().try_with_position(2, 5)?;
    /// assert_eq!((context.position(), context.size()), (2, 5));
    ///
    /// assert!(Context::new().try_with_position(0, 5).is_err());
    /// assert!(Context::new().try_with_position(6, 5).is_err());
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if `position` is 0, if `size` is 0, or if `position` is greater than `size`.
    pub fn try_with_position(mut self, position: usize, size: usize) -> Result<Self> {
        validate_position(position, size)?;
        self.position = position;
        self.size = size;
        Ok(self)
    }

    /// Returns the namespace URI that `prefix` is bound to, or `None` if it is not bound.
    ///
    /// The `xml` prefix always returns the XML namespace.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::xpath::Context;
    ///
    /// let context = Context::new().with_namespace("b", "urn:books");
    /// assert_eq!(context.namespace("b"), Some("urn:books"));
    /// assert_eq!(context.namespace("c"), None);
    /// ```
    #[must_use]
    pub fn namespace(&self, prefix: impl AsRef<str>) -> Option<&str> {
        let prefix = prefix.as_ref();
        if prefix == "xml" {
            Some(XML_NS_URI)
        } else {
            self.namespace_map().get(prefix).map(CompactString::as_str)
        }
    }

    /// Returns the value of a variable, or `None` if it is not bound.
    ///
    /// Give the name without the leading `$`. The lookup follows the same rules as evaluation. It
    /// tries the exact name first, and then the expanded name for a prefixed name.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::xpath::{Context, Value};
    ///
    /// let context = Context::new()
    ///     .with_namespace("s", "urn:settings")
    ///     .with_variable("{urn:settings}limit", Value::Num(4.0))
    ///     .with_variable("title", Value::Str("Draft".into()))
    ///     .with_variable("title", Value::Str("Final".into()));
    ///
    /// assert_eq!(context.variable("s:limit"), Some(&Value::Num(4.0)));
    /// assert_eq!(context.variable("title"), Some(&Value::Str("Final".into())));
    /// assert_eq!(context.variable("missing"), None);
    /// ```
    #[must_use]
    pub fn variable(&self, name: impl AsRef<str>) -> Option<&Value> {
        let name = name.as_ref();
        self.variables.get(name).or_else(|| {
            let (prefix, local) = name.split_once(':')?;
            let uri = self.namespace(prefix)?;
            self.variables.get(format!("{{{uri}}}{local}").as_str())
        })
    }

    /// Returns the namespace for unprefixed element tests, or `None` if it is not set.
    ///
    /// `None` means that unprefixed element tests select elements in no namespace. See
    /// [`Context::with_default_element_namespace`].
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::xpath::Context;
    ///
    /// assert_eq!(Context::new().default_element_namespace(), None);
    ///
    /// let context = Context::new().with_default_element_namespace("urn:orders");
    /// assert_eq!(context.default_element_namespace(), Some("urn:orders"));
    /// ```
    #[must_use]
    pub fn default_element_namespace(&self) -> Option<&str> {
        self.default_element_namespace.as_deref()
    }

    /// Returns the context position, which `position()` returns.
    ///
    /// The position starts at 1.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::xpath::Context;
    ///
    /// assert_eq!(Context::new().with_position(2, 4).position(), 2);
    /// ```
    #[must_use]
    pub const fn position(&self) -> usize {
        self.position
    }

    /// Returns the context size, which `last()` returns.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::xpath::Context;
    ///
    /// assert_eq!(Context::new().with_position(2, 4).size(), 4);
    /// ```
    #[must_use]
    pub const fn size(&self) -> usize {
        self.size
    }

    /// Returns the node where absolute paths start, or `None` if it is not set.
    ///
    /// `None` means that absolute paths start at the document root. See [`Context::with_context_root`].
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::xpath::Context;
    ///
    /// assert!(Context::new().context_root().is_none());
    /// ```
    #[must_use]
    pub const fn context_root(&self) -> Option<NodeHandle> {
        self.root_override
    }
}

pub(super) fn validate_position(position: usize, size: usize) -> Result<()> {
    if position == 0 || position > size {
        return Err(Error::well_formedness(Position::START)
            .with_context("XPath context position must be between 1 and size"));
    }
    Ok(())
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]

    use super::Context;
    use crate::dom::Document;
    use alloc::sync::Arc;
    use alloc::vec;
    use compact_str::CompactString;
    use core::fmt::Write as _;

    use crate::stream::adapters::StringEventReader;
    use crate::xpath::{TypeChain, Value, XPath};
    use alloc::format;
    use alloc::string::String;
    use alloc::vec::Vec;
    use core::iter;
    use std::panic;

    #[test]
    fn dec10_foreign_inherited_attributes_fail_before_evaluating_even_literals() {
        let source = Document::new().unwrap();
        let foreign = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r inherited='value'/>",
        ))
        .unwrap();
        let attribute = foreign
            .document_element()
            .unwrap()
            .attributes()
            .next()
            .unwrap()
            .as_node()
            .handle();
        let expected =
            crate::Error::from(crate::dom::Navigator::resolve(&source, attribute).unwrap_err());
        let context = Context::new().with_inherited_attributes(vec![attribute]);
        assert_eq!(
            XPath::compile("'literal'")
                .unwrap()
                .evaluate_with(source.root().as_node(), &context)
                .unwrap_err(),
            expected,
        );
        assert_eq!(
            XPath::compile("'literal'")
                .unwrap()
                .evaluate_string_with(source.root().as_node(), &context)
                .unwrap_err(),
            expected
        );
        #[cfg(feature = "xslt")]
        assert_eq!(
            XPath::compile("'literal'")
                .unwrap()
                .evaluate_with_work_meter(source.root().as_node(), &context, None)
                .unwrap_err(),
            expected
        );
        #[cfg(feature = "xsd")]
        assert_eq!(
            XPath::compile("*")
                .unwrap()
                .select_few_nodes_with(
                    source.root().as_node(),
                    &Context::new().with_context_root(attribute),
                )
                .unwrap_err(),
            expected
        );
    }

    #[cfg(feature = "xsd")]
    #[test]
    fn dec10_small_attribute_selections_preserve_real_inherited_attributes() {
        let source = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r inherited='yes'><child/></r>",
        ))
        .unwrap();
        let root = source.document_element().unwrap();
        let attribute = root.attributes().next().unwrap().as_node().handle();
        let child = root.as_node().child_elements().next().unwrap().as_node();
        let context = Context::new().with_inherited_attributes(vec![attribute]);
        assert_eq!(
            XPath::compile("@inherited")
                .unwrap()
                .select_few_nodes_with(child, &context)
                .unwrap()
                .as_slice(),
            [attribute]
        );
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn dec10_external_work_meter_failures_reach_the_evaluation_boundary() {
        let source = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><i/><i/></r>",
        ))
        .unwrap();
        let expected =
            crate::Error::cancelled(crate::Position::START).with_context("host meter denied");
        let meter = |_units| Err(expected.clone());
        assert_eq!(
            XPath::compile("/r/i")
                .unwrap()
                .evaluate_with_work_meter(source.root().as_node(), &Context::new(), Some(&meter),)
                .unwrap_err(),
            expected
        );
    }

    #[test]
    fn dec10_empty_schema_metadata_does_not_evaluate_host_operands_twice() {
        use crate::xpath::{Arity, FunctionRegistry, NodeTypes};
        use core::cell::Cell;
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r>value</r>",
        ))
        .unwrap();
        let functions = Arc::new(
            FunctionRegistry::<Cell<usize>>::new()
                .register("app:node", Arity::Exactly(0), |calls, _, node| {
                    calls.set(calls.get() + 1);
                    Ok(Value::Nodes(vec![node.handle()]))
                })
                .unwrap(),
        );
        let expression = XPath::compile("data(app:node()) instance of xs:untypedAtomic")
            .unwrap()
            .bind(&functions)
            .unwrap();
        let calls = Cell::new(0);
        assert_eq!(
            expression
                .evaluate(
                    document.document_element().unwrap().as_node(),
                    &Context::new().with_node_types(Arc::new(NodeTypes::default())),
                    &calls
                )
                .unwrap(),
            Value::Bool(true),
        );
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn dec10_shared_namespace_rebinding_invalidates_resolved_tests() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:a='urn:a' xmlns:b='urn:b'><a:item/><b:item/><b:item/></r>",
        ))
        .unwrap();
        let expression = XPath::compile("count(/r/p:item)").unwrap();
        let mut context = Context::new().with_namespace("p", "urn:a");
        for _ in 0..3 {
            assert_eq!(
                expression
                    .evaluate_with(document.root().as_node(), &context)
                    .unwrap(),
                Value::Num(1.0)
            );
        }
        let namespaces = Arc::new(
            iter::once((CompactString::from("p"), CompactString::from("urn:b"))).collect(),
        );
        context = context.with_shared_namespaces(&namespaces);
        assert_eq!(
            expression
                .evaluate_with(document.root().as_node(), &context)
                .unwrap(),
            Value::Num(2.0)
        );
    }

    #[test]
    fn interrupted_campaign_context_reports_unbound_variable_prefixes_and_invalid_positions() {
        let context = Context::new().with_variable("plain", Value::Num(7.0));
        assert_eq!(context.variable("unknown:plain"), None);
        assert_eq!(context.variable("plain"), Some(&Value::Num(7.0)));
        for (position, size) in [(0, 0), (0, 1), (2, 1)] {
            let error = super::validate_position(position, size).unwrap_err();
            assert_eq!(
                error.category(),
                crate::Error::well_formedness(crate::Position::START).category()
            );
            assert_eq!(
                error.context(),
                Some("XPath context position must be between 1 and size")
            );
        }
        super::validate_position(1, 1).unwrap();
    }

    #[cfg(any(feature = "xslt", feature = "schematron"))]
    #[test]
    fn cached_name_tests_do_not_follow_namespace_changes_into_context_clones() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:a='urn:a' xmlns:b='urn:b'><a:child/><b:child/><b:child/></r>",
        ))
        .unwrap();
        let node = crate::dom::NodeRef::new(&doc, doc.root_handle().as_node());
        let xpath = XPath::compile("count(/r/p:child)").unwrap();
        let original = Context::new().with_namespace("p", "urn:a");
        original.enable_name_test_cache();
        assert_eq!(
            xpath.evaluate_with(node, &original).unwrap(),
            Value::Num(1.0)
        );
        let changed = original.clone().with_namespace("p", "urn:b");
        assert_eq!(
            xpath.evaluate_with(node, &changed).unwrap(),
            Value::Num(2.0)
        );
        assert_eq!(
            xpath.evaluate_with(node, &original).unwrap(),
            Value::Num(1.0)
        );
    }

    #[test]
    fn resolved_tests_follow_namespaces_documents_and_reused_step_addresses() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:a='urn:a' xmlns:b='urn:b'><a:description/><b:description/><b:description/>\
             <description/><description/><description/></r>",
        ))
        .unwrap();
        let node = crate::dom::NodeRef::new(&doc, doc.root_handle().as_node());
        let prefixed = XPath::compile("count(/*/p:description)").unwrap();
        let unprefixed = XPath::compile("count(/*/description)").unwrap();
        let original = Context::new().with_namespace("p", "urn:a");
        assert_eq!(
            unprefixed.evaluate_with(node, &original).unwrap(),
            Value::Num(3.0)
        );
        assert!(original.resolved_tests.get().is_none());
        for _ in 0..2 {
            assert_eq!(
                prefixed.evaluate_with(node, &original).unwrap(),
                Value::Num(1.0)
            );
        }
        assert!(original.resolved_tests.get().is_some());

        let changed = original.clone().with_namespace("p", "urn:b");
        let defaulted = original.clone().with_default_element_namespace("urn:b");
        for _ in 0..2 {
            assert_eq!(
                prefixed.evaluate_with(node, &changed).unwrap(),
                Value::Num(2.0)
            );
            assert_eq!(
                unprefixed.evaluate_with(node, &defaulted).unwrap(),
                Value::Num(2.0)
            );
            assert_eq!(
                prefixed.evaluate_with(node, &original).unwrap(),
                Value::Num(1.0)
            );
            assert_eq!(
                unprefixed.evaluate_with(node, &original).unwrap(),
                Value::Num(3.0)
            );
        }

        let other = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><description/></r>",
        ))
        .unwrap();
        let other_node = crate::dom::NodeRef::new(&other, other.root_handle().as_node());
        assert_eq!(
            unprefixed.evaluate_with(other_node, &original).unwrap(),
            Value::Num(1.0)
        );

        // Each compiled step keeps its own slot, so a new step never reads a dropped step's result.
        for round in 0..8 {
            let (name, expected) = if round % 2 == 0 {
                ("description", 3.0)
            } else {
                ("paragraph", 0.0)
            };
            let xpath = XPath::compile(format!("count(/*/{name})")).unwrap();
            for _ in 0..2 {
                assert_eq!(
                    xpath.evaluate_with(node, &original).unwrap(),
                    Value::Num(expected),
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn resolved_tests_miss_for_another_document_with_as_many_names() {
        let parse = |xml| {
            Document::parse(crate::stream::adapters::StringEventReader::from_str(xml)).unwrap()
        };
        let first = parse("<r><description/></r>");
        let second = parse("<r><paragraph00/></r>");
        assert_eq!(first.interner().len(), second.interner().len());
        let xpath = XPath::compile("count(/*/description)").unwrap();
        let context = Context::new();
        let count = |doc: &Document| {
            xpath
                .evaluate_with(
                    crate::dom::NodeRef::new(doc, doc.root_handle().as_node()),
                    &context,
                )
                .unwrap()
        };
        assert_eq!(count(&first), Value::Num(1.0));
        assert_eq!(count(&first), Value::Num(1.0));
        assert_eq!(count(&second), Value::Num(0.0));
    }

    #[cfg(any(feature = "xslt", feature = "xsd"))]
    #[test]
    fn host_bindings_skip_handle_checks_only_for_the_source_they_passed() {
        use super::VariableLookup as _;
        use crate::dom::NodeSource as _;

        fn at(doc: &Document) -> crate::dom::NodeRef<'_, Document> {
            crate::dom::NodeRef::new(doc, doc.root_handle().as_node())
        }

        let mut doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><item/><item/></r>",
        ))
        .unwrap();
        let all = XPath::compile("//item")
            .unwrap()
            .evaluate(at(&doc))
            .unwrap();
        let Value::Nodes(items) = &all else {
            panic!("expected a node-set, got {all:?}");
        };
        let first_item = items[0];
        let context = Context::new().with_shared_variable("all", Arc::new(all.clone()));
        let count = XPath::compile("count($all)").unwrap();
        let first = XPath::compile("$all[1]").unwrap();
        let validated = || context.variables.get_with_source("all").unwrap().1.unwrap();
        assert_eq!(validated().get(), None);
        for _ in 0..2 {
            assert_eq!(
                count.evaluate_with(at(&doc), &context).unwrap(),
                Value::Num(2.0)
            );
            assert_eq!(
                first.evaluate_with(at(&doc), &context).unwrap(),
                Value::Nodes(vec![first_item])
            );
            assert!(
                validated().get().is_some(),
                "successful native validation must retain its source proof"
            );
            assert_eq!(validated().get(), doc.storage_validation_stamp());
        }

        let mut edited = doc.clone_deep().unwrap();
        let edited_root = edited.document_element_handle().unwrap();
        edited
            .edit_element(edited_root)
            .unwrap()
            .append_element("item")
            .unwrap();
        for xpath in [&count, &first] {
            xpath.evaluate_with(at(&edited), &context).unwrap_err();
        }

        // An edit in place keeps every handle resolvable, so the stamp needs no edit generation.
        let root = doc.document_element_handle().unwrap();
        doc.edit_element(root)
            .unwrap()
            .append_element("item")
            .unwrap();
        assert_eq!(validated().get(), doc.storage_validation_stamp());
        assert_eq!(
            count.evaluate_with(at(&doc), &context).unwrap(),
            Value::Num(2.0)
        );
    }

    #[test]
    fn resolved_tests_refresh_when_the_document_interns_a_new_name() {
        let mut doc = Document::new().unwrap();
        let root = doc.append_element("root").unwrap().into_handle();
        let xpath = XPath::compile("count(root/description)").unwrap();
        let context = Context::new();
        let count = |doc: &Document| {
            xpath
                .evaluate_with(
                    crate::dom::NodeRef::new(doc, doc.root_handle().as_node()),
                    &context,
                )
                .unwrap()
        };
        assert_eq!(count(&doc), Value::Num(0.0));
        assert_eq!(count(&doc), Value::Num(0.0));
        doc.edit_element(root)
            .unwrap()
            .append_element("description")
            .unwrap();
        assert_eq!(count(&doc), Value::Num(1.0));
    }

    #[test]
    fn resolved_tests_stay_correct_when_more_steps_alternate_than_the_cache_holds() {
        let mut source = String::from("<r>");
        for i in 0..40 {
            write!(source, "<n{i}/>").unwrap();
        }
        source.push_str("</r>");
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            &source,
        ))
        .unwrap();
        let node = crate::dom::NodeRef::new(&doc, doc.root_handle().as_node());
        let xpaths: Vec<XPath> = (0..40)
            .map(|i| XPath::compile(format!("count(/*/n{i})")).unwrap())
            .collect();
        let context = Context::new();
        for _ in 0..3 {
            for xpath in &xpaths {
                assert_eq!(
                    xpath.evaluate_with(node, &context).unwrap(),
                    Value::Num(1.0)
                );
            }
        }
    }

    #[test]
    fn context_position_requires_a_valid_one_based_pair() {
        for (position, size) in [(0, 0), (0, 1), (1, 0), (3, 2)] {
            (panic::catch_unwind(|| Context::new().with_position(position, size)))
                .expect_err("expected failure");
        }
        for (position, size) in [(1, 1), (1, 3), (3, 3)] {
            let context = Context::new().with_position(position, size);
            assert_eq!((context.position, context.size), (position, size));
        }
    }

    #[test]
    fn new_runs_its_constructor_body() {
        assert!(Context::new().constructed_by_new);
        assert!(!Context::default().constructed_by_new);
    }

    #[test]
    fn namespace_bindings_are_shared_until_a_clone_is_mutated() {
        let original = Context::new().with_namespace("p", "urn:original");
        let shared = original.clone();

        assert!(Arc::ptr_eq(
            original.namespaces.as_ref().expect("bound"),
            shared.namespaces.as_ref().expect("bound")
        ));

        let changed = shared
            .with_namespace("p", "urn:changed")
            .with_namespace("q", "urn:added");

        assert!(!Arc::ptr_eq(
            original.namespaces.as_ref().expect("bound"),
            changed.namespaces.as_ref().expect("bound")
        ));
        assert_eq!(
            original.namespace_map().get("p").map(CompactString::as_str),
            Some("urn:original")
        );
        assert!(!original.namespace_map().contains_key("q"));
        assert_eq!(
            changed.namespace_map().get("p").map(CompactString::as_str),
            Some("urn:changed")
        );
        assert_eq!(
            changed.namespace_map().get("q").map(CompactString::as_str),
            Some("urn:added")
        );
    }

    #[test]
    fn prepared_namespaces_share_without_leaking_overrides_or_dynamic_state() {
        use super::NamespaceMap;
        use crate::XML_NS_URI;
        use alloc::sync::Arc;
        let namespaces = Arc::new(
            [
                (
                    CompactString::from("p"),
                    CompactString::from("urn:original"),
                ),
                (CompactString::from("xml"), CompactString::from("urn:wrong")),
            ]
            .into_iter()
            .collect(),
        );
        let original = Context::new()
            .with_shared_namespaces(&namespaces)
            .with_variable("v", Value::Bool(true))
            .with_position(2, 3);
        let fresh = Context::new().with_shared_namespaces(&namespaces);
        assert!(fresh.variable("v").is_none());
        assert_eq!((fresh.position, fresh.size), (1, 1));
        assert_eq!(fresh.namespace("xml"), Some(XML_NS_URI));
        let Some(NamespaceMap::Shared(backing)) = fresh.namespaces.as_deref() else {
            panic!("shared backing")
        };
        assert!(Arc::ptr_eq(backing, &namespaces));
        let clone = original.clone();
        assert!(Arc::ptr_eq(
            original.namespaces.as_ref().expect("bound"),
            clone.namespaces.as_ref().expect("bound")
        ));
        let changed = clone.with_namespace("p", "urn:changed");
        assert_eq!(changed.namespace("p"), Some("urn:changed"));
        assert_eq!(original.namespace("p"), Some("urn:original"));
        assert_eq!(fresh.namespace("p"), Some("urn:original"));
        assert_eq!(
            namespaces.get("p").map(CompactString::as_str),
            Some("urn:original")
        );
    }

    #[test]
    fn variable_bindings_are_shared_and_shadowed_by_new_frames() {
        let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let parent = Context::new()
            .with_variable("shared", Value::Str("parent".into()))
            .with_variable("inherited", Value::Str("available".into()))
            .with_inherited_attributes(vec![doc.root_handle().as_node()])
            .with_value_type(TypeChain::from(["string"]));
        let cloned = parent.clone();
        let parent_head = parent.variables.head.as_ref().unwrap();
        assert!(Arc::ptr_eq(
            parent_head,
            cloned.variables.head.as_ref().unwrap()
        ));
        assert!(Arc::ptr_eq(
            parent.inherited_attributes.as_ref().unwrap(),
            cloned.inherited_attributes.as_ref().unwrap()
        ));
        assert!(Arc::ptr_eq(
            parent.value_type.as_ref().unwrap(),
            cloned.value_type.as_ref().unwrap()
        ));

        let child = cloned.with_variable("shared", Value::Str("child".into()));
        let child_head = child.variables.head.as_ref().unwrap();
        assert!(Arc::ptr_eq(
            child_head.parent.as_ref().unwrap(),
            parent.variables.head.as_ref().unwrap()
        ));

        let inherited = XPath::compile("$shared = 'parent' and $inherited = 'available'").unwrap();
        assert!(
            inherited
                .evaluate_with(
                    crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
                    &parent
                )
                .unwrap()
                .to_boolean()
        );

        let shadowed = XPath::compile("$shared = 'child' and $inherited = 'available'").unwrap();
        assert!(
            shadowed
                .evaluate_with(
                    crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
                    &child
                )
                .unwrap()
                .to_boolean()
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn deep_variable_frame_chain_drops_iteratively_on_small_stack() {
        std::thread::Builder::new()
            .stack_size(256 << 10)
            .spawn(|| {
                let mut bindings = super::VariableBindings::default();
                for index in 0..20_000 {
                    bindings.push("v", Value::Num(f64::from(index)));
                }
                drop(bindings);
            })
            .expect("spawn small-stack thread")
            .join()
            .expect("deep VariableFrame chain must drop iteratively");
    }
}
#[cfg(all(test, feature = "std"))]
mod campaign_probe {
    use alloc::vec::Vec;
    use core::cell::RefCell;

    std::thread_local! {
        static ACTIVE: RefCell<Option<(&'static str, Vec<usize>)>> = const {
            RefCell::new(None)
        };
    }

    pub(super) fn record(label: &'static str, value: usize) {
        ACTIVE.with_borrow_mut(|active| {
            if let Some((selected, values)) = active
                && *selected == label
            {
                values.push(value);
            }
        });
    }

    #[cfg(feature = "readwrite-dom")]
    pub(super) fn measure<T>(
        label: &'static str,
        operation: impl FnOnce() -> T,
    ) -> (T, Vec<usize>) {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                ACTIVE.set(None);
            }
        }
        ACTIVE.set(Some((label, Vec::new())));
        let _reset = Reset;
        let result = operation();
        let (_, values) = ACTIVE.take().expect("active campaign probe");
        (result, values)
    }
}

#[cfg(all(test, feature = "std"))]
impl Context {
    pub(crate) fn record_campaign_work(label: &'static str, value: usize) {
        campaign_probe::record(label, value);
    }

    #[cfg(feature = "readwrite-dom")]
    pub(crate) fn measure_campaign_work<T>(
        label: &'static str,
        operation: impl FnOnce() -> T,
    ) -> (T, Vec<usize>) {
        campaign_probe::measure(label, operation)
    }
}
