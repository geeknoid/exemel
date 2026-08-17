//! Borrowed decoding that points into stable input and owns transformed text.
#![expect(
    clippy::unwrap_used,
    clippy::assertions_on_result_states,
    reason = "contract assertions and local fixtures"
)]

use std::borrow::Cow;

use core::ptr;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::ElementRef;
use exemel::model::XmlEvent;
use exemel::model::XmlName;
use exemel::serialization;
#[cfg(feature = "readwrite-dom")]
use exemel::serialization::FromXmlElementBorrowed;
use exemel::serialization::{Error, FromXmlEventsBorrowed, Limits, ReadOptions};
use exemel::stream::ReaderOptions;
#[cfg(feature = "std")]
use exemel::stream::adapters::IoEventReader;
use exemel::stream::adapters::StringEventReader;

#[derive(Debug)]
struct NamedText<'a>(&'a str);

#[derive(Debug)]
struct BadCompletion<const EARLY: bool>;

impl<'de, const EARLY: bool> FromXmlEventsBorrowed<'de> for BadCompletion<EARLY> {
    fn borrowed_element_state<'state>()
    -> impl serialization::BorrowedElementState<'de, Self> + 'state
    where
        Self: 'state,
        'de: 'state,
    {
        serialization::PublicBorrowedState::new(
            |_: &XmlEvent<'_, 'de>, _: &mut serialization::Context| Ok(EARLY.then_some(Self)),
        )
    }
}

#[test]
fn borrowed_decoders_enforce_mapping_completion_depth_and_ignore_scalar_misc() {
    for error in [
        BadCompletion::<true>::from_xml_str_borrowed("<v/>").unwrap_err(),
        BadCompletion::<false>::from_xml_str_borrowed("<v/>").unwrap_err(),
    ] {
        assert_eq!(error.to_string(), "mapping completed at an invalid depth");
    }
    let value = Cow::<str>::from_xml_str_borrowed("<v>a<!--ignored--><?pi data?>b</v>").unwrap();
    assert!(matches!(value, Cow::Owned(text) if text == "ab"));
}

impl<'de> FromXmlEventsBorrowed<'de> for NamedText<'de> {
    const ROOT_LOCAL: Option<&'static str> = Some("named");
    const ROOT_NAMESPACE: Option<&'static str> = Some("urn:named");
    fn borrowed_element_state<'state>()
    -> impl serialization::BorrowedElementState<'de, Self> + 'state
    where
        Self: 'state,
        'de: 'state,
    {
        use exemel::serialization::BorrowedElementState;
        let mut state = <&str>::borrowed_element_state();
        serialization::PublicBorrowedState::new(
            move |event: &XmlEvent<'_, 'de>, context: &mut serialization::Context| {
                state.push(event, context).map(|value| value.map(Self))
            },
        )
    }
}

#[test]
fn borrowed_document_roots_are_checked_but_subtree_names_are_caller_owned() {
    use exemel::model::XmlEvent;
    assert_eq!(
        NamedText::from_xml_str_borrowed("<named xmlns='urn:named'>text</named>")
            .unwrap()
            .0,
        "text"
    );
    for xml in [
        "<other xmlns='urn:named'>text</other>",
        "<named>text</named>",
    ] {
        assert!(
            NamedText::from_xml_str_borrowed(xml)
                .unwrap_err()
                .to_string()
                .contains("unexpected root")
        );
        assert!(Option::<NamedText<'_>>::from_xml_str_borrowed(xml).is_err());
    }
    let mut decoder = NamedText::borrowed_element_decoder(Limits::default());
    decoder
        .push(&XmlEvent::start_element(XmlName::new("other")))
        .unwrap();
    decoder.push(&XmlEvent::text("text")).unwrap();
    decoder
        .push(&XmlEvent::end_element(XmlName::new("other")))
        .unwrap();
    assert_eq!(decoder.finish().unwrap().0, "text");
    assert_eq!(u32::from_xml_str_borrowed("<v>42</v>").unwrap(), 42);
    assert!(bool::from_xml_str_borrowed("<v>not boolean</v>").is_err());
    #[cfg(feature = "readwrite-dom")]
    {
        let doc = Document::parse(StringEventReader::from_str("<v>42</v>")).unwrap();
        assert_eq!(
            u32::from_xml_element_borrowed(doc.document_element().unwrap()).unwrap(),
            42
        );
    }
}

fn borrowed<'a, T: FromXmlEventsBorrowed<'a>>(xml: &'a str) -> Result<T, Error> {
    let limits = Limits::default();
    let mut decoder = T::borrowed_decoder(limits);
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
fn stable_text_borrows_and_transformed_text_uses_owned_cow() {
    let xml = String::from("<value>hello</value>");
    let value = borrowed::<&str>(&xml).unwrap();
    assert_eq!(value, "hello");
    assert!(ptr::eq(value.as_ptr(), xml[7..].as_ptr()));
    assert!(matches!(
        borrowed::<Cow<'_, str>>(&xml).unwrap(),
        Cow::Borrowed("hello")
    ));
    assert_eq!(borrowed::<&[u8]>(&xml).unwrap(), b"hello");
    let value = borrowed::<Cow<'_, str>>("<v>a&amp;b</v>").unwrap();
    assert_eq!(value, "a&b");
    assert!(matches!(value, Cow::Owned(_)));
    borrowed::<&str>("<v>a&amp;b</v>").unwrap_err();
    let value = borrowed::<Cow<'_, str>>("<v>a<![CDATA[b]]>c</v>").unwrap();
    assert_eq!(value, "abc");
    assert!(matches!(value, Cow::Owned(_)));
    assert_eq!(
        borrowed::<Vec<&str>>("<v><item>a</item><item>b</item></v>").unwrap(),
        ["a", "b"]
    );
    assert_eq!(
        borrowed::<Option<Option<&str>>>("<v><some>nested</some></v>").unwrap(),
        Some(Some("nested"))
    );
    assert_eq!(borrowed::<Option<Option<&str>>>("<v xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"><some xsi:nil=\"true\"/></v>").unwrap(), Some(None));
    borrowed::<&str>("<v>good</v>bad").unwrap_err();
}

#[test]
fn values_can_have_distinct_lifetimes_shorter_than_the_source() {
    fn decode<'de: 'a + 'b, 'a, 'b>(
        xml: &'de str,
    ) -> (&'a str, Cow<'b, str>, &'a [u8], Cow<'b, [u8]>) {
        let limits = Limits::default();
        let mut text = <&'a str as FromXmlEventsBorrowed<'de>>::borrowed_decoder(limits);
        let mut cow = <Cow<'b, str> as FromXmlEventsBorrowed<'de>>::borrowed_decoder(limits);
        let mut bytes = <&'a [u8] as FromXmlEventsBorrowed<'de>>::borrowed_decoder(limits);
        let mut cow_bytes = <Cow<'b, [u8]> as FromXmlEventsBorrowed<'de>>::borrowed_decoder(limits);
        let mut reader = StringEventReader::from_str(xml);
        while let Some(event) = reader.next_event() {
            let event = event.unwrap();
            text.push(&event).unwrap();
            cow.push(&event).unwrap();
            bytes.push(&event).unwrap();
            cow_bytes.push(&event).unwrap();
        }
        (
            text.finish().unwrap(),
            cow.finish().unwrap(),
            bytes.finish().unwrap(),
            cow_bytes.finish().unwrap(),
        )
    }

    let xml = String::from("<v>text</v>");
    let (text, cow, bytes, cow_bytes) = decode(&xml);
    assert_eq!(text, "text");
    assert!(matches!(cow, Cow::Borrowed("text")));
    assert_eq!(bytes, b"text");
    assert!(matches!(cow_bytes, Cow::Borrowed(b"text")));
    assert!(ptr::eq(text.as_ptr(), xml[3..].as_ptr()));

    #[cfg(feature = "readwrite-dom")]
    {
        fn decode_element<'de: 'a + 'b, 'a, 'b>(
            elem: ElementRef<'de, Document>,
        ) -> (&'a str, Cow<'b, str>, &'a [u8], Cow<'b, [u8]>) {
            (
                <&'a str as FromXmlElementBorrowed<'de>>::from_xml_element_borrowed(elem).unwrap(),
                <Cow<'b, str> as FromXmlElementBorrowed<'de>>::from_xml_element_borrowed(elem)
                    .unwrap(),
                <&'a [u8] as FromXmlElementBorrowed<'de>>::from_xml_element_borrowed(elem).unwrap(),
                <Cow<'b, [u8]> as FromXmlElementBorrowed<'de>>::from_xml_element_borrowed(elem)
                    .unwrap(),
            )
        }
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let (text, cow, bytes, cow_bytes) = decode_element(doc.document_element().unwrap());
        assert_eq!(text, "text");
        assert!(matches!(cow, Cow::Borrowed("text")));
        assert_eq!(bytes, b"text");
        assert!(matches!(cow_bytes, Cow::Borrowed(b"text")));
    }
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn document_borrows_never_claim_joined_text_is_borrowed() {
    let doc = Document::parse(StringEventReader::from_str("<v>one</v>")).unwrap();
    let elem = doc.document_element().unwrap();
    let borrowed = <&str>::from_xml_element_borrowed(elem).unwrap();
    assert_eq!(borrowed, "one");
    assert!(matches!(
        Cow::<str>::from_xml_element_borrowed(elem).unwrap(),
        Cow::Borrowed(_)
    ));
    let doc = Document::parse(StringEventReader::from_str("<v>one<!--split-->two</v>")).unwrap();
    let elem = doc.document_element().unwrap();
    <&str>::from_xml_element_borrowed(elem).unwrap_err();
    assert!(
        matches!(Cow::<str>::from_xml_element_borrowed(elem).unwrap(), Cow::Owned(text) if text == "onetwo")
    );
}

#[test]
fn utf8_configuration_preserves_lifetimes_and_limits() {
    let xml = String::from("<n>stable</n>");
    let value: &str = {
        let options = ReadOptions::new().with_limits(Limits::default().with_scalar_bytes(6));
        serialization::FromXmlEventsBorrowed::from_utf8_borrowed_with_options(
            xml.as_bytes(),
            &options,
        )
        .unwrap()
    };
    assert_eq!(value.as_ptr(), xml[3..].as_ptr());
    let options = ReadOptions::new().with_limits(Limits::default().with_scalar_bytes(5));
    assert!(
        <&str as serialization::FromXmlEventsBorrowed<'_>>::from_utf8_borrowed_with_options(
            xml.as_bytes(),
            &options
        )
        .is_err()
    );
}

#[test]
fn caller_created_events_preserve_stable_borrowed_text() {
    use exemel::model::XmlEvent;
    use exemel::serialization::FromXmlEventsBorrowed;

    let input = String::from("caller-owned text");
    let mut decoder = <&str>::borrowed_element_decoder(Limits::default());
    decoder
        .push(&XmlEvent::start_element(XmlName::new("name")))
        .unwrap();
    decoder.push(&XmlEvent::text(&input)).unwrap();
    decoder
        .push(&XmlEvent::end_element(XmlName::new("name")))
        .unwrap();

    let value = decoder.finish().unwrap();
    assert_eq!(value, input);
    assert_eq!(value.as_ptr(), input.as_ptr());
}

#[test]
fn helpers_retain_stable_utf8() {
    let input = String::from("<n>stable</n>");
    let reader = ReaderOptions::default();
    let limits = Limits::default();
    for value in [
        <&str>::from_xml_str_borrowed(&input).unwrap(),
        <&str>::from_xml_str_borrowed_with_options(
            &input,
            &ReadOptions::new()
                .with_reader_options(reader)
                .with_limits(limits),
        )
        .unwrap(),
        <&str>::from_utf8_borrowed(input.as_bytes()).unwrap(),
        <&str>::from_events_borrowed_with_limits(&mut StringEventReader::from_str(&input), limits)
            .unwrap(),
    ] {
        assert_eq!(value, "stable");
        assert_eq!(value.as_ptr(), input[3..].as_ptr());
    }
    <&str>::from_utf8_borrowed(b"\xff\xfe<\0n\0/\0>\0").unwrap_err();
    <&str>::from_xml_str_borrowed("<n>a&amp;b</n>").unwrap_err();
}

#[test]
fn stable_borrows_point_into_the_input_and_cow_owns_transformed_text() {
    let xml = String::from("<s>stable</s>");
    let text: &str = FromXmlEventsBorrowed::from_xml_str_borrowed(&xml).unwrap();
    assert_eq!(text, "stable");
    assert_eq!(text.as_ptr(), xml[3..].as_ptr());
    let bytes: &[u8] = FromXmlEventsBorrowed::from_utf8_borrowed(xml.as_bytes()).unwrap();
    assert_eq!(bytes.as_ptr(), text.as_ptr());
    let cow: Cow<'_, str> = FromXmlEventsBorrowed::from_xml_str_borrowed(&xml).unwrap();
    assert!(matches!(cow, Cow::Borrowed("stable")));
    for input in ["<s>a&amp;b</s>", "<s>a<![CDATA[b]]>c</s>", "<s>a\r\nb</s>"] {
        let cow: Cow<'_, str> = FromXmlEventsBorrowed::from_xml_str_borrowed(input).unwrap();
        assert!(matches!(cow, Cow::Owned(_)), "{input}");
        assert!(
            <&str as FromXmlEventsBorrowed<'_>>::from_xml_str_borrowed(input).is_err(),
            "{input}"
        );
    }
    assert!(
        <Cow<'_, str> as FromXmlEventsBorrowed<'_>>::from_utf8_borrowed(b"<s>\xff</s>").is_err()
    );
    assert!(<&str as FromXmlEventsBorrowed<'_>>::from_xml_str_borrowed("<s>ok</s><bad/>").is_err());
}

#[test]
fn owned_event_sources_cannot_fake_stable_borrows() {
    #[cfg(feature = "std")]
    {
        let mut reader = IoEventReader::from_reader(b"<s>text</s>".as_slice());
        let value: Cow<'_, str> =
            serialization::FromXmlEventsBorrowed::from_events_borrowed_with_limits(
                &mut reader,
                Limits::default(),
            )
            .unwrap();
        assert!(matches!(value, Cow::Owned(ref text) if text == "text"));
        let mut reader = IoEventReader::from_reader(b"<s>text</s>".as_slice());
        assert!(
            <&str as serialization::FromXmlEventsBorrowed<'_>>::from_events_borrowed_with_limits(
                &mut reader,
                Limits::default()
            )
            .is_err()
        );
    }
}

#[test]
fn borrowed_containers_validate_structure_and_preserve_error_paths() {
    use exemel::serialization::{Limit, PathSegment};

    assert_eq!(
        Vec::<&str>::from_xml_str_borrowed("<v> \n<!--x--><?p x?><item>a</item> </v>").unwrap(),
        ["a"]
    );
    assert_eq!(
        Option::<&str>::from_xml_str_borrowed("<v>present</v>").unwrap(),
        Some("present")
    );
    let nil = "<v xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance' xsi:nil='true'><!--x--><?p x?></v>";
    assert_eq!(Option::<&str>::from_xml_str_borrowed(nil).unwrap(), None);
    assert_eq!(
        Option::<Option<&str>>::from_xml_str_borrowed("<v> <!--x--><some>x</some> <?p x?></v>")
            .unwrap(),
        Some(Some("x"))
    );
    for xml in [
        "<v><wrong/></v>",
        "<v>unexpected</v>",
        "<v><item><child/></item></v>",
    ] {
        let error = Vec::<&str>::from_xml_str_borrowed(xml).unwrap_err();
        assert_eq!(error.path().collect::<Vec<_>>(), [&PathSegment::Index(0)]);
    }
    let options = ReadOptions::new().with_limits(Limits::default().with_collection_entries(1));
    let error = Vec::<&str>::from_xml_str_borrowed_with_options(
        "<v><item>a</item><item>b</item></v>",
        &options,
    )
    .unwrap_err();
    assert!(matches!(
        error.cause(),
        Error::LimitExceeded {
            limit: Limit::CollectionEntries,
            maximum: 1
        }
    ));
    assert_eq!(error.path().collect::<Vec<_>>(), [&PathSegment::Index(1)]);
    for xml in [
        "<v/>",
        "<v><wrong/></v>",
        "<v><some>x</some><some>y</some></v>",
        "<v><some>x</some>bad</v>",
    ] {
        assert!(
            Option::<Option<&str>>::from_xml_str_borrowed(xml).is_err(),
            "{xml}"
        );
    }
    assert!(
        Option::<&str>::from_xml_str_borrowed(
            "<v xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance' xsi:nil='true'> </v>"
        )
        .is_err()
    );
    assert!(Cow::<str>::from_xml_str_borrowed("<v><child/></v>").is_err());
    assert!(
        matches!(Cow::<[u8]>::from_xml_str_borrowed("<v>a&amp;b</v>").unwrap(), Cow::Owned(bytes) if bytes == b"a&b")
    );
    assert!(
        matches!(Cow::<str>::from_xml_str_borrowed("<v>a&amp;b<![CDATA[c]]>d</v>").unwrap(), Cow::Owned(text) if text == "a&bcd")
    );
    assert_eq!(
        <&str>::from_events_borrowed(&mut StringEventReader::from_str("<v>x</v>")).unwrap(),
        "x"
    );
}

#[test]
fn borrowed_states_reject_bad_initial_events_and_reuse_after_completion() {
    use exemel::model::XmlEvent;
    use exemel::serialization::{BorrowedElementState, Context};

    let limits = Limits::default();
    let mut context = Context::new(limits);
    let mut text = Cow::<str>::borrowed_element_state();
    assert!(text.push(&XmlEvent::text("outside"), &mut context).is_err());
    text.push(&XmlEvent::start_element(XmlName::new("v")), &mut context)
        .unwrap();
    text.push(&XmlEvent::text("a"), &mut context).unwrap();
    text.push(&XmlEvent::text(""), &mut context).unwrap();
    assert_eq!(
        text.push(&XmlEvent::end_element(XmlName::new("v")), &mut context)
            .unwrap(),
        Some(Cow::Borrowed("a"))
    );
    assert!(text.push(&XmlEvent::text("late"), &mut context).is_err());
    assert!(
        text.push(&XmlEvent::end_element(XmlName::new("v")), &mut context)
            .is_err()
    );
    let mut sequence = Vec::<&str>::borrowed_element_state();
    assert!(sequence.push(&XmlEvent::text("bad"), &mut context).is_err());
    sequence
        .push(&XmlEvent::start_element(XmlName::new("v")), &mut context)
        .unwrap();
    assert_eq!(
        sequence
            .push(&XmlEvent::end_element(XmlName::new("v")), &mut context)
            .unwrap(),
        Some(vec![])
    );
    assert!(
        sequence
            .push(&XmlEvent::text("late"), &mut context)
            .is_err()
    );
    let mut option = Option::<&str>::borrowed_element_state();
    assert!(option.push(&XmlEvent::text("bad"), &mut context).is_err());
    option
        .push(&XmlEvent::start_element(XmlName::new("v")), &mut context)
        .unwrap();
    assert_eq!(
        option
            .push(&XmlEvent::end_element(XmlName::new("v")), &mut context)
            .unwrap(),
        Some(Some(""))
    );
    assert!(option.push(&XmlEvent::text("late"), &mut context).is_err());

    let mut decoder = <&str>::borrowed_element_decoder(limits);
    decoder
        .push(&XmlEvent::start_element(XmlName::new("v")))
        .unwrap();
    assert!(
        decoder
            .finish()
            .unwrap_err()
            .to_string()
            .contains("incomplete")
    );
    let mut decoder = <&str>::borrowed_decoder(limits);
    decoder.fail(Error::mapping("first"));
    decoder.fail(Error::mapping("second"));
    assert_eq!(
        decoder
            .push(&XmlEvent::text("ignored"))
            .unwrap_err()
            .to_string(),
        "first"
    );
    assert_eq!(decoder.finish().unwrap_err().to_string(), "first");
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn borrowed_dom_containers_enforce_limits_and_restore_depth_on_errors() {
    use exemel::dom::Document;
    use exemel::serialization::{Context, Limit, PathSegment};

    let doc = Document::parse(StringEventReader::from_str(
        "<v> <!--x--><?p x?><item>a</item> <item>b</item></v>",
    ))
    .unwrap();
    let root = doc.document_element().unwrap();
    assert_eq!(
        Vec::<&str>::from_xml_element_borrowed(root).unwrap(),
        ["a", "b"]
    );
    let mut context = Context::new(Limits::default().with_collection_entries(1));
    let error =
        Vec::<&str>::from_xml_element_borrowed_with_context(root, &mut context).unwrap_err();
    assert!(matches!(
        error.cause(),
        Error::LimitExceeded {
            limit: Limit::CollectionEntries,
            maximum: 1
        }
    ));
    assert_eq!(error.path().collect::<Vec<_>>(), [&PathSegment::Index(1)]);
    assert_eq!(context.depth(), 0);
    for xml in [
        "<v><bad/></v>",
        "<v>bad</v>",
        "<v><item><child/></item></v>",
    ] {
        let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
        let mut context = Context::new(Limits::default());
        let error = Vec::<&str>::from_xml_element_borrowed_with_context(
            doc.document_element().unwrap(),
            &mut context,
        )
        .unwrap_err();
        assert_eq!(error.path().collect::<Vec<_>>(), [&PathSegment::Index(0)]);
        assert_eq!(context.depth(), 0);
    }
    for (xml, expected) in [
        ("<v><some>x</some></v>", Some(Some("x"))),
        (
            "<v> \n<some xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance' xsi:nil='true'/>\t</v>",
            Some(None),
        ),
        (
            "<v xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance' xsi:nil='true'/>",
            None,
        ),
    ] {
        let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
        assert_eq!(
            Option::<Option<&str>>::from_xml_element_borrowed(doc.document_element().unwrap())
                .unwrap(),
            expected
        );
    }
    for xml in [
        "<v/>",
        "<v><wrong/></v>",
        "<v><some>x</some><some>y</some></v>",
        "<v>bad<some>x</some></v>",
    ] {
        let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
        let mut context = Context::new(Limits::default());
        assert!(
            Option::<Option<&str>>::from_xml_element_borrowed_with_context(
                doc.document_element().unwrap(),
                &mut context
            )
            .is_err()
        );
        assert_eq!(context.depth(), 0);
    }
    let doc = Document::parse(StringEventReader::from_str("<v>a<!--split-->b</v>")).unwrap();
    assert!(
        matches!(Cow::<[u8]>::from_xml_element_borrowed(doc.document_element().unwrap()).unwrap(), Cow::Owned(bytes) if bytes == b"ab")
    );
    let doc = Document::parse(StringEventReader::from_str("<v>x</v>")).unwrap();
    assert_eq!(
        Option::<&str>::from_xml_element_borrowed(doc.document_element().unwrap()).unwrap(),
        Some("x")
    );
}

#[test]
fn borrowed_element_state_enforces_name_limits_on_foreign_events() {
    use exemel::serialization::{BorrowedElementState, Context, Limit};

    for (limits, expected, maximum) in [
        (
            Limits::default().with_name_entries(0),
            Limit::NameEntries,
            0,
        ),
        (Limits::default().with_name_bytes(3), Limit::NameBytes, 3),
    ] {
        let mut state = <&str>::borrowed_element_state();
        let mut context = Context::new(limits);
        let event = XmlEvent::start_element(XmlName::new("unique_oversized_name"));
        let error = state
            .push(&event, &mut context)
            .expect_err("foreign event exceeding name limits must fail");
        assert!(matches!(
            error,
            Error::LimitExceeded { limit, maximum: got } if limit == expected && got == maximum
        ));
    }
}
