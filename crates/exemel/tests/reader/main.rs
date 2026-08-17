//! Integration tests for the `reader` component.

#[cfg(feature = "std")]
#[path = "../support/io_failure.rs"]
mod io_failure;
#[cfg(feature = "std")]
#[path = "../support/io_input.rs"]
mod io_input;
#[path = "../support/owned_events.rs"]
mod owned_events;
#[path = "support/resource_reader.rs"]
mod resource_reader;
#[cfg(feature = "std")]
#[path = "../support/scratch_dir.rs"]
mod scratch_dir;
mod support;
#[path = "../support/work_budget.rs"]
mod work_budget;

mod attributes;
mod byte_reader;
mod characters;
mod coalescing;
mod declaration_metadata;
mod diagnostics;
mod differential;
mod differential_libxml2;
mod dtd;
mod entities;
mod event_reader;
#[path = "../../build.rs"]
mod hash_target_policy;
#[cfg(feature = "std")]
mod io_event_reader;
mod mutation_campaign;
mod namespaces;
mod normalization;
mod options;
mod recovery;
mod resource_requests;
mod robustness;
mod security;
mod string_event_reader;
mod validation;
mod well_formedness;
mod xml_event;
