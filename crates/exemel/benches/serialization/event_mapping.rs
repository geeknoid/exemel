const NS: &str = "urn:fields";

trait Fixture: serialization::FromXmlEvents + serialization::ToXmlEvents {
    const GROUPS: usize;
    fn check(&self, attributes: usize);
}

macro_rules! field {
    ($group:ident, $field:ident, $index:literal, $alias:literal) => {
        #[derive(FromXmlEvents, ToXmlEvents)]
        struct $group {
            #[xml(attribute, namespace = "urn:fields", prefix = "a", alias = $alias)]
            $field: Option<u32>,
        }
        impl $group {
            fn check(&self, attributes: usize) {
                assert_eq!(self.$field, (attributes > $index).then_some($index + 1));
            }
        }
    };
}
field!(G0, a0, 0, "legacy-a0");
field!(G1, a1, 1, "legacy-a1");
field!(G2, a2, 2, "legacy-a2");
field!(G3, a3, 3, "legacy-a3");
field!(G4, a4, 4, "legacy-a4");
field!(G5, a5, 5, "legacy-a5");
field!(G6, a6, 6, "legacy-a6");
field!(G7, a7, 7, "legacy-a7");
field!(G8, a8, 8, "legacy-a8");
field!(G9, a9, 9, "legacy-a9");
field!(G10, a10, 10, "legacy-a10");
field!(G11, a11, 11, "legacy-a11");
field!(G12, a12, 12, "legacy-a12");
field!(G13, a13, 13, "legacy-a13");
field!(G14, a14, 14, "legacy-a14");
field!(G15, a15, 15, "legacy-a15");
field!(G16, a16, 16, "legacy-a16");
field!(G17, a17, 17, "legacy-a17");
field!(G18, a18, 18, "legacy-a18");
field!(G19, a19, 19, "legacy-a19");
field!(G20, a20, 20, "legacy-a20");
field!(G21, a21, 21, "legacy-a21");
field!(G22, a22, 22, "legacy-a22");
field!(G23, a23, 23, "legacy-a23");
field!(G24, a24, 24, "legacy-a24");
field!(G25, a25, 25, "legacy-a25");
field!(G26, a26, 26, "legacy-a26");
field!(G27, a27, 27, "legacy-a27");
field!(G28, a28, 28, "legacy-a28");
field!(G29, a29, 29, "legacy-a29");
field!(G30, a30, 30, "legacy-a30");
field!(G31, a31, 31, "legacy-a31");

fn check_captured(captured: &UnknownAttributes, attributes: usize, groups: usize) {
    assert_eq!(captured.0.len(), attributes.saturating_sub(groups));
    for (index, (name, value)) in (groups..attributes).zip(&captured.0) {
        assert_eq!(name.as_name().local, format!("a{index}"));
        assert_eq!(name.as_name().namespace, Some(NS));
        assert_eq!(value, &(index + 1).to_string());
    }
}

macro_rules! flattened {
    ($name:ident, $groups:literal; $($field:ident: $group:ident),+) => {
        #[derive(FromXmlEvents, ToXmlEvents)]
        struct $name {
            #[xml(catch_all = "attributes")]
            rest: UnknownAttributes,
            $(#[xml(flatten)] $field: $group,)+
        }
        impl Fixture for $name {
            const GROUPS: usize = $groups;
            fn check(&self, attributes: usize) {
                $(self.$field.check(attributes);)+
                check_captured(&self.rest, attributes, Self::GROUPS);
            }
        }
    };
}
flattened!(Flat1, 1; g0: G0);
flattened!(Flat8, 8; g0: G0, g1: G1, g2: G2, g3: G3, g4: G4, g5: G5, g6: G6, g7: G7);
flattened!(Flat32, 32;
    g0: G0, g1: G1, g2: G2, g3: G3, g4: G4, g5: G5, g6: G6, g7: G7,
    g8: G8, g9: G9, g10: G10, g11: G11, g12: G12, g13: G13, g14: G14, g15: G15,
    g16: G16, g17: G17, g18: G18, g19: G19, g20: G20, g21: G21, g22: G22, g23: G23,
    g24: G24, g25: G25, g26: G26, g27: G27, g28: G28, g29: G29, g30: G30, g31: G31
);

#[derive(FromXmlEvents, ToXmlEvents)]
struct Ordinary {
    #[xml(attribute, namespace = "urn:fields", prefix = "a", alias = "legacy-a0")]
    a0: Option<u32>,
}
impl Fixture for Ordinary {
    const GROUPS: usize = 1;
    fn check(&self, attributes: usize) {
        assert_eq!(self.a0, (attributes > 0).then_some(1));
    }
}

#[derive(FromXmlEvents)]
#[xml(deny_unknown)]
struct Strict {
    #[xml(flatten)]
    field: G0,
}
#[derive(FromXmlEvents)]
struct Ignoring {
    #[xml(flatten)]
    field: G0,
}

fn controls() {
    for (xml, expected) in [
        (
            "<r extra='2' xmlns:a='urn:fields' a:a0='bad'/>",
            "unknown field 'extra'",
        ),
        (
            "<r xmlns:a='urn:fields' a:a0='1' a:legacy-a0='2'/>",
            "field.a0: duplicate field 'a0'",
        ),
    ] {
        let error = <Strict as serialization::FromXmlEvents>::from_xml_str(xml)
            .err()
            .unwrap();
        assert_eq!(error.to_string(), expected);
    }
    let ignored = <Ignoring as serialization::FromXmlEvents>::from_xml_str(
        "<r xmlns:q='urn:fields' q:legacy-a0='7' extra='ignored'/>",
    )
    .unwrap();
    assert_eq!(ignored.field.a0, Some(7));
}

fn input(attributes: usize, groups: usize, aliases: bool) -> String {
    let mut xml = format!("<r xmlns:q='{NS}'");
    for index in 0..attributes {
        let alias = if aliases && index < groups {
            "legacy-"
        } else {
            ""
        };
        write!(xml, " q:{alias}a{index}='{}'", index + 1).unwrap();
    }
    xml.push_str("/>");
    xml
}

fn decode<T: serialization::FromXmlEvents>(events: &Corpus<'_>) -> T {
    let mut decoder = T::decoder();
    for event in events.iter() {
        decoder.push(&event).unwrap();
    }
    decoder.finish().unwrap()
}

fn encoded<T: Fixture>(value: &T, records: usize, retain: bool) -> (usize, Vec<BytesView>) {
    let memory = GlobalPool::new();
    let mut retained = Vec::new();
    let mut length = 0;
    for _ in 0..records {
        let mut writer = EventWriter::new(&memory);
        let mut encoder = value.encoder(XmlName::new("r"));
        while let Some(event) = encoder.next_event().unwrap() {
            for chunk in writer.push(&event).unwrap() {
                let mut chunk = chunk.unwrap();
                length += chunk.len();
                if retain {
                    retained.push(chunk);
                } else {
                    chunk.consume_all_slices(|bytes| {
                        black_box(bytes);
                    });
                }
            }
        }
        if let Some(mut chunk) = writer.finish().unwrap() {
            length += chunk.len();
            if retain {
                retained.push(chunk);
            } else {
                chunk.consume_all_slices(|bytes| {
                    black_box(bytes);
                });
            }
        }
    }
    (length, retained)
}

struct MappingCase<T> {
    xml: String,
    events: Corpus<'static>,
    value: T,
    records: usize,
    encoded_len: usize,
}

impl<T: Fixture> MappingCase<T> {
    fn new(attributes: usize, records: usize) -> Self {
        controls();
        let xml = input(attributes, T::GROUPS, false);
        let events = Corpus::parse_owned(&xml).unwrap();
        let value = decode::<T>(&events);
        value.check(attributes);
        <T as serialization::FromXmlEvents>::from_xml_str(input(attributes, T::GROUPS, true))
            .unwrap()
            .check(attributes);
        let (encoded_len, chunks) = encoded(&value, 1, true);
        let mut bytes = Vec::new();
        for mut chunk in chunks {
            chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
        }
        assert_eq!(encoded_len, bytes.len());
        <T as serialization::FromXmlEvents>::from_xml_str(str::from_utf8(&bytes).unwrap())
            .unwrap()
            .check(attributes);
        assert_eq!(encoded(&value, 1, false).0, encoded_len);
        Self {
            xml,
            events,
            value,
            records,
            encoded_len,
        }
    }
}

macro_rules! mapping_benchmark {
    ($identity:ident, $register:ident, $name:literal, $fixture:ty,
     fn $function:ident($case:ident) $(-> $output:ty)? $body:block) => {
        prepared_benchmark!(
            $identity, $register, MAPPING_GROUP, $name,
            [
                attributes_0_records_1(MappingCase::<$fixture>::new(0, 1)),
                attributes_8_records_1(MappingCase::<$fixture>::new(8, 1)),
                attributes_64_records_1(MappingCase::<$fixture>::new(64, 1)),
                attributes_256_records_1(MappingCase::<$fixture>::new(256, 1)),
                attributes_0_records_10000(MappingCase::<$fixture>::new(0, 10_000)),
                attributes_8_records_10000(MappingCase::<$fixture>::new(8, 10_000)),
                attributes_64_records_10000(MappingCase::<$fixture>::new(64, 10_000)),
                attributes_256_records_10000(MappingCase::<$fixture>::new(256, 10_000)),
            ],
            fn $function($case: &MappingCase<$fixture>) $(-> $output)? $body
        );
    };
}

macro_rules! mapping_benchmarks {
    (
        $fixture:ty,
        $prepared_id:ident, $register_prepared:ident, $prepared:ident, $prepared_name:literal,
        $parse_id:ident, $register_parse:ident, $parse:ident, $parse_name:literal,
        $streamed_id:ident, $register_streamed:ident, $streamed:ident, $streamed_name:literal,
        $retained_id:ident, $register_retained:ident, $retained:ident, $retained_name:literal
    ) => {
        mapping_benchmark!(
            $prepared_id, $register_prepared, $prepared_name, $fixture,
            fn $prepared(case) {
                for _ in 0..case.records {
                    black_box(decode::<$fixture>(black_box(&case.events)));
                }
            }
        );
        mapping_benchmark!(
            $parse_id, $register_parse, $parse_name, $fixture,
            fn $parse(case) {
                for _ in 0..case.records {
                    black_box(
                        <$fixture as serialization::FromXmlEvents>::from_xml_str(black_box(&case.xml))
                            .unwrap(),
                    );
                }
            }
        );
        mapping_benchmark!(
            $streamed_id, $register_streamed, $streamed_name, $fixture,
            fn $streamed(case) -> usize {
                let output = encoded(black_box(&case.value), case.records, false);
                assert_eq!(output.0, case.encoded_len * case.records);
                let length = output.0;
                drop(black_box(output));
                length
            }
        );
        mapping_benchmark!(
            $retained_id, $register_retained, $retained_name, $fixture,
            fn $retained(case) -> usize {
                let output = encoded(black_box(&case.value), case.records, true);
                assert_eq!(output.0, case.encoded_len * case.records);
                let length = output.0;
                drop(black_box(output));
                length
            }
        );
    };
}

mapping_benchmarks!(
    Ordinary,
    ORDINARY_PREPARED_DECODE,
    register_ordinary_prepared_decode,
    ordinary_prepared_decode,
    "ordinary/prepared_decode_drop",
    ORDINARY_PARSE_DECODE,
    register_ordinary_parse_decode,
    ordinary_parse_decode,
    "ordinary/parse_decode_drop",
    ORDINARY_ENCODE_STREAMED,
    register_ordinary_encode_streamed,
    ordinary_encode_streamed,
    "ordinary/encode_streamed",
    ORDINARY_ENCODE_RETAINED,
    register_ordinary_encode_retained,
    ordinary_encode_retained,
    "ordinary/encode_retained"
);
mapping_benchmarks!(
    Flat1,
    FLAT1_PREPARED_DECODE,
    register_flat1_prepared_decode,
    flat1_prepared_decode,
    "flat1/prepared_decode_drop",
    FLAT1_PARSE_DECODE,
    register_flat1_parse_decode,
    flat1_parse_decode,
    "flat1/parse_decode_drop",
    FLAT1_ENCODE_STREAMED,
    register_flat1_encode_streamed,
    flat1_encode_streamed,
    "flat1/encode_streamed",
    FLAT1_ENCODE_RETAINED,
    register_flat1_encode_retained,
    flat1_encode_retained,
    "flat1/encode_retained"
);
mapping_benchmarks!(
    Flat8,
    FLAT8_PREPARED_DECODE,
    register_flat8_prepared_decode,
    flat8_prepared_decode,
    "flat8/prepared_decode_drop",
    FLAT8_PARSE_DECODE,
    register_flat8_parse_decode,
    flat8_parse_decode,
    "flat8/parse_decode_drop",
    FLAT8_ENCODE_STREAMED,
    register_flat8_encode_streamed,
    flat8_encode_streamed,
    "flat8/encode_streamed",
    FLAT8_ENCODE_RETAINED,
    register_flat8_encode_retained,
    flat8_encode_retained,
    "flat8/encode_retained"
);
mapping_benchmarks!(
    Flat32,
    FLAT32_PREPARED_DECODE,
    register_flat32_prepared_decode,
    flat32_prepared_decode,
    "flat32/prepared_decode_drop",
    FLAT32_PARSE_DECODE,
    register_flat32_parse_decode,
    flat32_parse_decode,
    "flat32/parse_decode_drop",
    FLAT32_ENCODE_STREAMED,
    register_flat32_encode_streamed,
    flat32_encode_streamed,
    "flat32/encode_streamed",
    FLAT32_ENCODE_RETAINED,
    register_flat32_encode_retained,
    flat32_encode_retained,
    "flat32/encode_retained"
);
