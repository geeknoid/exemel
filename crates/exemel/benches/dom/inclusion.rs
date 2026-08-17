fn xinclude_expand_document(n: usize) -> String {
    let mut s = String::from(r#"<root xmlns:xi="http://www.w3.org/2001/XInclude">"#);
    for i in 0..n {
        s.push_str(&format!(r#"<xi:include href="frag{i}"/>"#));
    }
    s.push_str("</root>");
    s
}

// XInclude expansion of a document with many `xi:include` elements resolved to small fragments.
consuming_benchmark!(
    XINCLUDE_EXPAND,
    register_case_xinclude_expand,
    DOM_GROUP,
    "xinclude_expand",
    [n(xinclude_expand_document(200)),],
    fn xinclude_expand(s: String) -> usize {
        let mut doc =
            Document::parse(StringEventReader::from_str(&s))
                .unwrap();
        for request in doc.xinclude_session(&XIncludeOptions::default()) {
            let request = request.unwrap();
            let xml = format!("<inc>{}</inc>", black_box(request.href()));
            request.provide_xml(black_box(xml)).unwrap();
        }
        doc.root().as_node().descendants().count()
    }
);

// Load-time XInclude for both stores and both entry points: the corpus shapes with inclusion off
// and on but no `xi:include`, one small inclusion near the start of `wide`, and a chain of nested
// inclusions whose innermost resource is `wide`, with and without content around each inclusion.
macro_rules! xinclude_load_benchmark {
    ($identity:ident, $register:ident, $name:literal, $function:ident, $load:path) => {
        prepared_benchmark!(
            $identity,
            $register,
            DOM_GROUP,
            $name,
            [
                wide_off(IncludeLoad::plain(default_document(Shape::Wide), false)),
                wide_on(IncludeLoad::plain(default_document(Shape::Wide), true)),
                deep_off(IncludeLoad::plain(default_document(Shape::Deep), false)),
                deep_on(IncludeLoad::plain(default_document(Shape::Deep), true)),
                namespaces_off(IncludeLoad::plain(default_document(Shape::Namespaces), false)),
                namespaces_on(IncludeLoad::plain(default_document(Shape::Namespaces), true)),
                wide_include(IncludeLoad::include_near_start(&default_document(Shape::Wide))),
                nested1(IncludeLoad::nested(1, default_document(Shape::Wide))),
                nested2(IncludeLoad::nested(2, default_document(Shape::Wide))),
                nested4(IncludeLoad::nested(4, default_document(Shape::Wide))),
                chain4(IncludeLoad::chain(4, default_document(Shape::Wide))),
            ],
            fn $function(load: &IncludeLoad) -> usize {
                $load(black_box(load)).root().as_node().children().count()
            }
        );
    };
}

xinclude_load_benchmark!(
    XINCLUDE_LOAD_BYTES,
    register_case_xinclude_load_bytes,
    "xinclude_load_bytes",
    xinclude_load_bytes,
    xinclude_load::bytes_mutable
);

xinclude_load_benchmark!(
    XINCLUDE_LOAD_BYTES_READ_ONLY,
    register_case_xinclude_load_bytes_read_only,
    "xinclude_load_bytes_read_only",
    xinclude_load_bytes_read_only,
    xinclude_load::bytes_read_only
);

xinclude_load_benchmark!(
    XINCLUDE_LOAD_READER,
    register_case_xinclude_load_reader,
    "xinclude_load_reader",
    xinclude_load_reader,
    xinclude_load::reader_mutable
);

xinclude_load_benchmark!(
    XINCLUDE_LOAD_READER_READ_ONLY,
    register_case_xinclude_load_reader_read_only,
    "xinclude_load_reader_read_only",
    xinclude_load_reader_read_only,
    xinclude_load::reader_read_only
);
