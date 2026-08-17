//! Namespace-qualified names: [`QName`] (lexical) and [`ExpandedName`] (semantic).

mod expanded_name;
mod qname;
mod qualified_name;

#[doc(inline)]
pub(crate) use expanded_name::ExpandedName;
#[doc(inline)]
pub(crate) use qname::QName;
#[cfg(any(feature = "xpath", feature = "xsd"))]
pub(crate) use qualified_name::local_name;
pub(crate) use qualified_name::split_qname;
pub(crate) use qualified_name::split_qname_validated;
