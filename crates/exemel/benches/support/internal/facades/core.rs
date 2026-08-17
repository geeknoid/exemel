#[cfg(feature = "readwrite-dom")]
use core::cmp::Ordering;

pub use super::atom_resolution_corpus::AtomResolutionCorpus;
pub use super::expanded_name_corpus::ExpandedNameCorpus;
pub use super::intern::{intern_many, intern_scale};
pub use super::qname_display_corpus::QNameDisplayCorpus;
pub use crate::chars::{is_name_char, is_name_start, is_valid_name};
pub use crate::escape::{EscapeConfig, escape_char};

/// Benchmark the internal qualified-name splitter.
#[must_use]
pub fn split_qname_validated(name: &str) -> Option<(Option<&str>, &str)> {
    crate::split_qname_validated(name)
}

/// Benchmark XML whitespace normalization.
pub fn collapse_xml_whitespace(s: impl AsRef<str>) -> String {
    crate::collapse_xml_whitespace(s)
}

/// Benchmark predefined entity decoding.
pub fn decode_predefined_entity(name: impl AsRef<str>) -> Option<char> {
    crate::decode_predefined_entity(name)
}
use alloc::string::String;

/// Inspect XSD model, prepared-plan, reference, and regex vector slack, vector count,
/// unique complex types, and unique simple types, in that order.
#[cfg(all(feature = "std", feature = "xsd"))]
#[must_use]
pub fn xsd_model_vector_slack(schema: &crate::xsd::Schema) -> [usize; 7] {
    schema.model_vector_slack()
}

/// Compare document order with the structural comparator that `no_std` builds use.
#[cfg(feature = "readwrite-dom")]
#[must_use]
pub fn dom_structural_document_order(
    doc: &crate::dom::Document,
    a: crate::dom::NodeHandle,
    b: crate::dom::NodeHandle,
) -> Ordering {
    doc.bench_structural_document_order(a, b)
}

/// Sort `handles` into document order the way a `no_std` build sorts a node-set.
#[cfg(feature = "readwrite-dom")]
pub fn dom_no_std_sort_document_order(
    doc: &crate::dom::Document,
    handles: &mut [crate::dom::NodeHandle],
) {
    doc.bench_no_std_sort_document_order(handles);
}
