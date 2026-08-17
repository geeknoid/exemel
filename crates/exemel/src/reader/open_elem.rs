//! Reader type `OpenElem`.

use crate::reader::end_tag_key::EndTagKey;
use crate::reader::xml_space::XmlSpace;
use crate::{ExpandedName, QName};

#[derive(Clone, Debug)]
pub(super) struct OpenElem {
    pub(super) name: QName,
    pub(super) expanded: ExpandedName,
    pub(super) ns_count: usize,
    pub(super) xml_space: XmlSpace,
    pub(super) end_key: EndTagKey,
}
