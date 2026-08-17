use core::sync::atomic::{AtomicUsize, Ordering};

/// Bound only during compilation. Clones retain the schema-local identity.
#[derive(Debug, Default)]
pub(crate) struct ReferenceId(AtomicUsize);

impl ReferenceId {
    pub(in crate::xsd::validate) fn get(&self) -> Option<usize> {
        self.0.load(Ordering::Relaxed).checked_sub(1)
    }

    pub(in crate::xsd::validate) fn bind(&self, index: usize) {
        debug_assert!(self.get().is_none(), "a reference binds only once");
        self.0.store(index + 1, Ordering::Relaxed);
    }
}

impl Clone for ReferenceId {
    fn clone(&self) -> Self {
        Self(AtomicUsize::new(self.0.load(Ordering::Relaxed)))
    }
}
