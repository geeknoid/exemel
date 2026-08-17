//! Map and set representations, duplicate handling, and bounded incremental processing.
#![expect(clippy::unwrap_used, clippy::panic, reason = "contract assertions")]
#![cfg_attr(
    all(feature = "readwrite-dom", feature = "std"),
    expect(
        clippy::semicolon_outside_block,
        reason = "feature-gated assertion blocks contain statements, not returned unit values"
    )
)]

use std::collections::{BTreeMap, BTreeSet};

use exemel::model::XmlName;
use exemel::serialization::{
    AttributeMap, Error, FromXmlEvents, FromXmlValue, Limit, Limits, ParseValueError, PathSegment,
    Sequence, SortedMap, SortedSet, ToXmlEvents, ToXmlValue,
};
#[cfg(feature = "readwrite-dom")]
use exemel::serialization::{FromXmlElement, ToXmlElement};

use crate::support::{all, assert_limit, decode, event_copy, output_error};
use core::fmt;
use core::mem;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::ElementMut;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::NodeMut;
#[cfg(feature = "std")]
use exemel::model::EventKind;
#[cfg(feature = "readwrite-dom")]
use exemel::serialization::Context;
use exemel::serialization::EventSource;

#[test]
fn map_entry_framing_ignores_whitespace_comments_and_instructions() {
    let expected = BTreeMap::from([("a".to_owned(), 7u32)]);
    let xml = "<v><entry> <!--before--><key>a</key> <?pi data?><value>7</value> </entry></v>";
    assert_eq!(
        decode::<BTreeMap<String, u32>>(xml, &Limits::default()).unwrap(),
        expected
    );
    let xml = "<v><entry key='a'> <!--before--><?pi data?><value>7</value> </entry></v>";
    assert_eq!(
        decode::<AttributeMap<BTreeMap<String, u32>>>(xml, &Limits::default())
            .unwrap()
            .into_inner(),
        expected
    );
}

#[test]
fn sorted_adapters_are_opt_in_and_budgeted() {
    all(&SortedMap::new(BTreeMap::from([
        (3u32, "c".to_owned()),
        (1, "a".to_owned()),
    ])));
    all(&SortedSet::new(BTreeSet::from([3u32, 1])));
    let sorted = SortedSet::new(vec![3u32, 1, 2]);
    assert_eq!(event_copy(&sorted).0, [1, 2, 3]);
    assert_eq!(sorted.value(), &[3, 1, 2]);
    assert_eq!(sorted.clone().into_inner(), [3, 1, 2]);
    let limits = Limits::default().with_buffered_bytes(mem::size_of::<&u32>() * 3);
    let mut encoder = sorted.encoder_with_limits(XmlName::new("v"), limits);
    while encoder.next_event().unwrap().is_some() {}
    let limits = limits.with_buffered_bytes(mem::size_of::<&u32>() * 3 - 1);
    assert!(matches!(
        output_error(&sorted, &limits).cause(),
        Error::LimitExceeded {
            limit: Limit::BufferedBytes,
            ..
        }
    ));
    let limits = Limits::default().with_collection_entries(2);
    assert!(matches!(
        output_error(&sorted, &limits).cause(),
        Error::LimitExceeded {
            limit: Limit::CollectionEntries,
            ..
        }
    ));
    #[cfg(feature = "readwrite-dom")]
    let _error = sorted
        .to_xml_document_with_limits(XmlName::new("v"), limits)
        .unwrap_err();
    let map = SortedMap::new(BTreeMap::from([(2u32, 0u32), (10, 0)]));
    let exact = mem::size_of::<(&u32, &u32)>() * 2;
    for maximum in [exact - 1, exact, exact + 1] {
        let limits = Limits::default().with_buffered_bytes(maximum);
        if maximum < exact {
            assert!(matches!(
                output_error(&map, &limits).cause(),
                Error::LimitExceeded {
                    limit: Limit::BufferedBytes,
                    ..
                }
            ));
        } else {
            let mut encoder = map.encoder_with_limits(XmlName::new("v"), limits);
            while encoder.next_event().unwrap().is_some() {}
        }
        #[cfg(feature = "readwrite-dom")]
        assert_eq!(
            map.to_xml_document_with_limits(XmlName::new("v"), limits)
                .is_ok(),
            maximum >= exact
        );
    }
    #[cfg(feature = "readwrite-dom")]
    {
        let xml = map.to_xml_element_string(XmlName::new("v")).unwrap();
        assert!(xml.find(">2</key>").unwrap() < xml.find(">10</key>").unwrap());
    }
    #[cfg(all(feature = "std", feature = "readwrite-dom"))]
    {
        use std::collections::{HashMap, HashSet};
        let a = HashMap::from([(9u32, "z".to_owned()), (1, "a".to_owned())]);
        let b = HashMap::from([(1u32, "a".to_owned()), (9, "z".to_owned())]);
        all(&SortedMap::new(a.clone()));
        assert_eq!(
            SortedMap::new(a.clone())
                .to_xml_element_string(XmlName::new("v"))
                .unwrap(),
            SortedMap::new(b)
                .to_xml_element_string(XmlName::new("v"))
                .unwrap()
        );
        let xml = a.to_xml_element_string(XmlName::new("v")).unwrap();
        let first = *a.keys().next().unwrap();
        assert!(xml.find(&format!(">{first}</key>")).unwrap() < xml.rfind("</key>").unwrap());
        all(&SortedSet::new(HashSet::from([9u32, 1])));
        let xml = SortedSet::new(HashSet::from([9u32, 1]))
            .to_xml_element_string(XmlName::new("v"))
            .unwrap();
        assert_eq!(Vec::<u32>::from_xml(xml).unwrap(), [1, 9]);
    }
}

fn events_round_trip<T>(value: &T)
where
    T: FromXmlEvents + ToXmlEvents + fmt::Debug + PartialEq,
{
    let mut encoder = value.encoder(XmlName {
        local: "map",
        namespace: Some("urn:map"),
        prefix: None,
    });
    let mut decoder = T::decoder();
    while let Some(frame) = encoder.next_event().unwrap() {
        decoder.push(&frame).unwrap();
    }
    assert_eq!(decoder.finish().unwrap(), *value);
}

#[cfg(feature = "readwrite-dom")]
fn dom_round_trip<T>(value: &T)
where
    T: FromXmlElement + ToXmlElement + FromXmlEvents + fmt::Debug + PartialEq,
{
    let name = XmlName {
        local: "map",
        namespace: Some("urn:map"),
        prefix: None,
    };
    let mut xml = String::new();
    value.write_xml_element(name, &mut xml).unwrap();
    assert_eq!(T::from_xml(&xml).unwrap(), *value, "{xml}");
    assert_eq!(decode::<T>(&xml, &Limits::default()).unwrap(), *value);
    let mut doc = Document::new().unwrap();
    value
        .append_xml_element(&mut doc.root_mut().into_node(), name)
        .unwrap();
    assert_eq!(
        T::from_xml_element(doc.document_element().unwrap()).unwrap(),
        *value
    );
}

fn assert_input<T>(xml: &str, expected: &T)
where
    T: FromXmlEvents + fmt::Debug + PartialEq,
{
    assert_eq!(decode::<T>(xml, &Limits::default()).unwrap(), *expected);
}

#[test]
fn shape_supports_empty_structured_and_nullable_keys_and_values() {
    let map = BTreeMap::from([
        (vec![], None),
        (vec![1, 2], Some(vec![])),
        (vec![3], Some(vec![String::from("a&b"), String::new()])),
    ]);
    events_round_trip(&map);
    #[cfg(feature = "readwrite-dom")]
    dom_round_trip(&map);

    let nullable_keys = BTreeMap::from([(None::<String>, 1), (Some(String::new()), 2)]);
    events_round_trip(&nullable_keys);
    #[cfg(feature = "readwrite-dom")]
    dom_round_trip(&nullable_keys);

    let empty = BTreeMap::<String, Vec<u32>>::new();
    events_round_trip(&empty);
    #[cfg(feature = "readwrite-dom")]
    dom_round_trip(&empty);

    let xml = "<map><entry><value>42</value><key></key></entry></map>";
    let expected = BTreeMap::from([(String::new(), 42u32)]);
    assert_input(xml, &expected);
    #[cfg(feature = "readwrite-dom")]
    assert_eq!(BTreeMap::<String, u32>::from_xml(xml).unwrap(), expected);
}

fn errors<T: FromXmlEvents>(xml: &str, field: Option<&str>, index: usize) {
    let error = decode::<T>(xml, &Limits::default()).err().unwrap();
    assert_eq!(
        error.path().next(),
        Some(&PathSegment::Index(index)),
        "{error}"
    );
    if let Some(field) = field {
        assert_eq!(
            error.path().nth(1),
            Some(&PathSegment::Field(field.into())),
            "{error}"
        );
    }
}

#[test]
fn malformed_map_entries_fail_with_index_and_field_paths() {
    type Map = BTreeMap<u32, Option<u32>>;
    let cases = [
        (
            "<map><entry><key>1</key><value>2</value></entry><entry><key>1</key><value>3</value></entry></map>",
            Some("key"),
            1,
        ),
        (
            "<map><entry><key>1</key><key>1</key><value>2</value></entry></map>",
            Some("key"),
            0,
        ),
        (
            "<map xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"><entry><key>1</key><value xsi:nil=\"true\"/><value>2</value></entry></map>",
            Some("value"),
            0,
        ),
        ("<map><entry><value>2</value></entry></map>", Some("key"), 0),
        ("<map><entry><key>1</key></entry></map>", Some("value"), 0),
        (
            "<map><entry><key>bad</key><value>2</value></entry></map>",
            Some("key"),
            0,
        ),
        (
            "<map><entry><key>1</key><value>bad</value></entry></map>",
            Some("value"),
            0,
        ),
        (
            "<map><entry><key xmlns=\"urn:wrong\">1</key><value>2</value></entry></map>",
            None,
            0,
        ),
        (
            "<map><entry>text<key>1</key><value>2</value></entry></map>",
            None,
            0,
        ),
        (
            "<map><item><key>1</key><value>2</value></item></map>",
            None,
            0,
        ),
        (
            "<map xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"><entry xsi:nil=\"true\"/></map>",
            None,
            0,
        ),
    ];
    for (xml, field, index) in cases {
        errors::<Map>(xml, field, index);
        #[cfg(feature = "readwrite-dom")]
        {
            let error = Map::from_xml(xml).unwrap_err();
            assert_eq!(
                error.path().next(),
                Some(&PathSegment::Index(index)),
                "{error}"
            );
            if let Some(field) = field {
                assert_eq!(
                    error.path().nth(1),
                    Some(&PathSegment::Field(field.into())),
                    "{error}"
                );
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct LexicalKey(u32);

impl FromXmlValue for LexicalKey {
    fn parse_xml_value(input: &str) -> Result<Self, ParseValueError> {
        u32::parse_xml_value(input).map(Self)
    }
}

impl ToXmlValue for LexicalKey {
    fn xml_value(&self) -> impl fmt::Display + '_ {
        self.0
    }
}

#[test]
fn attribute_keys_need_only_lexical_traits_and_keep_arbitrary_values() {
    let map = AttributeMap::new(BTreeMap::from([
        (LexicalKey(1), Some(vec![1u32, 2])),
        (LexicalKey(2), None),
        (LexicalKey(3), Some(vec![])),
    ]));
    events_round_trip(&map);
    #[cfg(feature = "readwrite-dom")]
    dom_round_trip(&map);
    assert_eq!(map.value().len(), 3);
    assert_eq!(map.into_inner().len(), 3);

    let map = AttributeMap::new(BTreeMap::from([(
        String::from("a<&\"\t\n\r"),
        String::new(),
    )]));
    events_round_trip(&map);
    #[cfg(feature = "readwrite-dom")]
    dom_round_trip(&map);

    let xml = "<map><entry key=\"\"><value>42</value></entry></map>";
    let expected = AttributeMap::new(BTreeMap::from([(String::new(), 42u32)]));
    assert_input(xml, &expected);
    #[cfg(feature = "readwrite-dom")]
    assert_eq!(
        AttributeMap::<BTreeMap<String, u32>>::from_xml(xml).unwrap(),
        expected
    );
}

#[test]
fn attribute_maps_reject_duplicate_missing_or_malformed_keys_and_values() {
    type Map = AttributeMap<BTreeMap<LexicalKey, Option<u32>>>;
    let cases = [
        (
            "<map><entry key=\"1\"><value>2</value></entry><entry key=\"01\"><value>3</value></entry></map>",
            Some("key"),
            1,
        ),
        ("<map><entry><value>2</value></entry></map>", Some("key"), 0),
        (
            "<map><entry xmlns:k=\"urn:key\" k:key=\"1\"><value>2</value></entry></map>",
            Some("key"),
            0,
        ),
        (
            "<map><entry key=\"bad\"><value>2</value></entry></map>",
            Some("key"),
            0,
        ),
        ("<map><entry key=\"1\"/></map>", Some("value"), 0),
        (
            "<map><entry key=\"1\"><value>bad</value></entry></map>",
            Some("value"),
            0,
        ),
        (
            "<map><entry key=\"1\"><key>1</key><value>2</value></entry></map>",
            None,
            0,
        ),
        (
            "<map><entry key=\"1\"><value>2</value><value>3</value></entry></map>",
            Some("value"),
            0,
        ),
        (
            "<map><entry key=\"1\">text<value>2</value></entry></map>",
            None,
            0,
        ),
    ];
    for (xml, field, index) in cases {
        errors::<Map>(xml, field, index);
        #[cfg(feature = "readwrite-dom")]
        {
            let error = Map::from_xml(xml).unwrap_err();
            assert_eq!(
                error.path().next(),
                Some(&PathSegment::Index(index)),
                "{error}"
            );
            if let Some(field) = field {
                assert_eq!(
                    error.path().nth(1),
                    Some(&PathSegment::Field(field.into())),
                    "{error}"
                );
            }
        }
    }
}

#[test]
fn sets_deduplicate_but_count_every_input_item() {
    let xml = "<set><item>2</item><item>2</item><item>1</item></set>";
    let expected = BTreeSet::from([1u32, 2]);
    assert_input(xml, &expected);
    events_round_trip(&expected);
    events_round_trip(&Sequence::new(expected.clone()));
    let limits = Limits::default().with_collection_entries(3);
    assert_eq!(decode::<BTreeSet<u32>>(xml, &limits).unwrap(), expected);
    assert_limit(
        &decode::<BTreeSet<u32>>(xml, &limits.with_collection_entries(2)).unwrap_err(),
        Limit::CollectionEntries,
    );
    #[cfg(feature = "readwrite-dom")]
    {
        dom_round_trip(&expected);
        dom_round_trip(&Sequence::new(expected.clone()));
        assert_eq!(
            BTreeSet::<u32>::from_xml_with_limits(
                xml,
                Limits::default().with_collection_entries(3)
            )
            .unwrap(),
            expected
        );
        assert_limit(
            &BTreeSet::<u32>::from_xml_with_limits(
                xml,
                Limits::default().with_collection_entries(2),
            )
            .unwrap_err(),
            Limit::CollectionEntries,
        );
    }
}

#[test]
fn limits_cover_entry_count_depth_and_attribute_size() {
    type Map = BTreeMap<u32, u32>;
    type Attributes = AttributeMap<BTreeMap<String, u32>>;
    let xml = "<map><entry><key>1</key><value>2</value></entry><entry><key>3</key><value>4</value></entry></map>";
    let map = BTreeMap::from([(1, 2), (3, 4)]);
    let limits = Limits::default().with_collection_entries(2).with_depth(3);
    assert_eq!(decode::<Map>(xml, &limits).unwrap(), map);
    for (limit, expected) in [
        (limits.with_collection_entries(1), Limit::CollectionEntries),
        (limits.with_depth(2), Limit::Depth),
    ] {
        assert_limit(&decode::<Map>(xml, &limit).unwrap_err(), expected);
        let mut encoder = map.encoder_with_limits(XmlName::new("map"), limit);
        let error = loop {
            match encoder.next_event() {
                Err(error) => break error,
                Ok(Some(_)) => {}
                Ok(None) => panic!("expected limit error"),
            }
        };
        assert_limit(&error, expected);
        assert!(encoder.next_event().unwrap().is_none());
        #[cfg(feature = "readwrite-dom")]
        {
            assert_limit(
                &Map::from_xml_with_limits(xml, limit).unwrap_err(),
                expected,
            );
            assert_limit(
                &map.to_xml_element_string_with_limits(XmlName::new("map"), limit)
                    .unwrap_err(),
                expected,
            );
            assert_limit(
                &map.to_xml_document_with_limits(XmlName::new("map"), limit)
                    .unwrap_err(),
                expected,
            );
        }
    }
    let xml = "<map><entry key=\"abc\"><value>1</value></entry></map>";
    let map = AttributeMap::new(BTreeMap::from([(String::from("abc"), 1u32)]));
    let limits = Limits::default().with_scalar_bytes(3);
    assert_eq!(decode::<Attributes>(xml, &limits).unwrap(), map);
    let limits = limits.with_scalar_bytes(2);
    assert_limit(
        &decode::<Attributes>(xml, &limits).unwrap_err(),
        Limit::ScalarBytes,
    );
    let mut encoder = map.encoder_with_limits(XmlName::new("map"), limits);
    let error = loop {
        match encoder.next_event() {
            Err(error) => break error,
            Ok(Some(_)) => {}
            Ok(None) => panic!("expected scalar limit"),
        }
    };
    assert_limit(&error, Limit::ScalarBytes);
    #[cfg(feature = "readwrite-dom")]
    {
        assert_limit(
            &Attributes::from_xml_with_limits(xml, limits).unwrap_err(),
            Limit::ScalarBytes,
        );
        assert_limit(
            &map.to_xml_element_string_with_limits(XmlName::new("map"), limits)
                .unwrap_err(),
            Limit::ScalarBytes,
        );
        assert_limit(
            &map.to_xml_document_with_limits(XmlName::new("map"), limits)
                .unwrap_err(),
            Limit::ScalarBytes,
        );
    }
}

#[cfg(feature = "std")]
#[test]
fn entry_output_failures_name_the_failing_field() {
    let limits = Limits::default().with_scalar_bytes(3);
    let field = |error: &Error, field: &str| {
        assert_limit(error, Limit::ScalarBytes);
        assert_eq!(
            error.path().collect::<Vec<_>>(),
            [&PathSegment::Index(0), &PathSegment::Field(field.into())],
            "{error}"
        );
    };
    let long_key = BTreeMap::from([(String::from("long"), String::new())]);
    field(&output_error(&long_key, &limits), "key");
    let long_value = BTreeMap::from([(String::from("k"), String::from("long"))]);
    let attributes = AttributeMap::new(long_value.clone());
    field(&output_error(&long_value, &limits), "value");
    field(&output_error(&attributes, &limits), "value");
    #[cfg(feature = "readwrite-dom")]
    {
        let name = XmlName::new("map");
        field(
            &long_value
                .to_xml_document_with_limits(name, limits)
                .unwrap_err(),
            "value",
        );
        field(
            &long_value
                .to_xml_element_string_with_limits(name, limits)
                .unwrap_err(),
            "value",
        );
        field(
            &attributes
                .to_xml_document_with_limits(name, limits)
                .unwrap_err(),
            "value",
        );
        field(
            &attributes
                .to_xml_element_string_with_limits(name, limits)
                .unwrap_err(),
            "value",
        );
    }
}

#[test]
#[cfg(feature = "std")]
fn hash_collections_support_custom_hashers_and_native_order() {
    use std::collections::{HashMap, HashSet};
    use std::hash::{BuildHasherDefault, DefaultHasher};
    type Map = HashMap<u32, String, BuildHasherDefault<DefaultHasher>>;
    type Set = HashSet<u32, BuildHasherDefault<DefaultHasher>>;
    let mut map = Map::default();
    map.insert(7, "seven".into());
    map.insert(2, "two".into());
    events_round_trip(&map);
    #[cfg(feature = "readwrite-dom")]
    dom_round_trip(&map);
    let expected: Vec<_> = map.keys().map(u32::to_string).collect();
    let mut actual = Vec::new();
    let mut in_key = false;
    let mut encoder = map.encoder(XmlName::new("map"));
    while let Some(frame) = encoder.next_event().unwrap() {
        match frame.kind() {
            EventKind::StartElement { name, .. } => {
                in_key = name.local == "key";
            }
            EventKind::Text(value) if in_key => {
                actual.push(value.to_owned());
            }
            _ => {}
        }
    }
    assert_eq!(actual, expected);
    drop(encoder);
    errors::<Map>(
        "<m><entry><key>1</key><value>a</value></entry><entry><key>1</key><value>b</value></entry></m>",
        Some("key"),
        1,
    );
    let attrs = AttributeMap::new(map);
    events_round_trip(&attrs);
    #[cfg(feature = "readwrite-dom")]
    dom_round_trip(&attrs);

    let set = Set::from_iter([1, 2]);
    events_round_trip(&set);
    #[cfg(feature = "readwrite-dom")]
    dom_round_trip(&set);
    assert_eq!(
        decode::<Set>("<s><item>1</item><item>1</item></s>", &Limits::default()).unwrap(),
        Set::from_iter([1])
    );
}

#[test]
fn collection_output_does_not_require_input_ordering_or_hashing_bounds() {
    struct OutputOnly(u8);
    impl ToXmlEvents for OutputOnly {
        fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
            self.0.element_source(name)
        }
    }
    #[cfg(feature = "readwrite-dom")]
    impl ToXmlElement for OutputOnly {
        fn append_xml_element_with_context<'a>(
            &self,
            parent: &'a mut NodeMut<'_>,
            name: XmlName<'_>,
            context: &mut Context,
        ) -> Result<ElementMut<'a>, Error> {
            self.0
                .append_xml_element_with_context(parent, name, context)
        }
        fn write_xml_element_with_context(
            &self,
            name: XmlName<'_>,
            out: &mut String,
            context: &mut Context,
        ) -> Result<(), Error> {
            self.0.write_xml_element_with_context(name, out, context)
        }
    }
    fn assert_output<T: ToXmlEvents>(value: &T) {
        let mut encoder = value.encoder(XmlName::new("empty"));
        while encoder.next_event().unwrap().is_some() {}
    }
    assert_output(&BTreeMap::<OutputOnly, OutputOnly>::new());
    assert_output(&BTreeSet::<OutputOnly>::new());
    #[cfg(feature = "readwrite-dom")]
    {
        BTreeMap::<OutputOnly, OutputOnly>::new()
            .to_xml_element_string(XmlName::new("map"))
            .unwrap();
        BTreeSet::<OutputOnly>::new()
            .to_xml_document(XmlName::new("set"))
            .unwrap()
    };
    #[cfg(feature = "std")]
    {
        struct NotAHasher;
        assert_output(
            &std::collections::HashMap::<OutputOnly, OutputOnly, _>::with_hasher(NotAHasher),
        );
        assert_output(&std::collections::HashSet::<OutputOnly, _>::with_hasher(
            NotAHasher,
        ));
        assert_output(&AttributeMap::new(std::collections::HashMap::<
            u32,
            OutputOnly,
            _,
        >::with_hasher(NotAHasher)));
        #[cfg(feature = "readwrite-dom")]
        {
            std::collections::HashMap::<OutputOnly, OutputOnly, _>::with_hasher(NotAHasher)
                .to_xml_document(XmlName::new("map"))
                .unwrap();
            std::collections::HashSet::<OutputOnly, _>::with_hasher(NotAHasher)
                .to_xml_element_string(XmlName::new("set"))
                .unwrap();
            AttributeMap::new(
                std::collections::HashMap::<u32, OutputOnly, _>::with_hasher(NotAHasher),
            )
            .to_xml_element_string(XmlName::new("map"))
            .unwrap();
        }
    }
}

#[test]
fn sources_construct_values_only_when_reached_and_within_budget() {
    use std::cell::Cell;
    struct Probe<'a>(&'a Cell<usize>);
    impl ToXmlEvents for Probe<'_> {
        fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
            self.0.set(self.0.get() + 1);
            ().element_source(name)
        }
    }
    let calls = Cell::new(0);
    let map = BTreeMap::from([(1u32, Probe(&calls)), (2, Probe(&calls))]);
    let limits = Limits::default().with_collection_entries(1);
    let mut encoder = map.encoder_with_limits(XmlName::new("map"), limits);
    assert_eq!(calls.get(), 0);
    let error = loop {
        match encoder.next_event() {
            Ok(Some(_)) => assert!(calls.get() <= 1),
            Err(error) => break error,
            Ok(None) => panic!("expected entry limit"),
        }
    };
    assert_eq!(calls.get(), 1);
    assert_limit(&error, Limit::CollectionEntries);
    assert_eq!(error.path().next(), Some(&PathSegment::Index(1)));
    drop(encoder);
    calls.set(0);
    let attrs = AttributeMap::new(&map);
    let limits = Limits::default().with_depth(2);
    let mut encoder = attrs.encoder_with_limits(XmlName::new("map"), limits);
    loop {
        match encoder.next_event() {
            Ok(Some(_)) => assert_eq!(calls.get(), 0),
            Err(error) => {
                assert_limit(&error, Limit::Depth);
                assert_eq!(calls.get(), 0);
                break;
            }
            Ok(None) => panic!("expected depth limit"),
        }
    }
}

#[test]
fn empty_collections_fit_zero_entry_budgets_and_fixed_shapes_are_explicit() {
    let limits = Limits::default().with_collection_entries(0).with_depth(1);
    let map = decode::<BTreeMap<u32, u32>>("<map/>", &limits).unwrap();
    let set = decode::<BTreeSet<u32>>("<set/>", &limits).unwrap();
    assert!(map.is_empty());
    assert!(set.is_empty());
    let mut encoder = map.encoder_with_limits(XmlName::new("map"), limits);
    while encoder.next_event().unwrap().is_some() {}
    drop(encoder);
    let attrs = AttributeMap::new(map);
    let mut encoder = attrs.encoder_with_limits(XmlName::new("map"), limits);
    while encoder.next_event().unwrap().is_some() {}
    #[cfg(feature = "readwrite-dom")]
    {
        assert_eq!(
            BTreeMap::from([(1u32, 2u32)])
                .to_xml_element_string(XmlName::new("map"))
                .unwrap(),
            "<map><entry xmlns=\"\"><key xmlns=\"\">1</key><value xmlns=\"\">2</value></entry></map>"
        );
        assert_eq!(
            AttributeMap::new(BTreeMap::from([(1u32, 2u32)]))
                .to_xml_element_string(XmlName::new("map"))
                .unwrap(),
            "<map><entry xmlns=\"\" key=\"1\"><value xmlns=\"\">2</value></entry></map>"
        );
        assert_eq!(
            BTreeSet::from([2u32, 1])
                .to_xml_element_string(XmlName::new("set"))
                .unwrap(),
            "<set><item xmlns=\"\">1</item><item xmlns=\"\">2</item></set>"
        );
        attrs
            .to_xml_document_with_limits(XmlName::new("map"), limits)
            .unwrap();
        set.to_xml_element_string_with_limits(XmlName::new("set"), limits)
            .unwrap();
    }
}

#[cfg(all(feature = "derive", feature = "readwrite-dom"))]
#[derive(Debug, PartialEq, FromXmlElement, ToXmlElement, FromXmlEvents, ToXmlEvents)]
struct Collections {
    map: BTreeMap<(u32, String), [Option<u32>; 2]>,
    set: BTreeSet<Vec<u32>>,
    attributes: AttributeMap<BTreeMap<String, (bool, u32)>>,
}

#[cfg(all(feature = "derive", feature = "readwrite-dom"))]
#[test]
fn derived_fields_and_nested_fixed_values_use_the_same_collection_mappings() {
    let value = Collections {
        map: BTreeMap::from([((3, String::from("key")), [Some(1), None])]),
        set: BTreeSet::from([vec![], vec![1, 2]]),
        attributes: AttributeMap::new(BTreeMap::from([(String::new(), (true, 4))])),
    };
    events_round_trip(&value);
    dom_round_trip(&value);
}
