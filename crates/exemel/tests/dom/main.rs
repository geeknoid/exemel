//! Integration tests for the `dom` component.

#[path = "../support/forwarding_alloc.rs"]
mod forwarding_alloc;
#[cfg(feature = "std")]
#[path = "../support/io_input.rs"]
mod io_input;
#[path = "support/legacy_dom.rs"]
mod legacy_dom;
#[path = "support/raw_provider.rs"]
mod raw_provider;
#[cfg(feature = "std")]
#[path = "../support/scratch_dir.rs"]
mod scratch_dir;
mod support;
#[path = "support/tiny_document.rs"]
mod tiny_document;

mod allocations;
mod append_events;
mod byte_parser;
#[cfg(feature = "catalog")]
mod catalog;
mod copying;
mod deep_equals;
mod derive_support;
mod differential;
#[cfg(feature = "readonly-dom")]
mod differential_stores;
mod document;
mod document_loading;
mod document_order;
mod element_ref;
mod event_parser;
mod events;
mod filtering;
mod fluent;
mod id_lookup;
#[cfg(feature = "std")]
mod io_loading;
mod mutable_navigation;
mod mutation;
mod namespaces;
mod navigator;
mod navigator_defaults;
mod navigator_ext;
mod node_handle;
mod node_mut;
mod node_provider;
mod node_ref;
mod property;
#[cfg(feature = "readonly-dom")]
mod read_only_byte_parser;
mod recover;
#[cfg(feature = "readonly-dom")]
mod ro_store;
mod robustness;
mod security;
mod serialization;
mod sessions;
mod source_document;
mod typed_values;
#[cfg(feature = "std")]
mod writer_chunks;
#[cfg(feature = "xinclude")]
mod xinclude;
#[cfg(feature = "xinclude")]
mod xinclude_loading;
#[cfg(feature = "xinclude")]
mod xinclude_selection;
#[cfg(feature = "xinclude")]
#[path = "../support/xml_infoset.rs"]
mod xml_infoset;
