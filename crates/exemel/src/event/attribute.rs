use crate::name::{ExpandedName, QName};
use crate::text::XmlText;

/// A single attribute on a start element.
///
/// See the [`XmlEvent::StartElement`](crate::model::XmlEvent::StartElement)
/// [example](crate::model::XmlEvent) for its lexical and expanded names.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Attribute<'a> {
    /// The lexical name as written.
    pub name: QName,
    /// The resolved expanded name.
    pub expanded: ExpandedName,
    /// The attribute value after normalization and entity expansion.
    pub value: XmlText<'a>,
}
