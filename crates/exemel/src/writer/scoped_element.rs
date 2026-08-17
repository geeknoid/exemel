use crate::model::XmlName;

#[derive(Debug)]
pub(crate) struct ScopedElement<'n> {
    pub(super) name: XmlName<'n>,
    pub(super) depth: usize,
    pub(super) namespace_mark: usize,
    pub(super) owner: usize,
}
