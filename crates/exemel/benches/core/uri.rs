/// RFC 3986 reference resolution (the shared `uri` path used by c14n / catalog).
fn uri_corpus() -> Vec<(String, String)> {
    (0..1000)
        .map(|i| {
            (
                "http://example.com/a/b/c/".to_string(),
                format!("../../x/y{i}/../z?q={i}#f"),
            )
        })
        .collect()
}

consuming_benchmark!(
    RESOLVE_URIS,
    register_case_resolve_uris,
    CORE_GROUP,
    "resolve_uris",
    [refs(uri_corpus()),],
    fn resolve_uris(refs: Vec<(String, String)>) -> usize {
        let mut total = 0;
        for (base, reference) in black_box(&refs) {
            total += uri::resolve(base, reference).len();
        }
        total
    }
);
