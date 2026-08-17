consuming_benchmark!(
    VALUES_BENCH_ATTRIBUTES_EXEMEL,
    register_case_attributes_exemel,
    ATTRIBUTE_GROUP,
    "attributes_exemel",
    [
        wide(default_document(Shape::Wide)),
        deep(default_document(Shape::Deep)),
        text(default_document(Shape::Text)),
        namespaces(default_document(Shape::Namespaces)),
    ],
    fn attributes_exemel(document: String) -> u64 {
        bench_reader::raw_attribute_value_bytes(black_box(&document), true) as u64
    }
);

consuming_benchmark!(
    VALUES_BENCH_ATTRIBUTES_EXEMEL_COOKED,
    register_case_attributes_exemel_cooked,
    ATTRIBUTE_GROUP,
    "attributes_exemel_cooked",
    [
        wide(default_document(Shape::Wide)),
        deep(default_document(Shape::Deep)),
        text(default_document(Shape::Text)),
        namespaces(default_document(Shape::Namespaces)),
    ],
    fn attributes_exemel_cooked(document: String) -> u64 {
        let mut reader = StringEventReader::from_str(black_box(&document));
        let mut total = 0;
        while let Some(event) = reader.next_event() {
            if let EventKind::StartElement { attributes, .. } = event.unwrap().kind() {
                for attribute in attributes {
                    total += attribute.value.len() as u64;
                }
            }
        }
        total
    }
);

consuming_benchmark!(
    VALUES_BENCH_ATTRIBUTES_QUICK_XML,
    register_case_attributes_quick_xml,
    ATTRIBUTE_GROUP,
    "attributes_quick_xml",
    [
        wide(default_document(Shape::Wide)),
        deep(default_document(Shape::Deep)),
        text(default_document(Shape::Text)),
        namespaces(default_document(Shape::Namespaces)),
    ],
    fn attributes_quick_xml(document: String) -> u64 {
        use quick_xml::events::Event;

        let mut reader = quick_xml::Reader::from_str(black_box(&document));
        reader.config_mut().enable_all_checks(false);
        let mut total = 0;
        loop {
            match reader.read_event() {
                Ok(Event::Start(event) | Event::Empty(event)) => {
                    let mut attributes = event.attributes();
                    attributes.with_checks(false);
                    for attribute in attributes {
                        let attribute = attribute.unwrap();
                        if attribute.key.as_ref() == "xmlns"
                            || attribute.key.as_ref().starts_with("xmlns:")
                        {
                            continue;
                        }
                        total += attribute
                            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                            .unwrap()
                            .len() as u64;
                    }
                }
                Ok(Event::Eof) => break,
                Ok(_) => {}
                Err(error) => panic!("quick-xml failed: {error}"),
            }
        }
        total
    }
);

const ATTRIBUTE_GROUP: &str = "attribute_group";

fn register_values(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group(ATTRIBUTE_GROUP);
    for shape in Shape::ALL {
        let document = default_document(shape);
        assert_eq!(
            attributes_exemel_cooked(document.clone()),
            attributes_exemel(document),
            "{}: the cooked and raw readers decode different attribute values",
            shape.name()
        );
    }
    register_case_attributes_exemel(&mut group);
    register_case_attributes_exemel_cooked(&mut group);
    register_case_attributes_quick_xml(&mut group);
    group.finish();
}
