use crate::event::{Attribute, Declaration, DoctypeInfo, NamespaceBinding};
use crate::name::{ExpandedName, QName};
use crate::text::XmlText;
use alloc::vec::Vec;

/// A streaming XML event.
///
/// For the synchronous in-memory reader, borrowed payloads point into the input
/// buffer and remain valid for its lifetime `'a`. You can keep events for that lifetime.
///
/// A lexical name preserves the prefix written in XML.
/// An expanded name pairs the namespace URI with the local name.
/// A reader's `StartElement` event carries both forms.
/// Use the expanded name for comparisons that account for namespaces.
/// Keep the producing reader's interner with saved events, even when their text is owned.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum XmlEvent<'a> {
    /// Start of the document, carrying the optional XML declaration.
    StartDocument {
        /// The XML declaration, if present.
        declaration: Option<Declaration>,
    },
    /// A start tag.
    StartElement {
        /// The lexical name.
        name: QName,
        /// The resolved expanded name.
        expanded: ExpandedName,
        /// The attributes, in document order.
        attributes: Vec<Attribute<'a>>,
        /// The namespace bindings declared on this element.
        namespaces: Vec<NamespaceBinding>,
        /// Whether the reader reports an empty-element tag (`<a/>`). A tree reader infers
        /// this from the absence of children, not the original spelling.
        empty: bool,
    },
    /// An end tag. Readers also produce this event for empty-element tags.
    EndElement {
        /// The lexical name.
        name: QName,
        /// The resolved expanded name.
        expanded: ExpandedName,
    },
    /// Character data.
    Text(XmlText<'a>),
    /// An entity reference that the reader did not expand.
    /// Contains the entity name without `&` and `;`.
    /// Readers only produce this event when `entity_references_as_events` is set.
    EntityReference(XmlText<'a>),
    /// A CDATA section's character data.
    CData(XmlText<'a>),
    /// A comment's text.
    Comment(XmlText<'a>),
    /// A processing instruction.
    ProcessingInstruction {
        /// The processing instruction's target.
        target: XmlText<'a>,
        /// The processing instruction's data, which can be empty.
        data: XmlText<'a>,
    },
    /// A `<!DOCTYPE>` header.
    Doctype(DoctypeInfo<'a>),
    /// End of the document.
    EndDocument,
}
