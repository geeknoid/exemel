use alloc::sync::Arc;
use core::cell::{OnceCell, RefCell};

use super::super::built_in::BuiltIn;
use super::super::model::SimpleType;
use super::super::secure_collections::Set;

#[derive(Default)]
pub(super) struct ModelPool {
    strings: RefCell<Set<Arc<str>>>,
    default_string: OnceCell<Arc<SimpleType>>,
}

impl ModelPool {
    pub(super) fn string(&self, value: &str) -> Arc<str> {
        if let Some(shared) = self.strings.borrow().get(value) {
            return Arc::clone(shared);
        }
        let value: Arc<str> = Arc::from(value);
        self.strings.borrow_mut().insert(Arc::clone(&value));
        value
    }

    pub(super) fn namespace(&self, value: Option<&str>) -> Option<Arc<str>> {
        value.map(|value| self.string(value))
    }

    pub(super) fn default_string(&self) -> Arc<SimpleType> {
        Arc::clone(
            self.default_string
                .get_or_init(|| Arc::new(SimpleType::atomic(BuiltIn::String))),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_and_defaults_share_only_within_their_compilation_pool() {
        let value = "urn:namespace:long-enough-to-use-heap-storage";
        let pool = ModelPool::default();
        let first = pool.string(value);
        let second = pool.namespace(Some(value)).expect("present namespace");
        assert!(Arc::ptr_eq(&first, &second));
        assert!(pool.namespace(None).is_none());
        assert_eq!(pool.namespace(Some("")).as_deref(), Some(""));
        let default = pool.default_string();
        assert!(Arc::ptr_eq(&default, &pool.default_string()));
        assert!(matches!(
            default.variety,
            super::super::SimpleVariety::Atomic(BuiltIn::String)
        ));
        let other = ModelPool::default();
        assert_eq!(other.string(value).as_ref(), value);
        assert!(!Arc::ptr_eq(&first, &other.string(value)));
        assert!(!Arc::ptr_eq(&default, &other.default_string()));
    }
}
