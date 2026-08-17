fn document_events() -> Vec<XmlEvent<'static, 'static>> {
    let root = XmlName::new("root");
    let item = XmlName::new("item");
    let mut events = vec![
        XmlEvent::new(EventKind::StartDocument { declaration: None }),
        XmlEvent::start_element(root),
    ];
    for _ in 0..500 {
        events.extend([
            XmlEvent::start_element(item),
            XmlEvent::text("some text & more"),
            XmlEvent::end_element(item),
        ]);
    }
    events.extend([
        XmlEvent::end_element(root),
        XmlEvent::new(EventKind::EndDocument),
    ]);
    events
}

consuming_benchmark!(
    SERIALIZE_ELEMENTS,
    register_case_serialize_elements,
    WRITER_GROUP,
    "serialize_elements",
    [n(500),],
    fn serialize_elements(n: usize) -> usize {
        let memory = GlobalPool::new();
        let mut w = writer(None, &memory);
        element!(root, root_end, XmlName::new("root"), &[], &[]);
        element!(item, item_end, XmlName::new("item"), &[], &[]);
        w.push(&root).unwrap();
        for _ in 0..n {
            w.push(&item).unwrap();
            w.push(&XmlEvent::text(black_box("some text & more")))
                .unwrap();
            w.push(&item_end).unwrap();
        }
        w.push(&root_end).unwrap();
        {
            w.finish().unwrap();
            w.into_inner().unwrap()
        }
        .len()
    }
);

consuming_benchmark!(
    SERIALIZE_PREVALIDATED_ELEMENTS,
    register_case_serialize_prevalidated_elements,
    WRITER_GROUP,
    "serialize_prevalidated_elements",
    [
        short((None, "item", 500)),
        qualified_long((
            Some("long_namespace_prefix"),
            "long_element_local_name",
            500
        )),
    ],
    fn serialize_prevalidated_elements(input: (Option<&str>, &str, usize)) -> usize {
        let (prefix, local, n) = input;
        bench_writer::elements(prefix, local, n).unwrap()
    }
);

// Attribute- and namespace-declaration-heavy elements (the attribute-write + duplicate-namespace path).
consuming_benchmark!(
    SERIALIZE_ATTRIBUTE_HEAVY,
    register_case_serialize_attribute_heavy,
    WRITER_GROUP,
    "serialize_attribute_heavy",
    [n(500),],
    fn serialize_attribute_heavy(n: usize) -> usize {
        let memory = GlobalPool::new();
        let mut w = writer(None, &memory);
        let ns = [(Some("a"), "urn:a"), (Some("b"), "urn:b")];
        element!(root, root_end, qualified("root", "urn:a", "a"), &[], &ns);
        element!(
            item,
            item_end,
            qualified("item", "urn:a", "a"),
            &[
                (qualified("id", "urn:a", "a"), "x-value & <special>"),
                (qualified("class", "urn:b", "b"), "c1 c2 c3"),
                (XmlName::new("data"), "42"),
            ],
            &[],
        );
        w.push(&root).unwrap();
        for _ in 0..n {
            w.push(&item).unwrap();
            w.push(&item_end).unwrap();
        }
        w.push(&root_end).unwrap();
        {
            w.finish().unwrap();
            w.into_inner().unwrap()
        }
        .len()
    }
);

// Attribute count across the writer's duplicate-attribute check, which compares every pair up to 16
// attributes and uses a set above that. `a16` and `a17` sit either side of that crossover.
consuming_benchmark!(
    SERIALIZE_ATTRIBUTE_WIDTH,
    register_case_serialize_attribute_width,
    WRITER_GROUP,
    "serialize_attribute_width",
    [a16(16), a17(17), a32(32), a33(33), a64(64), a256(256),],
    fn serialize_attribute_width(width: usize) -> usize {
        let names: Vec<String> = (0..width).map(|i| format!("a{i}")).collect();
        let attributes: Vec<_> = names
            .iter()
            .map(|name| (XmlName::new(name), "v"))
            .collect();
        let memory = GlobalPool::new();
        let mut w = writer(None, &memory);
        element!(root, root_end, XmlName::new("root"), &[], &[]);
        element!(item, item_end, XmlName::new("item"), &attributes, &[]);
        w.push(&root).unwrap();
        for _ in 0..50 {
            w.push(&item).unwrap();
            w.push(&item_end).unwrap();
        }
        w.push(&root_end).unwrap();
        {
            w.finish().unwrap();
            w.into_inner().unwrap()
        }
        .len()
    }
);

// Pretty-printing / indentation over a nested document.
consuming_benchmark!(
    SERIALIZE_INDENTED,
    register_case_serialize_indented,
    WRITER_GROUP,
    "serialize_indented",
    [n(300),],
    fn serialize_indented(n: usize) -> usize {
        let memory = GlobalPool::new();
        let mut w = writer(Some("  ".to_string()), &memory);
        element!(root, root_end, XmlName::new("root"), &[], &[]);
        element!(item, item_end, XmlName::new("item"), &[], &[]);
        element!(child, child_end, XmlName::new("child"), &[], &[]);
        w.push(&root).unwrap();
        for _ in 0..n {
            w.push(&item).unwrap();
            w.push(&child).unwrap();
            w.push(&XmlEvent::text(black_box("value"))).unwrap();
            w.push(&child_end).unwrap();
            w.push(&item_end).unwrap();
        }
        w.push(&root_end).unwrap();
        {
            w.finish().unwrap();
            w.into_inner().unwrap()
        }
        .len()
    }
);

// A single very large text node (the bulk copy + escape-scan path over a big buffer).
consuming_benchmark!(
    SERIALIZE_LARGE_TEXT,
    register_case_serialize_large_text,
    WRITER_GROUP,
    "serialize_large_text",
    [big(64 * 1024),],
    fn serialize_large_text(size: usize) -> usize {
        let text = "lorem ipsum & dolor <sit> amet ".repeat(size / 31 + 1);
        let memory = GlobalPool::new();
        let mut w = writer(None, &memory);
        element!(root, root_end, XmlName::new("root"), &[], &[]);
        w.push(&root).unwrap();
        w.push(&XmlEvent::text(black_box(text.as_str()))).unwrap();
        w.push(&root_end).unwrap();
        {
            w.finish().unwrap();
            w.into_inner().unwrap()
        }
        .len()
    }
);
