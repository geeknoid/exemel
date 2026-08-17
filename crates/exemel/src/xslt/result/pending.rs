//! A start tag awaiting `xsl:attribute` additions.

use alloc::boxed::Box;
use alloc::vec::Vec;
use compact_str::CompactString;

pub(super) type Attributes = Vec<(CompactString, CompactString, Option<Box<str>>)>;

#[derive(Default)]
pub(super) struct Pending {
    pub(super) name: CompactString,
    /// Attributes as `(rendered name, value, expanded-name key)`. The key is `Some("{uri}local")`
    /// for a namespaced attribute created by `xsl:attribute`, used to deduplicate attributes that
    /// share an expanded name but differ in prefix (§7.1.3). Otherwise, the key is `None`.
    pub(super) attrs: Attributes,
}
