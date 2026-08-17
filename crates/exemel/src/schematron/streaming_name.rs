use crate::ExpandedName;

use super::streaming_atom::StreamingAtom;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) struct StreamingName {
    pub(super) namespace: Option<StreamingAtom>,
    pub(super) local: StreamingAtom,
}

impl StreamingName {
    pub(super) fn as_prepared(self) -> Option<ExpandedName> {
        let StreamingAtom::Schema(local) = self.local else {
            return None;
        };
        let namespace = match self.namespace {
            Some(StreamingAtom::Schema(namespace)) => Some(namespace),
            None => None,
            Some(StreamingAtom::Instance(_)) => return None,
        };
        Some(ExpandedName { namespace, local })
    }
}
