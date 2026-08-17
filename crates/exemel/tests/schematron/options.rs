//! `ValidationOptions` accessors, builders, and trait implementations.

use core::hash;
use exemel::schematron::{SchematronForStreamingOptions, ValidationOptions};
use std::collections::hash_map::DefaultHasher;

#[test]
fn validation_options_expose_phase_and_independent_serialized_byte_budgets() {
    let defaults = ValidationOptions::new();
    assert_eq!(defaults.phase(), "#DEFAULT");
    assert_eq!(defaults.max_referenced_documents(), 256);
    assert_eq!(defaults.max_referenced_serialized_bytes(), 32 * 1024 * 1024);
    assert_eq!(defaults.max_work(), 10_000_000);
    let validator = defaults
        .with_phase(String::from("#ALL"))
        .with_max_referenced_serialized_bytes(20)
        .with_max_referenced_documents(3)
        .with_max_work(7);
    assert_eq!(
        (
            validator.phase(),
            validator.max_referenced_serialized_bytes(),
            validator.max_referenced_documents(),
            validator.max_work()
        ),
        ("#ALL", 20, 3, 7)
    );
}

#[test]
fn streaming_options_expose_the_phase_and_session_work_limit() {
    let defaults = SchematronForStreamingOptions::new();
    assert_eq!(
        (defaults.phase(), defaults.max_work()),
        ("#DEFAULT", 10_000_000)
    );
    let options = defaults.with_phase("#ALL").with_max_work(9);
    assert_eq!((options.phase(), options.max_work()), ("#ALL", 9));
}

#[test]
fn validation_options_support_structural_hashing() {
    fn hash(value: &impl hash::Hash) -> u64 {
        use core::hash::Hasher;
        let mut hasher = DefaultHasher::new();
        value.hash(&mut hasher);
        hasher.finish()
    }
    let options = ValidationOptions::new().with_phase("chosen");
    assert_eq!(hash(&options), hash(&options.clone()));
    assert_ne!(options, ValidationOptions::new());
}
