#[cfg(test)]
mod tests {
    use exemel_derive::{
        FromXmlElement, FromXmlElementBorrowed, FromXmlEvents, FromXmlEventsBorrowed, ToXmlElement,
        ToXmlEvents,
    };
    use my_exemel::model::XmlName;
    use my_exemel::serialization::{self, FromXmlElementBorrowed as _, FromXmlEventsBorrowed as _};
    use std::fmt;

    #[derive(
        Debug,
        PartialEq,
        FromXmlElement,
        FromXmlElementBorrowed,
        FromXmlEvents,
        FromXmlEventsBorrowed,
        ToXmlElement,
        ToXmlEvents,
    )]
    #[xml(crate = "my_exemel")]
    struct Record {
        #[xml(attribute)]
        id: u32,
        name: String,
    }

    #[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
    #[xml(crate = "my_exemel")]
    struct Header {
        #[xml(attribute)]
        id: u32,
    }

    #[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
    #[xml(crate = "my_exemel")]
    struct Flat {
        #[xml(flatten)]
        header: Header,
        name: String,
    }

    #[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
    #[xml(crate = "my_exemel", from = "u32", into = "u32")]
    struct Converted(u32);

    #[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
    #[xml(crate = "my_exemel")]
    struct ConvertedParent {
        #[xml(nested)]
        converted: Converted,
    }

    impl From<u32> for Converted {
        fn from(value: u32) -> Self {
            Self(value)
        }
    }

    impl From<&Converted> for u32 {
        fn from(value: &Converted) -> Self {
            value.0
        }
    }

    #[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
    #[xml(crate_path = "my_exemel", transparent)]
    struct Transparent {
        inner: Record,
    }

    fn roundtrip<T>(expected: &T, xml: &str)
    where
        T: serialization::FromXmlElement
            + serialization::FromXmlEvents
            + serialization::ToXmlElement
            + serialization::ToXmlEvents
            + PartialEq
            + fmt::Debug,
    {
        assert_eq!(&T::from_xml(xml).unwrap(), expected);
        assert_eq!(&T::from_xml_str(xml).unwrap(), expected);
        for output in [
            expected
                .to_xml_element_string(XmlName::new("root"))
                .unwrap(),
            String::from_utf8(
                serialization::ToXmlEvents::to_bytes(expected, XmlName::new("root")).unwrap(),
            )
            .unwrap(),
        ] {
            let document = my_exemel::dom::Document::parse(
                my_exemel::stream::adapters::StringEventReader::from_str(&output),
            )
            .unwrap();
            let root = document.document_element().unwrap();
            assert_eq!(root.local_name(), "root");
            assert_eq!(root.namespace_uri(), None);
            assert_eq!(&T::from_xml_element(root).unwrap(), expected);
            assert_eq!(&T::from_xml_str(&output).unwrap(), expected);
        }
    }

    #[test]
    fn renamed_dependency_supports_all_six_derives() {
        let xml = "<root id=\"7\"><name>ok</name></root>";
        let expected = Record {
            id: 7,
            name: "ok".into(),
        };
        roundtrip(&expected, xml);
        let doc = my_exemel::dom::Document::parse(
            my_exemel::stream::adapters::StringEventReader::from_str(xml),
        )
        .unwrap();
        assert_eq!(
            Record::from_xml_element_borrowed(doc.document_element().unwrap()).unwrap(),
            expected
        );
        assert_eq!(Record::from_xml_str_borrowed(xml).unwrap(), expected);
    }

    #[test]
    fn renamed_dependency_supports_flatten_conversion_and_delegation() {
        let xml = "<root id=\"7\"><name>ok</name></root>";
        roundtrip(
            &Flat {
                header: Header { id: 7 },
                name: "ok".into(),
            },
            xml,
        );
        roundtrip(
            &ConvertedParent {
                converted: Converted(7),
            },
            "<root><converted>7</converted></root>",
        );
        roundtrip(
            &Transparent {
                inner: Record {
                    id: 7,
                    name: "ok".into(),
                },
            },
            xml,
        );
    }
}
