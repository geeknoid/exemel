// Escaping-heavy text: every character triggers the escape path (`&`, `<`, `>`, quotes, CR).
consuming_benchmark!(
    SERIALIZE_ESCAPING_HEAVY,
    register_case_serialize_escaping_heavy,
    WRITER_GROUP,
    "serialize_escaping_heavy",
    [n(500),],
    fn serialize_escaping_heavy(n: usize) -> usize {
        let memory = GlobalPool::new();
        let mut w = writer(None, &memory);
        element!(root, root_end, XmlName::new("root"), &[], &[]);
        element!(item, item_end, XmlName::new("item"), &[], &[]);
        w.push(&root).unwrap();
        for _ in 0..n {
            w.push(&item).unwrap();
            w.push(&XmlEvent::text(black_box(
                "a & b < c > d \" e \r f & g < h",
            )))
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
