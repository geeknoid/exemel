//! Integration tests for the `xsd` component.

#[path = "../support/format_failure.rs"]
mod format_failure;
#[cfg(feature = "std")]
#[path = "../support/io_input.rs"]
mod io_input;
#[path = "../dom/support/legacy_dom.rs"]
mod legacy_dom;
#[path = "../support/scratch_dir.rs"]
mod scratch_dir;
mod support;
#[path = "../dom/support/tiny_document.rs"]
mod tiny_document;
#[path = "../support/work_budget.rs"]
mod work_budget;
#[path = "support/reader.rs"]
mod xsd_reader;

mod assertions;
mod attributes;
mod campaign_edges;
mod checker_edges;
mod compilation;
mod complex_types;
mod composition;
mod content_models;
mod cor_regressions;
mod datatypes;
mod differential_libxml2;
mod elements;
mod event_streaming;
mod facets;
mod generate;
mod identity_constraints;
mod infer;
#[cfg(feature = "std")]
mod io_loading;
mod loading;
mod mutation_regressions;
mod options;
mod property;
mod psvi;
#[cfg(feature = "readonly-dom")]
mod read_only;
mod regex;
mod robustness;
mod schema;
mod schema_checks;
mod schema_hint;
mod security;
mod simple_types;
#[cfg(feature = "std")]
mod stream;
mod substitution_groups;
mod type_alternatives;
mod validation_errors;
mod wildcards;
mod xsi_type;
