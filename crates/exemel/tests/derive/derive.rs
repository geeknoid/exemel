#![expect(
    clippy::unwrap_used,
    clippy::assertions_on_result_states,
    clippy::needless_raw_string_hashes,
    reason = "test code"
)]

use core::fmt;
use exemel::dom::{ElementMut, NodeAccessError, NodeMut};

use exemel::model::XmlName;
use exemel::serialization::{self, Context, Error};

use exemel::ErrorCategory;
use exemel::Position;
use exemel::dom::Document;
use exemel::dom::ReadOnlyDocument;
use exemel::serialization::{FromXmlValue, ParseValueError, ToXmlValue};
use exemel::stream::ReaderOptions;
use exemel::stream::adapters::IoEventWriter;
use exemel::stream::adapters::StringEventReader;
use exemel_derive::{FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents};
use std::error;
use std::io;
use std::str;
use {exemel::serialization::FromXmlElement as _, exemel::serialization::ToXmlElement as _};

struct FailingDomValue;

impl serialization::ToXmlElement for FailingDomValue {
    fn append_xml_element_with_context<'a>(
        &self,
        _: &'a mut NodeMut<'_>,
        _: XmlName<'_>,
        _: &mut Context,
    ) -> Result<ElementMut<'a>, Error> {
        Err(Error::Node(NodeAccessError::InvalidHandle))
    }

    fn write_xml_element_with_context(
        &self,
        _: XmlName<'_>,
        _: &mut String,
        _: &mut Context,
    ) -> Result<(), Error> {
        Err(Error::Format(fmt::Error))
    }
}

#[derive(ToXmlElement)]
struct FailingDomContainer {
    #[xml(nested)]
    value: FailingDomValue,
}

#[test]
fn document_mapping_propagates_manual_and_nested_errors() {
    assert!(matches!(
        FailingDomValue
            .to_xml_document(XmlName::new("value"))
            .unwrap_err()
            .cause(),
        Error::Node(NodeAccessError::InvalidHandle)
    ));
    assert!(matches!(
        FailingDomContainer {
            value: FailingDomValue
        }
        .to_xml_document(XmlName::new("container"))
        .unwrap_err()
        .cause(),
        Error::Node(NodeAccessError::InvalidHandle)
    ));
    assert!(matches!(
        FailingDomValue
            .to_xml_element_string(XmlName::new("value"))
            .unwrap_err()
            .cause(),
        Error::Format(_)
    ));
    assert!(matches!(
        FailingDomContainer {
            value: FailingDomValue
        }
        .to_xml_element_string(XmlName::new("container"))
        .unwrap_err()
        .cause(),
        Error::Format(_)
    ));
    let mut out = String::new();
    assert!(matches!(
        FailingDomContainer {
            value: FailingDomValue
        }
        .write_xml_element(XmlName::new("container"), &mut out)
        .unwrap_err()
        .cause(),
        Error::Format(_)
    ));
    assert_eq!(out, "<container>");
}

#[derive(ToXmlElement, FromXmlElement, PartialEq, Debug)]
struct Config {
    name: String,
    retries: u32,
    verbose: bool,
    tag: Vec<String>,
    note: Option<String>,
}

#[derive(ToXmlElement, FromXmlElement, PartialEq, Debug)]
struct Endpoint {
    #[xml(attribute)]
    id: u32,
    #[xml(attribute, rename = "class")]
    kind: String,
    name: String,
}

#[derive(ToXmlElement, FromXmlElement, FromXmlEvents, ToXmlEvents, PartialEq, Debug)]
struct Note {
    #[xml(attribute)]
    lang: String,
    #[xml(text)]
    body: String,
}

#[derive(ToXmlElement, FromXmlElement, FromXmlEvents, ToXmlEvents, PartialEq, Debug)]
struct Author {
    #[xml(text)]
    name: String,
}

#[derive(ToXmlElement, FromXmlElement, FromXmlEvents, ToXmlEvents, PartialEq, Debug)]
struct Book {
    #[xml(attribute)]
    id: u32,
    title: String,
    author: Author,
    tag: Vec<String>,
    note: Option<Note>,
}

#[derive(ToXmlElement, FromXmlElement, Debug, PartialEq)]
struct Shelf {
    book: Vec<Book>,
}

#[derive(ToXmlElement, FromXmlElement, FromXmlEvents, ToXmlEvents, PartialEq, Debug)]
struct NamespacedField {
    #[xml(namespace = "urn:meta", prefix = "m", rename = "code")]
    code: String,
    #[xml(attribute, namespace = "urn:ids", prefix = "i", rename = "id")]
    id: u32,
}

#[derive(FromXmlElement, PartialEq, Debug)]
#[xml(deny_unknown)]
struct StrictConfig {
    #[xml(attribute)]
    id: u32,
    name: String,
}

#[derive(FromXmlEvents)]
#[xml(deny_unknown)]
struct StrictStream {
    #[xml(attribute)]
    id: u32,
    name: String,
}

#[derive(FromXmlEvents, Debug, PartialEq)]
struct OptionalScalarStream {
    value: Option<String>,
}

#[derive(ToXmlElement, FromXmlElement, PartialEq, Debug)]
struct Metrics {
    #[xml(attribute)]
    count: u64,
    ratio: f64,
    enabled: bool,
    level: i32,
}

#[derive(ToXmlElement, FromXmlElement, FromXmlEvents, ToXmlEvents, PartialEq, Debug)]
#[xml(rename = "Root", namespace = "urn:root", prefix = "r")]
struct ContainerRoot {
    value: String,
}

#[derive(ToXmlElement, FromXmlElement, PartialEq, Debug)]
#[xml(namespace = "urn:root-only", prefix = "r")]
struct RootNamespaceOnly {
    value: String,
}

#[derive(ToXmlElement, FromXmlElement, PartialEq, Debug)]
struct S {
    value: String,
}

#[expect(
    non_camel_case_types,
    reason = "regression for case-sensitive helper names"
)]
#[derive(ToXmlElement, FromXmlElement, PartialEq, Debug)]
struct s {
    value: String,
}

#[test]
fn container_rename_namespace_and_prefix_round_trip() {
    let value = ContainerRoot { value: "ok".into() };
    let xml = value
        .to_xml_element_string(XmlName::new("ignored"))
        .unwrap();
    assert_eq!(
        xml,
        r#"<r:Root xmlns:r="urn:root"><value>ok</value></r:Root>"#
    );
    assert_eq!(ContainerRoot::from_xml(&xml).unwrap(), value);
    assert!(ContainerRoot::from_xml("<ignored><value>ok</value></ignored>").is_err());

    let mut stream = StringEventReader::from_str(&xml);
    assert_eq!(
        <ContainerRoot as serialization::FromXmlEvents>::from_events(&mut stream).unwrap(),
        value
    );
    let mut wrong_name =
        StringEventReader::from_str(r#"<r:Wrong xmlns:r="urn:root"><value>ok</value></r:Wrong>"#);
    assert!(<ContainerRoot as serialization::FromXmlEvents>::from_events(&mut wrong_name).is_err());
    let mut wrong_namespace = StringEventReader::from_str("<Root><value>ok</value></Root>");
    assert!(
        <ContainerRoot as serialization::FromXmlEvents>::from_events(&mut wrong_namespace).is_err()
    );

    let output = serialization::ToXmlEvents::to_bytes(&value, XmlName::new("ignored")).unwrap();
    assert_eq!(
        ContainerRoot::from_xml(String::from_utf8(output).unwrap()).unwrap(),
        value
    );
}

#[test]
fn to_xml_builds_a_navigable_dom_without_reparsing_markup() {
    let value = Book {
        id: 4,
        title: "A & B".into(),
        author: Author { name: "Ada".into() },
        tag: vec!["a".into(), "b".into()],
        note: None,
    };
    let mut doc = Document::new().unwrap();
    let book = value
        .append_xml_element(&mut doc.root_mut().into_node(), XmlName::new("book"))
        .unwrap()
        .into_handle();
    let book = doc.resolve_element(book).unwrap();
    assert_eq!(book.attribute("id").as_deref(), Some("4"));
    assert_eq!(book.local_name(), "book");
    assert_eq!(Book::from_xml_element(book).unwrap(), value);
    assert_eq!(book.as_node().child_elements().count(), 4);
    let owned = value.to_xml_document(XmlName::new("book")).unwrap();
    assert_eq!(
        Book::from_xml_element(owned.document_element().unwrap()).unwrap(),
        value
    );
}

#[test]
fn to_xml_document_retains_expanded_namespace_names() {
    let value = ContainerRoot {
        value: "hello".into(),
    };
    let doc = value.to_xml_document(XmlName::new("ignored")).unwrap();
    let elem = doc.document_element().unwrap();
    assert_eq!(elem.local_name(), "Root");
    assert_eq!(elem.namespace_uri(), Some("urn:root"));
    assert_eq!(
        ContainerRoot::from_xml(doc.to_xml_string().unwrap()).unwrap(),
        value
    );
}

#[test]
fn from_xml_reads_nested_mappings_from_read_only_documents() {
    use exemel::dom::Navigator;

    let value = Book {
        id: 8,
        title: "Typed & borrowed".into(),
        author: Author { name: "Ada".into() },
        tag: vec!["first".into(), "second".into()],
        note: Some(Note {
            lang: "en".into(),
            body: "beforeafter".into(),
        }),
    };
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<book id="8"><title>Typed &amp; borrowed</title><author>Ada</author>
        <tag>first</tag><tag>second</tag>
        <note lang="en">before<ignored>not direct text</ignored><![CDATA[after]]></note>
        </book>"#,
    ))
    .unwrap();
    assert_eq!(
        Book::from_xml_element(doc.document_element().unwrap()).unwrap(),
        value
    );
    let source: &dyn Navigator = &doc;
    assert_eq!(
        Book::from_xml_element(source.root().child_elements().next().unwrap()).unwrap(),
        value
    );
    let native = value.to_xml_document(XmlName::new("book")).unwrap();
    let source: &dyn Navigator = &native;
    assert_eq!(
        Book::from_xml_element(source.root().child_elements().next().unwrap()).unwrap(),
        value
    );

    let namespaced = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<root xmlns:m="urn:meta" xmlns:i="urn:ids" i:id="17">
        <m:code>x &amp; y</m:code></root>"#,
    ))
    .unwrap();
    assert_eq!(
        NamespacedField::from_xml_element(namespaced.document_element().unwrap()).unwrap(),
        NamespacedField {
            code: "x & y".into(),
            id: 17,
        }
    );
}

#[test]
fn read_only_mappings_preserve_strict_and_duplicate_errors() {
    for (xml, expected) in [
        (
            r#"<root id="1" extra="x"><name>ok</name></root>"#,
            "unknown field 'unknown attribute extra'",
        ),
        (
            r#"<root id="1"><name>ok</name><extra/></root>"#,
            "unknown field 'unknown element extra'",
        ),
        (
            r#"<root id="1"><name>a</name><name>b</name></root>"#,
            "duplicate field 'name'",
        ),
    ] {
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
        assert_eq!(
            StrictConfig::from_xml_element(doc.document_element().unwrap())
                .unwrap_err()
                .cause()
                .to_string(),
            expected
        );
    }
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<root id="2" name="legacy"/>"#,
    ))
    .unwrap();
    assert_eq!(
        StrictConfig::from_xml_element(doc.document_element().unwrap()).unwrap(),
        StrictConfig {
            id: 2,
            name: "legacy".into(),
        }
    );
}

#[test]
fn nested_typed_mappings_append_through_an_element_edit_view() {
    let shelf = Shelf {
        book: vec![Book {
            id: 12,
            title: "Views".into(),
            author: Author { name: "Ada".into() },
            tag: vec!["xml".into()],
            note: Some(Note {
                lang: "en".into(),
                body: "nested".into(),
            }),
        }],
    };
    let mut doc = Document::parse(StringEventReader::from_str("<library/>")).unwrap();
    let library = doc.document_element().unwrap().handle();
    let shelf_handle = shelf
        .append_xml_element(
            &mut doc.edit_element(library).unwrap().as_node_mut(),
            XmlName {
                local: "shelf",
                namespace: Some("urn:shelf"),
                prefix: Some("s"),
            },
        )
        .unwrap()
        .into_handle();
    let element = doc.resolve_element(shelf_handle).unwrap();
    assert_eq!(element.local_name(), "shelf");
    assert_eq!(element.namespace_uri(), Some("urn:shelf"));
    assert_eq!(element.as_node().parent().unwrap().handle(), library.into());
    assert_eq!(Shelf::from_xml_element(element).unwrap(), shelf);
    let read_only =
        ReadOnlyDocument::parse(StringEventReader::from_str(&(doc.to_xml_string().unwrap())))
            .unwrap();
    let element = read_only
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap();
    assert_eq!(Shelf::from_xml_element(element).unwrap(), shelf);
}

#[test]
fn mapping_append_rejects_non_container_parents() {
    let value = Author { name: "Ada".into() };
    let mut doc = Document::new().unwrap();
    let text = doc.create_text("unchanged").unwrap().into_handle();
    assert!(
        value
            .append_xml_element(&mut doc.edit(text).unwrap(), XmlName::new("author"))
            .is_err()
    );
    assert_eq!(doc.resolve(text).unwrap().string_value(), "unchanged");
    assert!(doc.root().as_node().children().next().is_none());
}

#[test]
fn xml_annotations_deserialize_directly_from_reader_events() {
    let value = Book {
        id: 9,
        title: "A & B".into(),
        author: Author { name: "Ada".into() },
        tag: vec!["a".into(), "b".into()],
        note: Some(Note {
            lang: "en".into(),
            body: "read me".into(),
        }),
    };
    let xml = value.to_xml_element_string(XmlName::new("book")).unwrap();
    let mut reader = StringEventReader::from_str(&xml);
    assert_eq!(
        <Book as serialization::FromXmlEvents>::from_events(&mut reader).unwrap(),
        value
    );

    let streaming_xml = String::from_utf8(
        serialization::ToXmlEvents::to_bytes(&value, XmlName::new("book")).unwrap(),
    )
    .unwrap();
    assert_eq!(Book::from_xml(&streaming_xml).unwrap(), value);
    assert_eq!(Book::from_xml(&xml).unwrap(), value);
}

#[test]
fn stream_and_dom_use_identical_expanded_names() {
    let value = NamespacedField {
        code: "x & y".into(),
        id: 17,
    };
    let xml = String::from_utf8(
        serialization::ToXmlEvents::to_bytes(&value, XmlName::new("root")).unwrap(),
    )
    .unwrap();
    let mut reader = StringEventReader::from_str(&xml);
    assert_eq!(
        <NamespacedField as serialization::FromXmlEvents>::from_events(&mut reader).unwrap(),
        value
    );
    assert_eq!(NamespacedField::from_xml(&xml).unwrap(), value);

    let alias = r#"<root xmlns:alias="urn:meta" xmlns:other="urn:ids"
        other:id="17"><alias:code>x &amp; y</alias:code></root>"#;
    let mut reader = StringEventReader::from_str(alias);
    assert_eq!(
        <NamespacedField as serialization::FromXmlEvents>::from_events(&mut reader).unwrap(),
        value
    );
    assert_eq!(NamespacedField::from_xml(alias).unwrap(), value);
}

#[test]
fn stream_reports_missing_duplicate_invalid_and_unknown_fields() {
    let mut valid = StringEventReader::from_str("<root id=\"1\"><name>valid</name></root>");
    let parsed = <StrictStream as serialization::FromXmlEvents>::from_events(&mut valid).unwrap();
    assert_eq!((parsed.id, parsed.name.as_str()), (1, "valid"));
    for xml in [
        "<root><name>missing id</name></root>",
        "<root id=\"abc\"><name>invalid id</name></root>",
        "<root id=\"1\"><name>first</name><name>second</name></root>",
        "<root id=\"1\"><name>valid</name><extra/></root>",
        "<root id=\"1\" other=\"unexpected\"><name>valid</name></root>",
        "<root id=\"1\"><name>unterminated",
    ] {
        let mut reader = StringEventReader::from_str(xml);
        assert!(
            <StrictStream as serialization::FromXmlEvents>::from_events(&mut reader).is_err(),
            "{xml}"
        );
    }
    for xml in [
        "<root id=\"1\"><name>ok</name></root><extra/>",
        "<root id=\"1\"><name>ok</name></root>trailing",
    ] {
        let mut reader = StringEventReader::from_str(xml);
        assert!(
            <StrictStream as serialization::FromXmlEvents>::from_events(&mut reader).is_err(),
            "{xml}"
        );
    }
}

#[test]
fn stream_propagates_io_writer_failures() {
    let value = Book {
        id: 1,
        title: "title".into(),
        author: Author {
            name: "author".into(),
        },
        tag: Vec::new(),
        note: None,
    };
    let error = serialization::ToXmlEvents::to_writer(
        &value,
        XmlName::new("book"),
        crate::io_failure::FailingWrite::new(io::ErrorKind::Other, "destination failed"),
    )
    .unwrap_err();
    assert!(matches!(
        error,
        Error::Parse(ref source)
            if source.io_error_kind() == Some(io::ErrorKind::Other)
    ));
    assert!(error::Error::source(&error).is_some());
    assert!(error.to_string().contains("destination failed"));
}

#[test]
fn handwritten_dom_traits_use_their_document_defaults() {
    use exemel::dom::{ElementRef, Navigator};

    struct Plain;

    impl serialization::ToXmlElement for Plain {
        fn append_xml_element_with_context<'a>(
            &self,
            parent: &'a mut NodeMut<'_>,
            name: XmlName<'_>,
            context: &mut Context,
        ) -> Result<ElementMut<'a>, Error> {
            ().append_xml_element_with_context(parent, name, context)
        }

        fn write_xml_element_with_context(
            &self,
            name: XmlName<'_>,
            out: &mut String,
            context: &mut Context,
        ) -> Result<(), Error> {
            ().write_xml_element_with_context(name, out, context)
        }
    }

    impl serialization::FromXmlElement for Plain {
        fn from_xml_element_with_context<S: Navigator + ?Sized>(
            elem: ElementRef<'_, S>,
            context: &mut Context,
        ) -> Result<Self, Error> {
            <()>::from_xml_element_with_context(elem, context)?;
            (elem.local_name() == "plain")
                .then_some(Self)
                .ok_or_else(|| Error::mapping("wrong element"))
        }
    }

    let doc = Plain.to_xml_document(XmlName::new("plain")).unwrap();
    assert_eq!(doc.document_element().unwrap().local_name(), "plain");
    assert_eq!(
        Plain.to_xml_element_string(XmlName::new("plain")).unwrap(),
        "<plain/>"
    );
    Plain::from_xml("<plain/>").unwrap();
    assert!(Plain::from_xml("<other/>").is_err());
    assert!(Plain::from_xml("<plain>").is_err());
    assert!(
        Plain::from_xml("<!-- no root -->")
            .err()
            .expect("a document without an element is invalid")
            .to_string()
            .contains("no root element")
    );
}

#[test]
fn handwritten_stream_trait_uses_document_and_io_defaults() {
    struct Plain;

    impl serialization::ToXmlEvents for Plain {
        fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl serialization::EventSource + 'a {
            let mut stage = 0;
            serialization::PublicSource::new(move |events: &mut serialization::EventContext<'_>| {
                stage += 1;
                match stage {
                    1 => events.start(name, Vec::new()).map(Some),
                    2 => events.end(name).map(Some),
                    _ => Ok(None),
                }
            })
        }
    }

    let memory = bytesbuf::mem::GlobalPool::new();
    let mut sink = IoEventWriter::new(Vec::new(), &memory);
    let mut encoder = serialization::ToXmlEvents::encoder(&Plain, XmlName::new("plain"));
    while let Some(frame) = encoder.next_event().unwrap() {
        sink.push(&frame).unwrap();
    }
    let xml = String::from_utf8({
        sink.finish().unwrap();
        sink.into_inner().unwrap()
    })
    .unwrap();
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    assert_eq!(doc.document_element().unwrap().local_name(), "plain");

    let mut bytes = Vec::new();
    serialization::ToXmlEvents::to_writer(&Plain, XmlName::new("plain"), &mut bytes).unwrap();
    let doc =
        Document::parse(StringEventReader::from_str(str::from_utf8(&bytes).unwrap())).unwrap();
    assert_eq!(doc.document_element().unwrap().local_name(), "plain");
}

#[test]
fn typed_record_reader_reports_invalid_content_and_trailing_input() {
    let mut records = serialization::Records::<_, Book>::from_reader(
        b"<books><book id=\"1\"><title>one</title><author>Ada</author></book></books>".as_slice(),
    );
    assert_eq!(records.next().unwrap().unwrap().title, "one");
    assert!(records.next().is_none());
    assert!(records.next().is_none());

    for document in [
        "<books><book id=\"not-a-number\"/></books>",
        "<books>not whitespace</books>",
        "<books><wrong/></books>",
        "<books>",
        "<",
    ] {
        let mut records = serialization::Records::<_, Book>::from_reader(document.as_bytes());
        assert!(records.next().unwrap().is_err(), "{document}");
        assert!(records.next().is_none(), "{document}");
    }

    let mut records = serialization::Records::<_, Book>::from_reader(
        b"<books><book id=\"1\"><title>one</title><author>Ada</author></book></books><extra/>"
            .as_slice(),
    );
    assert_eq!(records.next().unwrap().unwrap().title, "one");
    assert!(records.next().unwrap().is_err());
    assert!(records.next().is_none());

    let mut records = serialization::Records::<_, Book>::from_reader(b"<books/>".as_slice());
    assert!(records.next().is_none());

    let mut records = serialization::Records::<_, ContainerRoot>::from_reader(
        b"<books><wrong><value>x</value></wrong></books>".as_slice(),
    );
    assert!(records.next().unwrap().is_err());
    assert!(records.next().is_none());

    let mut records = serialization::Records::<_, Book>::from_reader(
        b"<books><!--comment--><?pi data?><book id=\"2\"><title>two</title><author>Ada</author></book></books>"
            .as_slice(),
    );
    assert_eq!(records.next().unwrap().unwrap().title, "two");
    assert!(records.next().is_none());
}

#[test]
fn typed_stream_errors_retain_classification_and_sources() {
    let mut reader = StringEventReader::from_str("<book id=\"oops\"/>");
    let error = <Book as serialization::FromXmlEvents>::from_events(&mut reader).unwrap_err();
    assert!(matches!(
        error.cause(),
        Error::InvalidValue { field, source }
            if field == "id" && source.is_invalid_integer()
    ));
    assert_eq!(error.to_string(), "id: bad value for 'id'");
    assert_eq!(
        error::Error::source(error.cause()).unwrap().to_string(),
        "value is not a valid integer"
    );

    let mut reader = StringEventReader::from_str("<book/>");
    assert!(matches!(
        <Book as serialization::FromXmlEvents>::from_events(&mut reader).unwrap_err().cause(),
        Error::MissingField(field) if field == "id"
    ));

    let mut reader =
        StringEventReader::from_str("<book id=\"1\"><title>a</title><title>b</title></book>");
    assert!(matches!(
        <Book as serialization::FromXmlEvents>::from_events(&mut reader).unwrap_err().cause(),
        Error::DuplicateField(field) if field == "title"
    ));

    let mut reader = StringEventReader::from_str("<book id='1'><title>&undefined;</title></book>");
    let error = <Book as serialization::FromXmlEvents>::from_events(&mut reader).unwrap_err();
    assert!(matches!(&error, Error::Parse(parser) if error.to_string() == parser.to_string()));

    let mut records = serialization::Records::<_, Book>::from_reader(
        b"<books><book id='oops'/></books>".as_slice(),
    );
    assert!(matches!(
        records.next().unwrap().unwrap_err().cause(),
        Error::InvalidValue { .. }
    ));
    let mut records = serialization::Records::<_, Book>::from_reader(
        b"<books><book id='1'><title>&undefined;</title></book></books>".as_slice(),
    );
    assert!(matches!(
        records.next().unwrap().unwrap_err(),
        Error::Parse(_)
    ));

    let value = Book {
        id: 1,
        title: "title".into(),
        author: Author { name: "Ada".into() },
        tag: Vec::new(),
        note: None,
    };
    let error = serialization::ToXmlEvents::to_bytes(&value, XmlName::new("bad name")).unwrap_err();
    assert!(matches!(error, Error::Mapping(_)));
    assert_ne!(error.to_string(), "");
}

#[test]
fn optional_scalar_field_accepts_child_or_attribute() {
    for (xml, expected) in [
        ("<root><value>child</value></root>", Some("child")),
        ("<root value=\"attribute\"/>", Some("attribute")),
        ("<root/>", None),
    ] {
        let mut reader = StringEventReader::from_str(xml);
        assert_eq!(
            <OptionalScalarStream as serialization::FromXmlEvents>::from_events(&mut reader)
                .unwrap(),
            OptionalScalarStream {
                value: expected.map(str::to_owned),
            }
        );
    }
    let mut reader = StringEventReader::from_str("<root value=\"bad\"><value>good</value></root>");
    assert!(matches!(
        <OptionalScalarStream as serialization::FromXmlEvents>::from_events(&mut reader).unwrap_err().cause(),
        serialization::Error::DuplicateField(name) if name == "value"
    ));
}

#[test]
fn event_reader_skips_unknown_subtrees_and_collects_scalar_text() {
    let xml = "<book id=\"3\"><title>a<em>b</em><![CDATA[c]]></title>\
        <ignored><nested/></ignored><author>Ada</author></book>";
    let mut reader = StringEventReader::from_str(xml);
    let parsed = <Book as serialization::FromXmlEvents>::from_events(&mut reader).unwrap();
    assert_eq!(parsed.title, "abc");
    assert_eq!(parsed.author.name, "Ada");

    for xml in [
        "<book id=\"3\"><title>t</title><author>Ada</author><ignored>",
        "<book id=\"3\"><title>t</title><author>Ada</author><ignored>&undefined;</ignored></book>",
    ] {
        let mut reader = StringEventReader::from_str(xml);
        assert!(
            <Book as serialization::FromXmlEvents>::from_events(&mut reader).is_err(),
            "{xml}"
        );
    }

    let mut reader = StringEventReader::from_str_with_options(
        "<book id=\"3\"><title>&amp;</title><author>Ada</author></book>",
        &ReaderOptions::default().with_entity_references_as_events(true),
    );
    assert_eq!(
        <Book as serialization::FromXmlEvents>::from_events(&mut reader)
            .unwrap_err()
            .to_string(),
        "title: unexpanded entity reference in scalar value"
    );

    let mut reader = StringEventReader::from_str_with_options(
        "<book id='3'><ignored>&amp;</ignored><title>x</title><author>Ada</author></book>",
        &ReaderOptions::default().with_entity_references_as_events(true),
    );
    assert_eq!(
        <Book as serialization::FromXmlEvents>::from_events(&mut reader)
            .unwrap()
            .title,
        "x"
    );

    let mut reader = StringEventReader::from_str(
        "\n<!--before--><?before data?><book id=\"3\"><title>x</title>\
        <author>Ada</author></book>\n<!--after--><?after data?>",
    );
    assert_eq!(
        <Book as serialization::FromXmlEvents>::from_events(&mut reader)
            .unwrap()
            .title,
        "x"
    );
}

#[test]
fn invalid_character_value_reports_its_scalar_error() {
    let error = char::parse_xml_value("two").unwrap_err();
    assert_eq!(error.to_string(), "value is not a single character");
}

#[test]
fn typed_event_helpers_reject_truncated_or_unexpected_sequences() {
    use exemel::model::{Attributes, EventKind, Namespaces, XmlEvent};
    use exemel::stream::adapters::EventReader;
    use std::collections::VecDeque;

    struct ScriptedReader {
        events: VecDeque<EventKind<'static>>,
    }

    impl EventReader<'static> for ScriptedReader {
        fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'static>>> {
            self.events
                .pop_front()
                .map(|event| Ok(XmlEvent::new(event)))
        }
    }

    struct ShortCircuit;
    impl serialization::FromXmlEvents for ShortCircuit {
        fn element_state() -> impl serialization::ElementState<Self> {
            serialization::PublicState::new(|_: &XmlEvent<'_, '_>, _: &mut Context| Ok(Some(Self)))
        }
    }

    let empty = || ScriptedReader {
        events: VecDeque::new(),
    };
    let mut source = empty();
    assert_eq!(
        <Book as serialization::FromXmlEvents>::from_events(&mut source)
            .unwrap_err()
            .to_string(),
        "incomplete XML event stream"
    );

    let mut source = empty();
    source.events.push_back(EventKind::Text("stray"));
    let error = <Book as serialization::FromXmlEvents>::from_events(&mut source).unwrap_err();
    assert!(matches!(&error, Error::Parse(source) if source.is_well_formedness()));
    assert_eq!(
        error.to_string(),
        "well-formedness constraint violated at line 1, column 1: expected start of document"
    );

    let assert_element_eof = |error: exemel::Error| {
        assert!(error.is_unexpected_eof());
        assert_eq!(error.category(), ErrorCategory::InvalidInput);
        assert_eq!(error.position(), Position::START);
        assert_eq!(error.context(), Some("unexpected end of XML element"));
    };
    let mut source = empty();
    assert_element_eof(source.read_element_text().unwrap_err());
    source
        .events
        .push_back(EventKind::EntityReference("unexpanded"));
    let error = source.read_element_text().unwrap_err();
    assert_eq!(error.category(), ErrorCategory::InvalidState);
    assert_eq!(error.position(), Position::START);
    assert_eq!(
        error.context(),
        Some("unexpanded entity reference in scalar value")
    );
    assert_element_eof(source.skip_element().unwrap_err());
    source
        .events
        .extend([EventKind::Comment("ignored"), EventKind::Text("inside")]);
    assert_element_eof(source.skip_element().unwrap_err());

    source.events.push_back(EventKind::Comment("ignored"));
    assert_element_eof(source.read_element_text().unwrap_err());

    let mut source = empty();
    let start = EventKind::StartElement {
        name: XmlName::new("root"),
        attributes: Attributes::new(&[]),
        namespaces: Namespaces::new(&[]),
        empty: false,
    };
    source.events.push_back(start.clone());
    source.events.push_back(EventKind::Text(" "));
    assert!(<ShortCircuit as serialization::FromXmlEvents>::from_events(&mut source).is_err());

    source.events.push_back(start.clone());
    source.events.push_back(EventKind::EndElement {
        name: XmlName::new("root"),
    });
    <ShortCircuit as serialization::FromXmlEvents>::from_events(&mut source)
        .err()
        .unwrap();
    source.events.push_back(start);
    source.events.push_back(EventKind::Comment("after"));
    assert!(<ShortCircuit as serialization::FromXmlEvents>::from_events(&mut source).is_err());
}

#[test]
fn container_namespace_without_rename_is_checked_on_read() {
    let value = RootNamespaceOnly { value: "ok".into() };
    let xml = value.to_xml_element_string(XmlName::new("item")).unwrap();
    assert_eq!(
        xml,
        r#"<r:item xmlns:r="urn:root-only"><value>ok</value></r:item>"#
    );
    assert_eq!(RootNamespaceOnly::from_xml(&xml).unwrap(), value);
    assert!(RootNamespaceOnly::from_xml("<item><value>ok</value></item>").is_err());
}

#[test]
fn helper_module_names_do_not_collide_for_case_variants() {
    let upper = S { value: "up".into() };
    let lower = s {
        value: "down".into(),
    };
    assert_eq!(
        S::from_xml(upper.to_xml_element_string(XmlName::new("S")).unwrap()).unwrap(),
        upper
    );
    assert_eq!(
        s::from_xml(lower.to_xml_element_string(XmlName::new("s")).unwrap()).unwrap(),
        lower
    );
}

#[test]
fn all_numeric_fields_round_trip() {
    // A struct with only numeric and Boolean scalars writes and reads back the same values.
    let m = Metrics {
        count: 42,
        ratio: 1.5,
        enabled: true,
        level: -3,
    };
    let xml = m.to_xml_element_string(XmlName::new("m")).unwrap();
    assert_eq!(
        xml,
        "<m count=\"42\"><ratio>1.5</ratio><enabled>true</enabled><level>-3</level></m>"
    );
    assert_eq!(Metrics::from_xml(&xml).expect("XML should parse"), m);
}

#[test]
fn xml_lexical_scalars_round_trip() {
    let parsed = Metrics::from_xml(
        r#"<m count=" 42 "><ratio>INF</ratio><enabled>1</enabled><level>-3</level></m>"#,
    )
    .unwrap();
    assert!(parsed.ratio.is_infinite() && parsed.ratio.is_sign_positive());
    assert!(parsed.enabled);
    assert_eq!(
        parsed.to_xml_element_string(XmlName::new("m")).unwrap(),
        "<m count=\"42\"><ratio>INF</ratio><enabled>true</enabled><level>-3</level></m>"
    );

    let negative = Metrics {
        ratio: f64::NEG_INFINITY,
        ..parsed
    };
    assert!(
        negative
            .to_xml_element_string(XmlName::new("m"))
            .unwrap()
            .contains("<ratio>-INF</ratio>")
    );
    let parsed_negative =
        Metrics::from_xml(negative.to_xml_element_string(XmlName::new("m")).unwrap()).unwrap();
    assert!(parsed_negative.ratio.is_infinite() && parsed_negative.ratio.is_sign_negative());

    let nan = Metrics {
        ratio: f64::NAN,
        ..negative
    };
    assert!(
        nan.to_xml_element_string(XmlName::new("m"))
            .unwrap()
            .contains("<ratio>NaN</ratio>")
    );
    assert!(
        Metrics::from_xml(nan.to_xml_element_string(XmlName::new("m")).unwrap())
            .unwrap()
            .ratio
            .is_nan()
    );
}

#[derive(ToXmlElement, FromXmlElement, PartialEq, Debug)]
struct Characters {
    #[xml(attribute)]
    quote: char,
    bracket: char,
    label: String,
}

#[test]
fn character_and_string_values_escape_by_context_and_preserve_whitespace() {
    let value = Characters {
        quote: '"',
        bracket: '<',
        label: " a & b ".into(),
    };
    let xml = value.to_xml_element_string(XmlName::new("chars")).unwrap();
    assert_eq!(
        xml,
        "<chars quote=\"&quot;\"><bracket>&lt;</bracket><label> a &amp; b </label></chars>"
    );
    assert_eq!(Characters::from_xml(&xml).unwrap(), value);
}

#[test]
fn to_xml_scalar_option_vec() {
    let c = Config {
        name: "svc".into(),
        retries: 3,
        verbose: true,
        tag: vec!["a".into(), "b".into()],
        note: Some("hi & <ok>".into()),
    };
    let xml = c.to_xml_element_string(XmlName::new("config")).unwrap();
    assert_eq!(
        xml,
        "<config><name>svc</name><retries>3</retries><verbose>true</verbose><tag>a</tag><tag>b</tag><note>hi &amp; &lt;ok&gt;</note></config>"
    );
}

#[test]
fn round_trip_default_child_fields() {
    let c = Config {
        name: "svc".into(),
        retries: 5,
        verbose: false,
        tag: vec!["x".into()],
        note: None,
    };
    let xml = c.to_xml_element_string(XmlName::new("config")).unwrap();
    let back = Config::from_xml(&xml).expect("XML should parse");
    assert_eq!(c, back);
}

#[test]
fn attribute_fields_round_trip_and_rename() {
    let endpoint = Endpoint {
        id: 7,
        kind: "api \"edge\"".into(),
        name: "front".into(),
    };
    let xml = endpoint
        .to_xml_element_string(XmlName::new("endpoint"))
        .unwrap();
    assert_eq!(
        xml,
        "<endpoint id=\"7\" class=\"api &quot;edge&quot;\"><name>front</name></endpoint>"
    );
    assert_eq!(
        Endpoint::from_xml(&xml).expect("XML should parse"),
        endpoint
    );
}

#[test]
fn text_field_reads_only_direct_text_not_descendants() {
    // #[xml(text)] must capture only the element's direct text, not text inside child
    // elements.
    let parsed = Note::from_xml(r#"<note lang="en">hi<child>NOPE</child> there</note>"#)
        .expect("XML should parse");
    assert_eq!(parsed.body, "hi there");
    assert_eq!(parsed.lang, "en");
}

#[test]
fn text_field_round_trip() {
    let note = Note {
        lang: "en".into(),
        body: "hello & <world>".into(),
    };
    let xml = note.to_xml_element_string(XmlName::new("note")).unwrap();
    assert_eq!(xml, "<note lang=\"en\">hello &amp; &lt;world&gt;</note>");
    assert_eq!(Note::from_xml(&xml).expect("XML should parse"), note);
}

#[test]
fn nested_structs_options_and_repeated_children_round_trip() {
    let book = Book {
        id: 9,
        title: "Rust".into(),
        author: Author {
            name: "Ferris".into(),
        },
        tag: vec!["lang".into(), "systems".into()],
        note: Some(Note {
            lang: "en".into(),
            body: "great".into(),
        }),
    };
    let xml = book.to_xml_element_string(XmlName::new("book")).unwrap();
    assert_eq!(Book::from_xml(&xml).expect("XML should parse"), book);
}

#[test]
fn namespaces_bind_on_expanded_name_not_prefix() {
    let value = NamespacedField {
        code: "A1".into(),
        id: 42,
    };
    let xml = value.to_xml_element_string(XmlName::new("item")).unwrap();
    assert!(xml.contains("xmlns:m=\"urn:meta\""));
    assert!(xml.contains("<m:code"));
    assert!(xml.contains("xmlns:i=\"urn:ids\""));
    assert!(xml.contains("i:id=\"42\""));

    let rebound =
        r#"<item xmlns:x="urn:meta" xmlns:y="urn:ids" y:id="42"><x:code>A1</x:code></item>"#;
    assert_eq!(
        NamespacedField::from_xml(rebound).expect("XML should parse"),
        value
    );
}

#[test]
fn from_xml_ignores_unknown_reordered_comments_and_pis_by_default() {
    let xml = r#"
        <book id="9">
            <unknown>skip me</unknown>
            <?go now?>
            <tag>lang</tag>
            <!-- comment -->
            <author>Ferris</author>
            <title>Rust</title>
            <tag>systems</tag>
        </book>
    "#;
    let book = Book::from_xml(xml).expect("XML should parse");
    assert_eq!(book.id, 9);
    assert_eq!(book.title, "Rust");
    assert_eq!(book.author.name, "Ferris");
    assert_eq!(book.tag, vec!["lang".to_string(), "systems".to_string()]);
    assert_eq!(book.note, None);
}

#[test]
fn deny_unknown_rejects_unmapped_attributes_and_children() {
    assert!(
        StrictConfig::from_xml(r#"<config id="1" extra="x"><name>svc</name></config>"#).is_err()
    );
    assert!(
        StrictConfig::from_xml(r#"<config id="1"><name>svc</name><extra>x</extra></config>"#)
            .is_err()
    );
    assert_eq!(
        StrictConfig::from_xml(r#"<config id="1"><!-- ok --><name>svc</name><?ok yes?></config>"#)
            .expect("XML should parse"),
        StrictConfig {
            id: 1,
            name: "svc".into(),
        }
    );
}

#[test]
fn legacy_unannotated_scalar_attribute_reading_still_works() {
    let back =
        Config::from_xml(r#"<config name="svc" retries="2" verbose="true"><tag>t</tag></config>"#)
            .expect("XML should parse");
    assert_eq!(back.name, "svc");
    assert_eq!(back.retries, 2);
    assert!(back.verbose);
    assert_eq!(back.tag, vec!["t".to_string()]);
    assert_eq!(back.note, None);
}

#[expect(
    unreachable_pub,
    reason = "re-export must be pub for the generated code path"
)]
mod aliased_dom {
    pub use exemel::{dom, model, serialization};
}

#[derive(ToXmlElement, FromXmlElement, PartialEq, Debug)]
#[xml(crate = "crate::derive::aliased_dom")]
struct ViaCratePath {
    name: String,
    count: u32,
}

#[test]
fn crate_path_option_redirects_dom_references() {
    let parsed =
        ViaCratePath::from_xml("<ViaCratePath><name>ok</name><count>7</count></ViaCratePath>")
            .unwrap();
    assert_eq!(
        parsed,
        ViaCratePath {
            name: "ok".into(),
            count: 7
        }
    );
    // The redirected ToXmlElement impl also works through the aliased path.
    assert_eq!(
        parsed
            .to_xml_element_string(XmlName::new("ViaCratePath"))
            .unwrap(),
        "<ViaCratePath><name>ok</name><count>7</count></ViaCratePath>"
    );
}

#[derive(FromXmlElement, PartialEq, Debug)]
struct SingleName {
    name: String,
}

#[derive(FromXmlElement, PartialEq, Debug)]
struct Nested {
    inner: SingleName,
}

#[test]
fn duplicate_non_vec_child_is_rejected() {
    // Duplicate scalar and nested children are ambiguous.
    assert!(SingleName::from_xml("<SingleName><name>a</name><name>b</name></SingleName>").is_err());
    assert!(
        Nested::from_xml(
            "<Nested><inner><name>a</name></inner><inner><name>b</name></inner></Nested>"
        )
        .is_err()
    );
    assert_eq!(
        SingleName::from_xml("<SingleName><name>ok</name></SingleName>").unwrap(),
        SingleName { name: "ok".into() }
    );
}

// --- Generic structs: scalar and nested generic fields --------------------

#[derive(ToXmlElement, FromXmlElement, PartialEq, Debug)]
struct ScalarWrapper<T> {
    #[xml(attribute)]
    id: u32,
    value: T,
}

#[test]
fn generic_scalar_field_roundtrips() {
    let w = ScalarWrapper {
        id: 1,
        value: 42u32,
    };
    let xml = w.to_xml_element_string(XmlName::new("w")).unwrap();
    assert_eq!(xml, r#"<w id="1"><value>42</value></w>"#);
    let back: ScalarWrapper<u32> = ScalarWrapper::from_xml(&xml).unwrap();
    assert_eq!(back, w);

    // The same generic type works with a String payload.
    let s = ScalarWrapper {
        id: 2,
        value: "hi".to_string(),
    };
    let xml = s.to_xml_element_string(XmlName::new("w")).unwrap();
    let back: ScalarWrapper<String> = ScalarWrapper::from_xml(&xml).unwrap();
    assert_eq!(back, s);
}

#[derive(ToXmlElement, FromXmlElement, PartialEq, Debug)]
struct Payload {
    name: String,
    count: u32,
}

#[derive(FromXmlElement, PartialEq, Debug)]
struct FusedFields {
    scalar: String,
    optional: Option<u32>,
    repeated: Vec<u32>,
    #[xml(nested)]
    nested: Payload,
    #[xml(nested)]
    maybe_nested: Option<Payload>,
    #[xml(nested)]
    many_nested: Vec<Payload>,
}

#[derive(FromXmlElement, PartialEq, Debug)]
struct FusedNamespaced {
    #[xml(namespace = "urn:fields", prefix = "f")]
    scalar: String,
    #[xml(namespace = "urn:fields", prefix = "f")]
    repeated: Vec<u32>,
}

#[test]
fn fused_child_discovery_preserves_element_and_legacy_attribute_semantics() {
    let parsed = FusedFields::from_xml(
        r#"<root>
            <repeated>1</repeated>
            <nested><name>required</name><count>2</count></nested>
            <many_nested><name>first</name><count>3</count></many_nested>
            <scalar>value</scalar>
            <repeated>4</repeated>
            <maybe_nested><name>optional</name><count>5</count></maybe_nested>
            <many_nested><name>second</name><count>6</count></many_nested>
            <optional>7</optional>
        </root>"#,
    )
    .unwrap();
    assert_eq!(
        parsed,
        FusedFields {
            scalar: "value".into(),
            optional: Some(7),
            repeated: vec![1, 4],
            nested: Payload {
                name: "required".into(),
                count: 2,
            },
            maybe_nested: Some(Payload {
                name: "optional".into(),
                count: 5,
            }),
            many_nested: vec![
                Payload {
                    name: "first".into(),
                    count: 3,
                },
                Payload {
                    name: "second".into(),
                    count: 6,
                },
            ],
        }
    );

    let legacy = FusedFields::from_xml(
        r#"<root scalar="legacy" optional="8">
            <nested><name>required</name><count>2</count></nested>
        </root>"#,
    )
    .unwrap();
    assert_eq!(legacy.scalar, "legacy");
    assert_eq!(legacy.optional, Some(8));
    assert_eq!(legacy.repeated, [] as [u32; 0]);
    assert!(legacy.maybe_nested.is_none());
    assert_eq!(legacy.many_nested, [] as [Payload; 0]);

    let namespaced = FusedNamespaced::from_xml(
        r#"<root xmlns:x="urn:fields"><x:repeated>1</x:repeated><x:scalar>ok</x:scalar><x:repeated>2</x:repeated></root>"#,
    )
    .unwrap();
    assert_eq!(
        namespaced,
        FusedNamespaced {
            scalar: "ok".into(),
            repeated: vec![1, 2],
        }
    );
}

#[test]
fn fused_child_discovery_preserves_duplicate_and_missing_error_order() {
    let duplicate = FusedFields::from_xml(
        r#"<root>
            <scalar>first</scalar><scalar>second</scalar>
            <nested><name>required</name><count>2</count></nested>
        </root>"#,
    )
    .unwrap_err();
    assert_eq!(duplicate.to_string(), "scalar: duplicate field 'scalar'");

    let missing_before_later_duplicate = FusedFields::from_xml(
        r#"<root>
            <nested><name>first</name><count>1</count></nested>
            <nested><name>second</name><count>2</count></nested>
        </root>"#,
    )
    .unwrap_err();
    assert_eq!(
        missing_before_later_duplicate.to_string(),
        "scalar: missing field 'scalar'"
    );
}

#[derive(ToXmlElement, FromXmlElement, PartialEq, Debug)]
struct NestedWrapper<T> {
    #[xml(attribute)]
    id: u32,
    #[xml(nested)]
    body: T,
    #[xml(nested)]
    extras: Vec<T>,
}

#[test]
fn generic_nested_field_roundtrips() {
    let w = NestedWrapper {
        id: 9,
        body: Payload {
            name: "a".into(),
            count: 1,
        },
        extras: vec![
            Payload {
                name: "b".into(),
                count: 2,
            },
            Payload {
                name: "c".into(),
                count: 3,
            },
        ],
    };
    let xml = w.to_xml_element_string(XmlName::new("w")).unwrap();
    let back: NestedWrapper<Payload> = NestedWrapper::from_xml(&xml).unwrap();
    assert_eq!(back, w);
}

#[test]
fn generic_nested_uses_trait_bound() {
    // A NestedWrapper implements both XML traits, so it can nest generically.
    fn assert_to_xml_element<T: serialization::ToXmlElement>() {}
    fn assert_from_xml_element<T: serialization::FromXmlElement>() {}
    assert_to_xml_element::<Payload>();
    assert_from_xml_element::<Payload>();
    assert_to_xml_element::<NestedWrapper<Payload>>();
    assert_from_xml_element::<NestedWrapper<Payload>>();
}

// ---------------------------------------------------------------------------
// Targeted tests pinning specific branches and comparisons.
// ---------------------------------------------------------------------------

#[derive(ToXmlElement, PartialEq, Debug)]
struct SharedNsAttrs {
    #[xml(attribute, namespace = "urn:ids", prefix = "i", rename = "a")]
    a: u32,
    #[xml(attribute, namespace = "urn:ids", prefix = "i", rename = "b")]
    b: u32,
}

#[test]
fn same_prefix_same_namespace_declared_once() {
    // Two attributes sharing the same (prefix, uri) must emit a single xmlns:i declaration.
    let xml = SharedNsAttrs { a: 1, b: 2 }
        .to_xml_element_string(XmlName::new("w"))
        .unwrap();
    assert_eq!(
        xml.matches(r#"xmlns:i="urn:ids""#).count(),
        1,
        "duplicate namespace declaration: {xml}"
    );
}

#[derive(ToXmlElement, PartialEq, Debug)]
struct DiffPrefixSameNs {
    #[xml(attribute, namespace = "urn:ids", prefix = "i", rename = "a")]
    a: u32,
    #[xml(attribute, namespace = "urn:ids", prefix = "j", rename = "b")]
    b: u32,
}

#[test]
fn distinct_prefixes_for_same_namespace_are_both_declared() {
    // Two attributes with distinct prefixes bound to the same uri must each be declared, or the
    // second prefix would be left unbound.
    let xml = DiffPrefixSameNs { a: 1, b: 2 }
        .to_xml_element_string(XmlName::new("w"))
        .unwrap();
    assert!(
        xml.contains(r#"xmlns:i="urn:ids""#),
        "missing xmlns:i: {xml}"
    );
    assert!(
        xml.contains(r#"xmlns:j="urn:ids""#),
        "missing xmlns:j: {xml}"
    );
}

#[derive(FromXmlElement, PartialEq, Debug)]
#[xml(deny_unknown)]
struct ScalarChildStrict {
    #[xml(attribute)]
    id: u32,
    name: String,
}

#[test]
fn deny_unknown_accepts_legacy_scalar_element_as_attribute() {
    // A scalar element field may legacy-read from a same-named attribute; under deny_unknown that
    // attribute must therefore be recognized as known.
    let v = ScalarChildStrict::from_xml(r#"<x id="1" name="svc"/>"#).unwrap();
    assert_eq!(
        v,
        ScalarChildStrict {
            id: 1,
            name: "svc".into()
        }
    );
}

#[derive(FromXmlElement, PartialEq, Debug)]
#[xml(deny_unknown)]
struct TextStrict {
    #[xml(attribute)]
    id: u32,
    #[xml(text)]
    body: String,
}

#[test]
fn deny_unknown_rejects_attribute_named_like_a_text_field() {
    // A text field is NOT a legacy scalar-element attribute, so an attribute of the same name is
    // unknown and must be rejected.
    assert!(
        TextStrict::from_xml(r#"<x id="1" body="bogus">hello</x>"#).is_err(),
        "attribute matching a text field must not be accepted",
    );
    // The text field itself still reads from the element's text.
    assert_eq!(
        TextStrict::from_xml(r#"<x id="1">hello</x>"#).unwrap(),
        TextStrict {
            id: 1,
            body: "hello".into()
        }
    );
}

#[derive(FromXmlElement, PartialEq, Debug)]
#[xml(deny_unknown)]
struct NestedStrict {
    #[xml(attribute)]
    id: u32,
    #[xml(nested)]
    child: Payload,
}

#[test]
fn deny_unknown_rejects_attribute_named_like_a_nested_field() {
    // A nested (non-scalar) element field is not a legacy scalar attribute, so an attribute of the
    // same name is unknown and must be rejected.
    assert!(
        NestedStrict::from_xml(
            r#"<x id="1" child="bogus"><child><name>a</name><count>1</count></child></x>"#
        )
        .is_err(),
        "attribute matching a nested field must not be accepted",
    );
}

#[derive(FromXmlElement, PartialEq, Debug)]
#[xml(deny_unknown)]
struct NsChildStrict {
    #[xml(attribute)]
    id: u32,
    #[xml(namespace = "urn:x", prefix = "p", rename = "code")]
    code: String,
}

#[test]
fn deny_unknown_rejects_attribute_named_like_a_namespaced_field() {
    // A namespaced scalar element field is not a no-namespace legacy attribute, so a plain
    // attribute of the same local name is unknown and must be rejected.
    assert!(
        NsChildStrict::from_xml(r#"<x xmlns:p="urn:x" id="1" code="bogus"><p:code>v</p:code></x>"#)
            .is_err(),
        "plain attribute matching a namespaced field must not be accepted",
    );
}

/// A custom scalar type: XML lexical traits but deliberately NOT `ToXmlElement`, so `#[xml(scalar)]`
/// must classify it as a scalar (else the generated writer would require `ToXmlElement`).
#[derive(PartialEq, Debug)]
struct Celsius(i32);

impl ToXmlValue for Celsius {
    fn xml_value(&self) -> impl fmt::Display + '_ {
        self.0
    }
}

impl FromXmlValue for Celsius {
    fn parse_xml_value(input: &str) -> Result<Self, ParseValueError> {
        i32::parse_xml_value(input).map(Self)
    }
}

#[derive(ToXmlElement, FromXmlElement, PartialEq, Debug)]
struct Reading {
    #[xml(scalar)]
    temp: Celsius,
}

#[test]
fn scalar_attribute_forces_scalar_treatment_for_custom_type() {
    // `#[xml(scalar)]` forces XML lexical conversion even for a non-known-scalar type; without
    // it the derive would classify Celsius as a nested element and require `ToXmlElement`.
    let r = Reading { temp: Celsius(21) };
    let xml = r.to_xml_element_string(XmlName::new("reading")).unwrap();
    assert_eq!(xml, "<reading><temp>21</temp></reading>");
    assert_eq!(Reading::from_xml(&xml).unwrap(), r);
}

struct FailingScalar;

struct PartialDisplay;

impl fmt::Display for PartialDisplay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("prefix")?;
        Err(fmt::Error)
    }
}

impl ToXmlValue for FailingScalar {
    fn xml_value(&self) -> impl fmt::Display + '_ {
        PartialDisplay
    }
}

#[derive(ToXmlElement)]
struct FailingFields {
    #[xml(attribute)]
    attribute: FailingScalar,
}

#[derive(ToXmlElement)]
struct FailingText {
    #[xml(text)]
    text: FailingScalar,
}

#[derive(ToXmlElement)]
struct FailingElement {
    #[xml(scalar)]
    value: FailingScalar,
}

#[derive(ToXmlElement)]
struct FailingNested {
    #[xml(nested)]
    child: FailingText,
}

#[test]
fn derived_xml_reports_partial_scalar_formatting_in_all_contexts() {
    assert!(
        FailingFields {
            attribute: FailingScalar
        }
        .to_xml_element_string(XmlName::new("r"))
        .is_err()
    );
    assert!(
        FailingText {
            text: FailingScalar
        }
        .to_xml_element_string(XmlName::new("r"))
        .is_err()
    );
    assert!(
        FailingElement {
            value: FailingScalar
        }
        .to_xml_element_string(XmlName::new("r"))
        .is_err()
    );
    assert!(
        FailingNested {
            child: FailingText {
                text: FailingScalar
            }
        }
        .to_xml_element_string(XmlName::new("r"))
        .is_err()
    );
}
