//! Complete-input `FromXmlEvents` helpers for strings, bytes, chunks, readers, and events.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::assertions_on_result_states,
    reason = "contract assertions and local fixtures"
)]

use std::cell::Cell;
use std::collections::BTreeMap;
use std::str::FromStr;

use exemel::Position;
use exemel::model::EventKind;
use exemel::model::XmlEvent;
use exemel::model::XmlName;
#[cfg(feature = "std")]
use exemel::serialization::Records;
use exemel::serialization::{
    Error, FromXmlEvents, FromXmlSeed, Limits, ReadOptions, SequenceSeed, ToXmlEvents,
};
use exemel::stream::adapters::{EventReader, StringEventReader};
use exemel::stream::{ByteReader, ReaderOptions};
use exemel::{ErrorCategory, serialization};
use std::borrow::Cow;

#[cfg(feature = "std")]
use crate::support::UnreachableIo;

#[cfg(feature = "readwrite-dom")]
#[test]
fn dom_mappings_reject_noncontent_children_from_external_storage() {
    use exemel::dom::Navigator;
    use exemel::model::NodeKind;
    use exemel::serialization::{
        BufferedElement, Context, FromXmlElement, FromXmlElementBorrowed, MixedContent,
        PreserveContent,
    };
    use std::borrow::Cow;
    let source = crate::support::external_tree::with_child(NodeKind::DocumentType, false);
    let root = source.root().child_elements().next().unwrap();
    let mut context = Context::new(Limits::default());
    assert_eq!(
        Vec::<u32>::from_xml_element_with_context(root, &mut context)
            .unwrap_err()
            .to_string(),
        "[0]: unexpected sequence content",
    );
    assert_eq!(
        Vec::<Cow<'_, str>>::from_xml_element_borrowed_with_context(root, &mut context)
            .unwrap_err()
            .to_string(),
        "[0]: unexpected sequence content",
    );
    assert_eq!(
        <[u32; 1]>::from_xml_element_with_context(root, &mut context)
            .unwrap_err()
            .to_string(),
        "[0]: unexpected ordered content",
    );
    assert_eq!(
        MixedContent::<u32, PreserveContent>::from_xml_element_with_context(root, &mut context)
            .unwrap_err()
            .to_string(),
        "[0]: unexpected mixed content",
    );
    assert_eq!(
        BufferedElement::from_xml_element_with_context(root, &mut context)
            .unwrap_err()
            .to_string(),
        "unsupported captured XML node",
    );
    assert_eq!(context.depth(), 0);

    let source = crate::support::external_tree::with_child(NodeKind::DocumentType, true);
    let root = source.root().child_elements().next().unwrap();
    assert_eq!(
        BTreeMap::<String, u32>::from_xml_element_with_context(root, &mut context)
            .unwrap_err()
            .to_string(),
        "[0]: unexpected map entry content",
    );
    assert_eq!(context.depth(), 0);
}

#[test]
fn read_element_reports_invalid_first_events_and_silent_truncation() {
    use crate::support::ManualEvents;
    use exemel::model::{XmlEvent, XmlName};
    for events in [
        vec![XmlEvent::text("outside")],
        vec![
            XmlEvent::start_element(XmlName::new("v")),
            XmlEvent::text("7"),
        ],
    ] {
        let mut reader = ManualEvents(events.into());
        assert!(<u32 as FromXmlEvents>::read_element(&mut reader).is_err());
    }
    let mut empty = ManualEvents(Vec::new().into());
    assert_eq!(
        <u32 as FromXmlEvents>::read_element(&mut empty)
            .unwrap_err()
            .to_string(),
        "missing mapped element"
    );
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn mixed_dom_reading_rejects_external_instructions_without_target_metadata() {
    use exemel::dom::Navigator;
    use exemel::model::NodeKind;
    use exemel::serialization::{FromXmlElement, MixedContent, PreserveContent};
    let source = crate::support::external_tree::with_child(NodeKind::ProcessingInstruction, false);
    let root = source.root().child_elements().next().unwrap();
    assert_eq!(
        MixedContent::<u32, PreserveContent>::from_xml_element(root)
            .unwrap_err()
            .to_string(),
        "invalid processing instruction",
    );
}

#[test]
fn convenience_readers_require_normalized_options_before_reading() {
    for reader in [
        ReaderOptions::new().with_namespaces(false),
        ReaderOptions::new().with_entity_references_as_events(true),
        ReaderOptions::new().with_recover(true),
    ] {
        let options = ReadOptions::new().with_reader_options(reader);
        assert_eq!(options.reader_options(), &reader);
        assert_eq!(
            options.limits().scalar_bytes(),
            Limits::default().scalar_bytes()
        );
        let xml = "<n>7</n>";
        for error in [
            <u32 as serialization::FromXmlEvents>::from_xml_str_with_options(xml, &options)
                .unwrap_err(),
            <u32 as serialization::FromXmlEvents>::from_bytes_with_options(
                xml.as_bytes(),
                &options,
            )
            .unwrap_err(),
            <&str as serialization::FromXmlEventsBorrowed<'_>>::from_xml_str_borrowed_with_options(
                xml, &options,
            )
            .unwrap_err(),
            <&str as serialization::FromXmlEventsBorrowed<'_>>::from_utf8_borrowed_with_options(
                xml.as_bytes(),
                &options,
            )
            .unwrap_err(),
        ] {
            assert_eq!(error.category(), ErrorCategory::UnsupportedFeature);
        }
        #[cfg(feature = "std")]
        {
            <u32 as serialization::FromXmlEvents>::from_reader_with_options(
                UnreachableIo,
                &options,
            )
            .unwrap_err();
            Records::<_, u32>::from_reader_with_options(UnreachableIo, &options).unwrap_err();
        }
    }
}

#[test]
fn ordinary_loaders_keep_internal_dtd_and_disabled_external_resource_policy() {
    for xml in [
        "<!DOCTYPE n [<!ENTITY value '7'>]><n>&value;</n>",
        "<!DOCTYPE n SYSTEM 'unused.dtd'><n>7</n>",
    ] {
        assert_eq!(
            <u32 as serialization::FromXmlEvents>::from_xml_str(String::from(xml)).unwrap(),
            7
        );
        assert_eq!(
            <u32 as serialization::FromXmlEvents>::from_bytes(Vec::from(xml.as_bytes())).unwrap(),
            7
        );
        let value: Cow<'_, str> =
            serialization::FromXmlEventsBorrowed::from_xml_str_borrowed(xml).unwrap();
        assert_eq!(value, "7");
        let value: Cow<'_, str> =
            serialization::FromXmlEventsBorrowed::from_utf8_borrowed(xml.as_bytes()).unwrap();
        assert_eq!(value, "7");
        #[cfg(feature = "std")]
        assert_eq!(
            <u32 as serialization::FromXmlEvents>::from_reader(xml.as_bytes()).unwrap(),
            7
        );
    }
}

#[test]
fn event_helpers_accept_trait_objects_and_preserve_borrowed_results() {
    let xml = String::from("<n>stable</n>");
    let mut reader = StringEventReader::from_str(&xml);
    let reader: &mut dyn EventReader<'_> = &mut reader;
    let value: &str = serialization::FromXmlEventsBorrowed::from_events_borrowed(reader).unwrap();
    assert_eq!(value.as_ptr(), xml[3..].as_ptr());
    let mut reader = StringEventReader::from_str(&xml);
    let reader: &mut dyn EventReader<'_> = &mut reader;
    let value: &str = serialization::FromXmlEventsBorrowed::from_events_borrowed_with_limits(
        reader,
        Limits::default(),
    )
    .unwrap();
    assert_eq!(value.as_ptr(), xml[3..].as_ptr());
    for limited in [false, true] {
        let mut reader = StringEventReader::from_str("<n>7</n>");
        let reader: &mut dyn EventReader<'_> = &mut reader;
        let value: u32 = if limited {
            serialization::FromXmlEvents::from_events_with_limits(reader, Limits::default())
                .unwrap()
        } else {
            serialization::FromXmlEvents::from_events(reader).unwrap()
        };
        assert_eq!(value, 7);
    }
    let mut values = Vec::<u32>::new();
    let mut reader = StringEventReader::from_str("<ns><item>7</item></ns><bad/>");
    let reader: &mut dyn EventReader<'_> = &mut reader;
    assert!(
        SequenceSeed::new(&mut values)
            .read_events(reader, Limits::default())
            .is_err()
    );
    assert_eq!(values, [7]);

    let mut reader = StringEventReader::from_str("<root><n>7</n><n>9</n></root>");
    let reader: &mut dyn EventReader<'_> = &mut reader;
    reader.next_event().unwrap().unwrap();
    reader.next_event().unwrap().unwrap();
    assert_eq!(
        <u32 as serialization::FromXmlEvents>::read_element(reader).unwrap(),
        7
    );
    assert_eq!(
        <u32 as serialization::FromXmlEvents>::read_element_with_limits(reader, Limits::default())
            .unwrap(),
        9
    );
    assert!(matches!(
        reader.next_event().unwrap().unwrap().kind(),
        EventKind::EndElement { .. }
    ));
}

#[test]
fn complete_byte_preflight_keeps_earlier_root_failures_and_one_mapping_construction() {
    use exemel::model::EventKind;
    use exemel::serialization::{Context, ElementState, PublicState};

    thread_local! {
        static CONSTRUCTIONS: Cell<usize> = const { Cell::new(0) };
    }
    #[derive(Debug)]
    struct ExpectedRoot;
    impl FromXmlEvents for ExpectedRoot {
        const ROOT_LOCAL: Option<&'static str> = Some("expected");

        fn element_state() -> impl ElementState<Self> {
            CONSTRUCTIONS.with(|count| count.set(count.get() + 1));
            let mut depth = 0;
            PublicState::new(move |event: &XmlEvent<'_, '_>, _: &mut Context| {
                match event.kind() {
                    EventKind::StartElement { .. } => depth += 1,
                    EventKind::EndElement { .. } => depth -= 1,
                    _ => {}
                }
                Ok((depth == 0).then_some(Self))
            })
        }
    }

    let source = format!("<wrong>{}</wrong>", "x".repeat(8192)).into_bytes();
    let mut invalid_character = source.clone();
    invalid_character[8000] = 0;
    let mut invalid_encoding = source.clone();
    invalid_encoding[8000] = 0xFF;
    for input in [source, invalid_character, invalid_encoding] {
        for maximum in [usize::MAX, 5000] {
            let reader = ReaderOptions::default().with_max_document_size(maximum);
            let options = ReadOptions::new().with_reader_options(reader);
            CONSTRUCTIONS.with(|count| count.set(0));
            let actual = ExpectedRoot::from_bytes_with_options(&input, &options).unwrap_err();
            assert!(matches!(&actual, Error::Mapping(_)), "{actual}");
            CONSTRUCTIONS.with(|count| assert_eq!(count.get(), 1));
            CONSTRUCTIONS.with(|count| count.set(0));
            let original = ExpectedRoot::from_byte_chunks(
                ByteReader::with_options(&reader),
                [input.as_slice()],
                *options.limits(),
                |_| panic!("unexpected resource"),
            )
            .unwrap_err();
            assert_eq!(actual.to_string(), original.to_string());
            CONSTRUCTIONS.with(|count| assert_eq!(count.get(), 1));
        }
    }
}

#[test]
fn complete_bytes_preserve_encodings_and_raw_source_size_limits() {
    let mut bom_utf8 = b"\xEF\xBB\xBF".to_vec();
    bom_utf8.extend_from_slice("<?xml version='1.0' encoding='UTF-8'?><n>λ&amp;é</n>".as_bytes());
    let utf16 = "<?xml version='1.0' encoding='UTF-16'?><n>λé</n>";
    let mut little = b"\xFF\xFE".to_vec();
    let mut big = b"\xFE\xFF".to_vec();
    for unit in utf16.encode_utf16() {
        little.extend_from_slice(&unit.to_le_bytes());
        big.extend_from_slice(&unit.to_be_bytes());
    }
    for (input, expected) in [
        ("<n>λ&amp;é</n>".as_bytes().to_vec(), "λ&é"),
        (bom_utf8, "λ&é"),
        (
            b"<?xml version='1.0' encoding='ISO-8859-1'?><n>\xE9</n>".to_vec(),
            "é",
        ),
        (little, "λé"),
        (big, "λé"),
    ] {
        let options = ReadOptions::new()
            .with_reader_options(ReaderOptions::default().with_max_document_size(input.len()));
        assert_eq!(
            String::from_bytes_with_options(&input, &options).unwrap(),
            expected
        );
        let smaller = options
            .with_reader_options(ReaderOptions::default().with_max_document_size(input.len() - 1));
        assert!(matches!(
            String::from_bytes_with_options(&input, &smaller).unwrap_err(),
            Error::Parse(error) if error.category() == ErrorCategory::ResourceLimit
        ));
    }
}

#[test]
fn owned_helpers_decode_complete_documents_with_independent_limits() {
    let xml = "<n>17</n>";
    assert_eq!(u32::from_str("17").unwrap(), 17);
    let reader = ReaderOptions::default();
    let limits = Limits::default();
    assert_eq!(u32::from_xml_str(xml).unwrap(), 17);
    assert_eq!(u32::from_bytes(xml.as_bytes()).unwrap(), 17);
    assert_eq!(
        u32::from_xml_str_with_options(
            xml,
            &ReadOptions::new()
                .with_reader_options(reader)
                .with_limits(limits)
        )
        .unwrap(),
        17
    );
    assert_eq!(
        u32::from_bytes_with_options(
            xml.as_bytes(),
            &ReadOptions::new()
                .with_reader_options(reader)
                .with_limits(limits)
        )
        .unwrap(),
        17
    );
    let small = Limits::default().with_scalar_bytes(1);
    u32::from_xml_str_with_options(
        xml,
        &ReadOptions::new()
            .with_reader_options(reader)
            .with_limits(small),
    )
    .unwrap_err();
    u32::from_bytes_with_options(
        xml.as_bytes(),
        &ReadOptions::new()
            .with_reader_options(reader)
            .with_limits(small),
    )
    .unwrap_err();
    let reader = reader.with_max_document_size(2);
    u32::from_xml_str_with_options(
        xml,
        &ReadOptions::new()
            .with_reader_options(reader)
            .with_limits(limits),
    )
    .unwrap_err();
    u32::from_bytes_with_options(
        xml.as_bytes(),
        &ReadOptions::new()
            .with_reader_options(reader)
            .with_limits(limits),
    )
    .unwrap_err();
    for bad in ["<n>", "<n>17</n><extra/>", "<n>17</n><!--"] {
        u32::from_xml_str(bad).unwrap_err();
        u32::from_bytes(bad.as_bytes()).unwrap_err();
    }
}

#[test]
fn chunks_and_seeds_keep_their_resource_and_construction_contracts() {
    let limits = Limits::default();
    assert_eq!(
        u32::from_byte_chunks(
            ByteReader::new(),
            [b"<n>".as_slice(), b"", b"17</n>"],
            limits,
            |_| panic!("unexpected resource"),
        )
        .unwrap(),
        17
    );
    let mut values = vec![1_u32];
    SequenceSeed::new(&mut values)
        .read_events(
            &mut StringEventReader::from_str("<items><item>2</item></items>"),
            limits,
        )
        .unwrap();
    SequenceSeed::new(&mut values)
        .read_byte_chunks(
            ByteReader::new(),
            [b"<items><item>3</item></items>"],
            limits,
            |_| panic!("unexpected resource"),
        )
        .unwrap();
    assert_eq!(values, [1, 2, 3]);
}

#[cfg(feature = "std")]
#[test]
fn blocking_reader_helpers_need_std() {
    let mut input = b"<n>17</n>".as_slice();
    assert_eq!(u32::from_reader(&mut input).unwrap(), 17);
    assert_eq!(
        u32::from_reader_with_options(
            b"<n>19</n>".as_slice(),
            &ReadOptions::new()
                .with_reader_options(ReaderOptions::default())
                .with_limits(Limits::default())
        )
        .unwrap(),
        19
    );
}

#[test]
fn event_helpers_check_complete_input_and_mapping_limits() {
    assert_eq!(
        u32::from_events(&mut StringEventReader::from_str("<n>17</n>")).unwrap(),
        17
    );
    assert_eq!(
        u32::from_events_with_limits(
            &mut StringEventReader::from_str("<n>17</n>"),
            Limits::default(),
        )
        .unwrap(),
        17
    );
    u32::from_events_with_limits(
        &mut StringEventReader::from_str("<n>17</n>"),
        Limits::default().with_scalar_bytes(1),
    )
    .unwrap_err();
    for bad in ["<n>", "<n>17</n><extra/>", "<n>17</n><!--"] {
        u32::from_events(&mut StringEventReader::from_str(bad)).unwrap_err();
    }
}

#[test]
fn element_helpers_leave_following_siblings_and_document_markers_unread() {
    let mut reader = StringEventReader::from_str("<rows><n>17</n><n>19</n></rows>");
    assert!(matches!(
        reader.next_event().unwrap().unwrap().kind(),
        EventKind::StartDocument { .. }
    ));
    assert!(matches!(
        reader.next_event().unwrap().unwrap().kind(),
        EventKind::StartElement { .. }
    ));
    assert_eq!(u32::read_element(&mut reader).unwrap(), 17);
    assert_eq!(
        u32::read_element_with_limits(&mut reader, Limits::default()).unwrap(),
        19
    );
    let event = reader.next_event().unwrap().unwrap();
    let EventKind::EndElement { name } = event.kind() else {
        panic!("expected the outer element's closing event");
    };
    assert_eq!(name.local, "rows");
    drop(event);
    assert!(matches!(
        reader.next_event().unwrap().unwrap().kind(),
        EventKind::EndDocument
    ));
    assert!(reader.next_event().is_none());

    for xml in ["<n>17</n>", "<n>17"] {
        let mut reader = StringEventReader::from_str(xml);
        reader.next_event().unwrap().unwrap();
        u32::read_element_with_limits(&mut reader, Limits::default().with_scalar_bytes(1))
            .unwrap_err();
    }
    let mut reader = StringEventReader::from_str("<n>17");
    reader.next_event().unwrap().unwrap();
    u32::read_element(&mut reader).unwrap_err();
}

#[test]
fn strings_bytes_and_pull_cover_scalar_array_map_and_options() {
    assert_eq!(
        <u32 as FromXmlEvents>::from_xml_str("<n>17</n>").unwrap(),
        17
    );
    let array = [Some(3_u32), None, Some(9)];
    let bytes = serialization::ToXmlEvents::to_bytes(&array, XmlName::new("array")).unwrap();
    assert_eq!(
        <[Option<u32>; 3] as FromXmlEvents>::from_bytes(&bytes).unwrap(),
        array
    );
    let map = BTreeMap::from([("one".to_owned(), [1_u32, 2]), ("two".to_owned(), [3, 4])]);
    let text = map.to_xml_string(XmlName::new("map")).unwrap();
    assert_eq!(
        <BTreeMap<String, [u32; 2]> as FromXmlEvents>::from_xml_str(&text).unwrap(),
        map
    );
    assert_eq!(
        <BTreeMap<String, [u32; 2]> as serialization::FromXmlEvents>::from_events(
            &mut StringEventReader::from_str(&text)
        )
        .unwrap(),
        map
    );
    assert_eq!(<() as FromXmlEvents>::from_xml_str("<unit/>").unwrap(), ());
    for bad in ["<n>17</n><later/>", "<n>17</n><!--", "<n>17"] {
        assert!(<u32 as FromXmlEvents>::from_bytes(bad.as_bytes()).is_err());
        assert!(<u32 as FromXmlEvents>::from_xml_str(bad).is_err());
    }
}

#[test]
fn encoded_chunks_cover_all_splits_empty_pushes_and_finalization_errors() {
    let text = "<values><item>α</item><item>😀</item></values>";
    let bytes = text.as_bytes();
    for split in 0..=bytes.len() {
        let value: [String; 2] = FromXmlEvents::from_byte_chunks(
            ByteReader::new(),
            [&bytes[..split], &[], &bytes[split..]],
            Limits::default(),
            |_| panic!("unexpected resource"),
        )
        .unwrap();
        assert_eq!(value, ["α", "😀"]);
    }
    let utf16: Vec<u8> = [0xff, 0xfe]
        .into_iter()
        .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    let value: [String; 2] = FromXmlEvents::from_byte_chunks(
        ByteReader::new(),
        utf16.chunks(1),
        Limits::default(),
        |_| panic!("unexpected resource"),
    )
    .unwrap();
    assert_eq!(value, ["α", "😀"]);
    for bad in [b"<n>3</n><!--".as_slice(), b"<n>3", b"<n>3</n>\xf0"] {
        assert!(
            <u32 as FromXmlEvents>::from_byte_chunks(
                ByteReader::new(),
                bad.chunks(1),
                Limits::default(),
                |_| panic!("unexpected resource"),
            )
            .is_err()
        );
    }
}

#[test]
fn overridden_byte_loading_still_receives_the_default_resource_rejection_handler() {
    use exemel::serialization::{Context, ElementState, PublicState};
    use exemel::stream::ResourceRequest;

    #[derive(Debug, PartialEq)]
    struct ResourceAwareNumber(u32);

    impl FromXmlEvents for ResourceAwareNumber {
        fn element_state() -> impl ElementState<Self> {
            let mut state = u32::element_state();
            PublicState::new(move |event, context: &mut Context| {
                state
                    .push_event(event, context)
                    .map(|value| value.map(Self))
            })
        }

        fn from_byte_chunks(
            _reader: ByteReader,
            chunks: impl IntoIterator<Item = impl AsRef<[u8]>>,
            limits: Limits,
            resource: impl FnMut(ResourceRequest<'_>) -> exemel::Result<()>,
        ) -> Result<Self, Error> {
            u32::from_byte_chunks(
                ByteReader::with_resource_requests(&ReaderOptions::default()),
                chunks,
                limits,
                resource,
            )
            .map(Self)
        }
    }

    assert_eq!(
        ResourceAwareNumber::from_bytes(b"<n>42</n>").unwrap(),
        ResourceAwareNumber(42)
    );
    let error =
        ResourceAwareNumber::from_bytes(b"<!DOCTYPE n SYSTEM 'external.dtd'><n>&answer;</n>")
            .unwrap_err();
    let Error::Parse(error) = error else {
        panic!("expected the original resource rejection");
    };
    assert_eq!(
        error,
        exemel::Error::invalid_state(Position::START)
            .with_context("resource requests require a caller-supplied handler")
    );
}

#[test]
fn resource_requests_remain_caller_owned_and_unanswered_requests_fail() {
    let xml = b"<!DOCTYPE n SYSTEM 'external.dtd'><n>&answer;</n>";
    let calls = Cell::new(0);
    let value: u32 = FromXmlEvents::from_byte_chunks(
        ByteReader::with_resource_requests(&ReaderOptions::default()),
        xml.chunks(1),
        Limits::default(),
        |request| {
            assert_eq!(request.system_id(), "external.dtd");
            calls.set(calls.get() + 1);
            request.provide("<!ENTITY answer '42'>");
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(value, 42);
    assert_eq!(calls.get(), 1);
    assert!(
        <u32 as FromXmlEvents>::from_byte_chunks(
            ByteReader::with_resource_requests(&ReaderOptions::default()),
            [xml.as_slice()],
            Limits::default(),
            |_request| Ok(()),
        )
        .is_err()
    );
    let error = <u32 as FromXmlEvents>::from_byte_chunks(
        ByteReader::with_resource_requests(&ReaderOptions::default()),
        [xml.as_slice()],
        Limits::default(),
        |request| request.fail(exemel::Error::cancelled(Position::START)),
    )
    .unwrap_err();
    assert!(matches!(error, Error::Parse(error) if error.category() == ErrorCategory::Cancelled));
}
