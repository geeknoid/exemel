use super::element_name::ElementName;

#[derive(Clone, Debug)]
pub(super) struct CachedElementName {
    pub(super) stored: ElementName,
    pub(super) open: usize,
    pub(super) public_hash: u64,
}
