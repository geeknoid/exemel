use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use compact_str::CompactString;

use crate::xpath::SharedNamespaces;

#[derive(Default)]
pub(super) struct PreparedNamespaces {
    pub(super) pairs: Vec<(String, String)>,
    pub(super) environment: SharedNamespaces,
}

impl PreparedNamespaces {
    pub(super) fn new(pairs: Vec<(String, String)>) -> Self {
        let environment = Arc::new(
            pairs
                .iter()
                .map(|(prefix, uri)| {
                    (
                        CompactString::from(prefix.as_str()),
                        CompactString::from(uri.as_str()),
                    )
                })
                .collect(),
        );
        Self { pairs, environment }
    }
}
