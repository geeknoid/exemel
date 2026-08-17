use alloc::boxed::Box;
use alloc::vec::Vec;
use compact_str::CompactString;

/// The kind of an identity constraint.
#[derive(Clone, Debug)]
pub(crate) enum ConstraintKind {
    Unique,
    Key,
    /// A `keyref` referring to the `key`/`unique` constraint with this expanded name.
    KeyRef(CompactString),
}

/// An `xs:unique` / `xs:key` / `xs:keyref` identity constraint.
#[derive(Clone, Debug)]
pub(crate) struct IdentityConstraint {
    pub(crate) kind: ConstraintKind,
    pub(crate) name: CompactString,
    /// The expanded name (namespace and `name`), which a keyref's `refer` matches.
    pub(in crate::xsd::validate) key: CompactString,
    pub(crate) selector: Box<str>,
    pub(crate) fields: Vec<Box<str>>,
    /// Prefix→URI namespace bindings in scope at the `xs:selector` element, so the selector `XPath`
    /// resolves prefixed name tests against the schema (not the instance).
    pub(in crate::xsd::validate) selector_namespaces: crate::xpath::SharedNamespaces,
    /// The bindings in scope at each `xs:field` element, parallel to `fields`. Equal scopes share
    /// the selector's map.
    pub(in crate::xsd::validate) field_namespaces: Vec<crate::xpath::SharedNamespaces>,
    /// XSD 1.1 `xpathDefaultNamespace` for the selector: the namespace of unprefixed *element*
    /// name tests in `selector` (`None` = no namespace, the `XPath` 1.0 default).
    pub(in crate::xsd::validate) selector_default_ns: Option<CompactString>,
    /// `xpathDefaultNamespace` for each field, parallel to `fields`.
    pub(in crate::xsd::validate) field_default_ns: Vec<Option<CompactString>>,
}
