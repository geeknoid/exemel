//! Integration tests for the `schematron` component.

#[cfg(feature = "std")]
#[path = "../support/output_chunks.rs"]
mod batch_output;
#[path = "../support/format_failure.rs"]
mod format_failure;
#[cfg(feature = "std")]
#[path = "../support/io_input.rs"]
mod io_input;
#[path = "../dom/support/legacy_dom.rs"]
mod legacy_dom;
#[path = "../support/owned_events.rs"]
mod owned_events;
#[path = "support/collected.rs"]
mod schematron_collected;
#[cfg(feature = "std")]
#[path = "../support/scratch_dir.rs"]
mod scratch_dir;
mod support;
#[path = "../dom/support/tiny_document.rs"]
mod tiny_document;
#[path = "../support/work_budget.rs"]
mod work_budget;

#[cfg(feature = "std")]
mod caller_fed_inputs;
mod compilation_errors;
mod concurrency;
#[cfg(feature = "std")]
mod event_batches;
mod event_streaming;
mod includes;
#[cfg(feature = "std")]
mod io_loading;
mod iterator_api;
mod loading;
mod messages;
mod namespaces;
mod options;
mod patterns;
mod phases;
mod property;
mod report;
mod robustness;
mod rules;
mod schema_compilation_inputs;
mod security;
#[cfg(feature = "std")]
mod streaming;
mod svrl;
mod svrl_serializer;
mod validation_errors;
mod validation_inputs;
mod variables;
