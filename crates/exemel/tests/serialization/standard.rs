//! Standard library values: ranges, bounds, durations, socket addresses, and times.
#![expect(clippy::unwrap_used, clippy::panic, reason = "contract assertions")]

use core::convert::Infallible;
use std::cell::Cell;
use std::net::Ipv6Addr;
use std::net::SocketAddr;
use std::net::SocketAddrV6;
use std::ops::RangeFull;

use std::collections::BinaryHeap;
use std::marker::PhantomData;
use std::ops::Bound;
use std::rc::Rc;
use std::time::Duration;

use exemel::model::XmlName;
use exemel::serialization::{Error, FromXmlEvents, Limit, Limits, ToXmlEvents};
#[cfg(feature = "readwrite-dom")]
use exemel::serialization::{FromXmlElement, ToXmlElement};

#[cfg(feature = "readwrite-dom")]
use crate::support::decode;
use crate::support::{all, event_copy, fails, output_error};
use core::fmt;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
use exemel::model::EventKind;
use exemel::serialization::EventSource;
#[cfg(feature = "std")]
use exemel::serialization::InstantOffset;
use exemel::serialization::PathSegment;
use exemel::serialization::SortedSet;
#[cfg(feature = "readwrite-dom")]
use exemel::stream::adapters::StringEventReader;
use std::num::NonZeroU32;
use std::num::NonZeroU64;
use std::num::NonZeroUsize;
use std::ops;
#[cfg(feature = "std")]
use std::time::Instant;

#[test]
fn ordered_event_errors_identify_the_bad_item_and_unexpected_content() {
    for (xml, message) in [
        ("<v><other>1</other></v>", "unexpected ordered item name"),
        ("<v>not an item</v>", "unexpected ordered content"),
    ] {
        let error = crate::support::decode::<ops::Range<u32>>(xml, &Limits::default()).unwrap_err();
        assert_eq!(error.to_string(), format!("[0]: {message}"));
        assert!(matches!(error.cause(), Error::Mapping(actual) if actual == message));
        assert_eq!(
            error.path().cloned().collect::<Vec<_>>(),
            [PathSegment::Index(0)]
        );
    }
}

#[test]
fn exhausted_inclusive_ranges_without_successor_endpoints_are_rejected() {
    let mut range = u32::MAX..=u32::MAX;
    assert_eq!(range.next(), Some(u32::MAX));
    assert_eq!(range.next(), None);
    assert!(range.is_empty());
    assert!(range.start() <= range.end());
    assert_eq!(
        output_error(&range, &Limits::default()).to_string(),
        "exhausted inclusive ranges cannot be represented by endpoints",
    );
    #[cfg(feature = "readwrite-dom")]
    {
        assert_eq!(
            range
                .to_xml_element_string(XmlName::new("v"))
                .unwrap_err()
                .to_string(),
            "exhausted inclusive ranges cannot be represented by endpoints",
        );
        assert_eq!(
            range
                .to_xml_document(XmlName::new("v"))
                .unwrap_err()
                .to_string(),
            "exhausted inclusive ranges cannot be represented by endpoints",
        );
    }
}

fn zero_buffer_events<T>(value: &T)
where
    T: FromXmlEvents + ToXmlEvents + PartialEq + fmt::Debug,
{
    let limits = Limits::default().with_buffered_bytes(0);
    let mut encoder = value.encoder_with_limits(XmlName::new("v"), limits);
    let mut decoder = T::decoder_with_limits(limits);
    while let Some(frame) = encoder.next_event().unwrap() {
        decoder.push(&frame).unwrap();
    }
    assert_eq!(&decoder.finish().unwrap(), value);
}

#[cfg(feature = "readwrite-dom")]
fn zero_buffer<T>(value: &T)
where
    T: FromXmlEvents + ToXmlEvents + FromXmlElement + ToXmlElement + PartialEq + fmt::Debug,
{
    zero_buffer_events(value);
    let limits = Limits::default().with_buffered_bytes(0);
    let xml = value
        .to_xml_element_string_with_limits(XmlName::new("v"), limits)
        .unwrap();
    assert_eq!(&T::from_xml_with_limits(&xml, limits).unwrap(), value);
    assert_eq!(&decode::<T>(&xml, &limits).unwrap(), value);
    let doc = value
        .to_xml_document_with_limits(XmlName::new("v"), limits)
        .unwrap();
    assert_eq!(
        &T::from_xml_element_with_limits(doc.document_element().unwrap(), limits).unwrap(),
        value
    );
}

#[cfg(not(feature = "readwrite-dom"))]
fn zero_buffer<T>(value: &T)
where
    T: FromXmlEvents + ToXmlEvents + PartialEq + fmt::Debug,
{
    zero_buffer_events(value);
}

#[test]
fn values_and_socket_metadata_round_trip_losslessly() {
    macro_rules! nonzero {
        ($($ty:ty),+) => {$(
            all(&<$ty>::new(1).unwrap());
            fails::<$ty>("<v>0</v>");
        )+};
    }
    nonzero!(
        std::num::NonZeroU8,
        std::num::NonZeroU16,
        NonZeroU32,
        NonZeroU64,
        std::num::NonZeroU128,
        NonZeroUsize,
        std::num::NonZeroI8,
        std::num::NonZeroI16,
        std::num::NonZeroI32,
        std::num::NonZeroI64,
        std::num::NonZeroI128,
        std::num::NonZeroIsize
    );
    all(&(1u32..9));
    all(&(1u32..=9));
    all(&(1u32..));
    all(&(..9u32));
    all(&(..=9u32));
    all(&RangeFull);
    all(&PhantomData::<Infallible>);
    all(&Bound::<u32>::Unbounded);
    all(&Bound::Included(4u32));
    all(&Bound::Excluded(4u32));
    all(&Duration::new(u64::MAX, 999_999_999));
    fails::<Duration>("<v><item>1</item><item>1000000000</item></v>");
    fails::<Bound<u32>>("<v><item>3</item><item>1</item></v>");
    all(&"127.0.0.1".parse::<std::net::Ipv4Addr>().unwrap());
    all(&"2001:db8::1".parse::<Ipv6Addr>().unwrap());
    all(&"2001:db8::1".parse::<std::net::IpAddr>().unwrap());
    all(&"127.0.0.1:8080".parse::<std::net::SocketAddrV4>().unwrap());
    let v6 = SocketAddrV6::new(Ipv6Addr::LOCALHOST, 42, 1234, 5678);
    all(&v6);
    all(&SocketAddr::V6(v6));
    all(&SocketAddr::V4("127.0.0.1:80".parse().unwrap()));
    for (flow, scope) in [(1, 0), (0, 1)] {
        fails::<SocketAddr>(&format!(
            "<v><item>127.0.0.1</item><item>80</item><item>{flow}</item><item>{scope}</item></v>"
        ));
    }
    fails::<std::net::Ipv4Addr>("<v>999.0.0.1</v>");
    let mut exhausted = 1u32..=1;
    assert_eq!(exhausted.next(), Some(1));
    assert!(exhausted.is_empty());
    if exhausted.start() <= exhausted.end() {
        assert!(
            output_error(&exhausted, &Limits::default())
                .to_string()
                .contains("exhausted")
        );
    } else {
        assert!(event_copy(&exhausted).is_empty());
    }
    let heap = BinaryHeap::from([3u32, 1, 4, 1]);
    let sorted: Vec<u32> = crate::support::event_value(&SortedSet::new(heap.clone()));
    assert_eq!(sorted, [1, 1, 3, 4]);
    assert_eq!(event_copy(&heap).into_sorted_vec(), [1, 1, 3, 4]);
    #[cfg(feature = "readwrite-dom")]
    {
        assert_eq!(
            BinaryHeap::<u32>::from_xml(heap.to_xml_element_string(XmlName::new("v")).unwrap())
                .unwrap()
                .into_sorted_vec(),
            [1, 1, 3, 4]
        );
        let doc = heap.to_xml_document(XmlName::new("v")).unwrap();
        assert_eq!(
            BinaryHeap::<u32>::from_xml_element(doc.document_element().unwrap())
                .unwrap()
                .into_sorted_vec(),
            [1, 1, 3, 4]
        );
        let first = *heap.iter().next().unwrap();
        assert_eq!(
            Vec::<u32>::from_xml(heap.to_xml_element_string(XmlName::new("v")).unwrap()).unwrap()
                [0],
            first
        );
    }
}

#[test]
fn native_compounds_need_no_event_buffer() {
    zero_buffer(&(1u32..9));
    zero_buffer(&(1u32..=9));
    zero_buffer(&(1u32..));
    zero_buffer(&(..9u32));
    zero_buffer(&(..=9u32));
    zero_buffer(&RangeFull);
    zero_buffer(&PhantomData::<Infallible>);
    zero_buffer(&Bound::<u32>::Unbounded);
    zero_buffer(&Bound::Included(4u32));
    zero_buffer(&Bound::Excluded(4u32));
    zero_buffer(&Bound::<Option<Vec<u32>>>::Included(None));
    zero_buffer(&Bound::<Option<Vec<u32>>>::Included(Some(vec![2, 3])));
    zero_buffer(&(vec![1u32; 128]..vec![2u32; 128]));
    zero_buffer(&Duration::new(u64::MAX, 999_999_999));
    let v6 = SocketAddrV6::new(Ipv6Addr::LOCALHOST, 42, 1234, 5678);
    zero_buffer(&v6);
    zero_buffer(&SocketAddr::V6(v6));
    zero_buffer(&SocketAddr::V4("127.0.0.1:80".parse().unwrap()));
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn ordered_dom_values_validate_spacing_length_and_scalar_limits_before_decoding() {
    fn read(xml: &str, limits: &Limits) -> Result<ops::Range<u32>, Error> {
        let document = Document::parse(StringEventReader::from_str(xml)).unwrap();
        ops::Range::<u32>::from_xml_element_with_limits(
            document.document_element().unwrap(),
            *limits,
        )
    }

    let limits = Limits::default();
    for xml in [
        "<v> \t<item>1</item>\n<!--gap--><?pi data?><item>2</item> </v>",
        "<v><![CDATA[ \n]]><item>1</item><item>2</item></v>",
    ] {
        assert_eq!(read(xml, &limits).unwrap(), 1..2);
    }
    for (xml, expected) in [
        ("<v><item>1</item></v>", "incorrect number of ordered items"),
        (
            "<v><item>1</item><item>2</item>bad</v>",
            "unexpected ordered content",
        ),
        (
            "<v><![CDATA[bad]]><item>1</item><item>2</item></v>",
            "unexpected ordered content",
        ),
    ] {
        let error = read(xml, &limits).unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
    }
    let error = read(
        "<v>  <item>1</item><item>2</item>  </v>",
        &limits.with_scalar_bytes(3),
    )
    .unwrap_err();
    crate::support::assert_limit_with_maximum(&error, Limit::ScalarBytes, 3);
}

#[test]
#[cfg(feature = "std")]
fn native_times_need_no_event_buffer() {
    use std::time::{Instant, UNIX_EPOCH};

    zero_buffer(&(UNIX_EPOCH + Duration::new(12, 34)));
    zero_buffer(&(UNIX_EPOCH - Duration::new(12, 34)));
    let origin = Instant::now();
    for instant in [
        origin,
        origin + Duration::from_secs(3),
        origin.checked_sub(Duration::from_secs(3)).unwrap(),
    ] {
        zero_buffer(&InstantOffset::new(instant, origin));
    }
}

struct ObservedEndpoint {
    value: u32,
    sources: Rc<Cell<usize>>,
}

impl ToXmlEvents for ObservedEndpoint {
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        self.sources.set(self.sources.get() + 1);
        self.value.element_source(name)
    }
}

#[test]
fn compound_event_output_is_lazy_and_limits_precede_sources() {
    let first = Rc::new(Cell::new(0));
    let second = Rc::new(Cell::new(0));
    let value = ObservedEndpoint {
        value: 1,
        sources: Rc::clone(&first),
    }..ObservedEndpoint {
        value: 2,
        sources: Rc::clone(&second),
    };
    let limits = Limits::default()
        .with_buffered_bytes(0)
        .with_collection_entries(1);
    let mut encoder = value.encoder_with_limits(XmlName::new("v"), limits);
    assert_eq!(first.get(), 0);
    assert_eq!(second.get(), 0);
    assert!(matches!(
        encoder.next_event().unwrap().unwrap().kind(),
        EventKind::StartDocument { .. }
    ));
    assert!(matches!(
        encoder.next_event().unwrap().unwrap().kind(),
        EventKind::StartElement { .. }
    ));
    assert_eq!(first.get(), 0);
    assert_eq!(second.get(), 0);
    assert!(matches!(
        encoder.next_event().unwrap().unwrap().kind(),
        EventKind::StartElement { .. }
    ));
    assert_eq!(first.get(), 1);
    assert_eq!(second.get(), 0);
    let error = loop {
        match encoder.next_event() {
            Ok(Some(_)) => {}
            Ok(None) => panic!("second endpoint must exceed the entry limit"),
            Err(error) => break error,
        }
    };
    assert!(matches!(
        error.cause(),
        Error::LimitExceeded {
            limit: Limit::CollectionEntries,
            ..
        }
    ));
    assert_eq!(error.path().collect::<Vec<_>>(), [&PathSegment::Index(1)]);
    assert_eq!(second.get(), 0);
    let error = output_error(
        &(String::from("toolong")..String::new()),
        &Limits::default().with_scalar_bytes(3),
    );
    assert!(matches!(
        error.cause(),
        Error::LimitExceeded {
            limit: Limit::ScalarBytes,
            ..
        }
    ));
    assert_eq!(error.path().collect::<Vec<_>>(), [&PathSegment::Index(0)]);
}

#[test]
fn result_variants_preserve_payloads_and_reject_invalid_framing() {
    all(&Ok::<u32, String>(17));
    all(&Err::<u32, String>("failure & detail".into()));
    all(&Ok::<Option<u32>, String>(None));
    for xml in [
        "<v/>",
        "<v>text</v>",
        "<v><Other>1</Other></v>",
        "<v><Ok>1</Ok><Err>bad</Err></v>",
        "<v><Ok xmlns='urn:other'>1</Ok></v>",
    ] {
        fails::<Result<u32, String>>(xml);
    }
    for (xml, variant) in [
        ("<v><Ok>bad</Ok></v>", "Ok"),
        ("<v><Err>bad</Err></v>", "Err"),
    ] {
        let error = <Result<u32, u32> as FromXmlEvents>::from_xml_str(xml).unwrap_err();
        assert_eq!(
            error.path().collect::<Vec<_>>(),
            [&PathSegment::Variant(variant.into())]
        );
        #[cfg(feature = "readwrite-dom")]
        {
            let error = Result::<u32, u32>::from_xml(xml).unwrap_err();
            assert_eq!(
                error.path().collect::<Vec<_>>(),
                [&PathSegment::Variant(variant.into())]
            );
        }
    }
    for value in [Ok::<_, String>(1u32), Err("too long".into())] {
        let variant = if value.is_ok() { "Ok" } else { "Err" };
        let error = output_error(&value, &Limits::default().with_scalar_bytes(0));
        assert!(matches!(
            error.cause(),
            Error::LimitExceeded {
                limit: Limit::ScalarBytes,
                ..
            }
        ));
        assert_eq!(
            error.path().collect::<Vec<_>>(),
            [&PathSegment::Variant(variant.into())]
        );
        let error = output_error(&value, &Limits::default().with_depth(1));
        assert!(matches!(
            error.cause(),
            Error::LimitExceeded {
                limit: Limit::Depth,
                ..
            }
        ));
        assert_eq!(
            error.path().collect::<Vec<_>>(),
            [&PathSegment::Variant(variant.into())]
        );
        #[cfg(feature = "readwrite-dom")]
        {
            let limits = Limits::default().with_scalar_bytes(0);
            for error in [
                value
                    .to_xml_element_string_with_limits(XmlName::new("v"), limits)
                    .unwrap_err(),
                value
                    .to_xml_document_with_limits(XmlName::new("v"), limits)
                    .unwrap_err(),
            ] {
                assert!(matches!(
                    error.cause(),
                    Error::LimitExceeded {
                        limit: Limit::ScalarBytes,
                        ..
                    }
                ));
                assert_eq!(
                    error.path().collect::<Vec<_>>(),
                    [&PathSegment::Variant(variant.into())]
                );
            }
        }
    }
}

#[test]
#[cfg(feature = "std")]
fn instant_offset_canonicalizes_negative_zero_on_decode() {
    use exemel::serialization::InstantOffset;

    let origin = Instant::now();
    let zero = InstantOffset::new(origin, origin);
    let xml = "<v><item>true</item><item><item>0</item><item>0</item></item></v>";
    let from_events = <InstantOffset as FromXmlEvents>::from_xml_str(xml).unwrap();
    assert_eq!(from_events, zero);
    assert_eq!(from_events.resolve(origin).unwrap(), origin);
    assert_eq!(
        from_events.to_xml_string(XmlName::new("v")).unwrap(),
        zero.to_xml_string(XmlName::new("v")).unwrap()
    );

    #[cfg(feature = "readwrite-dom")]
    {
        let from_dom = InstantOffset::from_xml(xml).unwrap();
        assert_eq!(from_dom, zero);
        assert_eq!(from_dom.resolve(origin).unwrap(), origin);
        assert_eq!(
            from_dom.to_xml_element_string(XmlName::new("v")).unwrap(),
            zero.to_xml_element_string(XmlName::new("v")).unwrap()
        );
    }
}
