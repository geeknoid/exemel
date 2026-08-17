use super::{DerivationSet, EnumerationValue, IdentityConstraint, TypeRef};
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use compact_str::CompactString;

/// An element declaration.
#[derive(Clone, Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent element-declaration properties, not a state machine"
)]
pub(crate) struct ElementDecl {
    pub(crate) name: CompactString,
    pub(in crate::xsd::validate) namespace: Option<Arc<str>>,
    pub(crate) type_ref: TypeRef,
    /// Whether the declaration has no explicit `type` and no inline type — so its type is the
    /// ur-type `anyType` (stored as a stand-in simple type in `type_ref`, but recorded here so
    /// restriction checks can tell it apart from an explicit type).
    pub(in crate::xsd::validate) implicit_any_type: bool,
    pub(crate) nillable: bool,
    pub(crate) is_abstract: bool,
    pub(in crate::xsd::validate) fixed: Option<EnumerationValue>,
    /// The element's `default` value, if any (mutually exclusive with `fixed`). An empty element
    /// with a value constraint takes that value, so it is valid even if the empty string is not.
    pub(in crate::xsd::validate) default: Option<EnumerationValue>,
    /// Resolved expanded `(namespace, local)` keys of the head element(s) this declaration
    /// substitutes for (`substitutionGroup`), each resolved in the declaring document's scope.
    pub(crate) substitution_group: Vec<(Option<Arc<str>>, CompactString)>,
    /// Derivation/substitution methods blocked at this element (`block`).
    pub(crate) block: DerivationSet,
    /// `xs:unique` / `xs:key` / `xs:keyref` identity constraints declared on this element.
    pub(crate) constraints: Vec<IdentityConstraint>,
    /// XSD 1.1 conditional type alternatives, in declaration order.
    pub(in crate::xsd::validate) alternatives: Vec<TypeAlternative>,
    /// Whether this element particle is an `<xs:element ref="…">` to a global element (so its
    /// substitution group applies), as opposed to a local declaration that merely shares a name
    /// with a substitution-group head (XSTS `Element_w3c/elemZ021b`, `elemZ023`).
    pub(in crate::xsd::validate) reference: bool,
    /// A stand-in for an `<xs:element ref="self"/>` that closes a type-definition cycle at schema
    /// compile time (see `recursive_element_placeholder`): its inlined type is a lenient `anyType`,
    /// but at validation time the checker re-resolves it against the fully-compiled *global* element
    /// of the same name, so a recursively-defined content model is validated to the instance's
    /// actual depth rather than only one level deep.
    pub(in crate::xsd::validate) recursive: bool,
}

/// XSD 1.1 conditional type assignment alternative.
#[derive(Clone, Debug)]
pub(in crate::xsd::validate) struct TypeAlternative {
    pub(in crate::xsd::validate) test: Option<Box<str>>,
    /// The type this alternative selects — a named type (`type="…"`) or an inline
    /// `<xs:complexType>`/`<xs:simpleType>` child of the `<xs:alternative>` (XSTS CTA/cta0010).
    pub(in crate::xsd::validate) type_ref: TypeRef,
    /// Namespace bindings in scope where the `<alternative>` was declared, and the resolved
    /// `xpathDefaultNamespace`, so its `test` `XPath` resolves prefixed/unprefixed names correctly.
    pub(in crate::xsd::validate) namespaces: crate::xpath::SharedNamespaces,
    pub(in crate::xsd::validate) default_ns: Option<CompactString>,
}
