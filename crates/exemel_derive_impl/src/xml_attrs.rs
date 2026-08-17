//! Derive helper type `XmlAttrs`.

use syn::Path;

#[derive(Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "attribute parsing naturally stores several independent flags"
)]
pub(super) struct XmlAttrs {
    pub(super) attribute: bool,
    pub(super) text: bool,
    pub(super) rename: Option<String>,
    pub(super) namespace: Option<String>,
    pub(super) prefix: Option<String>,
    pub(super) nested: bool,
    pub(super) scalar: bool,
    #[expect(
        clippy::option_option,
        reason = "absent, Default, or named default function"
    )]
    pub(super) default: Option<Option<Path>>,
    pub(super) skip_read: bool,
    pub(super) skip_write: bool,
    pub(super) skip_if: Option<Path>,
    pub(super) read_name: Option<String>,
    pub(super) write_name: Option<String>,
    pub(super) aliases: Vec<String>,
    pub(super) read_with: Option<Path>,
    pub(super) write_with: Option<Path>,
    pub(super) adapter: Option<Path>,
    pub(super) non_replayable: bool,
    pub(super) borrow: bool,
    pub(super) getter: Option<Path>,
    pub(super) flatten: bool,
    pub(super) catch_all: Option<String>,
}
