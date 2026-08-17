//! Integration tests for the `serialization` component.

#[path = "../support/owned_events.rs"]
mod owned_events;
#[cfg(feature = "std")]
#[path = "../support/scratch_dir.rs"]
mod scratch_dir;
mod support;

mod binary;
mod borrowed;
mod buffered_element;
mod context;
mod decoder;
mod derive;
mod error;
mod event_encoder;
mod field_slot;
mod from_xml_events;
mod limits;
mod maps;
mod mixed_content;
mod mutation_regressions;
mod option;
mod ownership;
mod platform_bytes;
mod projection;
mod projection_loading;
mod property;
mod records;
mod scalar;
mod seed;
mod sequence;
mod standard;
mod standard_apis;
mod to_xml_events;
