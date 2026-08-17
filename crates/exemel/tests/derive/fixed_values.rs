//! Fixed-length mappings use ordered, unnamespaced item children.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "fixed-value integration assertions"
)]

use core::cell::Cell;

use exemel::model::XmlName;
use exemel::serialization::{
    self, Error, FromXmlElement as _, Limit, Limits, PathSegment, ToXmlElement as _,
    ToXmlEvents as _,
};
use exemel::stream::adapters::StringEventReader;
use exemel_derive::{FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents};

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Pair<T, U>(T, U);

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[expect(
    clippy::empty_structs_with_brackets,
    reason = "zero-field tuple mapping"
)]
struct Empty();

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Newtype<T>(T);

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Many(
    u8,
    u8,
    u8,
    u8,
    u8,
    u8,
    u8,
    u8,
    u8,
    u8,
    u8,
    u8,
    u8,
    u8,
    u8,
    u8,
    u8,
    u8,
);

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Generic<T, const N: usize>([T; N], (T, String));

#[derive(ToXmlElement, ToXmlEvents)]
struct Borrowed<'__exemel_borrow, T, const N: usize>(&'__exemel_borrow str, [T; N]);

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(rename = "fixed", namespace = "urn:fixed", prefix = "f")]
struct Named(u32, bool);

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(rename = "fixed")]
struct Renamed(u32, bool);

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Envelope {
    fixed: Pair<[u32; 2], (String, bool)>,
}

fn decode<T: serialization::FromXmlEvents>(xml: &str) -> Result<T, Error> {
    <T as serialization::FromXmlEvents>::from_events(&mut StringEventReader::from_str(xml))
}

fn events<T: serialization::ToXmlEvents>(value: &T) -> String {
    let mut writer = Vec::new();
    serialization::ToXmlEvents::to_writer(value, XmlName::new("root"), &mut writer).unwrap();
    String::from_utf8(writer).unwrap()
}

fn fixture<T>(value: &T, xml: &str)
where
    T: serialization::FromXmlElement
        + serialization::ToXmlElement
        + serialization::FromXmlEvents
        + serialization::ToXmlEvents,
{
    let output = xml.replace("<item>", "<item xmlns=\"\">");
    assert_eq!(
        value.to_xml_element_string(XmlName::new("root")).unwrap(),
        output
    );
    assert_eq!(
        T::from_xml(xml)
            .unwrap()
            .to_xml_element_string(XmlName::new("root"))
            .unwrap(),
        output
    );
    assert_eq!(
        decode::<T>(xml)
            .unwrap()
            .to_xml_element_string(XmlName::new("root"))
            .unwrap(),
        output
    );
    let doc = value.to_xml_document(XmlName::new("root")).unwrap();
    let from_dom = T::from_xml_element(doc.document_element().unwrap()).unwrap();
    assert_eq!(
        from_dom
            .to_xml_element_string(XmlName::new("root"))
            .unwrap(),
        output
    );
    let encoded = events(value);
    assert_eq!(
        T::from_xml(&encoded)
            .unwrap()
            .to_xml_element_string(XmlName::new("root"))
            .unwrap(),
        output
    );
    assert_eq!(
        decode::<T>(&encoded)
            .unwrap()
            .to_xml_element_string(XmlName::new("root"))
            .unwrap(),
        output
    );
}

#[test]
fn arrays_include_zero_without_element_default_or_clone_bounds() {
    fixture(&[] as &[String; 0], "<root></root>");
    fixture(&[1_u32], "<root><item>1</item></root>");
    fixture(
        &[1_u32, 2, 3],
        "<root><item>1</item><item>2</item><item>3</item></root>",
    );
    fixture(
        &[Pair(1_u32, String::from("a")), Pair(2, String::from("b"))],
        "<root><item><item>1</item><item>a</item></item><item><item>2</item><item>b</item></item></root>",
    );
    fixture(
        &[[1_u32, 2], [3, 4]],
        "<root><item><item>1</item><item>2</item></item><item><item>3</item><item>4</item></item></root>",
    );
}

#[test]
fn every_ordinary_tuple_arity_has_all_four_mappings() {
    macro_rules! arities {
        ($($value:expr),+) => {
            let value = ($($value,)+);
            let xml = concat!("<root>", $("<item>", stringify!($value), "</item>",)+ "</root>");
            fixture(&value, xml);
        };
    }
    arities!(1);
    arities!(1, 2);
    arities!(1, 2, 3);
    arities!(1, 2, 3, 4);
    arities!(1, 2, 3, 4, 5);
    arities!(1, 2, 3, 4, 5, 6);
    arities!(1, 2, 3, 4, 5, 6, 7);
    arities!(1, 2, 3, 4, 5, 6, 7, 8);
    arities!(1, 2, 3, 4, 5, 6, 7, 8, 9);
    arities!(1, 2, 3, 4, 5, 6, 7, 8, 9, 10);
    arities!(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11);
    arities!(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12);
    arities!(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13);
    arities!(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14);
    arities!(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15);
    arities!(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16);
}

#[test]
fn tuple_structs_have_no_sixteen_field_ceiling() {
    fixture(&Empty(), "<root></root>");
    fixture(&Newtype(7_u32), "<root>7</root>");
    fixture(
        &Pair(7_u32, true),
        "<root><item>7</item><item>true</item></root>",
    );
    fixture(
        &Many(
            1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18,
        ),
        "<root><item>1</item><item>2</item><item>3</item><item>4</item><item>5</item><item>6</item><item>7</item><item>8</item><item>9</item><item>10</item><item>11</item><item>12</item><item>13</item><item>14</item><item>15</item><item>16</item><item>17</item><item>18</item></root>",
    );
    fixture(
        &Generic([1_u32, 2], (3, String::from("x"))),
        "<root><item><item>1</item><item>2</item></item><item><item>3</item><item>x</item></item></root>",
    );
    let borrowed = Borrowed("<&", [1_u32, 2]);
    let xml = "<root><item>&lt;&amp;</item><item><item>1</item><item>2</item></item></root>";
    assert_eq!(
        borrowed
            .to_xml_element_string(XmlName::new("root"))
            .unwrap(),
        xml.replace("<item>", "<item xmlns=\"\">")
    );
    assert_eq!(
        decode::<Pair<String, [u32; 2]>>(&events(&borrowed)).unwrap(),
        Pair("<&".into(), [1, 2])
    );
}

#[test]
fn nested_options_keep_their_metadata_through_newtypes() {
    type Nested = (Newtype<Option<u32>>, Option<Newtype<Option<u32>>>);
    let value: Nested = (Newtype(None), Some(Newtype(None)));
    let xml = value.to_xml_element_string(XmlName::new("root")).unwrap();
    assert!(xml.contains("<some "));
    assert_eq!(Nested::from_xml(&xml).unwrap(), value);
    assert_eq!(decode::<Nested>(&xml).unwrap(), value);
    fixture(
        &(Some([1_u32, 2]), (String::from("x"), false)),
        "<root><item><item>1</item><item>2</item></item><item><item>x</item><item>false</item></item></root>",
    );
}

#[test]
fn exact_length_name_content_and_null_errors_agree() {
    fn reject<T: serialization::FromXmlElement + serialization::FromXmlEvents>(xml: &str) {
        assert!(T::from_xml(xml).is_err(), "{xml}");
        assert!(decode::<T>(xml).is_err(), "{xml}");
    }
    for xml in [
        "<root/>",
        "<root><item>1</item></root>",
        "<root><item>1</item><item>2</item><item>3</item></root>",
        "<root><wrong>1</wrong><item>2</item></root>",
        "<root><item xmlns='urn:no'>1</item><item>2</item></root>",
        "<root>bad<item>1</item><item>2</item></root>",
        "<root><item>1</item><![CDATA[bad]]><item>2</item></root>",
        "<root xmlns:x='http://www.w3.org/2001/XMLSchema-instance' x:nil='true'/>",
        "<root xmlns:x='http://www.w3.org/2001/XMLSchema-instance' x:nil='invalid'><item>1</item><item>2</item></root>",
        "<root xmlns:x='http://www.w3.org/2001/XMLSchema-instance'><item x:nil='true'/><item>2</item></root>",
    ] {
        reject::<[u32; 2]>(xml);
        reject::<(u32, u32)>(xml);
        reject::<Pair<u32, u32>>(xml);
    }
    for xml in [
        "<root><item>1</item></root>",
        "<root>x</root>",
        "<root xmlns:x='http://www.w3.org/2001/XMLSchema-instance' x:nil='true'/>",
    ] {
        reject::<[u32; 0]>(xml);
        reject::<Empty>(xml);
    }
    let xml = "<root> \n<!--c--><item>1</item><?p x?><item>2</item>\t</root>";
    assert_eq!(<[u32; 2]>::from_xml(xml).unwrap(), [1, 2]);
    assert_eq!(decode::<(u32, u32)>(xml).unwrap(), (1, 2));
}

#[test]
fn namespaced_wrappers_keep_items_unnamespaced_and_input_root_policies() {
    let xml = "<f:fixed xmlns:f=\"urn:fixed\"><item>1</item><item>true</item></f:fixed>";
    fixture(&Named(1, true), xml);
    for xml in [
        "<fixed><item>1</item><item>true</item></fixed>",
        "<f:fixed xmlns:f='urn:wrong'><item>1</item><item>true</item></f:fixed>",
    ] {
        Named::from_xml(xml).unwrap_err();
        decode::<Named>(xml).unwrap_err();
    }
    let xml = "<f:fixed xmlns:f='urn:any'><item>1</item><item>true</item></f:fixed>";
    assert_eq!(Renamed::from_xml(xml).unwrap(), Renamed(1, true));
    assert_eq!(decode::<Renamed>(xml).unwrap(), Renamed(1, true));
    let mut xml = String::new();
    (1_u32, true)
        .write_xml_element(
            XmlName {
                local: "root",
                namespace: Some("urn:default"),
                prefix: None,
            },
            &mut xml,
        )
        .unwrap();
    assert_eq!(decode::<(u32, bool)>(&xml).unwrap(), (1, true));
}

#[test]
fn field_and_every_nested_index_are_reported() {
    let xml = "<root><fixed><item><item>1</item><item>bad</item></item><item><item>x</item><item>true</item></item></fixed></root>";
    for error in [
        Envelope::from_xml(xml).unwrap_err(),
        decode::<Envelope>(xml).unwrap_err(),
    ] {
        assert_eq!(
            error.path().collect::<Vec<_>>(),
            [
                &PathSegment::Field("fixed".into()),
                &PathSegment::Index(0),
                &PathSegment::Index(1),
            ]
        );
    }
    let value = Envelope {
        fixed: Pair([1, 2], ("long".into(), true)),
    };
    let limits = Limits::default().with_scalar_bytes(3);
    for error in [
        value
            .to_xml_element_string_with_limits(XmlName::new("root"), limits)
            .unwrap_err(),
        value
            .to_xml_document_with_limits(XmlName::new("root"), limits)
            .unwrap_err(),
    ] {
        assert_eq!(
            error.path().collect::<Vec<_>>(),
            [
                &PathSegment::Field("fixed".into()),
                &PathSegment::Index(1),
                &PathSegment::Index(0),
            ]
        );
    }
    let mut encoder = value.element_encoder_with_limits(XmlName::new("root"), limits);
    let error = loop {
        match encoder.next_event() {
            Ok(Some(_)) => {}
            Ok(None) => panic!("expected scalar error"),
            Err(error) => break error,
        }
    };
    assert_eq!(
        error.path().collect::<Vec<_>>(),
        [
            &PathSegment::Field("fixed".into()),
            &PathSegment::Index(1),
            &PathSegment::Index(0),
        ]
    );
    assert!(encoder.next_event().unwrap().is_none());
}

#[test]
fn collection_and_depth_limits_apply_in_every_direction() {
    let value = Pair([1_u32, 2], (3_u32, 4_u32));
    let xml = value.to_xml_element_string(XmlName::new("root")).unwrap();
    for (limits, expected) in [
        (
            Limits::default().with_collection_entries(1),
            Some(Limit::CollectionEntries),
        ),
        (Limits::default().with_collection_entries(2), None),
        (Limits::default().with_collection_entries(3), None),
        (Limits::default().with_depth(2), Some(Limit::Depth)),
        (Limits::default().with_depth(3), None),
        (Limits::default().with_depth(4), None),
    ] {
        let results = [
            Pair::<[u32; 2], (u32, u32)>::from_xml_with_limits(&xml, limits).map(|_| ()),
            <Pair<[u32; 2], (u32, u32)> as serialization::FromXmlEvents>::from_events_with_limits(
                &mut StringEventReader::from_str(&xml),
                limits,
            )
            .map(|_| ()),
            value
                .to_xml_document_with_limits(XmlName::new("root"), limits)
                .map(|_| ()),
            value
                .to_xml_element_string_with_limits(XmlName::new("root"), limits)
                .map(|_| ()),
            {
                let mut encoder = value.element_encoder_with_limits(XmlName::new("root"), limits);
                (|| {
                    while encoder.next_event()?.is_some() {}
                    Ok(())
                })()
            },
        ];
        for result in results {
            if let Some(expected) = expected {
                assert!(
                    matches!(result.unwrap_err().cause(), Error::LimitExceeded { limit, .. } if *limit == expected)
                );
            } else {
                result.unwrap();
            }
        }
    }
    let limits = Limits::default().with_collection_entries(0).with_depth(1);
    <[u32; 0]>::from_xml_with_limits("<root/>", limits).unwrap();
    assert_eq!(
        Empty()
            .to_xml_element_string_with_limits(XmlName::new("root"), limits)
            .unwrap(),
        "<root></root>"
    );
}

struct Probe<'a>(&'a Cell<usize>);

impl serialization::ToXmlEvents for Probe<'_> {
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl serialization::EventSource + 'a {
        self.0.set(self.0.get() + 1);
        ().element_source(name)
    }
}

#[test]
fn output_is_lazy_and_limits_precede_item_source_creation() {
    for limits in [
        Limits::default().with_collection_entries(1),
        Limits::default().with_depth(1),
    ] {
        let count = Cell::new(0);
        let value = Pair(Probe(&count), Probe(&count));
        let mut encoder = value.element_encoder_with_limits(XmlName::new("root"), limits);
        assert_eq!(count.get(), 0);
        encoder.next_event().unwrap().unwrap();
        assert_eq!(count.get(), 0);
        while let Ok(Some(_)) = encoder.next_event() {}
        assert_eq!(count.get(), usize::from(limits.depth() != 1));
        assert!(encoder.next_event().unwrap().is_none());
    }
    let count = Cell::new(0);
    let value = (Probe(&count), Probe(&count));
    let mut encoder = value.element_encoder(XmlName::new("root"));
    encoder.next_event().unwrap().unwrap();
    assert_eq!(count.get(), 0);
    encoder.next_event().unwrap().unwrap();
    assert_eq!(count.get(), 1);
    while encoder.next_event().unwrap().is_some() {}
    assert_eq!(count.get(), 2);
}

#[test]
fn arrays_and_tuples_compose_with_structured_maps() {
    use std::collections::BTreeMap;

    type Value = (BTreeMap<(u32, bool), [u32; 2]>, [Option<(u32,)>; 2]);
    let value: Value = (BTreeMap::from([((1, true), [2, 3])]), [Some((4,)), None]);
    let xml = "<root><item><entry><key><item>1</item><item>true</item></key><value><item>2</item><item>3</item></value></entry></item><item><item><item>4</item></item><item xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance' xsi:nil='true'/></item></root>";
    assert_eq!(Value::from_xml(xml).unwrap(), value);
    assert_eq!(decode::<Value>(xml).unwrap(), value);
    let written = value.to_xml_element_string(XmlName::new("root")).unwrap();
    assert_eq!(Value::from_xml(&written).unwrap(), value);
    assert_eq!(decode::<Value>(&written).unwrap(), value);
    assert_eq!(decode::<Value>(&events(&value)).unwrap(), value);
    let doc = value.to_xml_document(XmlName::new("root")).unwrap();
    assert_eq!(
        Value::from_xml_element(doc.document_element().unwrap()).unwrap(),
        value
    );
}

#[test]
fn last_positions_and_wrong_lengths_have_exact_paths() {
    type Sixteen = (
        u8,
        u8,
        u8,
        u8,
        u8,
        u8,
        u8,
        u8,
        u8,
        u8,
        u8,
        u8,
        u8,
        u8,
        u8,
        u8,
    );
    let xml = format!(
        "<root>{}<item>bad</item></root>",
        "<item>1</item>".repeat(15)
    );
    for error in [
        Sixteen::from_xml(&xml).err().unwrap(),
        decode::<Sixteen>(&xml).err().unwrap(),
    ] {
        assert_eq!(error.path().collect::<Vec<_>>(), [&PathSegment::Index(15)]);
    }
    let xml = format!(
        "<root>{}<item>bad</item></root>",
        "<item>1</item>".repeat(17)
    );
    for error in [
        Many::from_xml(&xml).unwrap_err(),
        decode::<Many>(&xml).unwrap_err(),
    ] {
        assert_eq!(error.path().collect::<Vec<_>>(), [&PathSegment::Index(17)]);
    }
    for (xml, index) in [
        ("<root><item>1</item></root>", 1),
        (
            "<root><item>1</item><item>2</item><item>bad</item></root>",
            2,
        ),
    ] {
        for error in [
            <[u32; 2]>::from_xml(xml).unwrap_err(),
            decode::<[u32; 2]>(xml).unwrap_err(),
            Pair::<u32, u32>::from_xml(xml).unwrap_err(),
            decode::<Pair<u32, u32>>(xml).unwrap_err(),
        ] {
            assert_eq!(
                error.path().collect::<Vec<_>>(),
                [&PathSegment::Index(index)]
            );
            assert!(
                error
                    .to_string()
                    .contains("incorrect number of ordered items")
            );
        }
    }
}

std::thread_local! {
    static DROPS: Cell<usize> = const { Cell::new(0) };
}

#[derive(Debug, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct DropValue(u32);

impl Drop for DropValue {
    fn drop(&mut self) {
        DROPS.with(|drops| drops.set(drops.get() + 1));
    }
}

#[test]
fn partially_decoded_values_drop_without_default_clone_or_unsafe_storage() {
    let xml = "<root><item>1</item><item>bad</item></root>";
    DROPS.with(|drops| drops.set(0));
    <[DropValue; 2]>::from_xml(xml).unwrap_err();
    DROPS.with(|drops| assert_eq!(drops.get(), 1));
    decode::<[DropValue; 2]>(xml).unwrap_err();
    DROPS.with(|drops| assert_eq!(drops.get(), 2));
    <(DropValue, DropValue)>::from_xml(xml).unwrap_err();
    DROPS.with(|drops| assert_eq!(drops.get(), 3));
    decode::<(DropValue, DropValue)>(xml).unwrap_err();
    DROPS.with(|drops| assert_eq!(drops.get(), 4));
    decode::<Pair<DropValue, DropValue>>(xml).unwrap_err();
    DROPS.with(|drops| assert_eq!(drops.get(), 5));

    let xml = "<root><item>1</item><item>2</item><item>3</item></root>";
    decode::<[DropValue; 2]>(xml).unwrap_err();
    DROPS.with(|drops| assert_eq!(drops.get(), 7));
    decode::<Pair<DropValue, DropValue>>(xml).unwrap_err();
    DROPS.with(|drops| assert_eq!(drops.get(), 9));
    decode::<[DropValue; 0]>(xml).unwrap_err();
    DROPS.with(|drops| assert_eq!(drops.get(), 9));
}

#[test]
fn wrapper_whitespace_has_the_same_scalar_budget_in_dom_and_events() {
    let xml = "<root>  <!--split-->  <item/><item/></root>";
    for (maximum, success) in [(3, false), (4, true), (5, true)] {
        let limits = Limits::default().with_scalar_bytes(maximum);
        for result in [
            <((), ())>::from_xml_with_limits(xml, limits),
            <((), ()) as serialization::FromXmlEvents>::from_events_with_limits(
                &mut StringEventReader::from_str(xml),
                limits,
            ),
        ] {
            if success {
                assert_eq!(result.unwrap(), ((), ()));
            } else {
                assert!(matches!(
                    result.unwrap_err().cause(),
                    Error::LimitExceeded {
                        limit: Limit::ScalarBytes,
                        ..
                    }
                ));
            }
        }
    }
}
