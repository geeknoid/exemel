//! Derive helper type `ContainerAttrs`.

use syn::Path;
use syn::Type;
use syn::WherePredicate;

#[derive(Default)]
#[expect(clippy::struct_excessive_bools, reason = "independent derive switches")]
pub(super) struct ContainerAttrs {
    pub(super) deny_unknown: bool,
    pub(super) transparent: bool,
    pub(super) rename: Option<String>,
    pub(super) namespace: Option<String>,
    pub(super) prefix: Option<String>,
    pub(super) crate_path: Option<Path>,
    #[expect(
        clippy::option_option,
        reason = "absent, Default, or named default function"
    )]
    pub(super) default: Option<Option<Path>>,
    pub(super) rename_all: Option<String>,
    pub(super) read_bound: Option<Vec<WherePredicate>>,
    pub(super) write_bound: Option<Vec<WherePredicate>>,
    pub(super) read_name: Option<String>,
    pub(super) write_name: Option<String>,
    pub(super) tag: Option<String>,
    pub(super) content: Option<String>,
    pub(super) child_tag: bool,
    pub(super) late_tag: bool,
    pub(super) untagged: bool,
    pub(super) from: Option<Type>,
    pub(super) try_from: Option<Type>,
    pub(super) into: Option<Type>,
    pub(super) remote: Option<Type>,
}
