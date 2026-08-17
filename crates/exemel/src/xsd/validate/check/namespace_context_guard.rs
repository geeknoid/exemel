use crate::xpath::SharedNamespaces;
use alloc::sync::Arc;
use core::cell::RefCell;

pub(super) struct NamespaceContextGuard<'a> {
    state: &'a RefCell<Option<SharedNamespaces>>,
    previous: Option<SharedNamespaces>,
}

impl<'a> NamespaceContextGuard<'a> {
    pub(super) fn new(
        state: &'a RefCell<Option<SharedNamespaces>>,
        namespaces: &SharedNamespaces,
    ) -> Self {
        Self {
            state,
            previous: state.replace(Some(Arc::clone(namespaces))),
        }
    }
}

impl Drop for NamespaceContextGuard<'_> {
    fn drop(&mut self) {
        self.state.replace(self.previous.take());
    }
}
