//! External corpus conformance tests for the `xslt` component.

#[cfg(feature = "c14n")]
#[path = "../c14n/support/collected.rs"]
mod c14n_collected;
#[path = "../dom/support/legacy_dom.rs"]
mod legacy_dom;
#[cfg(feature = "std")]
#[path = "../support/scratch_dir.rs"]
mod scratch_dir;
#[expect(
    dead_code,
    reason = "shared support also serves the normal test target"
)]
mod support;
#[path = "support/collected.rs"]
mod xslt_collected;

#[cfg(all(feature = "c14n", feature = "std"))]
#[path = "conformance_oasis.rs"]
mod conformance_oasis_helpers;

#[cfg(all(feature = "c14n", feature = "std"))]
mod conformance_oasis {
    #[test]
    fn oasis_xslt_conformance() {
        super::conformance_oasis_helpers::oasis_xslt_conformance();
    }
}
