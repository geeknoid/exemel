//! Integration tests for the `dsig` component.

#[path = "../c14n/support/collected.rs"]
mod c14n_collected;
#[path = "support/crypto.rs"]
mod dsig_crypto;
#[path = "support/real_crypto.rs"]
mod dsig_real_crypto;
#[path = "../dom/support/legacy_dom.rs"]
mod legacy_dom;
#[path = "../support/owned_events.rs"]
mod owned_events;
#[cfg(feature = "std")]
#[path = "../support/scratch_dir.rs"]
mod scratch_dir;
mod support;
#[path = "../dom/support/tiny_document.rs"]
mod tiny_document;

mod algorithms;
#[cfg(feature = "std")]
mod bytes;
#[expect(dead_code, reason = "the corpus runner has a separate test target")]
#[path = "conformance_merlin.rs"]
mod conformance_merlin_helpers;
mod crypto_requests;
mod differential;
mod event_limits;
mod events;
mod incremental_navigator;
mod insertion;
mod key_info;
mod loading;
mod manifest;
mod property;
#[cfg(feature = "std")]
mod readers;
mod references;
mod robustness;
mod security;
mod signature_result;
mod signing;
mod transform_budget;
mod transforms;
mod verification;
