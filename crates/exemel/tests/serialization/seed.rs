//! Seeds that update caller-owned destinations.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::assertions_on_result_states,
    reason = "contract assertions and local fixtures"
)]

use std::collections::BTreeMap;

#[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
use exemel::model::EventKind;
use exemel::model::XmlName;
#[cfg(feature = "readwrite-dom")]
use exemel::serialization::{Context, FromXmlElementSeed};
use exemel::serialization::{Error, FromXmlSeed, Limit, Limits, MapSeed, SequenceSeed};
use exemel::stream::ByteReader;
use exemel::stream::adapters::StringEventReader;

#[test]
fn subtree_seed_decoding_omits_document_markers_and_pull_errors_keep_updates() {
    use exemel::model::XmlEvent;
    let limits = Limits::default();
    let mut values = vec![1u32];
    let mut decoder = SequenceSeed::new(&mut values).element_decoder(limits);
    for event in [
        XmlEvent::start_element(XmlName::new("values")),
        XmlEvent::start_element(XmlName::new("item")),
        XmlEvent::text("2"),
        XmlEvent::end_element(XmlName::new("item")),
        XmlEvent::end_element(XmlName::new("values")),
    ] {
        decoder.push(&event).unwrap();
    }
    assert_eq!(decoder.finish().unwrap(), &[1, 2]);
    let result = SequenceSeed::new(&mut values).read_events(
        &mut StringEventReader::from_str("<v><item>3</item><item>bad</item></v>"),
        limits,
    );
    assert!(matches!(
        result.unwrap_err().cause(),
        Error::InvalidValue { .. }
    ));
    assert_eq!(values, [1, 2, 3]);
}

fn seed<S: FromXmlSeed>(seed: S, xml: &str, limits: &Limits) -> Result<S::Value, Error> {
    let mut decoder = seed.decoder(*limits);
    let mut reader = StringEventReader::from_str(xml);
    while let Some(event) = reader.next_event() {
        match event {
            Ok(event) => {
                if decoder.push(&event).is_err() {
                    break;
                }
            }
            Err(error) => {
                decoder.fail(error);
                break;
            }
        }
    }
    decoder.finish()
}

#[test]
fn sequence_and_map_seeds_reuse_destinations_and_keep_only_completed_insertions() {
    let mut values = Vec::<u32>::with_capacity(16);
    values.push(9);
    seed(
        SequenceSeed::new(&mut values),
        "<v><item>1</item><item>2</item></v>",
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(values, [9, 1, 2]);
    assert_eq!(values.capacity(), 16);
    let error = seed(
        SequenceSeed::new(&mut values),
        "<v><item>3</item><item>bad</item></v>",
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(values, [9, 1, 2, 3]);
    assert!(matches!(error.cause(), Error::InvalidValue { .. }));
    let mut map = BTreeMap::from([(1u32, String::from("first"))]);
    let error = seed(MapSeed::new(&mut map), "<m><entry><key>2</key><value>second</value></entry><entry><key>1</key><value>changed</value></entry></m>", &Limits::default()).unwrap_err();
    assert_eq!(map[&1], "first");
    assert_eq!(map[&2], "second");
    assert!(error.to_string().contains("[1].key"));
    let mut values = Vec::<u32>::new();
    seed(
        SequenceSeed::new(&mut values),
        "<v><item>1</item></v>trailing",
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(values, [1]);

    seed(
        SequenceSeed::new(&mut values),
        "<v><item>2</item></v>",
        &Limits::default().with_collection_entries(1),
    )
    .unwrap();
    assert_eq!(values, [1, 2]);
    let error = seed(
        SequenceSeed::new(&mut values),
        "<v><item>3</item><item>4</item></v>",
        &Limits::default().with_collection_entries(1),
    )
    .unwrap_err();
    assert!(matches!(
        error.cause(),
        Error::LimitExceeded {
            limit: Limit::CollectionEntries,
            ..
        }
    ));
    assert_eq!(values, [1, 2, 3]);

    {
        let limits = Limits::default();
        let mut decoder = SequenceSeed::new(&mut values).decoder(limits);
        let mut reader = StringEventReader::from_str("<v><item>4</item><item>5</item></v>");
        while let Some(event) = reader.next_event() {
            let event = event.unwrap();
            decoder.push(&event).unwrap();
            if matches!(event.kind(), EventKind::EndElement { name } if name.local == "item") {
                break;
            }
        }
    }
    assert_eq!(values, [1, 2, 3, 4]);
}

#[test]
fn sequence_seed_borrows_runtime_item_name_components() {
    let local = String::from("entry");
    let namespace = String::from("urn:entries");
    let prefix = String::from("e");
    let name = XmlName {
        local: &local,
        namespace: Some(&namespace),
        prefix: Some(&prefix),
    };
    let xml = "<v xmlns:e='urn:entries'><e:entry>7</e:entry></v>";
    let mut values = vec![3u32];
    seed(
        SequenceSeed::new(&mut values).with_item_name(name),
        xml,
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(values, [3, 7]);
    #[cfg(feature = "readwrite-dom")]
    {
        let document = Document::parse(StringEventReader::from_str(xml)).unwrap();
        SequenceSeed::new(&mut values)
            .with_item_name(name)
            .read_xml_element_with_context(
                document.document_element().unwrap(),
                &mut Context::new(Limits::default()),
            )
            .unwrap();
        assert_eq!(values, [3, 7, 7]);
    }
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn element_seeds_match_incremental_partial_update_rules() {
    let doc = Document::parse(StringEventReader::from_str(
        "<v><item>3</item><item>bad</item></v>",
    ))
    .unwrap();
    let mut values = vec![2u32];
    let mut context = Context::new(Limits::default());
    SequenceSeed::new(&mut values)
        .read_xml_element_with_context(doc.document_element().unwrap(), &mut context)
        .unwrap_err();
    assert_eq!(context.depth(), 0);
    assert_eq!(values, [2, 3]);
    let doc = Document::parse(StringEventReader::from_str(
        "<m><entry><key>1</key><value>new</value></entry></m>",
    ))
    .unwrap();
    let mut map = BTreeMap::from([(1u32, String::from("old"))]);
    MapSeed::new(&mut map)
        .read_xml_element_with_context(doc.document_element().unwrap(), &mut context)
        .unwrap_err();
    assert_eq!(map[&1], "old");
}

#[test]
fn byte_seed_failure_preserves_completed_updates() {
    let mut values = vec![1_u32];
    assert!(
        SequenceSeed::new(&mut values)
            .read_byte_chunks(
                ByteReader::new(),
                [
                    b"<items><item>2</item>".as_slice(),
                    b"",
                    b"<item>bad</item></items>"
                ],
                Limits::default(),
                |_| panic!("unexpected resource"),
            )
            .is_err()
    );
    assert_eq!(values, [1, 2]);
}

#[test]
fn destinations_retain_updates_but_late_errors_are_returned() {
    let mut values = vec![1_u32];
    let mut reader = StringEventReader::from_str("<items><item>2</item></items><bad/>");
    assert!(
        SequenceSeed::new(&mut values)
            .read_events(&mut reader, Limits::default())
            .is_err()
    );
    assert_eq!(values, [1, 2]);
}
