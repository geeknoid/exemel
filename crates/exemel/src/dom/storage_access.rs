/// A crate-issued capability for position-based dispatch.
#[derive(Clone, Copy, Debug)]
pub(super) struct StorageAccess {
    _private: (),
}

pub(super) const ACCESS: StorageAccess = StorageAccess { _private: () };
