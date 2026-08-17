use crate::xpath::XPath;
use alloc::string::String;
use alloc::vec::Vec;
use compact_str::CompactString;

use super::{Rule, SchLet};

#[derive(Debug)]
pub(crate) struct Pattern {
    pub(crate) id: Option<CompactString>,
    pub(crate) lets: Vec<SchLet>,
    pub(crate) rules: Vec<Rule>,
    /// The compiled `@documents` expression (ISO 2016 §5.4.9).
    /// Validation applies the pattern's rules to each referenced external document instead of the source document.
    pub(crate) documents: Option<XPath>,
    pub(crate) documents_base_uri: Option<String>,
}
