#![expect(clippy::unwrap_used, reason = "downstream derive hygiene regressions")]

use exemel::model::XmlName;
use exemel::serialization::{FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents};
use std::fmt;
use std::str;

fn read_both<T: FromXmlElement + FromXmlEvents + ToXmlElement + PartialEq + fmt::Debug>(
    expected: &T,
) {
    let xml = expected
        .to_xml_element_string(XmlName::new("root"))
        .unwrap();
    assert_eq!(&T::from_xml(&xml).unwrap(), expected);
    assert_eq!(&T::from_xml_str(&xml).unwrap(), expected);
}

#[derive(
    Debug,
    PartialEq,
    exemel_derive::FromXmlElement,
    exemel_derive::FromXmlEvents,
    exemel_derive::ToXmlElement,
)]
struct Data {
    value: u32,
}

mod relative_types {
    #[derive(
        Debug,
        PartialEq,
        exemel_derive::FromXmlElement,
        exemel_derive::FromXmlEvents,
        exemel_derive::ToXmlElement,
    )]
    enum Choice {
        Named {
            #[xml(nested)]
            payload: super::Data,
        },
        Tuple(super::Data),
    }

    #[derive(
        Debug,
        PartialEq,
        exemel_derive::FromXmlElement,
        exemel_derive::FromXmlEvents,
        exemel_derive::ToXmlElement,
    )]
    struct Extra {
        flag: bool,
    }

    #[derive(
        Debug,
        PartialEq,
        exemel_derive::FromXmlElement,
        exemel_derive::FromXmlEvents,
        exemel_derive::ToXmlElement,
    )]
    struct Flat {
        #[xml(nested)]
        payload: super::Data,
        #[xml(flatten)]
        extra: Extra,
    }

    pub(super) fn exercise() {
        super::read_both(&Choice::Named {
            payload: super::Data { value: 11 },
        });
        super::read_both(&Choice::Tuple(super::Data { value: 12 }));
        super::read_both(&Flat {
            payload: super::Data { value: 13 },
            extra: Extra { flag: true },
        });
    }
}

#[test]
fn read_payloads_keep_upward_relative_and_function_local_type_scope() {
    #[derive(
        Debug,
        PartialEq,
        exemel_derive::FromXmlElement,
        exemel_derive::FromXmlEvents,
        exemel_derive::ToXmlElement,
    )]
    struct LocalData {
        value: u32,
    }

    #[derive(
        Debug,
        PartialEq,
        exemel_derive::FromXmlElement,
        exemel_derive::FromXmlEvents,
        exemel_derive::ToXmlElement,
    )]
    enum Choice {
        Named {
            #[xml(nested)]
            payload: LocalData,
        },
        Tuple(LocalData),
    }

    #[derive(
        Debug,
        PartialEq,
        exemel_derive::FromXmlElement,
        exemel_derive::FromXmlEvents,
        exemel_derive::ToXmlElement,
    )]
    struct Extra {
        flag: bool,
    }

    #[derive(
        Debug,
        PartialEq,
        exemel_derive::FromXmlElement,
        exemel_derive::FromXmlEvents,
        exemel_derive::ToXmlElement,
    )]
    struct Flat {
        #[xml(nested)]
        payload: LocalData,
        #[xml(flatten)]
        extra: Extra,
    }

    relative_types::exercise();
    read_both(&Choice::Named {
        payload: LocalData { value: 14 },
    });
    read_both(&Choice::Tuple(LocalData { value: 15 }));
    read_both(&Flat {
        payload: LocalData { value: 16 },
        extra: Extra { flag: false },
    });
}

fn round_trip<T: FromXmlElement + ToXmlElement + ToXmlEvents + PartialEq + fmt::Debug>(value: &T) {
    let name = XmlName::new("root");
    let xml = value.to_xml_element_string(name).unwrap();
    assert_eq!(&T::from_xml(&xml).unwrap(), value);
    let document = value.to_xml_document(name).unwrap();
    assert_eq!(
        &T::from_xml_element(document.document_element().unwrap()).unwrap(),
        value
    );
    let bytes = ToXmlEvents::to_bytes(value, name).unwrap();
    assert_eq!(
        &T::from_xml(str::from_utf8(&bytes).unwrap()).unwrap(),
        value
    );
}

#[derive(
    Debug,
    PartialEq,
    exemel_derive::FromXmlElement,
    exemel_derive::ToXmlElement,
    exemel_derive::ToXmlEvents,
)]
struct ModuleLevel {
    value: u32,
}

mod nested {
    #[derive(
        Debug,
        PartialEq,
        exemel_derive::FromXmlElement,
        exemel_derive::ToXmlElement,
        exemel_derive::ToXmlEvents,
    )]
    struct Nested {
        value: u32,
    }

    pub(super) fn exercise() {
        super::round_trip(&Nested { value: 2 });
    }
}

mod aliases {
    pub(crate) use exemel::{dom, model, serialization};
}

#[test]
fn helpers_resolve_in_modules_and_local_blocks() {
    #[derive(
        Debug,
        PartialEq,
        exemel_derive::FromXmlElement,
        exemel_derive::ToXmlElement,
        exemel_derive::ToXmlEvents,
    )]
    struct Local {
        value: u32,
    }

    #[derive(
        Debug,
        PartialEq,
        exemel_derive::FromXmlElement,
        exemel_derive::ToXmlElement,
        exemel_derive::ToXmlEvents,
    )]
    #[xml(crate = "crate::local_helpers::aliases")]
    struct Explicit {
        values: Vec<u32>,
    }

    #[derive(
        Debug,
        PartialEq,
        exemel_derive::FromXmlElement,
        exemel_derive::ToXmlElement,
        exemel_derive::ToXmlEvents,
    )]
    struct Newtype(u32);

    #[derive(
        Debug,
        PartialEq,
        exemel_derive::FromXmlElement,
        exemel_derive::ToXmlElement,
        exemel_derive::ToXmlEvents,
    )]
    struct Tuple(u32, String);

    #[derive(
        Debug,
        PartialEq,
        exemel_derive::FromXmlElement,
        exemel_derive::ToXmlElement,
        exemel_derive::ToXmlEvents,
    )]
    struct Unit;

    #[derive(
        Debug,
        PartialEq,
        exemel_derive::FromXmlElement,
        exemel_derive::ToXmlElement,
        exemel_derive::ToXmlEvents,
    )]
    enum Choice {
        Named { value: u32 },
    }

    #[derive(
        Debug,
        PartialEq,
        exemel_derive::FromXmlElement,
        exemel_derive::ToXmlElement,
        exemel_derive::ToXmlEvents,
    )]
    struct Flat {
        #[xml(flatten)]
        nested: Local,
    }

    round_trip(&ModuleLevel { value: 1 });
    nested::exercise();
    round_trip(&Local { value: 3 });
    round_trip(&Explicit { values: vec![4, 5] });
    round_trip(&Newtype(6));
    round_trip(&Tuple(7, "eight".into()));
    round_trip(&Unit);
    round_trip(&Choice::Named { value: 9 });
    round_trip(&Flat {
        nested: Local { value: 10 },
    });
}

#[deny(clippy::allow_attributes_without_reason)]
mod isolated_derives {
    use exemel::model::XmlName;
    use exemel::serialization::{
        FromXmlElement as _, FromXmlElementBorrowed as _, FromXmlEvents as _,
        FromXmlEventsBorrowed as _, Limits, ToXmlElement as _, ToXmlEvents,
    };
    use exemel::stream::adapters::StringEventReader;
    use std::str;

    #[derive(
        Debug,
        PartialEq,
        exemel_derive::FromXmlElement,
        exemel_derive::FromXmlEvents,
        exemel_derive::FromXmlElementBorrowed,
        exemel_derive::FromXmlEventsBorrowed,
        exemel_derive::ToXmlElement,
        exemel_derive::ToXmlEvents,
    )]
    pub(super) struct Isolated {
        pub(super) value: u32,
        pub(super) items: Vec<String>,
    }

    #[derive(
        Debug,
        PartialEq,
        exemel_derive::FromXmlElement,
        exemel_derive::FromXmlEvents,
        exemel_derive::ToXmlElement,
        exemel_derive::ToXmlEvents,
    )]
    pub(super) enum IsolatedEnum {
        Variant { value: u32 },
    }

    #[derive(
        Debug,
        PartialEq,
        exemel_derive::FromXmlElement,
        exemel_derive::FromXmlEvents,
        exemel_derive::ToXmlElement,
        exemel_derive::ToXmlEvents,
    )]
    pub(super) struct IsolatedFlat {
        #[xml(flatten)]
        pub(super) inner: Isolated,
    }

    // Two distinct types in the same module with identical struct names inside
    // separate modules are unnecessary; here we also ensure an explicit user
    // module with a `__exemel_derive_` prefix does not collide and that all
    // six derives + enum + flatten compile cleanly under
    // `#[deny(clippy::allow_attributes_without_reason)]`.
    mod __exemel_derive_user_defined {}

    pub(super) fn exercise() {
        let value = Isolated {
            value: 42,
            items: vec!["a".into(), "b".into()],
        };
        let name = XmlName::new("root");
        let xml = value.to_xml_element_string(name).unwrap();
        assert_eq!(Isolated::from_xml(&xml).unwrap(), value);
        assert_eq!(Isolated::from_xml_str(&xml).unwrap(), value);
        let doc = value.to_xml_document(name).unwrap();
        assert_eq!(
            Isolated::from_xml_element_borrowed(doc.document_element().unwrap()).unwrap(),
            value
        );
        let limits = Limits::default();
        let mut decoder = Isolated::borrowed_decoder(limits);
        let mut reader = StringEventReader::from_str(&xml);
        while let Some(event) = reader.next_event() {
            decoder.push(&event.unwrap()).unwrap();
        }
        assert_eq!(decoder.finish().unwrap(), value);
        let bytes = ToXmlEvents::to_bytes(&value, name).unwrap();
        assert_eq!(
            Isolated::from_xml(str::from_utf8(&bytes).unwrap()).unwrap(),
            value
        );
        super::round_trip(&IsolatedEnum::Variant { value: 7 });
        super::round_trip(&IsolatedFlat { inner: value });
    }
}

#[test]
fn derives_isolate_helper_modules_and_pass_allow_without_reason_lint() {
    isolated_derives::exercise();
}
