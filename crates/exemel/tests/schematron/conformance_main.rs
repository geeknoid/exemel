//! External corpus conformance tests for the `schematron` component.

#[path = "../dom/support/legacy_dom.rs"]
mod legacy_dom;
#[path = "support/collected.rs"]
mod schematron_collected;
#[expect(
    dead_code,
    reason = "shared support also serves the normal test target"
)]
mod support;

mod conformance_schxslt;
