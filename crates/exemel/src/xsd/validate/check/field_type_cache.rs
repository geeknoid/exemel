use super::helpers::ResolvedType;
use crate::ExpandedName;
use crate::dom::NodeHandle;
use crate::xsd::validate::model::{ComplexType, SimpleType};
use alloc::sync::Arc;
use smallvec::SmallVec;

/// The field types that one identity-constraint scope resolved last, kept so that targets which
/// share them resolve them only once.
///
/// Every entry is the result of a pure function of the document and the schema, so an entry
/// changes only how much work repeats.
pub(super) struct FieldTypeCache {
    /// The last owner element of an attribute field, and its type.
    pub(super) owner: Option<(NodeHandle, Option<ResolvedType>)>,
    /// The parent and name of the last owner without `xsi:type` outside a lax subtree, and its
    /// type. The type of such an element depends only on its parent and its name.
    pub(super) sibling: Option<(NodeHandle, ExpandedName, Option<ResolvedType>)>,
    /// For each field, the owner type and the name of the attribute that it selected last, and
    /// the attribute's simple type.
    pub(super) attributes: SmallVec<[Option<AttributeEntry>; 4]>,
    /// For each field, the grandparent, the parent name, and the name of the element without
    /// `xsi:type` that it selected last, and the element's type. Outside lax subtrees, the type of
    /// such an element depends only on these three values.
    pub(super) elements: SmallVec<[Option<ElementEntry>; 4]>,
}

/// The owner type and the name of an attribute, and the attribute's simple type.
type AttributeEntry = (Arc<ComplexType>, ExpandedName, Option<Arc<SimpleType>>);

/// The grandparent, the parent name, and the name of an element.
pub(super) type ElementKey = (NodeHandle, ExpandedName, ExpandedName);

/// The key of an element, and the element's type.
type ElementEntry = (ElementKey, Option<ResolvedType>);

impl FieldTypeCache {
    pub(super) fn new(fields: usize) -> Self {
        Self {
            owner: None,
            sibling: None,
            attributes: SmallVec::from_elem(
                None,
                // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Only field indices below the declared field count are read or written; one extra empty cache slot is never observed and adds only one bounded entry.")]
                fields,
            ),
            elements: SmallVec::from_elem(
                None,
                // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Only field indices below the declared field count are read or written; one extra empty cache slot is never observed and adds only one bounded entry.")]
                fields,
            ),
        }
    }
}
