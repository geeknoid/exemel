//! The per-kind payload of a document node.

#[cfg(feature = "readwrite-dom")]
use crate::{Atom, ExpandedName, NodeKind, QName};
use compact_str::CompactString;

#[cfg(feature = "readwrite-dom")]
use crate::dom::text_value::TextId;

/// The payload of a `<!DOCTYPE>` node, kept in a document side table rather than inline:
/// inlining it would enlarge *every* arena node, and owning it would give every node drop glue.
#[derive(Debug, Clone)]
pub(super) struct DoctypeData {
    pub(crate) name: CompactString,
    pub(crate) public_id: Option<CompactString>,
    pub(crate) system_id: Option<CompactString>,
}

/// The payload of a processing-instruction node, kept in a document side table for the same
/// reasons as [`DoctypeData`].
#[cfg(feature = "readwrite-dom")]
#[derive(Debug, Clone)]
pub(crate) struct PiData {
    pub(crate) target: CompactString,
    pub(crate) data: CompactString,
}

/// Index of a [`PiData`] in its document's side table.
#[cfg(feature = "readwrite-dom")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PiId(u32);

#[cfg(feature = "readwrite-dom")]
impl PiId {
    pub(crate) fn new(index: usize) -> Self {
        Self(u32::try_from(index).expect("processing instruction overflow"))
    }

    pub(crate) const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Index of a [`DoctypeData`] in its document's side table.
#[cfg(feature = "readwrite-dom")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DoctypeId(u32);

#[cfg(feature = "readwrite-dom")]
impl DoctypeId {
    pub(crate) fn new(index: usize) -> Self {
        Self(u32::try_from(index).expect("doctype overflow"))
    }

    pub(crate) const fn index(self) -> usize {
        self.0 as usize
    }
}

/// The per-kind payload of a node.
///
/// Every variant is plain data, so dropping a document's node arena needs no per-node work.
#[cfg(feature = "readwrite-dom")]
#[derive(Clone, Copy, Debug)]
pub(crate) enum NodeData {
    Document,
    Element {
        name: QName,
        expanded: ExpandedName,
    },
    Attribute {
        name: QName,
        expanded: ExpandedName,
        value: TextId,
    },
    Text(TextId),
    CData(TextId),
    Comment(TextId),
    Pi(PiId),
    Doctype(DoctypeId),
    Namespace {
        prefix: Option<Atom>,
        uri: Atom,
    },
}

#[cfg(feature = "readwrite-dom")]
impl NodeData {
    /// Whether a node of this kind is owned by an element rather than being a child of it —
    /// true for attribute and namespace nodes, which therefore have no siblings.
    pub(super) const fn is_owned_by_element(&self) -> bool {
        matches!(self, Self::Attribute { .. } | Self::Namespace { .. })
    }

    pub(crate) fn kind(&self) -> NodeKind {
        match self {
            Self::Document => NodeKind::Document,
            Self::Element { .. } => NodeKind::Element,
            Self::Attribute { .. } => NodeKind::Attribute,
            Self::Text(_) => NodeKind::Text,
            Self::CData(_) => NodeKind::CData,
            Self::Comment(_) => NodeKind::Comment,
            Self::Pi(_) => NodeKind::ProcessingInstruction,
            Self::Doctype(_) => NodeKind::DocumentType,
            Self::Namespace { .. } => NodeKind::Namespace,
        }
    }

    /// The stored text of an attribute, text, CDATA, or comment node.
    pub(super) const fn text_id(&self) -> Option<TextId> {
        match self {
            Self::Attribute { value, .. }
            | Self::Text(value)
            | Self::CData(value)
            | Self::Comment(value) => Some(*value),
            _ => None,
        }
    }
}
