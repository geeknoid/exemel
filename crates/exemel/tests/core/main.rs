//! Foundational and crate-wide integration tests.

#[cfg(feature = "std")]
#[path = "../support/output_chunks.rs"]
mod batch_output;
#[cfg(feature = "dsig")]
#[path = "../dsig/support/crypto.rs"]
mod dsig_crypto;
#[cfg(all(
    feature = "xsd",
    feature = "schematron",
    feature = "xslt",
    feature = "c14n"
))]
#[path = "../support/owned_events.rs"]
mod owned_events;
#[cfg(all(
    feature = "xsd",
    feature = "schematron",
    feature = "xslt",
    feature = "c14n"
))]
#[path = "../schematron/support/collected.rs"]
mod schematron_collected;
#[cfg(all(
    feature = "std",
    feature = "xsd",
    feature = "schematron",
    feature = "xslt",
    feature = "c14n"
))]
#[path = "../xsd/support/reader.rs"]
mod xsd_reader;

#[cfg(all(
    feature = "xsd",
    feature = "schematron",
    feature = "xslt",
    feature = "c14n"
))]
mod api_alignment;
mod error;
#[cfg(all(
    feature = "std",
    feature = "xsd",
    feature = "xslt",
    feature = "schematron",
    feature = "c14n",
    feature = "readonly-dom"
))]
mod event_batches;
mod feature_slices;
#[cfg(feature = "std")]
mod filesystem;
mod forbid_unsafe;
mod names;
mod node_kind;
mod property;
#[cfg(all(feature = "dom", feature = "derive"))]
mod readonly_mapping;
#[cfg(all(
    feature = "readonly-dom",
    feature = "xinclude",
    not(feature = "readwrite-dom")
))]
#[path = "../dom/xinclude_loading.rs"]
mod readonly_xinclude_loading;
#[cfg(feature = "std")]
mod runtime_configuration;
#[cfg(feature = "std")]
#[path = "../support/scratch_dir.rs"]
mod scratch_dir;
mod send_sessions;
mod text;
#[cfg(all(feature = "xsd", feature = "schematron"))]
mod validation_loading;
