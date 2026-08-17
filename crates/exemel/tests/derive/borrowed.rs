#![expect(clippy::unwrap_used, reason = "borrowed derive assertions")]
use core::num::ParseIntError;
use exemel::serialization::{FromXmlElementBorrowed as _, FromXmlEventsBorrowed as _, Limits};

use exemel::dom::Document;
use exemel::model::EventKind;
use exemel::model::XmlEvent;
use exemel::model::XmlName;
use exemel::serialization;
use exemel::serialization::Error;
use exemel::stream::adapters::StringEventReader;
use exemel_derive::{FromXmlElementBorrowed, FromXmlEventsBorrowed};
use std::borrow::Cow;

#[derive(Debug, PartialEq, FromXmlElementBorrowed, FromXmlEventsBorrowed)]
struct Borrowed<'a> {
    #[xml(attribute, borrow)]
    id: &'a str,
    #[xml(borrow)]
    value: Cow<'a, str>,
    number: u32,
}

#[derive(Debug, PartialEq, FromXmlElementBorrowed, FromXmlEventsBorrowed)]
struct BorrowedText<'a> {
    #[xml(text, borrow)]
    text: Cow<'a, str>,
}

#[derive(Debug, PartialEq, FromXmlElementBorrowed, FromXmlEventsBorrowed)]
struct SeparateLifetimes<'first, 'second> {
    #[xml(borrow, attribute)]
    first: &'first str,
    #[xml(borrow)]
    second: Cow<'second, str>,
}

#[test]
fn borrowed_fields_can_use_independent_shorter_lifetimes() {
    fn document<'source: 'first + 'second, 'first, 'second>(
        doc: &'source Document,
    ) -> SeparateLifetimes<'first, 'second> {
        SeparateLifetimes::from_xml_element_borrowed(doc.document_element().unwrap()).unwrap()
    }
    let doc = Document::parse(StringEventReader::from_str(
        "<root first='a'><second>b</second></root>",
    ))
    .unwrap();
    assert_eq!(
        document(&doc),
        SeparateLifetimes {
            first: "a",
            second: Cow::Borrowed("b")
        }
    );
    let limits = Limits::default();
    let mut decoder = SeparateLifetimes::borrowed_decoder(limits);
    let mut reader = StringEventReader::from_str("<root first='a'><second>b</second></root>");
    while let Some(event) = reader.next_event() {
        decoder.push(&event.unwrap()).unwrap();
    }
    assert_eq!(
        decoder.finish().unwrap(),
        SeparateLifetimes {
            first: "a",
            second: Cow::Borrowed("b")
        }
    );
}

#[expect(clippy::unnecessary_wraps, reason = "optional-field default factory")]
fn some_seven() -> Option<u32> {
    Some(7)
}

#[derive(Debug, PartialEq, FromXmlElementBorrowed, FromXmlEventsBorrowed)]
#[xml(deny_unknown)]
struct BorrowedDefaults<T> {
    #[xml(default = "some_seven", alias = "old")]
    number: Option<u32>,
    #[xml(skip)]
    skipped: T,
}

#[derive(Debug, PartialEq)]
struct Code(u32);
fn read_code(text: &str) -> Result<Code, ParseIntError> {
    text.parse().map(Code)
}

#[derive(Debug, PartialEq, FromXmlElementBorrowed, FromXmlEventsBorrowed)]
struct BorrowedHook {
    #[xml(read_with = "read_code")]
    code: Option<Code>,
}

#[derive(Debug, PartialEq, FromXmlElementBorrowed, FromXmlEventsBorrowed)]
struct BorrowedHookRepeated {
    #[xml(read_with = "read_code")]
    codes: Vec<Code>,
}

#[test]
fn borrowed_conversion_errors_preserve_field_and_index_paths() {
    use exemel::serialization::{Error, PathSegment};

    fn decode_events<'a, T: serialization::FromXmlEventsBorrowed<'a>>(
        xml: &'a str,
    ) -> Result<T, Error> {
        let mut decoder = T::borrowed_decoder(Limits::default());
        let mut reader = StringEventReader::from_str(xml);
        while let Some(event) = reader.next_event() {
            if decoder.push(&event.unwrap()).is_err() {
                break;
            }
        }
        decoder.finish()
    }

    for xml in ["<root><code>bad</code></root>", "<root code='bad'/>"] {
        let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
        for error in [
            BorrowedHook::from_xml_element_borrowed(doc.document_element().unwrap()).unwrap_err(),
            decode_events::<BorrowedHook>(xml).unwrap_err(),
        ] {
            let path: Vec<_> = error.path().cloned().collect();
            assert_eq!(path, [PathSegment::Field("code".into())], "{xml}: {error}");
            assert!(
                matches!(error.cause(), Error::Custom(_)),
                "expected Custom conversion error for {xml}: {error:?}"
            );
            assert!(
                error.cause().to_string().contains("invalid digit"),
                "expected underlying ParseIntError message for {xml}: {:?}",
                error.cause()
            );
        }
    }

    let repeated_xml = "<root><codes>1</codes><codes>bad</codes></root>";
    let doc = Document::parse(StringEventReader::from_str(repeated_xml)).unwrap();
    for error in [
        BorrowedHookRepeated::from_xml_element_borrowed(doc.document_element().unwrap())
            .unwrap_err(),
        decode_events::<BorrowedHookRepeated>(repeated_xml).unwrap_err(),
    ] {
        let path: Vec<_> = error.path().cloned().collect();
        assert_eq!(
            path,
            [PathSegment::Field("codes".into()), PathSegment::Index(1)],
            "{error}"
        );
        assert!(
            matches!(error.cause(), Error::Custom(_)),
            "expected Custom conversion error: {error:?}"
        );
        assert!(
            error.cause().to_string().contains("invalid digit"),
            "expected underlying ParseIntError message: {:?}",
            error.cause()
        );
    }
}

#[test]
fn borrowed_derive_can_include_owned_scalar_hooks() {
    let doc = Document::parse(StringEventReader::from_str("<root><code>4</code></root>")).unwrap();
    assert_eq!(
        BorrowedHook::from_xml_element_borrowed(doc.document_element().unwrap())
            .unwrap()
            .code,
        Some(Code(4))
    );
    let limits = Limits::default();
    let mut decoder = BorrowedHook::borrowed_decoder(limits);
    let mut reader = StringEventReader::from_str("<root><code>4</code></root>");
    while let Some(event) = reader.next_event() {
        decoder.push(&event.unwrap()).unwrap();
    }
    assert_eq!(decoder.finish().unwrap().code, Some(Code(4)));
}

#[test]
fn borrowed_unknown_fields_preserve_their_typed_error_and_name() {
    use exemel::serialization::Error;
    for (xml, expected) in [
        ("<root extra='1'/>", "extra"),
        ("<root><extra/></root>", "extra"),
        ("<root xmlns:p='urn:test' p:other='1'/>", "other"),
        ("<root xmlns:p='urn:test'><p:other/></root>", "other"),
    ] {
        let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
        let error =
            BorrowedDefaults::<()>::from_xml_element_borrowed(doc.document_element().unwrap())
                .unwrap_err();
        assert!(
            matches!(error, Error::UnknownField(ref name) if name == expected),
            "{error}"
        );

        let limits = Limits::default();
        let mut decoder = BorrowedDefaults::<()>::borrowed_decoder(limits);
        let mut reader = StringEventReader::from_str(xml);
        while let Some(event) = reader.next_event() {
            if decoder.push(&event.unwrap()).is_err() {
                break;
            }
        }
        let error = decoder.finish().unwrap_err();
        assert!(
            matches!(error, Error::UnknownField(ref name) if name == expected),
            "{error}"
        );
    }
}

#[test]
fn borrowed_derives_share_defaults_fallbacks_and_strictness() {
    fn events(xml: &str) -> Result<BorrowedDefaults<()>, Error> {
        let limits = Limits::default();
        let mut decoder = BorrowedDefaults::<()>::borrowed_decoder(limits);
        let mut reader = StringEventReader::from_str(xml);
        while let Some(event) = reader.next_event() {
            if decoder.push(&event.unwrap()).is_err() {
                break;
            }
        }
        decoder.finish()
    }
    for (xml, expected) in [
        ("<root/>", Some(7)),
        ("<root old='2'/>", Some(2)),
        (
            "<root><number xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance' xsi:nil='true'/></root>",
            None,
        ),
    ] {
        let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
        assert_eq!(
            BorrowedDefaults::<()>::from_xml_element_borrowed(doc.document_element().unwrap())
                .unwrap()
                .number,
            expected
        );
        assert_eq!(events(xml).unwrap().number, expected);
    }
    for xml in [
        "<root extra='1'/>",
        "<root old='2'><number>3</number></root>",
        "<root><number>bad</number></root>",
    ] {
        let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
        BorrowedDefaults::<()>::from_xml_element_borrowed(doc.document_element().unwrap())
            .unwrap_err();
        events(xml).unwrap_err();
    }
}

#[test]
fn document_fields_borrow_stable_storage() {
    let doc = Document::parse(StringEventReader::from_str(
        "<root id='x'><value>hello</value><number>7</number></root>",
    ))
    .unwrap();
    let value = Borrowed::from_xml_element_borrowed(doc.document_element().unwrap()).unwrap();
    assert_eq!(value.id, "x");
    assert_eq!(value.value, "hello");
    assert!(matches!(value.value, Cow::Borrowed(_)));
    assert_eq!(value.number, 7);
}

#[test]
fn events_borrow_payloads_but_own_joined_text() {
    let start = XmlEvent::start_element(XmlName::new("root"));
    let end = XmlEvent::end_element(XmlName::new("root"));
    let limits = Limits::default();
    let mut decoder = BorrowedText::borrowed_element_decoder(limits);
    decoder.push(&start).unwrap();
    decoder.push(&XmlEvent::text("a")).unwrap();
    decoder.push(&XmlEvent::text("b")).unwrap();
    decoder.push(&end).unwrap();
    assert_eq!(
        decoder.finish().unwrap().text,
        Cow::<str>::Owned(String::from("ab"))
    );
}

#[derive(Debug, PartialEq, FromXmlEventsBorrowed)]
struct BorrowedTextStr<'a> {
    #[xml(text, borrow)]
    text: &'a str,
}

#[test]
fn trailing_empty_text_or_cdata_chunks_keep_borrowed_text_zero_copy() {
    let start = XmlEvent::start_element(XmlName::new("root"));
    let end = XmlEvent::end_element(XmlName::new("root"));
    let limits = Limits::default();

    let mut cow_decoder = BorrowedText::borrowed_element_decoder(limits);
    cow_decoder.push(&start).unwrap();
    cow_decoder
        .push(&XmlEvent::new(EventKind::CData("")))
        .unwrap();
    cow_decoder.push(&XmlEvent::text("hello")).unwrap();
    cow_decoder
        .push(&XmlEvent::new(EventKind::CData("")))
        .unwrap();
    cow_decoder.push(&XmlEvent::text("")).unwrap();
    cow_decoder.push(&end).unwrap();
    let cow_value = cow_decoder.finish().unwrap();
    assert!(
        matches!(cow_value.text, Cow::Borrowed("hello")),
        "expected Cow::Borrowed, got {:?}",
        cow_value.text
    );

    let mut str_decoder = BorrowedTextStr::borrowed_element_decoder(limits);
    str_decoder.push(&start).unwrap();
    str_decoder.push(&XmlEvent::text("hello")).unwrap();
    str_decoder
        .push(&XmlEvent::new(EventKind::CData("")))
        .unwrap();
    str_decoder.push(&end).unwrap();
    assert_eq!(str_decoder.finish().unwrap().text, "hello");
}

#[test]
fn borrowed_struct_decoder_rejects_unexpanded_entity_references() {
    let start = XmlEvent::start_element(XmlName::new("root"));
    let entity = XmlEvent::new(EventKind::EntityReference("boom"));
    let limits = Limits::default();

    let mut cow_decoder = BorrowedText::borrowed_element_decoder(limits);
    cow_decoder.push(&start).unwrap();
    let err = cow_decoder
        .push(&entity)
        .expect_err("unexpanded entity reference must fail closed");
    assert_eq!(err.to_string(), "unexpanded entity reference");

    let mut str_decoder = BorrowedTextStr::borrowed_element_decoder(limits);
    str_decoder.push(&start).unwrap();
    let err = str_decoder
        .push(&entity)
        .expect_err("unexpanded entity reference must fail closed for &str");
    assert_eq!(err.to_string(), "unexpanded entity reference");
}
