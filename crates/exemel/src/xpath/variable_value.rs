#[cfg(any(feature = "xslt", feature = "xsd"))]
use alloc::sync::Arc;

#[cfg(any(feature = "xslt", feature = "xsd"))]
use crate::SyncCell;

#[cfg(any(feature = "xslt", feature = "xsd"))]
use crate::dom::NodeHandle;

use super::Value;

/// The validation stamp of the source that a host binding last passed its handle check against.
#[cfg(any(feature = "xslt", feature = "xsd"))]
pub(super) type ValidatedSource = SyncCell<Option<NodeHandle>>;

#[derive(Debug)]
pub(super) enum VariableValue {
    Owned(Value),
    /// A host binding. It records where it last passed the handle check, so a later read through
    /// a source with the same validation stamp skips the check.
    #[cfg(any(feature = "xslt", feature = "xsd"))]
    Shared(Arc<Value>, ValidatedSource),
}

impl VariableValue {
    pub(super) fn as_value(&self) -> &Value {
        match self {
            Self::Owned(value) => value,
            #[cfg(any(feature = "xslt", feature = "xsd"))]
            Self::Shared(value, _) => value,
        }
    }

    #[cfg(any(feature = "xslt", feature = "xsd"))]
    pub(super) fn validated_source(&self) -> Option<&ValidatedSource> {
        match self {
            Self::Owned(_) => None,
            Self::Shared(_, source) => Some(source),
        }
    }
}
