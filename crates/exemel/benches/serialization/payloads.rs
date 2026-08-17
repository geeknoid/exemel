#[derive(ToXmlElement)]
struct BinaryPayload {
    binary: serialization::Binary<Vec<u8>>,
    hex: serialization::Hex<Vec<u8>>,
}

#[derive(ToXmlElement)]
struct BinaryPayloads {
    payload: Vec<BinaryPayload>,
}

fn binary_payloads(len: usize) -> BinaryPayloads {
    let bytes = |seed: usize| -> Vec<u8> {
        (0..len)
            .map(|i| u8::try_from((i * 31 + seed) % 256).unwrap())
            .collect()
    };
    BinaryPayloads {
        payload: (0..100)
            .map(|seed| BinaryPayload {
                binary: serialization::Binary(bytes(seed)),
                hex: serialization::Hex(bytes(seed + 1)),
            })
            .collect(),
    }
}

consuming_benchmark!(
    TO_XML_BINARY,
    register_to_xml_binary,
    DERIVE_GROUP,
    "to_xml_binary",
    [
        bytes64(binary_payloads(64)),
        kib4(binary_payloads(4_096)),
        kib64(binary_payloads(65_536)),
    ],
    fn to_xml_binary(r: BinaryPayloads) -> usize {
        black_box(
            r.to_xml_element_string(XmlName::new(black_box("payloads")))
                .unwrap(),
        )
        .len()
    }
);

#[derive(FromXmlEvents)]
struct CapturedRecords {
    #[xml(catch_all = "children")]
    children: serialization::UnknownChildren,
}

fn captured_xml(attributes: usize) -> String {
    let mut xml = String::from("<records>");
    for record in 0..100 {
        xml.push_str("<record");
        for attribute in 0..attributes {
            write!(xml, r#" a{attribute}="value {record}-{attribute}""#).unwrap();
        }
        write!(xml, "><name>record {record}</name></record>").unwrap();
    }
    xml.push_str("</records>");
    xml
}

consuming_benchmark!(
    FROM_XML_CAPTURE,
    register_from_xml_capture,
    DERIVE_GROUP,
    "from_xml_capture",
    [attrs4(captured_xml(4)), attrs40(captured_xml(40))],
    fn from_xml_capture(xml: String) -> usize {
        CapturedRecords::from_bytes(black_box(xml.as_bytes()))
            .unwrap()
            .children
            .0
            .len()
    }
);
