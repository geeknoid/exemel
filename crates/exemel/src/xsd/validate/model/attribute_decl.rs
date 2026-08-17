use super::{EnumerationValue, SimpleRef};
use alloc::sync::Arc;
use compact_str::CompactString;

/// An attribute declaration on a complex type.
#[derive(Clone, Debug)]
pub(crate) struct AttributeDecl {
    pub(crate) name: CompactString,
    pub(in crate::xsd::validate) namespace: Option<Arc<str>>,
    pub(crate) simple: SimpleRef,
    pub(in crate::xsd::validate) simple_namespace: Option<Arc<str>>,
    pub(crate) required: bool,
    pub(in crate::xsd::validate) prohibited: bool,
    pub(in crate::xsd::validate) fixed: Option<EnumerationValue>,
    pub(in crate::xsd::validate) default: Option<EnumerationValue>,
    /// XSD 1.1 `inheritable="true"`: this attribute is visible to `xs:assert` / conditional type
    /// assignment `XPath` expressions on descendant elements (attribute inheritance, §3.4.4.4).
    pub(in crate::xsd::validate) inheritable: bool,
}
