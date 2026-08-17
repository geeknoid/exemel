//! External corpus conformance tests for the `c14n` component.

#[path = "support/collected.rs"]
mod c14n_collected;
#[path = "../dom/support/legacy_dom.rs"]
mod legacy_dom;
#[path = "../support/scratch_dir.rs"]
mod scratch_dir;

#[cfg(feature = "xpath")]
#[path = "conformance_libxml2.rs"]
mod conformance_libxml2_helpers;

#[cfg(feature = "xpath")]
mod conformance_libxml2 {
    #[test]
    fn libxml2_c14n_conformance() {
        super::conformance_libxml2_helpers::libxml2_c14n_conformance();
    }
}
