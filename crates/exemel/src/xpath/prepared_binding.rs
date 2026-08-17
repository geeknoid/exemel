use super::{BoundXPath, FunctionRegistry, XPath};
use alloc::sync::Arc;

/// Linked syntax for a fixed declaration order, independent of application state.
#[derive(Debug)]
pub(crate) struct PreparedBinding {
    pub(super) xpath: Arc<XPath>,
    pub(super) contains_call: bool,
}

impl PreparedBinding {
    pub(crate) fn bind<S: ?Sized>(&self, registry: &Arc<FunctionRegistry<S>>) -> BoundXPath<S> {
        BoundXPath {
            xpath: Arc::clone(&self.xpath),
            registry: Arc::clone(registry),
            contains_call: self.contains_call,
        }
    }
}
