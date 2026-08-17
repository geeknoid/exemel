//! Integration tests for the `xpath` component.

#[path = "../support/forwarding_alloc.rs"]
mod forwarding_alloc;
#[path = "../dom/support/legacy_dom.rs"]
mod legacy_dom;
mod stress_support;
mod support;
#[path = "../dom/support/tiny_document.rs"]
mod tiny_document;

mod allocations;
mod conformance;
mod context;
#[cfg(feature = "readonly-dom")]
mod differential;
mod evaluation;
mod function_registry;
mod functions;
mod location_paths;
mod operators;
mod parser;
mod predicates;
mod property;
mod robustness;
mod security;
mod sequences;
mod string_range;
mod types;
mod value;
mod xpointer;
