//! Large XSLT regressions run by ordinary `cargo test`, not mutation testing.

#[cfg(feature = "c14n")]
#[path = "../c14n/support/collected.rs"]
mod c14n_collected;
#[path = "../dom/support/legacy_dom.rs"]
mod legacy_dom;
#[expect(
    dead_code,
    reason = "shared support also serves the normal test target"
)]
mod support;
#[path = "support/collected.rs"]
mod xslt_collected;

mod stress;
