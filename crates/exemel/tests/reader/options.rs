//! `ReaderOptions` defaults, equality, and hashing.

use exemel::stream::{DtdPolicy, ReaderOptions};
use std::hash::{Hash, Hasher};

#[derive(Default)]
struct HashInput(Vec<u8>);

impl Hasher for HashInput {
    fn finish(&self) -> u64 {
        0
    }

    fn write(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }
}

fn hash_input(value: &impl Hash) -> Vec<u8> {
    let mut state = HashInput::default();
    value.hash(&mut state);
    state.0
}

#[test]
fn constructor_matches_default_and_documented_limits() {
    let options = ReaderOptions::new();
    assert_eq!(options, ReaderOptions::default());
    assert_eq!(hash_input(&options), hash_input(&ReaderOptions::default()));
    assert_eq!(options.max_depth(), 512);
    assert_eq!(options.entity_expansion_limit(), 10_000_000);
    assert_eq!(options.max_dtd_work(), 64 * 1024 * 1024);
    assert_eq!(options.max_incremental_work(), 64 * 1024 * 1024);
    assert_eq!(options.max_entity_depth(), 40);
    assert_eq!(options.max_attributes_per_element(), 8192);
    assert_eq!(options.max_name_len(), 1024);
    assert_eq!(options.max_text_len(), 16 * 1024 * 1024);
    assert_eq!(options.max_declaration_len(), 4096);
    assert_eq!(options.max_resource_requests(), 10_000);
    assert_eq!(options.max_document_size(), usize::MAX);
    assert!(!options.coalesce_character_data());
    assert!(!options.entity_references_as_events());
    assert!(options.namespaces());
    assert_eq!(options.dtd(), DtdPolicy::Parse);
    assert!(!options.recover());
}

#[test]
fn equality_and_hashing_include_each_configuration_field() {
    fn require_value_traits<T: Copy + Eq + Hash>() {}
    require_value_traits::<ReaderOptions>();
    require_value_traits::<DtdPolicy>();

    let base = ReaderOptions::new();
    let variants = [
        ("max_depth", base.with_max_depth(base.max_depth() + 1)),
        (
            "entity_expansion_limit",
            base.with_entity_expansion_limit(base.entity_expansion_limit() + 1),
        ),
        (
            "max_dtd_work",
            base.with_max_dtd_work(base.max_dtd_work() + 1),
        ),
        (
            "max_incremental_work",
            base.with_max_incremental_work(base.max_incremental_work() + 1),
        ),
        (
            "max_entity_depth",
            base.with_max_entity_depth(base.max_entity_depth() + 1),
        ),
        (
            "max_attributes_per_element",
            base.with_max_attributes_per_element(base.max_attributes_per_element() + 1),
        ),
        (
            "max_name_len",
            base.with_max_name_len(base.max_name_len() + 1),
        ),
        (
            "max_text_len",
            base.with_max_text_len(base.max_text_len() + 1),
        ),
        (
            "max_document_size",
            base.with_max_document_size(base.max_document_size() - 1),
        ),
        (
            "max_declaration_len",
            base.with_max_declaration_len(base.max_declaration_len() + 1),
        ),
        (
            "max_resource_requests",
            base.with_max_resource_requests(base.max_resource_requests() + 1),
        ),
        (
            "coalesce_character_data",
            base.with_coalesce_character_data(true),
        ),
        (
            "entity_references_as_events",
            base.with_entity_references_as_events(true),
        ),
        ("namespaces", base.with_namespaces(false)),
        ("dtd", base.with_dtd(DtdPolicy::Prohibit)),
        ("recover", base.with_recover(true)),
    ];
    for (field, changed) in variants {
        assert_ne!(base, changed, "{field} must affect equality");
        assert_ne!(
            hash_input(&base),
            hash_input(&changed),
            "{field} must affect hashing"
        );
        let copy = changed;
        assert_eq!(changed, copy);
        assert_eq!(hash_input(&changed), hash_input(&copy));
    }
    let policies = [DtdPolicy::Parse, DtdPolicy::Prohibit, DtdPolicy::Validate];
    for (index, policy) in policies.iter().enumerate() {
        for other in &policies[index + 1..] {
            assert_ne!(hash_input(policy), hash_input(other));
            assert_ne!(base.with_dtd(*policy), base.with_dtd(*other));
            assert_ne!(
                hash_input(&base.with_dtd(*policy)),
                hash_input(&base.with_dtd(*other))
            );
        }
    }
}
