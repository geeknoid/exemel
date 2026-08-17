fn corpus() -> Vec<String> {
    (0..1000).map(|k| format!("name{}", k % 100)).collect()
}

consuming_benchmark!(
    INTERN_MANY,
    register_case_intern_many,
    CORE_GROUP,
    "intern_many",
    [names(corpus()),],
    fn intern_many(names: Vec<String>) -> usize {
        bench_core::intern_many(&names)
    }
);

/// Atom-lookup (already-interned) resolution, distinct from the interning-insertion path measured
/// by `intern_many`.
fn resolve_corpus() -> AtomResolutionCorpus {
    AtomResolutionCorpus::new(1000, NonZeroUsize::new(100).unwrap())
}

consuming_benchmark!(
    RESOLVE_ATOMS,
    register_case_resolve_atoms,
    CORE_GROUP,
    "resolve_atoms",
    [resolve(resolve_corpus()),],
    fn resolve_atoms(input: AtomResolutionCorpus) -> usize {
        input.run()
    }
);

/// A corpus of `n` distinct names (plus `n` repeats), for interning size-scaling.
fn intern_corpus_n(n: usize) -> Vec<String> {
    (0..n * 2).map(|k| format!("name{}", k % n)).collect()
}

// Size scaling: interning 200 / 2,000 / 20,000 total tokens drawn from a proportionally sized
// distinct-name pool, so hash-map growth and rehashing costs are visible as a change of shape.
consuming_benchmark!(
    INTERN_SCALE,
    register_case_intern_scale,
    CORE_GROUP,
    "intern_scale",
    [
        x1(intern_corpus_n(100)),
        x10(intern_corpus_n(1_000)),
        x100(intern_corpus_n(10_000)),
    ],
    fn intern_scale(names: Vec<String>) -> usize {
        bench_core::intern_scale(&names)
    }
);
