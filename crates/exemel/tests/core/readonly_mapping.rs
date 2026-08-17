#![expect(clippy::unwrap_used, reason = "test assertions")]

#[test]
fn derives_support_navigation_without_a_concrete_store() {
    use exemel::dom::{ElementRef, Navigator};
    use exemel::serialization::{Error, FromXmlElement, FromXmlElementBorrowed};

    #[derive(FromXmlElement)]
    struct Value {
        #[xml(text)]
        number: u32,
    }

    #[derive(FromXmlElementBorrowed)]
    struct Text<'a> {
        #[xml(text, borrow)]
        value: &'a str,
    }

    fn read<S: Navigator + ?Sized>(elem: ElementRef<'_, S>) -> Result<u32, Error> {
        Value::from_xml_element(elem).map(|value| value.number)
    }

    fn borrow<S: Navigator + ?Sized>(elem: ElementRef<'_, S>) -> Result<&str, Error> {
        Text::from_xml_element_borrowed(elem).map(|text| text.value)
    }

    let _: fn(ElementRef<'_, dyn Navigator>) -> Result<u32, Error> = read::<dyn Navigator>;
    let _: fn(ElementRef<'_, dyn Navigator>) -> Result<&str, Error> = borrow::<dyn Navigator>;
}

#[cfg(feature = "readonly-dom")]
mod compact {
    use std::borrow::Cow;
    use std::collections::BTreeMap;

    use exemel::dom::ReadOnlyDocument;
    use exemel::serialization::{
        Context, Error, FromXmlElement, FromXmlElementBorrowed, FromXmlElementSeed, Limit, Limits,
        SequenceSeed, UnknownAttributes, UnknownChildren,
    };
    use exemel::stream::ReaderOptions;
    use exemel::stream::adapters::StringEventReader;

    #[derive(Debug, PartialEq, FromXmlElement)]
    #[xml(rename = "person")]
    struct Person {
        #[xml(attribute)]
        id: u32,
        #[xml(text)]
        name: String,
    }

    #[derive(Debug, PartialEq, FromXmlElement)]
    #[xml(rename = "group")]
    struct Group {
        #[xml(rename = "person")]
        people: Vec<Person>,
    }

    #[test]
    fn owned_derives_read_compact_elements_and_parse_compact_input() {
        #[derive(Debug, PartialEq, FromXmlElement)]
        #[xml(rename = "name", namespace = "urn:names")]
        struct Name {
            #[xml(text)]
            value: String,
        }

        let xml = "<group><person id='7'>Ada</person><person id='8'>Grace</person></group>";
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
        let expected = Group {
            people: vec![
                Person {
                    id: 7,
                    name: "Ada".into(),
                },
                Person {
                    id: 8,
                    name: "Grace".into(),
                },
            ],
        };
        assert_eq!(
            Group::from_xml_element(doc.document_element().unwrap()).unwrap(),
            expected
        );
        assert_eq!(Group::from_xml(xml).unwrap(), expected);
        assert_eq!(
            Group::from_xml("<other/>").unwrap_err().to_string(),
            "unexpected root element"
        );
        let subtree =
            ReadOnlyDocument::parse(StringEventReader::from_str("<other id='9'>Linus</other>"))
                .unwrap();
        assert_eq!(
            Person::from_xml_element(subtree.document_element().unwrap())
                .unwrap()
                .name,
            "Linus"
        );
        assert_eq!(
            Name::from_xml("<p:name xmlns:p='urn:names'>Ada</p:name>")
                .unwrap()
                .value,
            "Ada"
        );
        for xml in ["<name>Ada</name>", "<other xmlns='urn:names'>Ada</other>"] {
            assert_eq!(
                Name::from_xml(xml).unwrap_err().to_string(),
                "unexpected root element"
            );
        }
    }

    #[test]
    fn borrowed_derives_retain_compact_storage_and_join_only_when_needed() {
        #[derive(Debug, FromXmlElementBorrowed)]
        struct Borrowed<'a> {
            #[xml(attribute, borrow)]
            id: &'a str,
            #[xml(text, borrow)]
            text: Cow<'a, str>,
        }

        let doc =
            ReadOnlyDocument::parse(StringEventReader::from_str("<v id='key'>text</v>")).unwrap();
        let elem = doc.document_element().unwrap();
        let value = Borrowed::from_xml_element_borrowed(elem).unwrap();
        assert_eq!(value.id, "key");
        assert_eq!(
            value.id.as_ptr(),
            elem.attribute_ns(None, "id").unwrap().as_ptr()
        );
        assert!(matches!(value.text, Cow::Borrowed("text")));
        let text = <&str>::from_xml_element_borrowed(elem).unwrap();
        assert_eq!(text.as_ptr(), elem.direct_text().as_ptr());

        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
            "<v id='key'>a<!--split-->b</v>",
        ))
        .unwrap();
        let elem = doc.document_element().unwrap();
        let value = Borrowed::from_xml_element_borrowed(elem).unwrap();
        assert!(matches!(value.text, Cow::Owned(text) if text == "ab"));
        assert_eq!(
            <&str>::from_xml_element_borrowed(elem)
                .unwrap_err()
                .to_string(),
            "source text requires owned storage; use Cow<str>"
        );
    }

    #[test]
    fn compact_mapping_preserves_collections_seeds_and_resource_limits() {
        let xml = "<map><entry><key>7</key><value><item>true</item><item><item>1</item><item>2</item></item></value></entry></map>";
        let value = BTreeMap::<u32, (bool, [u8; 2])>::from_xml(xml).unwrap();
        assert_eq!(value, BTreeMap::from([(7, (true, [1, 2]))]));
        assert_eq!(
            Result::<u32, String>::from_xml("<v><Ok>7</Ok></v>").unwrap(),
            Ok(7)
        );
        assert_eq!(
            Option::<u32>::from_xml(
                "<v xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance' xsi:nil='true'/>"
            )
            .unwrap(),
            None
        );

        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
            "<v><item>2</item><item>bad</item></v>",
        ))
        .unwrap();
        let mut values = vec![1u32];
        let mut context = Context::new(Limits::default());
        SequenceSeed::new(&mut values)
            .read_xml_element_with_context(doc.document_element().unwrap(), &mut context)
            .unwrap_err();
        assert_eq!(values, [1, 2]);
        assert_eq!(context.depth(), 0);

        let error = Group::from_xml_with_limits(
            "<group><person id='7'>Ada</person></group>",
            Limits::default().with_depth(1),
        )
        .unwrap_err();
        assert!(matches!(
            error.cause(),
            Error::LimitExceeded {
                limit: Limit::Depth,
                maximum: 1
            }
        ));
        let error = u32::from_xml_with_limits("<v>123</v>", Limits::default().with_scalar_bytes(2))
            .unwrap_err();
        assert!(matches!(
            error,
            Error::LimitExceeded {
                limit: Limit::ScalarBytes,
                ..
            }
        ));
        Group::from_xml_with_reader_options(
            "<!DOCTYPE group><group/>",
            &ReaderOptions::hardened(),
            Limits::default(),
        )
        .unwrap_err();
    }

    #[test]
    fn compact_derives_support_flattening_captures_and_tagged_enums() {
        #[derive(Debug, PartialEq, FromXmlElement)]
        #[xml(tag = "kind", content = "payload", deny_unknown)]
        enum Choice {
            Number(u32),
            Text(String),
        }

        #[derive(Debug, PartialEq, FromXmlElement)]
        struct Header {
            #[xml(attribute)]
            id: u32,
        }
        #[derive(Debug, FromXmlElement)]
        struct Record {
            #[xml(flatten)]
            header: Header,
            #[xml(catch_all = "attributes")]
            attributes: UnknownAttributes,
            #[xml(catch_all = "children")]
            children: UnknownChildren,
        }
        let value =
            Record::from_xml("<record id='7' extra='yes'><extension>text</extension></record>")
                .unwrap();
        assert_eq!(value.header.id, 7);
        assert_eq!(value.attributes.0.len(), 1);
        assert_eq!(value.attributes.0[0].1, "yes");
        assert_eq!(value.children.0.len(), 1);
        assert_eq!(value.children.0[0].name().local, "extension");

        assert_eq!(
            Choice::from_xml("<v kind='Number'><payload>7</payload></v>").unwrap(),
            Choice::Number(7)
        );
        Choice::from_xml("<v kind='Number'><payload>7</payload><extra/></v>").unwrap_err();
    }
}
