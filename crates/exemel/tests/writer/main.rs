//! Integration tests for the `writer` component.
#[cfg(feature = "std")]
#[path = "../support/xml_infoset.rs"]
mod xml_infoset;

#[cfg(feature = "std")]
#[path = "../support/output_chunks.rs"]
mod batch_output;
#[cfg(feature = "std")]
#[path = "../support/io_failure.rs"]
mod io_failure;
#[path = "../support/owned_events.rs"]
mod owned_events;
#[cfg(feature = "std")]
#[path = "../support/scratch_dir.rs"]
mod scratch_dir;
mod support;

mod bytes_writer;
#[cfg(feature = "std")]
mod char_data;
#[cfg(feature = "std")]
mod differential;
#[cfg(feature = "std")]
mod event_batches;
mod event_writer;
#[cfg(feature = "std")]
mod fragments;
#[cfg(feature = "std")]
mod indentation;
#[cfg(feature = "std")]
mod io_event_writer;
mod namespaces;
mod options;
#[cfg(feature = "std")]
mod scoped_writing;
