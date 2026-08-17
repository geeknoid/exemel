use super::{Assertion, AttributeDecl, Content, Wildcard};
use alloc::vec::Vec;
use compact_str::CompactString;

/// A complex type: attributes plus a content model.
#[derive(Clone, Debug)]
pub(crate) struct ComplexType {
    pub(crate) attributes: Vec<AttributeDecl>,
    pub(crate) attribute_wildcard: Option<Wildcard>,
    pub(crate) content: Content,
    pub(crate) mixed: bool,
    pub(crate) is_abstract: bool,
    /// How this type is derived from its base (`extension`/`restriction`), and the base's name.
    pub(crate) derivation: Option<Derivation>,
    /// Derivation methods this type blocks from further use (`final`).
    pub(crate) final_: DerivationSet,
    /// Derivation methods this type prohibits as substitutions (`block`); contributes to the
    /// blocking set for an `xsi:type` substitution (XSD cvc-elt {prohibited substitutions}).
    pub(in crate::xsd::validate) block: DerivationSet,
    /// XSD 1.1 assertions evaluated with the instance element as `XPath` context node.
    pub(in crate::xsd::validate) assertions: Vec<Assertion>,
    /// XSD 1.1 open content wildcard, when present.
    pub(in crate::xsd::validate) open_content: Option<OpenContent>,
}

/// XSD 1.1 open content mode.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::xsd::validate) enum OpenContentMode {
    Interleave,
    Suffix,
}

/// XSD 1.1 open content.
#[derive(Clone, Debug)]
pub(in crate::xsd::validate) struct OpenContent {
    pub(in crate::xsd::validate) mode: OpenContentMode,
    pub(in crate::xsd::validate) wildcard: Wildcard,
}

/// A derivation method.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum DerivationMethod {
    Extension,
    Restriction,
}

/// How a type is derived from a base type.
#[derive(Clone, Debug)]
pub(crate) struct Derivation {
    pub(crate) method: DerivationMethod,
    /// Expanded reference key in a compiled schema.
    pub(crate) base: CompactString,
}

/// A set of derivation methods (used for `block`/`final`).
#[derive(Clone, Copy, Default, Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent derivation-method flags plus the `#all` marker, not a state machine"
)]
pub(crate) struct DerivationSet {
    pub(crate) extension: bool,
    pub(crate) restriction: bool,
    pub(crate) substitution: bool,
    /// Set only for the literal `#all`, which blocks *every* derivation method (including any not in
    /// the explicit set) and so is strictly greater than `extension restriction substitution` — a
    /// distinction the three bools above cannot express (XSTS `Particles_w3c/particlesIg004`).
    pub(in crate::xsd::validate) all: bool,
}

impl DerivationSet {
    pub(in crate::xsd::validate) fn blocks(self, method: DerivationMethod) -> bool {
        match method {
            DerivationMethod::Extension => self.extension,
            DerivationMethod::Restriction => self.restriction,
        }
    }
}
