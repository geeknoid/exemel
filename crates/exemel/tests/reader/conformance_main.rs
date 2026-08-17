//! W3C `XMLconf` corpus tests, separate from the reader regression tests.

#[path = "support/conformance_encoding.rs"]
mod encoding;
#[path = "support/error_kind.rs"]
mod error_kind;
#[expect(dead_code, reason = "this corpus uses only the byte validation helper")]
#[path = "support/resource_reader.rs"]
mod resource_reader;

mod conformance;
