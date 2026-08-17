use crate::{ExpandedName, QName};
use alloc::sync::Arc;
use compact_str::CompactString;

/// An inheritable attribute that an ancestor's attribute use supplies by its default or fixed
/// value, with no attribute node in the instance (XSD 1.1 §3.3.5.6).
pub(super) struct InheritedDefault {
    /// The instance position of the element that the value is defaulted on.
    pub(super) owner: usize,
    pub(super) namespace: Option<Arc<str>>,
    pub(super) local: CompactString,
    /// The name, in atoms of the names that hold the added nodes.
    pub(super) name: ExpandedName,
    pub(super) qname: QName,
    pub(super) value: CompactString,
}
