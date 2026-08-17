/// The kind of a node in an XML document tree.
///
/// The document models, `XPath`, XSLT, and Schematron use this value to describe a node. Text and
/// CDATA are separate kinds, but both carry character data, so [`Self::is_character_data`] is
/// true for both.
///
/// ```
/// use exemel::model::NodeKind;
///
/// assert!(NodeKind::Text.is_character_data());
/// assert!(NodeKind::CData.is_character_data());
/// assert!(!NodeKind::Comment.is_character_data());
/// assert_ne!(NodeKind::Element, NodeKind::Attribute);
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum NodeKind {
    /// The document node, which holds the root element and the nodes around it.
    Document,
    /// An element.
    Element,
    /// An attribute.
    Attribute,
    /// Character data.
    Text,
    /// A CDATA section, which is character data in a separate written form.
    CData,
    /// A comment.
    Comment,
    /// A processing instruction.
    ProcessingInstruction,
    /// A `<!DOCTYPE>` declaration.
    DocumentType,
    /// A namespace binding that is in scope, as a node for the `XPath` namespace axis.
    Namespace,
}

impl NodeKind {
    /// Returns whether nodes of this kind carry character data as their value.
    #[must_use]
    pub const fn is_character_data(self) -> bool {
        matches!(self, Self::Text | Self::CData)
    }
}
