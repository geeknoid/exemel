use crate::name::{ExpandedName, QName};
use crate::text::XmlText;

/// An attribute of [`StartElement`](super::XmlEvent::StartElement) with both forms of its name.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Attribute<'a> {
    /// The lexical name as written.
    pub name: QName,
    /// The resolved expanded name.
    pub expanded: ExpandedName,
    /// The attribute value after normalization and entity expansion.
    pub value: XmlText<'a>,
}
