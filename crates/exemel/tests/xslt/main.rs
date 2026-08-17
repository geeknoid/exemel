//! Integration tests for the `xslt` component.

#[cfg(feature = "std")]
#[path = "../support/output_chunks.rs"]
mod batch_output;
#[cfg(feature = "c14n")]
#[path = "../c14n/support/collected.rs"]
mod c14n_collected;
#[path = "../support/format_failure.rs"]
mod format_failure;
#[cfg(feature = "std")]
#[path = "../support/io_input.rs"]
mod io_input;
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
#[path = "../support/work_budget.rs"]
mod work_budget;
#[path = "../support/xml_infoset.rs"]
mod xml_infoset;
#[path = "support/collected.rs"]
mod xslt_collected;

mod attribute_sets;
mod conformance;
#[cfg(all(feature = "c14n", feature = "std"))]
#[expect(dead_code, reason = "the corpus runner has a separate test target")]
#[path = "conformance_oasis.rs"]
mod conformance_oasis_helpers;
mod constructor_inputs;
mod control_flow;
mod copying;
mod doc_transformer;
mod document_function;
mod document_requests;
#[cfg(all(feature = "std", feature = "readonly-dom"))]
mod entity_origins;
#[cfg(feature = "std")]
mod event_batches;
mod event_streaming;
mod exslt;
mod extension_elements;
mod extension_functions;
mod external_resolver;
mod functions;
mod html_output;
mod imports;
#[cfg(feature = "std")]
mod io_loading;
mod keys;
mod late_campaign;
mod loading;
mod messages;
mod mixed_source_views;
mod namespaces;
mod number_formatting;
mod numbering;
mod output;
#[cfg(feature = "std")]
mod output_memory;
mod patterns;
mod property;
#[cfg(feature = "readonly-dom")]
mod read_only;
mod resource_origins;
mod result_construction;
mod result_tree_fragments;
mod robustness;
mod security;
mod sorting;
mod static_errors;
#[cfg(feature = "std")]
mod streaming;
mod stylesheet_compilation;
mod stylesheet_structure;
mod templates;
mod value_traits;
mod variables;
mod whitespace;
