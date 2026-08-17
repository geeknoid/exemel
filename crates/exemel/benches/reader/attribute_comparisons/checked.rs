fn tag_with_attributes(count: usize) -> String {
    let mut xml = String::with_capacity(count * 13 + 4);
    xml.push_str("<e");
    for index in 0..count {
        write!(xml, " a{index:08}=\"\"").unwrap();
    }
    xml.push_str("/>");
    xml
}

consuming_benchmark!(
    CHECKED_BENCH_CHECKED_ATTRIBUTES_EXEMEL,
    register_case_checked_attributes_exemel,
    CHECKED_ATTRIBUTE_GROUP,
    "checked_attributes_exemel",
    [
        a16(tag_with_attributes(16)),
        a64(tag_with_attributes(64)),
        a255(tag_with_attributes(255)),
        a256(tag_with_attributes(256)),
        a257(tag_with_attributes(257)),
        a512(tag_with_attributes(512)),
        a1024(tag_with_attributes(1024)),
        a4096(tag_with_attributes(4096)),
    ],
    fn checked_attributes_exemel(xml: String) -> usize {
        bench_reader::checked_attribute_count(black_box(&xml))
    }
);

consuming_benchmark!(
    CHECKED_BENCH_CHECKED_ATTRIBUTES_EXEMEL_COOKED,
    register_case_checked_attributes_exemel_cooked,
    CHECKED_ATTRIBUTE_GROUP,
    "checked_attributes_exemel_cooked",
    [
        a16(tag_with_attributes(16)),
        a64(tag_with_attributes(64)),
        a255(tag_with_attributes(255)),
        a256(tag_with_attributes(256)),
        a257(tag_with_attributes(257)),
        a512(tag_with_attributes(512)),
        a1024(tag_with_attributes(1024)),
        a4096(tag_with_attributes(4096)),
    ],
    fn checked_attributes_exemel_cooked(xml: String) -> usize {
        let mut reader = StringEventReader::from_str(black_box(&xml));
        loop {
            let event = reader.next_event().expect("one empty element").unwrap();
            if let EventKind::StartElement { attributes, .. } = event.kind() {
                return attributes.len();
            }
        }
    }
);

consuming_benchmark!(
    CHECKED_BENCH_CHECKED_ATTRIBUTES_QUICK_XML,
    register_case_checked_attributes_quick_xml,
    CHECKED_ATTRIBUTE_GROUP,
    "checked_attributes_quick_xml",
    [
        a16(tag_with_attributes(16)),
        a64(tag_with_attributes(64)),
        a255(tag_with_attributes(255)),
        a256(tag_with_attributes(256)),
        a257(tag_with_attributes(257)),
        a512(tag_with_attributes(512)),
        a1024(tag_with_attributes(1024)),
        a4096(tag_with_attributes(4096)),
    ],
    fn checked_attributes_quick_xml(xml: String) -> usize {
        use quick_xml::events::Event;

        let mut reader = quick_xml::Reader::from_str(black_box(&xml));
        match reader.read_event() {
            Ok(Event::Empty(event)) => {
                event
                    .attributes()
                    .with_checks(true)
                    .fold(0, |count, attribute| {
                        attribute.unwrap();
                        count + 1
                    })
            }
            other => panic!("expected one empty element, got {other:?}"),
        }
    }
);

const CHECKED_ATTRIBUTE_GROUP: &str = "checked_attribute_group";

fn register_checked(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group(CHECKED_ATTRIBUTE_GROUP);
    for count in [16, 4096] {
        assert_eq!(
            checked_attributes_exemel_cooked(tag_with_attributes(count)),
            count,
            "the cooked reader must report every attribute"
        );
    }
    register_case_checked_attributes_exemel(&mut group);
    register_case_checked_attributes_exemel_cooked(&mut group);
    register_case_checked_attributes_quick_xml(&mut group);
    group.finish();
}
