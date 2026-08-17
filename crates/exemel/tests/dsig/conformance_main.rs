//! External corpus conformance tests for the `dsig` component.

#[path = "support/crypto.rs"]
mod dsig_crypto;
#[path = "support/real_crypto.rs"]
mod dsig_real_crypto;
#[path = "../dom/support/legacy_dom.rs"]
mod legacy_dom;

#[path = "conformance_merlin.rs"]
mod conformance_merlin_helpers;

mod conformance_merlin {
    #[test]
    fn merlin_dsig_conformance() {
        super::conformance_merlin_helpers::merlin_dsig_conformance();
    }
}
