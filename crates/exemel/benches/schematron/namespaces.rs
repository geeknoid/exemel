fn namespace_schema(n: usize) -> Schematron {
    let mut s = String::from(r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">"#);
    for i in 0..n {
        s.push_str(&format!(r#"<ns prefix="n{i}" uri="urn:n{i}"/>"#));
    }
    s.push_str(
        r#"<let name="fragment"><value xmlns="">ok</value></let>
        <pattern><rule context="n0:item"><assert test="$fragment/value = 'ok'">invalid namespace context</assert></rule></pattern>
        </schema>"#,
    );
    compile_schematron(
        Document::parse(StringEventReader::from_str(&s))
            .unwrap(),
    )
    .unwrap()
}

fn namespaced_doc_n(n: usize) -> Document {
    let mut s = String::from(r#"<n0:catalog xmlns:n0="urn:n0">"#);
    for _ in 0..n {
        s.push_str("<n0:item/>");
    }
    s.push_str("</n0:catalog>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

// Namespace bindings are fixed schema data. This exposes the cost of copying the XPath namespace
// context independently from source size and fragment count.
consuming_benchmark!(
    BENCH_VALIDATE_NAMESPACE_COUNT,
    register_case_bench_validate_namespace_count,
    SCHEMATRON_GROUP,
    "bench_validate_namespace_count",
    [
        n1((namespace_schema(1), namespaced_doc_n(300))),
        n10((namespace_schema(10), namespaced_doc_n(300))),
        n100((namespace_schema(100), namespaced_doc_n(300))),
    ],
    fn bench_validate_namespace_count(input: (Schematron, Document)) -> bool {
        let (sch, doc) = input;
        sch.collect_validation(black_box(&doc)).unwrap().is_valid()
    }
);
