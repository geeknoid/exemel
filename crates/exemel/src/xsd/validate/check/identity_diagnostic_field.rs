use super::super::model::EnumerationValue;
use crate::dom::{Navigator, NodeHandle, NodeRef};
use alloc::string::{String, ToString};

pub(super) enum IdentityDiagnosticField {
    Node(NodeHandle),
    Default(EnumerationValue),
}

impl IdentityDiagnosticField {
    pub(super) fn text(&self, document: &(impl Navigator + ?Sized)) -> String {
        match self {
            Self::Node(node) => NodeRef::new(document, *node).string_value().into_owned(),
            Self::Default(value) => value.to_string(),
        }
    }
}
