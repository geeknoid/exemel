//! Borrowed declaration views and explicit ownership.
#![expect(clippy::unwrap_used, reason = "metadata assertions")]

use crate::support::events::display_name;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::Navigator;
#[cfg(feature = "readwrite-dom")]
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::model::AttributeDefaultDecl;
use exemel::model::{EventKind, XmlEvent};
use exemel::stream::adapters::{EventReader, StringEventReader};
use exemel::stream::{ByteReader, ReaderItem};

const XML: &str =
    "<!DOCTYPE r [<!ATTLIST r id ID #IMPLIED a CDATA 'one' b CDATA #FIXED 'two'>]><r/>";

#[test]
fn constructed_default_views_keep_caller_storage_and_declaration_flags() {
    let element = String::from("item");
    let attribute = String::from("key");
    let value = String::from("borrowed-value");
    for (fixed, is_id) in [(false, false), (true, false), (false, true)] {
        let declaration = AttributeDefaultDecl::new(&element, &attribute, &value)
            .with_fixed(fixed)
            .with_id(is_id);
        let retained = declaration.clone();
        assert_eq!(retained, declaration);
        assert_eq!(retained.element().as_ptr(), element.as_ptr());
        assert_eq!(retained.attribute().as_ptr(), attribute.as_ptr());
        assert_eq!(retained.value().as_ptr(), value.as_ptr());
        assert_eq!(retained.value(), "borrowed-value");
        assert_eq!(retained.is_fixed(), fixed);
        assert_eq!(retained.is_id(), is_id);
    }
}

#[test]
fn borrowed_views_keep_order_and_owned_collection_outlives_the_reader() {
    let defaults = {
        let mut reader = StringEventReader::from_str(XML);
        while let Some(event) = reader.next_event() {
            event.unwrap();
        }
        let ids: Vec<_> = reader.declared_id_attributes().collect();
        assert_eq!(ids.len(), 1);
        assert_eq!(ids[0].element(), "r");
        assert_eq!(ids[0].attribute(), "id");
        let views: Vec<_> = reader.attribute_defaults().collect();
        assert_eq!(views.len(), 2);
        assert_eq!(views[0].value(), "one");
        assert!(!views[0].is_fixed());
        assert!(!views[0].is_id());
        assert_eq!(views[1].value(), "two");
        assert!(views[1].is_fixed());
        views
            .into_iter()
            .map(|view| {
                (
                    view.element().to_owned(),
                    view.attribute().to_owned(),
                    view.value().to_owned(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(defaults[0].0, "r");
    assert_eq!(defaults[0].1, "a");
    assert_eq!(defaults[1].1, "b");
    assert_eq!(defaults[0].2, "one");
    assert_eq!(defaults[1].2, "two");
}

#[test]
fn byte_operations_expose_the_same_declarations() {
    let mut reader = ByteReader::new();
    {
        let mut operation = reader.push(XML.as_bytes()).unwrap();
        while let Some(step) = operation.next_item() {
            assert!(matches!(step.unwrap(), ReaderItem::Event(_)));
        }
        assert_eq!(operation.declared_id_attributes().count(), 1);
        assert_eq!(
            operation
                .attribute_defaults()
                .map(|d| d.value().to_owned())
                .collect::<Vec<_>>(),
            ["one", "two"]
        );
    };
    assert_eq!(reader.declared_id_attributes().count(), 1);
    assert_eq!(reader.attribute_defaults().count(), 2);
    let mut operation = reader.finish().unwrap();
    while let Some(step) = operation.next_item() {
        step.unwrap();
    }
    assert_eq!(operation.attribute_defaults().count(), 2);
}

#[test]
fn unparsed_entities_are_reported_with_their_system_ids() {
    let xml = r#"<!DOCTYPE r [
        <!NOTATION img SYSTEM "image/png">
        <!ENTITY logo SYSTEM "logo.png" NDATA img>
    ]><r/>"#;
    let mut reader = StringEventReader::from_str(xml);
    while let Some(ev) = reader.next_event() {
        ev.unwrap();
    }
    assert_eq!(
        reader.unparsed_entity_names(),
        vec![Box::<str>::from("logo")]
    );
    let mut entities = Vec::new();
    reader.for_each_unparsed_entity(&mut |name, system_id| entities.push((name, system_id)));
    assert_eq!(entities, [("logo", "logo.png")]);
}

#[test]
fn attlist_defaults_and_id_declarations_are_exposed() {
    let xml = r#"<!DOCTYPE r [
        <!ATTLIST r id ID #IMPLIED status CDATA "new" code CDATA #FIXED "x">
    ]><r/>"#;
    let mut r = StringEventReader::from_str(xml);
    let mut attrs = Vec::new();
    while let Some(ev) = r.next_event() {
        if let EventKind::StartElement { attributes, .. } = ev.unwrap().kind() {
            attrs = attributes
                .iter()
                .map(|a| (display_name(a.name), a.value.to_string()))
                .collect();
        }
    }
    assert!(attrs.contains(&("status".into(), "new".into())));
    assert!(attrs.contains(&("code".into(), "x".into())));
    let ids: Vec<_> = r.declared_id_attributes().collect();
    assert!(ids.iter().any(|d| d.attribute() == "id"));
    assert_eq!(r.attribute_defaults().count(), 2);
}

#[test]
fn prefixed_attlist_metadata_exposes_local_names() {
    let xml = r#"<!DOCTYPE p:r [
        <!ATTLIST p:r p:id ID #IMPLIED p:mode CDATA "default">
    ]><p:r xmlns:p="urn:p" p:id="value"/>"#;
    let mut reader = StringEventReader::from_str(xml);
    let mut default_applied = false;
    while let Some(event) = reader.next_event() {
        if let EventKind::StartElement { attributes, .. } = event.unwrap().kind() {
            default_applied = attributes
                .iter()
                .any(|attribute| display_name(attribute.name) == "p:mode");
        }
    }
    assert!(
        default_applied,
        "the prefixed declaration must match the prefixed element"
    );

    let ids: Vec<_> = reader.declared_id_attributes().collect();
    assert_eq!(ids.len(), 1);
    assert_eq!(ids[0].element(), "r");
    assert_eq!(ids[0].attribute(), "id");

    let defaults: Vec<_> = reader.attribute_defaults().collect();
    assert_eq!(defaults.len(), 1);
    assert_eq!(defaults[0].element(), "r");
    assert_eq!(defaults[0].attribute(), "mode");
}

#[test]
#[cfg(feature = "readwrite-dom")]
fn constructed_id_declarations_preserve_lexical_scope_when_loading_documents() {
    use exemel::dom::{Document, NavigatorExt as _};
    use exemel::model::DeclaredIdAttribute;

    struct DeclaredReader<'a>(StringEventReader<'a>);

    impl<'a> EventReader<'a> for DeclaredReader<'a> {
        fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'a>>> {
            self.0.next_event()
        }

        fn declared_id_attributes(&self) -> Vec<DeclaredIdAttribute<'_>> {
            vec![
                DeclaredIdAttribute::new("p:item", "q:key"),
                DeclaredIdAttribute::new("plain", "key"),
            ]
        }
    }

    const SOURCE: &str = "<r xmlns:p='urn:p' xmlns:q='urn:p'>\
        <p:item q:key='qualified' key='wrong-attribute'/>\
        <q:item q:key='wrong-element'/>\
        <plain key='unqualified'/></r>";
    let check = |document: &dyn Navigator| {
        assert_eq!(
            document.element_by_id("qualified").unwrap().local_name(),
            "item"
        );
        assert_eq!(
            document.element_by_id("unqualified").unwrap().local_name(),
            "plain"
        );
        assert_eq!(document.element_by_id("wrong-attribute"), None);
        assert_eq!(document.element_by_id("wrong-element"), None);
    };
    let document = Document::parse(DeclaredReader(StringEventReader::from_str(SOURCE))).unwrap();
    check(&document);
    #[cfg(feature = "readonly-dom")]
    {
        let document =
            ReadOnlyDocument::parse(DeclaredReader(StringEventReader::from_str(SOURCE))).unwrap();
        check(&document);
    }
}

#[test]
fn borrowed_entity_metadata_is_ordered_object_safe_and_transferable() {
    struct BorrowedReader<'a> {
        events: StringEventReader<'a>,
        entities: &'a [(&'a str, &'a str)],
    }

    impl<'a> EventReader<'a> for BorrowedReader<'a> {
        fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'a>>> {
            self.events.next_event()
        }

        fn for_each_unparsed_entity<'s>(&'s self, visit: &mut dyn FnMut(&'s str, &'s str)) {
            for &(name, system_id) in self.entities {
                visit(name, system_id);
            }
        }
    }

    let first = String::from("first");
    let system = String::from("image.bin");
    let entities = [(first.as_str(), system.as_str()), ("second", "other.bin")];
    let mut reader = BorrowedReader {
        events: StringEventReader::from_str("<r/>"),
        entities: &entities,
    };
    let mut pairs = Vec::new();
    let mut erased: &mut dyn EventReader<'_> = &mut reader;
    EventReader::for_each_unparsed_entity(&erased, &mut |name, system_id| {
        pairs.push((name, system_id));
    });
    assert_eq!(pairs, entities);
    assert_eq!(pairs[0].0.as_ptr(), first.as_ptr());
    assert_eq!(pairs[0].1.as_ptr(), system.as_ptr());
    drop(pairs);

    #[cfg(feature = "readwrite-dom")]
    {
        let document = Document::parse(&mut erased).unwrap();
        assert_eq!(document.unparsed_entity_uri("first"), Some("image.bin"));
        assert_eq!(document.unparsed_entity_uri("second"), Some("other.bin"));
    };
    #[cfg(not(feature = "readwrite-dom"))]
    while let Some(event) = EventReader::next_event(&mut erased) {
        event.unwrap();
    }

    #[cfg(feature = "readonly-dom")]
    {
        use exemel::dom::ReadOnlyDocument;
        let document = ReadOnlyDocument::parse(BorrowedReader {
            events: StringEventReader::from_str("<r/>"),
            entities: &entities,
        })
        .unwrap();
        assert_eq!(document.unparsed_entity_uri("first"), Some("image.bin"));
        assert_eq!(document.unparsed_entity_uri("second"), Some("other.bin"));
    }
}
