//! An in-scope namespace binding tracked during serialization.

use compact_str::CompactString;

/// A prefix-to-URI binding recorded for the current element scope. `CompactString` keeps short
/// prefixes (and short URIs) inline, avoiding a heap allocation per binding in the common case.
#[derive(Clone, Debug)]
pub(super) struct NamespaceBinding {
    pub(super) prefix: Option<CompactString>,
    pub(super) uri: CompactString,
}
