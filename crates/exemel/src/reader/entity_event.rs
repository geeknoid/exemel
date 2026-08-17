use alloc::sync::Arc;

use crate::XmlEvent;

#[derive(Debug)]
pub(super) struct EntityEvent {
    pub(super) event: XmlEvent<'static>,
    pub(super) base_uri: Option<Arc<str>>,
}

impl From<XmlEvent<'static>> for EntityEvent {
    fn from(event: XmlEvent<'static>) -> Self {
        Self {
            event,
            base_uri: None,
        }
    }
}
