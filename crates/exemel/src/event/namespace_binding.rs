use crate::interner::Atom;

/// A namespace declaration or undeclaration on a [`StartElement`](super::XmlEvent::StartElement).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct NamespaceBinding {
    /// The prefix, or `None` for the default namespace declaration.
    pub prefix: Option<Atom>,
    /// The namespace URI atom. The empty atom removes a namespace binding.
    pub uri: Atom,
}
