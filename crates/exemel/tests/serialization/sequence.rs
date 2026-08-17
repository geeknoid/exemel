//! Sequences, item names, and lazy sequence output.
#![cfg(all(feature = "readwrite-dom", feature = "derive"))]
#![expect(clippy::unwrap_used, reason = "contract assertions")]

use core::error::Error as _;
use core::fmt;
use std::cell::Cell;

use exemel::model::XmlName;
use exemel::serialization::{
    FromXmlElement, FromXmlEvents, Limit, Limits, ParseValueError, PathSegment, Scalar,
    ToXmlElement, ToXmlEvents, ToXmlValue,
};

use crate::support::{assert_limit_with_maximum, decode, round_trip};
use exemel::serialization::Context;
use exemel::serialization::ItemName;
use exemel::serialization::Sequence;

struct NamedItems;

impl ItemName for NamedItems {
    const LOCAL: &'static str = "entry";
    const NAMESPACE: Option<&'static str> = Some("urn:entries");
    const PREFIX: Option<&'static str> = Some("e");
}

#[derive(Debug, PartialEq, FromXmlElement, ToXmlElement, FromXmlEvents, ToXmlEvents)]
struct WrappedCollections {
    values: Option<Sequence<Vec<Option<u32>>>>,
    nested: Vec<Vec<u32>>,
}

#[test]
fn root_and_nested_sequences_preserve_collection_boundaries() {
    use exemel::serialization::Sequence;
    use std::collections::{LinkedList, VecDeque};

    round_trip(&Vec::<u32>::new());
    round_trip(&vec![1u32, 2, 3]);
    round_trip(&vec![Some(1u32), None, Some(3)]);
    round_trip(&vec![vec![], vec![1u32, 2], vec![]]);
    round_trip(&VecDeque::from([1u32, 2]));
    round_trip(&LinkedList::from([Some(1u32), None]));
    round_trip(&Some(Vec::<String>::new()));
    round_trip(&None::<Vec<String>>);
    for values in [
        None,
        Some(Sequence::new(vec![])),
        Some(Sequence::new(vec![None, Some(7)])),
    ] {
        round_trip(&WrappedCollections {
            values,
            nested: vec![vec![], vec![1, 2]],
        });
    }
    round_trip(&Sequence::new(vec![1u32, 2]).with_item_name::<NamedItems>());
    let original = Sequence::new(vec![3u32, 5]).with_item_name::<NamedItems>();
    let mut copy = original.clone().into_inner();
    copy.push(7);
    assert_eq!(original.value(), &[3, 5]);
    assert_eq!(copy, [3, 5, 7]);
    assert_eq!(format!("{original:?}"), "Sequence([3, 5])");
    let slice = &[1u32, 2][..];
    let xml = slice.to_xml_element_string(XmlName::new("values")).unwrap();
    assert_eq!(Vec::<u32>::from_xml(&xml).unwrap(), slice);
    let wrapped = Sequence::new(slice).with_item_name::<NamedItems>();
    let xml = wrapped
        .to_xml_element_string(XmlName::new("values"))
        .unwrap();
    assert_eq!(
        Sequence::<Vec<u32>, NamedItems>::from_xml(&xml)
            .unwrap()
            .value(),
        slice
    );
}

#[test]
fn limits_and_errors_identify_the_entry() {
    use exemel::model::XmlEvent;
    use exemel::serialization::{Context, ElementState};
    let mut state = Vec::<u32>::element_state();
    let mut context = Context::new(Limits::default());
    assert_eq!(
        state
            .push_event(&XmlEvent::text("outside"), &mut context)
            .unwrap_err()
            .to_string(),
        "expected sequence wrapper"
    );
    let wrapper = XmlName::new("v");
    let item = XmlName::new("item");
    for trailing in [
        vec![XmlEvent::end_element(wrapper)],
        vec![
            XmlEvent::start_element(item),
            XmlEvent::text("1"),
            XmlEvent::end_element(item),
        ],
    ] {
        let mut state = Vec::<u32>::element_state();
        let mut context = Context::new(Limits::default());
        state
            .push_event(&XmlEvent::start_element(wrapper), &mut context)
            .unwrap();
        assert_eq!(
            state
                .push_event(&XmlEvent::end_element(wrapper), &mut context)
                .unwrap(),
            Some(Vec::new())
        );
        let (last, leading) = trailing.split_last().unwrap();
        for event in leading {
            assert_eq!(state.push_event(event, &mut context).unwrap(), None);
        }
        assert_eq!(
            state
                .push_event(last, &mut context)
                .unwrap_err()
                .to_string(),
            "sequence mapping is already complete"
        );
    }
    assert_eq!(
        <Vec<u32> as FromXmlEvents>::from_xml_str(
            "<v> <!--ignored--><?pi data?><item>3</item> </v>"
        )
        .unwrap(),
        [3],
    );
    let limits = Limits::default().with_collection_entries(1);
    let xml = "<v><item>1</item><item>2</item></v>";
    for error in [
        Vec::<u32>::from_xml_with_limits(xml, limits).unwrap_err(),
        decode::<Vec<u32>>(xml, &limits).unwrap_err(),
        vec![1u32, 2]
            .to_xml_element_string_with_limits(XmlName::new("v"), limits)
            .unwrap_err(),
        vec![1u32, 2]
            .to_xml_document_with_limits(XmlName::new("v"), limits)
            .unwrap_err(),
    ] {
        assert_limit_with_maximum(&error, Limit::CollectionEntries, 1);
        assert_eq!(error.path().collect::<Vec<_>>(), [&PathSegment::Index(1)]);
    }

    for xml in [
        "<v><other>1</other></v>",
        "<v>text</v>",
        "<v xmlns:n='http://www.w3.org/2001/XMLSchema-instance' n:nil='true'/>",
    ] {
        Vec::<u32>::from_xml(xml).unwrap_err();
        decode::<Vec<u32>>(xml, &Limits::default()).unwrap_err();
    }
    let xml = "<v><item>1</item><item>bad</item></v>";
    for error in [
        Vec::<u32>::from_xml(xml).unwrap_err(),
        decode::<Vec<u32>>(xml, &Limits::default()).unwrap_err(),
    ] {
        assert_eq!(error.path().collect::<Vec<_>>(), [&PathSegment::Index(1)]);
        assert!(error.cause().source().unwrap().is::<ParseValueError>());
    }
}

#[test]
fn output_is_lazy_and_limits_precede_the_next_item() {
    struct Measured<'a>(&'a Cell<usize>);
    impl fmt::Display for Measured<'_> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            self.0.set(self.0.get() + 1);
            f.write_str("value")
        }
    }
    impl ToXmlValue for Measured<'_> {
        fn xml_value(&self) -> impl fmt::Display + '_ {
            self
        }
    }
    let calls = Cell::new(0);
    let values = vec![Scalar::new(Measured(&calls)), Scalar::new(Measured(&calls))];
    let limits = Limits::default().with_collection_entries(1);
    let mut encoder = values.encoder_with_limits(XmlName::new("values"), limits);
    for _ in 0..3 {
        encoder.next_event().unwrap().unwrap();
        assert_eq!(calls.get(), 0);
    }
    encoder.next_event().unwrap().unwrap();
    assert_eq!(calls.get(), 1);
    encoder.next_event().unwrap().unwrap();
    assert_limit_with_maximum(
        &encoder.next_event().unwrap_err(),
        Limit::CollectionEntries,
        1,
    );
    assert_eq!(calls.get(), 1);
    assert!(encoder.next_event().unwrap().is_none());

    let values: Vec<_> = (0..65).map(|_| Scalar::new(Measured(&calls))).collect();
    let expected = format!(
        "prefix<values>{}",
        "<item xmlns=\"\">value</item>".repeat(64)
    );
    for buffered_bytes in [0, 64, 1_048_576] {
        calls.set(0);
        let limits = Limits::default()
            .with_collection_entries(64)
            .with_buffered_bytes(buffered_bytes);
        let mut context = Context::new(limits);
        let mut output = String::from("prefix");
        let error = values
            .write_xml_element_with_context(XmlName::new("values"), &mut output, &mut context)
            .unwrap_err();
        assert_limit_with_maximum(&error, Limit::CollectionEntries, 64);
        assert_eq!(error.path().collect::<Vec<_>>(), [&PathSegment::Index(64)]);
        assert_eq!(calls.get(), 64);
        assert_eq!(output, expected);
        assert_eq!(context.depth(), 0);
    }
}

#[test]
fn sequence_standard_traits_and_direct_collection_output_report_item_indices() {
    use exemel::serialization::WriteOptions;
    use std::collections::{LinkedList, VecDeque, hash_map::RandomState};
    use std::hash::BuildHasher;

    let mut default_seq: Sequence<Vec<u32>> = Sequence::default();
    assert_eq!(default_seq.as_ref().len(), 0);
    default_seq.as_mut().push(10);
    default_seq.as_mut().push(20);
    let duplicate = Sequence::new(vec![10_u32, 20]);
    let hasher = RandomState::new();
    assert_eq!(hasher.hash_one(&default_seq), hasher.hash_one(&duplicate));

    let vec_xml = vec![1_u32, 2]
        .to_xml_string(XmlName::new("values"))
        .expect("Vec direct write");
    assert_eq!(
        Vec::<u32>::from_xml_str(&vec_xml).expect("parse Vec"),
        [1, 2]
    );
    let deque_xml = VecDeque::from([3_u32, 4])
        .to_xml_string(XmlName::new("values"))
        .expect("VecDeque direct write");
    assert_eq!(
        VecDeque::<u32>::from_xml_str(&deque_xml).expect("parse VecDeque"),
        VecDeque::from([3, 4])
    );
    let list_xml = LinkedList::from([5_u32, 6])
        .to_xml_string(XmlName::new("values"))
        .expect("LinkedList direct write");
    assert_eq!(
        LinkedList::<u32>::from_xml_str(&list_xml).expect("parse LinkedList"),
        LinkedList::from([5, 6])
    );

    let limit_error = vec![1_u32, 2]
        .to_xml_string_with_options(
            XmlName::new("values"),
            &WriteOptions::new().with_limits(Limits::default().with_collection_entries(1)),
        )
        .expect_err("second entry exceeds collection_entries limit");
    assert_limit_with_maximum(&limit_error, Limit::CollectionEntries, 1);
    assert_eq!(
        limit_error.path().collect::<Vec<_>>(),
        [&PathSegment::Index(1)]
    );

    let value_error = vec!["ok", "bad\0"]
        .to_xml_string(XmlName::new("values"))
        .expect_err("invalid XML character in second element must fail");
    assert_eq!(
        value_error.path().collect::<Vec<_>>(),
        [&PathSegment::Index(1)]
    );
}
