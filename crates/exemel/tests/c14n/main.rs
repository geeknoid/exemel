//! Integration tests for the `c14n` component.

#[cfg(feature = "std")]
#[path = "../support/output_chunks.rs"]
mod batch_output;
#[path = "support/collected.rs"]
mod c14n_collected;
#[cfg(feature = "std")]
#[path = "../support/io_failure.rs"]
mod io_failure;
#[cfg(feature = "std")]
#[path = "../support/io_input.rs"]
mod io_input;
#[path = "../dom/support/legacy_dom.rs"]
mod legacy_dom;
#[path = "../support/owned_events.rs"]
mod owned_events;
#[path = "../support/scratch_dir.rs"]
mod scratch_dir;
mod support;
#[path = "../dom/support/tiny_document.rs"]
mod tiny_document;

mod canonicalization_chunks;
mod canonicalization_engine;
mod conformance;
#[cfg(feature = "xpath")]
#[expect(dead_code, reason = "the corpus runner has a separate test target")]
#[path = "conformance_libxml2.rs"]
mod conformance_libxml2_helpers;
#[cfg(feature = "readonly-dom")]
mod differential;
#[cfg(all(feature = "std", feature = "readonly-dom"))]
mod event_batches;
mod events;
mod loading;
mod namespaces;
mod property;
mod resumable;
mod robustness;
mod serialization;
mod subset;
#[cfg(feature = "std")]
mod subset_writer;
#[cfg(feature = "std")]
mod to_writer;
mod xml_attrs;
