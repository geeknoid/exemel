#[derive(FromXmlEvents)]
#[xml(tag = "kind")]
enum Immediate {
    Ready {
        #[xml(catch_all = "attributes")]
        attributes: UnknownAttributes,
    },
    Idle,
}

#[derive(FromXmlEvents)]
#[xml(tag = "kind", tag_child)]
enum Deferred {
    Ready {
        #[xml(catch_all = "attributes")]
        attributes: UnknownAttributes,
    },
    Idle,
}

struct TaggedCase {
    xml: String,
    events: Corpus<'static>,
}

impl TaggedCase {
    fn new<T: serialization::FromXmlEvents>(
        attributes: usize,
        escaped: bool,
        child: bool,
        ready: fn(T) -> Option<UnknownAttributes>,
    ) -> Self {
        let mut xml = String::from("<r");
        let separator = if escaped { "&amp;" } else { "-" };
        for index in 0..attributes {
            write!(xml, " a{index}='value{separator}{index}'").unwrap();
        }
        xml.push_str(if child {
            "><kind>Ready</kind></r>"
        } else {
            " kind='Ready'/>"
        });
        let events = Corpus::parse_owned(&xml).unwrap();
        for decoded in [decode::<T>(&events), T::from_xml_str(&xml).unwrap()] {
            let payload = ready(decoded).unwrap();
            assert_eq!(payload.0.len(), attributes);
            for (index, (name, value)) in payload.0.iter().enumerate() {
                assert_eq!(name.as_name().local, format!("a{index}"));
                assert_eq!(name.as_name().namespace, None);
                let expected = if escaped { '&' } else { '-' };
                assert_eq!(value, &format!("value{expected}{index}"));
            }
        }
        Self { xml, events }
    }
}

macro_rules! tagged_benchmark {
    ($identity:ident, $register:ident, $name:literal, $fixture:ident,
     fn $function:ident($case:ident) $body:block) => {
        prepared_benchmark!(
            $identity, $register, MAPPING_GROUP, $name,
            [
                plain_0($fixture::case(0, false)),
                plain_8($fixture::case(8, false)),
                plain_32($fixture::case(32, false)),
                escaped_0($fixture::case(0, true)),
                escaped_8($fixture::case(8, true)),
                escaped_32($fixture::case(32, true)),
            ],
            fn $function($case: &TaggedCase) $body
        );
    };
}

macro_rules! tagged_benchmarks {
    ($fixture:ident, $child:literal,
     $prepared_id:ident, $register_prepared:ident, $prepared:ident, $prepared_name:literal,
     $parse_id:ident, $register_parse:ident, $parse:ident, $parse_name:literal) => {
        impl $fixture {
            fn case(attributes: usize, escaped: bool) -> TaggedCase {
                TaggedCase::new(attributes, escaped, $child, |value| match value {
                    Self::Ready { attributes } => Some(attributes),
                    Self::Idle => None,
                })
            }
        }
        tagged_benchmark!(
            $prepared_id, $register_prepared, $prepared_name, $fixture,
            fn $prepared(case) {
                black_box(decode::<$fixture>(black_box(&case.events)));
            }
        );
        tagged_benchmark!(
            $parse_id, $register_parse, $parse_name, $fixture,
            fn $parse(case) {
                black_box(
                    <$fixture as serialization::FromXmlEvents>::from_xml_str(black_box(&case.xml))
                        .unwrap(),
                );
            }
        );
    };
}

tagged_benchmarks!(
    Immediate,
    false,
    TAGGED_IMMEDIATE_PREPARED,
    register_immediate_prepared,
    immediate_prepared,
    "tagged/immediate/prepared_decode_drop",
    TAGGED_IMMEDIATE_PARSE,
    register_immediate_parse,
    immediate_parse,
    "tagged/immediate/parse_decode_drop"
);
tagged_benchmarks!(
    Deferred,
    true,
    TAGGED_DEFERRED_PREPARED,
    register_deferred_prepared,
    deferred_prepared,
    "tagged/deferred/prepared_decode_drop",
    TAGGED_DEFERRED_PARSE,
    register_deferred_parse,
    deferred_parse,
    "tagged/deferred/parse_decode_drop"
);
