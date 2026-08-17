use super::Catalog;
use super::pattern_index::PatternIndex;
use alloc::boxed::Box;

#[derive(Debug, Clone)]
pub(super) struct PatternIndexes {
    pub(super) rewrite_systems: Option<PatternIndex>,
    pub(super) rewrite_uris: Option<PatternIndex>,
    pub(super) system_suffixes: Option<PatternIndex>,
    pub(super) uri_suffixes: Option<PatternIndex>,
    pub(super) delegate_systems: Option<PatternIndex>,
    pub(super) delegate_publics: Option<PatternIndex>,
    pub(super) delegate_uris: Option<PatternIndex>,
}

impl PatternIndexes {
    pub(super) fn new(catalog: &Catalog) -> Option<Box<Self>> {
        let indexes = Self {
            rewrite_systems: PatternIndex::new(&catalog.rewrite_systems),
            rewrite_uris: PatternIndex::new(&catalog.rewrite_uris),
            system_suffixes: PatternIndex::new(&catalog.system_suffixes),
            uri_suffixes: PatternIndex::new(&catalog.uri_suffixes),
            delegate_systems: PatternIndex::new(&catalog.delegate_systems),
            delegate_publics: PatternIndex::new(&catalog.delegate_publics),
            delegate_uris: PatternIndex::new(&catalog.delegate_uris),
        };
        // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Iterator::any over option references is order-independent.")]
        [
            &indexes.rewrite_systems,
            &indexes.rewrite_uris,
            &indexes.system_suffixes,
            &indexes.uri_suffixes,
            &indexes.delegate_systems,
            &indexes.delegate_publics,
            &indexes.delegate_uris,
        ]
        .iter()
        .any(|index| index.is_some())
        .then(|| Box::new(indexes))
    }
}

#[cfg(test)]
mod tests {
    use super::{Catalog, PatternIndexes};

    #[test]
    fn empty_catalog_does_not_allocate_pattern_indexes() {
        assert!(PatternIndexes::new(&Catalog::new()).is_none());
    }
}
