/// The elements of `attribute_document` with a prefixed ninth attribute, so each start tag
/// leaves the single-pass attribute parser for the general parser.
fn prefixed_attribute_document() -> String {
    let mut s = String::from(r#"<root xmlns:p="urn:p">"#);
    for i in 0..500 {
        s.push_str(&format!(
            r#"<item id="{i}" a="1" b="2" c="3" d="4" e="5" f="6" g="7" p:h="8" title="row {i}">x</item>"#
        ));
    }
    s.push_str("</root>");
    s
}

/// 500 elements with ten attributes whose names are all `name_len` bytes long.
///
/// The interner caches names of at most 8 bytes, so only the shortest variant can hit that cache.
fn attribute_name_length_document(name_len: usize) -> String {
    let padding = "n".repeat(name_len - 1);
    let mut s = String::from("<root>");
    for i in 0..500 {
        s.push_str("<item");
        for first in 'a'..='j' {
            s.push_str(&format!(" {first}{padding}=\"{i}\""));
        }
        s.push_str(">x</item>");
    }
    s.push_str("</root>");
    s
}

/// Attribute values needing normalization: embedded tabs/newlines/multiple spaces that must
/// collapse to single spaces per the XML attribute-value-normalization rules.
fn attribute_normalization_document() -> String {
    let mut s = String::from("<root>");
    for i in 0..500 {
        s.push_str(&format!(
            "<item note=\"line1\tline2\nline3   line4 {i}\">x</item>"
        ));
    }
    s.push_str("</root>");
    s
}

/// A flat document of 200 elements, each carrying `n` attributes, for attribute-count scaling.
fn attrs_per_element_n(n: usize) -> String {
    let mut s = String::from("<root>");
    for i in 0..200 {
        s.push_str("<item");
        for a in 0..n {
            s.push_str(&format!(" a{a}=\"{i}\""));
        }
        s.push_str(">x</item>");
    }
    s.push_str("</root>");
    s
}

// Attribute-value normalization: embedded tabs/newlines collapsed to single spaces.
consuming_benchmark!(
    PARSE_ATTRIBUTE_NORMALIZATION,
    register_case_parse_attribute_normalization,
    READER_GROUP,
    "parse_attribute_normalization",
    [normalize(attribute_normalization_document()),],
    fn parse_attribute_normalization(xml: String) -> usize {
        let mut r = StringEventReader::from_str(black_box(&xml));
        let mut acc = 0usize;
        while let Some(ev) = r.next_event() {
            if let XmlEvent::StartElement { attributes, .. } = ev.unwrap().kind() {
                for a in attributes {
                    acc += a.value.len();
                }
            }
        }
        acc
    }
);

// Attribute-count scaling: 4 / 16 / 64 attributes per element (attribute-buffer/scan cost).
consuming_benchmark!(
    PARSE_ATTRIBUTE_COUNT_SCALE,
    register_case_parse_attribute_count_scale,
    READER_GROUP,
    "parse_attribute_count_scale",
    [
        a4(attrs_per_element_n(4)),
        a16(attrs_per_element_n(16)),
        a64(attrs_per_element_n(64)),
    ],
    fn parse_attribute_count_scale(xml: String) -> usize {
        let mut r = StringEventReader::from_str(black_box(&xml));
        let mut acc = 0usize;
        while let Some(ev) = r.next_event() {
            if let XmlEvent::StartElement { attributes, .. } = ev.unwrap().kind() {
                acc += attributes.len();
            }
        }
        acc
    }
);

consuming_benchmark!(
    PARSE_ATTRIBUTE_VALUES,
    register_case_parse_attribute_values,
    READER_GROUP,
    "parse_attribute_values",
    [
        attributes(attribute_document()),
        prefixed_ninth(prefixed_attribute_document()),
    ],
    fn parse_attribute_values(xml: String) -> usize {
        let mut r = StringEventReader::from_str(black_box(&xml));
        let mut acc = 0usize;
        while let Some(event) = r.next_event() {
            if let XmlEvent::StartElement { attributes, .. } = event.unwrap().kind() {
                for attribute in attributes {
                    acc += attribute.value.len();
                }
            }
        }
        acc
    }
);

#[derive(Clone, Copy)]
enum AttributeLookup {
    Absent,
    Namespaced,
    Present,
}

// `Attributes::get` once per start tag; `absent` is the parse-only control, so each lookup costs
// the difference divided by the 501 start tags.
consuming_benchmark!(
    PARSE_ATTRIBUTE_LOOKUPS,
    register_case_parse_attribute_lookups,
    READER_GROUP,
    "parse_attribute_lookups",
    [
        none((attribute_document(), AttributeLookup::Absent)),
        xsi_nil((attribute_document(), AttributeLookup::Namespaced)),
        title((attribute_document(), AttributeLookup::Present)),
    ],
    fn parse_attribute_lookups(input: (String, AttributeLookup)) -> usize {
        const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";
        let (xml, lookup) = input;
        let mut r = StringEventReader::from_str(black_box(&xml));
        let mut acc = 0usize;
        while let Some(event) = r.next_event() {
            if let XmlEvent::StartElement { attributes, .. } = event.unwrap().kind() {
                acc += match black_box(lookup) {
                    AttributeLookup::Absent => attributes.len(),
                    AttributeLookup::Namespaced => {
                        attributes.get(Some(black_box(XSI)), black_box("nil")).map_or(1, str::len)
                    }
                    AttributeLookup::Present => {
                        attributes.get(None, black_box("title")).map_or(1, str::len)
                    }
                };
            }
        }
        acc
    }
);

// Attribute names of 4, 12, and 24 bytes through the cooked reader.
consuming_benchmark!(
    PARSE_ATTRIBUTE_NAME_LENGTH,
    register_case_parse_attribute_name_length,
    READER_GROUP,
    "parse_attribute_name_length",
    [
        n4(attribute_name_length_document(4)),
        n12(attribute_name_length_document(12)),
        n24(attribute_name_length_document(24)),
    ],
    fn parse_attribute_name_length(xml: String) -> usize {
        let mut r = StringEventReader::from_str(black_box(&xml));
        let mut acc = 0usize;
        while let Some(event) = r.next_event() {
            if let XmlEvent::StartElement { attributes, .. } = event.unwrap().kind() {
                for attribute in attributes {
                    acc += attribute.name.local.len() + attribute.value.len();
                }
            }
        }
        acc
    }
);

consuming_benchmark!(
    PARSE_RAW_ATTRIBUTE_VALUES,
    register_case_parse_raw_attribute_values,
    READER_GROUP,
    "parse_raw_attribute_values",
    [attributes(attribute_document()),],
    fn parse_raw_attribute_values(xml: String) -> usize {
        bench_reader::raw_attribute_value_bytes(black_box(&xml), false)
    }
);

consuming_benchmark!(
    PARSE_QUICK_XML_ATTRIBUTE_VALUES,
    register_case_parse_quick_xml_attribute_values,
    READER_GROUP,
    "parse_quick_xml_attribute_values",
    [attributes(attribute_document()),],
    fn parse_quick_xml_attribute_values(xml: String) -> usize {
        use quick_xml::events::Event;

        let mut reader = quick_xml::Reader::from_str(black_box(&xml));
        reader.config_mut().enable_all_checks(false);
        let mut acc = 0usize;
        loop {
            match reader.read_event() {
                Ok(Event::Start(event) | Event::Empty(event)) => {
                    let mut attributes = event.attributes();
                    attributes.with_checks(false);
                    for attribute in attributes {
                        acc += attribute
                            .unwrap()
                            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                            .unwrap()
                            .len();
                    }
                }
                Ok(Event::Eof) => break,
                Ok(_) => {}
                Err(error) => panic!("quick-xml failed: {error}"),
            }
        }
        acc
    }
);
