use super::{ComplexType, ReferenceId, SimpleType};
#[cfg(test)]
use crate::local_name;
use alloc::boxed::Box;
use alloc::sync::Arc;
use compact_str::CompactString;

/// A reference to a type: a named type or an inline definition.
#[derive(Clone, Debug)]
pub(crate) enum TypeRef {
    /// A reference to a named type by its expanded name. `ns` is the reference's resolved namespace
    /// (the prefix bound in the schema document where the reference appears, or the in-scope default
    /// namespace for an unprefixed reference), so a same-local-name type in another namespace is
    /// never mis-resolved (XSD Structures §3.15.2 — components are identified by expanded name).
    Named {
        ns: Option<Arc<str>>,
        local: CompactString,
        linked: ReferenceId,
    },
    Inline(Box<TypeDef>),
}

impl TypeRef {
    /// A named reference carrying only a local name (no namespace) — for built-ins resolved by name
    /// and for hand-built test schemas. Any `prefix:` is stripped to the local part.
    #[cfg(test)]
    pub(in crate::xsd::validate) fn named_local(name: &str) -> Self {
        Self::Named {
            ns: None,
            local: CompactString::from(local_name(name)),
            linked: ReferenceId::default(),
        }
    }
}

/// A type definition.
#[derive(Clone, Debug)]
pub(crate) enum TypeDef {
    Simple(Arc<SimpleType>),
    Complex(Arc<ComplexType>),
}

#[cfg(test)]
mod tests {
    use super::TypeRef;

    /// A local-name reference carries no namespace at all, which is distinct from a reference to
    /// the absent (empty) namespace: the former falls back to the namespace-naive tables.
    #[test]
    fn named_local_strips_any_prefix_and_carries_no_namespace() {
        for (input, local) in [("xs:string", "string"), ("item", "item"), ("p:q:r", "q:r")] {
            assert!(
                matches!(TypeRef::named_local(input), TypeRef::Named { ns: None, local: got, .. } if got == local),
                "{input} must carry the unprefixed local name without a namespace"
            );
        }
    }
}
