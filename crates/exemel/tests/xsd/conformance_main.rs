//! W3C XSD corpus tests, separate from the focused XSD regression tests.

#[path = "../dom/support/legacy_dom.rs"]
mod legacy_dom;
#[path = "../support/scratch_dir.rs"]
mod scratch_dir;
mod support;
#[path = "support/reader.rs"]
mod xsd_reader;

mod conformance;
