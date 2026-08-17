use core::fmt;

use crate::NodeKind;
use alloc::format;
use core::error::Error;

/// The error for a node lookup or a tree edit that the document rejects.
///
/// Handle lookups, typed conversions, document-order checks, and edits return this error. It
/// converts into [`crate::Error`] with `?`. [`Self::CapacityExceeded`] becomes an error for
/// which `is_capacity_exceeded` returns `true`. All other variants become an error for which
/// `is_well_formedness` returns `true`. The converted error keeps the message of this error as
/// its context.
///
/// # Examples
///
/// ```
/// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # #[cfg(feature = "readwrite-dom")]
/// use exemel::dom::Document;
/// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
/// # use exemel::dom::ReadOnlyDocument as Document;
/// use exemel::dom::NodeAccessError;
/// use exemel::stream::adapters::StringEventReader;
///
/// let first = Document::parse(StringEventReader::from_str("<a/>"))?;
/// let second = Document::parse(StringEventReader::from_str("<b/>"))?;
/// let handle = first.document_element().ok_or("missing a")?.handle();
///
/// // A document rejects the handle of another document.
/// let error = second.resolve(handle).err().ok_or("expected an error")?;
/// assert_eq!(error, NodeAccessError::InvalidHandle);
///
/// // The error converts into `exemel::Error`.
/// let converted = exemel::Error::from(error);
/// assert!(converted.is_well_formedness());
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[non_exhaustive]
pub enum NodeAccessError {
    /// The operation needs more space than a document limit or the identity counter allows.
    ///
    /// For example, a document can hold at most `u32::MAX` nodes.
    CapacityExceeded {
        /// The name of the resource that is full.
        resource: &'static str,
    },
    /// The handle does not identify a node in this document.
    ///
    /// The handle is from another document, or its index is outside the document.
    InvalidHandle,
    /// The operation uses node references from two different documents.
    DifferentSource,
    /// The node lacks data that a typed reference needs, or the data is not valid.
    ///
    /// Native documents always supply this data. A custom [`NodeProvider`](super::NodeProvider)
    /// can fail to supply it.
    InvalidMetadata,
    /// The node is not of the kind that the operation needs.
    WrongKind {
        /// The kind that the operation needs.
        expected: NodeKind,
        /// The kind of the node.
        actual: NodeKind,
    },
    /// The node is an attribute, a namespace node, or a document node, so it cannot be a child.
    NotContentNode,
    /// The node cannot have children, because it is not a document or an element.
    NotContainer,
    /// The edit puts a node inside itself or inside one of its descendants.
    Cycle,
    /// The operation needs a node that has a parent.
    NoParent,
    /// The element already has another attribute with the same expanded name.
    ///
    /// The expanded name of an attribute is its namespace URI and its local name. The prefix
    /// is not part of it.
    DuplicateAttribute,
}

impl fmt::Display for NodeAccessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CapacityExceeded { resource } => write!(f, "{resource} capacity exceeded"),
            Self::InvalidHandle => f.write_str("node handle does not belong to this document"),
            Self::DifferentSource => f.write_str("node views belong to different sources"),
            Self::InvalidMetadata => f.write_str("node has missing or invalid required metadata"),
            Self::WrongKind { expected, actual } => {
                write!(f, "expected {expected:?} node, found {actual:?}")
            }
            Self::NotContentNode => f.write_str("node cannot be inserted in a child list"),
            Self::NotContainer => f.write_str("node cannot contain children"),
            Self::Cycle => f.write_str("tree edit would create a cycle"),
            Self::NoParent => f.write_str("node is not attached to a parent"),
            Self::DuplicateAttribute => {
                f.write_str("element already has an attribute with this expanded name")
            }
        }
    }
}

impl Error for NodeAccessError {}

impl NodeAccessError {
    /// Report a failed reservation of room for `resource` as [`Self::CapacityExceeded`].
    pub(crate) fn reserved<E>(
        reservation: Result<(), E>,
        resource: &'static str,
    ) -> Result<(), Self> {
        reservation.map_err(|_capacity| Self::CapacityExceeded { resource })
    }
}

impl From<NodeAccessError> for crate::Error {
    fn from(error: NodeAccessError) -> Self {
        let result = match error {
            NodeAccessError::CapacityExceeded { .. } => {
                Self::capacity_exceeded(crate::Position::START)
            }
            _ => Self::well_formedness(crate::Position::START),
        };
        result.with_context(format!("{error}"))
    }
}

#[cfg(test)]
mod tests {
    use super::NodeAccessError;
    use alloc::vec::Vec;

    #[test]
    fn reservations_report_failures_as_capacity_of_the_resource() {
        let mut bytes = Vec::<u8>::new();
        assert_eq!(
            NodeAccessError::reserved(bytes.try_reserve(usize::MAX), "test buffer"),
            Err(NodeAccessError::CapacityExceeded {
                resource: "test buffer"
            })
        );
        assert_eq!(bytes.capacity(), 0);
        assert_eq!(
            NodeAccessError::reserved(bytes.try_reserve(1), "test buffer"),
            Ok(())
        );
    }
}
