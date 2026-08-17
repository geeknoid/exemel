/// Namespace-heavy document (prefix resolution + scope stacks).
fn ns_document() -> String {
    let mut s = String::from(r#"<root xmlns:a="urn:a" xmlns:b="urn:b" xmlns:c="urn:c">"#);
    for i in 0..500 {
        s.push_str(&format!("<a:item b:id=\"{i}\" c:k=\"v\">x</a:item>"));
    }
    s.push_str("</root>");
    s
}

/// A single root carrying `n` namespace declarations, with 300 child elements each using one of
/// them, for namespace-declaration-count scaling.
fn namespace_decl_count_n(n: usize) -> String {
    let mut s = String::from("<root");
    for p in 0..n {
        s.push_str(&format!(" xmlns:p{p}=\"urn:p{p}\""));
    }
    s.push('>');
    for i in 0..300 {
        let p = i % n.max(1);
        s.push_str(&format!("<p{p}:item>{i}</p{p}:item>"));
    }
    s.push_str("</root>");
    s
}

// Namespace-naive parsing: the cooked `StringEventReader` with namespace processing turned off, over a
// document that would otherwise be namespace-heavy (colon is just a name character).
consuming_benchmark!(
    PARSE_NAMESPACE_NAIVE,
    register_case_parse_namespace_naive,
    READER_GROUP,
    "parse_namespace_naive",
    [naive(ns_naive_document()),],
    fn parse_namespace_naive(xml: String) -> usize {
        let mut r = StringEventReader::from_str_with_options(
            black_box(&xml),
            &ReaderOptions::default().with_namespaces(false),
        );
        let mut n = 0;
        while let Some(ev) = r.next_event() {
            if matches!(ev.unwrap().kind(), XmlEvent::StartElement { .. }) {
                n += 1;
            }
        }
        n
    }
);

// Namespace-aware raw-layer reading: `NamespaceReader` resolves each element/attribute name
// against the tracked binding stack, on demand, without paying the full cooked reader's cost.
consuming_benchmark!(
    NAMESPACE_READER_RESOLVE,
    register_case_namespace_reader_resolve,
    READER_GROUP,
    "namespace_reader_resolve",
    [ns_raw(ns_document()),],
    fn namespace_reader_resolve(xml: String) -> usize {
        bench_reader::resolved_element_uri_bytes(black_box(&xml))
    }
);

// Namespace-declaration-count scaling: 4 / 16 / 64 in-scope prefixes (binding-stack/lookup cost).
consuming_benchmark!(
    PARSE_NAMESPACE_DECL_SCALE,
    register_case_parse_namespace_decl_scale,
    READER_GROUP,
    "parse_namespace_decl_scale",
    [
        n4(namespace_decl_count_n(4)),
        n16(namespace_decl_count_n(16)),
        n64(namespace_decl_count_n(64)),
    ],
    fn parse_namespace_decl_scale(xml: String) -> usize {
        let mut r = StringEventReader::from_str(black_box(&xml));
        let mut n = 0;
        while let Some(ev) = r.next_event() {
            if matches!(ev.unwrap().kind(), XmlEvent::StartElement { .. }) {
                n += 1;
            }
        }
        n
    }
);
