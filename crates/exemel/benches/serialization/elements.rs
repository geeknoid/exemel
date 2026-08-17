#[derive(ToXmlElement, FromXmlElement)]
struct Record {
    id: u32,
    name: String,
    active: bool,
}

fn record() -> Record {
    Record {
        id: 42,
        name: "example".into(),
        active: true,
    }
}

consuming_benchmark!(
    TO_XML,
    register_to_xml,
    DERIVE_GROUP,
    "to_xml",
    [
        to(record()),
        text64k(Record { name: "x".repeat(64 * 1024), ..record() }),
        escaped64k(Record { name: "abc<&>\r".repeat(8192), ..record() }),
    ],
    fn to_xml(r: Record) -> usize {
        black_box(
            r.to_xml_element_string(XmlName::new(black_box("record")))
                .unwrap(),
        )
        .len()
    }
);

consuming_benchmark!(
    FROM_XML,
    register_from_xml,
    DERIVE_GROUP,
    "from_xml",
    [from(
        record()
            .to_xml_element_string(XmlName::new("record"))
            .unwrap()
    )],
    fn from_xml(xml: String) -> u32 {
        Record::from_xml(black_box(&xml)).unwrap().id
    }
);

#[derive(ToXmlElement, FromXmlElement)]
struct AttrRecord {
    #[xml(attribute)]
    id: u32,
    #[xml(attribute, rename = "class")]
    kind: String,
    #[xml(attribute)]
    priority: i32,
    #[xml(attribute)]
    weight: f64,
    #[xml(attribute)]
    enabled: bool,
    name: String,
}

fn attr_record() -> AttrRecord {
    AttrRecord {
        id: 7,
        kind: "widget".into(),
        priority: -3,
        weight: 1.5,
        enabled: true,
        name: "front".into(),
    }
}

consuming_benchmark!(
    TO_XML_ATTRIBUTES,
    register_to_xml_attributes,
    DERIVE_GROUP,
    "to_xml_attributes",
    [
        to(attr_record()),
        text64k(AttrRecord { kind: "x".repeat(64 * 1024), ..attr_record() }),
        escaped64k(AttrRecord { kind: "abc<&>\"\t\n\r".repeat(8192), ..attr_record() }),
    ],
    fn to_xml_attributes(r: AttrRecord) -> usize {
        black_box(
            r.to_xml_element_string(XmlName::new(black_box("record")))
                .unwrap(),
        )
        .len()
    }
);

consuming_benchmark!(
    FROM_XML_ATTRIBUTES,
    register_from_xml_attributes,
    DERIVE_GROUP,
    "from_xml_attributes",
    [from(
        attr_record()
            .to_xml_element_string(XmlName::new("record"))
            .unwrap()
    )],
    fn from_xml_attributes(xml: String) -> u32 {
        AttrRecord::from_xml(black_box(&xml)).unwrap().id
    }
);

#[derive(ToXmlElement, FromXmlElement)]
struct Author {
    #[xml(text)]
    name: String,
}

#[derive(ToXmlElement, FromXmlElement)]
struct NestedRecord {
    #[xml(attribute)]
    id: u32,
    title: String,
    author: Author,
    tag: Vec<String>,
    note: Option<String>,
}

fn nested_record() -> NestedRecord {
    NestedRecord {
        id: 1,
        title: "Book".into(),
        author: Author { name: "Ada".into() },
        tag: vec!["fiction".into(), "classic".into()],
        note: Some("first edition".into()),
    }
}

consuming_benchmark!(
    TO_XML_NESTED,
    register_to_xml_nested,
    DERIVE_GROUP,
    "to_xml_nested",
    [to(nested_record())],
    fn to_xml_nested(r: NestedRecord) -> usize {
        black_box(
            r.to_xml_element_string(XmlName::new(black_box("book")))
                .unwrap(),
        )
        .len()
    }
);

consuming_benchmark!(
    FROM_XML_NESTED,
    register_from_xml_nested,
    DERIVE_GROUP,
    "from_xml_nested",
    [from(
        nested_record()
            .to_xml_element_string(XmlName::new("book"))
            .unwrap()
    )],
    fn from_xml_nested(xml: String) -> usize {
        NestedRecord::from_xml(black_box(&xml)).unwrap().tag.len()
    }
);

#[derive(ToXmlElement, FromXmlElement)]
#[xml(rename = "Root", namespace = "urn:root", prefix = "r")]
struct NamespacedRecord {
    #[xml(namespace = "urn:meta", prefix = "m", rename = "code")]
    code: String,
    #[xml(attribute, namespace = "urn:ids", prefix = "i", rename = "id")]
    id: u32,
}

fn namespaced_record() -> NamespacedRecord {
    NamespacedRecord {
        code: "A1".into(),
        id: 99,
    }
}

consuming_benchmark!(
    TO_XML_NAMESPACED,
    register_to_xml_namespaced,
    DERIVE_GROUP,
    "to_xml_namespaced",
    [to(namespaced_record())],
    fn to_xml_namespaced(r: NamespacedRecord) -> usize {
        black_box(
            r.to_xml_element_string(XmlName::new(black_box("ignored")))
                .unwrap(),
        )
        .len()
    }
);

consuming_benchmark!(
    FROM_XML_NAMESPACED,
    register_from_xml_namespaced,
    DERIVE_GROUP,
    "from_xml_namespaced",
    [from(
        namespaced_record()
            .to_xml_element_string(XmlName::new("ignored"))
            .unwrap()
    )],
    fn from_xml_namespaced(xml: String) -> u32 {
        NamespacedRecord::from_xml(black_box(&xml)).unwrap().id
    }
);

#[derive(FromXmlElement)]
#[xml(deny_unknown)]
struct StrictRecord {
    #[xml(attribute)]
    id: u32,
    name: String,
    active: bool,
}

fn strict_xml() -> String {
    r#"<record id="1"><name>svc</name><active>true</active></record>"#.to_string()
}

consuming_benchmark!(
    FROM_XML_DENY_UNKNOWN,
    register_from_xml_deny_unknown,
    DERIVE_GROUP,
    "from_xml_deny_unknown",
    [strict(strict_xml())],
    fn from_xml_deny_unknown(xml: String) -> u32 {
        StrictRecord::from_xml(black_box(&xml)).unwrap().id
    }
);

#[derive(ToXmlElement, FromXmlElement)]
struct ScaleRecord {
    #[xml(attribute)]
    id: u32,
    tag: Vec<String>,
}

fn scale_record(n: usize) -> ScaleRecord {
    ScaleRecord {
        id: 1,
        tag: (0..n).map(|i| format!("tag-{i}")).collect(),
    }
}

fn scale_xml(n: usize) -> String {
    scale_record(n)
        .to_xml_element_string(XmlName::new("record"))
        .unwrap()
}

consuming_benchmark!(
    TO_XML_SCALE,
    register_to_xml_scale,
    DERIVE_GROUP,
    "to_xml_scale",
    [
        x1(scale_record(5)),
        x10(scale_record(50)),
        x100(scale_record(500))
    ],
    fn to_xml_scale(r: ScaleRecord) -> usize {
        black_box(
            r.to_xml_element_string(XmlName::new(black_box("record")))
                .unwrap(),
        )
        .len()
    }
);

consuming_benchmark!(
    FROM_XML_SCALE,
    register_from_xml_scale,
    DERIVE_GROUP,
    "from_xml_scale",
    [
        n0(scale_xml(0)),
        n1(scale_xml(1)),
        x1(scale_xml(5)),
        n16(scale_xml(16)),
        x10(scale_xml(50)),
        x100(scale_xml(500)),
        n1024(scale_xml(1_024)),
    ],
    fn from_xml_scale(xml: String) -> usize {
        ScaleRecord::from_xml(black_box(&xml)).unwrap().tag.len()
    }
);

#[derive(FromXmlElement)]
struct AttributeScalar {
    #[xml(attribute)]
    value: String,
}

#[derive(FromXmlElement)]
struct ElementScalar {
    value: String,
}

#[derive(FromXmlElement)]
struct DirectTextScalar {
    #[xml(text)]
    value: String,
}

#[derive(Clone, Copy)]
enum ScalarShape {
    Attribute,
    Element,
    DirectText,
    MixedContent,
}

fn scalar_xml(shape: ScalarShape, len: usize) -> (ScalarShape, String) {
    let value = "x".repeat(len);
    let xml = match shape {
        ScalarShape::Attribute => format!(r#"<r value="{value}"/>"#),
        ScalarShape::Element => format!("<r><value>{value}</value></r>"),
        ScalarShape::DirectText => format!("<r>{value}</r>"),
        ScalarShape::MixedContent => {
            let split = value.len() / 2;
            format!(
                "<r><value>{}<part/>{}</value></r>",
                &value[..split],
                &value[split..]
            )
        }
    };
    (shape, xml)
}

consuming_benchmark!(
    FROM_XML_SCALAR,
    register_from_xml_scalar,
    DERIVE_GROUP,
    "from_xml_scalar",
    [
        attribute_16(scalar_xml(ScalarShape::Attribute, 16)),
        attribute_16k(scalar_xml(ScalarShape::Attribute, 16_384)),
        element_16(scalar_xml(ScalarShape::Element, 16)),
        element_16k(scalar_xml(ScalarShape::Element, 16_384)),
        direct_text_16(scalar_xml(ScalarShape::DirectText, 16)),
        direct_text_16k(scalar_xml(ScalarShape::DirectText, 16_384)),
        mixed_16(scalar_xml(ScalarShape::MixedContent, 16)),
        mixed_16k(scalar_xml(ScalarShape::MixedContent, 16_384)),
    ],
    fn from_xml_scalar((shape, xml): (ScalarShape, String)) -> usize {
        match shape {
            ScalarShape::Attribute => AttributeScalar::from_xml(black_box(&xml))
                .unwrap()
                .value
                .len(),
            ScalarShape::Element | ScalarShape::MixedContent => {
                ElementScalar::from_xml(black_box(&xml))
                    .unwrap()
                    .value
                    .len()
            }
            ScalarShape::DirectText => DirectTextScalar::from_xml(black_box(&xml))
                .unwrap()
                .value
                .len(),
        }
    }
);
