use crate::interner::Atom;

/// An in-scope namespace binding declared on an element.
///
/// See the [`XmlEvent::StartElement`](crate::model::XmlEvent::StartElement)
/// [example](crate::model::XmlEvent) for a prefixed binding.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct NamespaceBinding {
    /// The prefix, or `None` for the default namespace declaration.
    pub prefix: Option<Atom>,
    /// The namespace URI atom. The empty atom removes a namespace binding.
    pub uri: Atom,
}
