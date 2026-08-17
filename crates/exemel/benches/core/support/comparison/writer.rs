use crate::support::scenario::Contender;
use exemel::{
    model::XmlEvent as ExemelEvent,
    model::XmlName,
    serialization::{ItemName, Sequence, ToXmlElement},
    stream::WriterOptions,
    stream::adapters::IoEventWriter,
};
use quick_xml::events::{BytesEnd, BytesStart, BytesText, Event};
use std::str;
use xml::writer::{EmitterConfig, XmlEvent};

pub(in super::super) const CONTACT_COUNT: usize = 500;

#[path = "../../../support/contacts.rs"]
mod contacts;
pub(in super::super) use contacts::Contact;

pub(in super::super) fn write_exemel_derived(contacts: &[Contact]) -> Vec<u8> {
    struct ContactItem;

    impl ItemName for ContactItem {
        const LOCAL: &'static str = "contact";
    }

    Sequence::new(contacts)
        .with_item_name::<ContactItem>()
        .to_xml_element_string(XmlName::new("contacts"))
        .unwrap()
        .into_bytes()
}

fn write_exemel(contacts: &[Contact]) -> Vec<u8> {
    write_exemel_events(
        contacts,
        &WriterOptions::default()
            .with_write_declaration(false)
            .with_fragments(true),
    )
}

/// The `exemel` column's explicit events through the configured writer, which indents output.
pub(in super::super) fn write_exemel_indented(contacts: &[Contact]) -> Vec<u8> {
    write_exemel_events(
        contacts,
        &WriterOptions::default()
            .with_write_declaration(false)
            .with_fragments(true)
            .with_indent(Some("  ".into())),
    )
}

fn write_exemel_events(contacts: &[Contact], options: &WriterOptions) -> Vec<u8> {
    struct ElementEvents {
        start: ExemelEvent<'static, 'static>,
        end: ExemelEvent<'static, 'static>,
    }

    let memory = bytesbuf::mem::GlobalPool::new();
    let mut writer = IoEventWriter::with_options(Vec::new(), options.clone(), &memory);
    let element_events = |local| {
        let name = XmlName::new(local);
        ElementEvents {
            start: ExemelEvent::start_element(name),
            end: ExemelEvent::end_element(name),
        }
    };
    let root_element = element_events("contacts");
    let contact_element = element_events("contact");
    let name_element = element_events("name");
    let age_element = element_events("age");
    let phone_element = element_events("phone");

    let mut number = itoa::Buffer::new();
    writer.push(&root_element.start).unwrap();
    for contact in contacts {
        writer.push(&contact_element.start).unwrap();

        writer.push(&name_element.start).unwrap();
        writer
            .push(&ExemelEvent::text(contact.name.as_str()))
            .unwrap();
        writer.push(&name_element.end).unwrap();

        writer.push(&age_element.start).unwrap();
        writer
            .push(&ExemelEvent::text(number.format(contact.age)))
            .unwrap();
        writer.push(&age_element.end).unwrap();

        writer.push(&phone_element.start).unwrap();
        writer
            .push(&ExemelEvent::text(contact.phone.as_str()))
            .unwrap();
        writer.push(&phone_element.end).unwrap();

        writer.push(&contact_element.end).unwrap();
    }
    writer.push(&root_element.end).unwrap();
    writer.finish().unwrap();
    writer.into_inner().expect("writer was finished")
}

fn write_quick_xml(contacts: &[Contact]) -> Vec<u8> {
    let mut writer = quick_xml::Writer::new(Vec::new());
    let mut number = itoa::Buffer::new();
    writer
        .write_event(Event::Start(BytesStart::new("contacts")))
        .unwrap();
    for contact in contacts {
        writer
            .write_event(Event::Start(BytesStart::new("contact")))
            .unwrap();
        for (field, value) in [
            ("name", contact.name.as_str()),
            ("age", number.format(contact.age)),
            ("phone", contact.phone.as_str()),
        ] {
            writer
                .write_event(Event::Start(BytesStart::new(field)))
                .unwrap();
            writer
                .write_event(Event::Text(BytesText::new(value)))
                .unwrap();
            writer
                .write_event(Event::End(BytesEnd::new(field)))
                .unwrap();
        }
        writer
            .write_event(Event::End(BytesEnd::new("contact")))
            .unwrap();
    }
    writer
        .write_event(Event::End(BytesEnd::new("contacts")))
        .unwrap();
    writer.into_inner()
}

pub(in super::super) fn write_exemel_scoped(contacts: &[Contact]) -> Vec<u8> {
    let memory = bytesbuf::mem::GlobalPool::new();
    let mut writer = IoEventWriter::with_options(
        Vec::new(),
        WriterOptions::default()
            .with_write_declaration(false)
            .with_fragments(true),
        &memory,
    );
    let mut number = itoa::Buffer::new();
    writer
        .element(XmlName::new("contacts"), |root| {
            for contact in contacts {
                root.element(XmlName::new("contact"), |fields| {
                    fields.text_element(XmlName::new("name"), contact.name.as_str())?;
                    fields.text_element(XmlName::new("age"), number.format(contact.age))?;
                    fields.text_element(XmlName::new("phone"), contact.phone.as_str())
                })?;
            }
            Ok(())
        })
        .unwrap();
    writer.finish().unwrap();
    writer.into_inner().expect("writer was finished")
}

fn write_xml_rs(contacts: &[Contact]) -> Vec<u8> {
    let mut writer = EmitterConfig::new()
        .write_document_declaration(false)
        .create_writer(Vec::new());
    let mut number = itoa::Buffer::new();
    writer.write(XmlEvent::start_element("contacts")).unwrap();
    for contact in contacts {
        writer.write(XmlEvent::start_element("contact")).unwrap();
        for (field, value) in [
            ("name", contact.name.as_str()),
            ("age", number.format(contact.age)),
            ("phone", contact.phone.as_str()),
        ] {
            writer.write(XmlEvent::start_element(field)).unwrap();
            writer.write(XmlEvent::characters(value)).unwrap();
            writer.write(XmlEvent::end_element()).unwrap();
        }
        writer.write(XmlEvent::end_element()).unwrap();
    }
    writer.write(XmlEvent::end_element()).unwrap();
    writer.into_inner()
}

pub(in super::super) fn stream_write(who: Contender, contacts: &[Contact]) -> Vec<u8> {
    match who {
        Contender::Exemel => write_exemel(contacts),
        Contender::QuickXml => write_quick_xml(contacts),
        Contender::XmlRs => write_xml_rs(contacts),
        Contender::Roxmltree | Contender::Xmltree => unreachable!("outside writer comparison"),
    }
}

pub(in super::super) fn assert_contacts_output(contacts: &[Contact], bytes: &[u8]) {
    let output = str::from_utf8(bytes).expect("writer emits UTF-8");
    let doc = roxmltree::Document::parse(output).expect("writer emits valid XML");
    let root = doc.root_element();
    assert_eq!(root.tag_name().name(), "contacts");
    assert_eq!(root.tag_name().namespace(), None);
    assert_eq!(root.attributes().len(), 0);
    let entries: Vec<_> = root
        .children()
        .filter(roxmltree::Node::is_element)
        .collect();
    assert_eq!(entries.len(), contacts.len());
    for (entry, contact) in entries.into_iter().zip(contacts) {
        assert_eq!(entry.tag_name().name(), "contact");
        assert_eq!(entry.tag_name().namespace(), None);
        assert_eq!(entry.attributes().len(), 0);
        let fields: Vec<_> = entry
            .children()
            .filter(roxmltree::Node::is_element)
            .collect();
        assert_eq!(fields.len(), 3);
        let age = contact.age.to_string();
        for (field, (name, value)) in fields.into_iter().zip([
            ("name", contact.name.as_str()),
            ("age", age.as_str()),
            ("phone", contact.phone.as_str()),
        ]) {
            assert_eq!(field.tag_name().name(), name);
            assert_eq!(field.tag_name().namespace(), None);
            assert_eq!(field.attributes().len(), 0);
            assert!(field.children().all(|node| node.is_text()));
            assert_eq!(field.text().unwrap_or(""), value, "wrong {name} value");
        }
    }
}

pub(in super::super) fn contacts_case(count: usize) -> Vec<Contact> {
    let contacts = contacts::contacts(count);
    for who in [Contender::Exemel, Contender::QuickXml, Contender::XmlRs] {
        assert_contacts_output(&contacts, &stream_write(who, &contacts));
    }
    assert_contacts_output(&contacts, &write_exemel_derived(&contacts));
    assert_contacts_output(&contacts, &write_exemel_indented(&contacts));
    assert_contacts_output(&contacts, &write_exemel_scoped(&contacts));
    contacts
}
