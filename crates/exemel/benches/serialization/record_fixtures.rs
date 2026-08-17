use std::{borrow::Cow, cell::RefCell, sync::Mutex};

use exemel::serialization::{BufferedElement, FromXmlEventsBorrowed, Snapshot};

#[path = "../support/contacts.rs"]
mod contacts;

#[derive(Debug, PartialEq, Eq, FromXmlEvents, ToXmlEvents)]
struct Contacts {
    contact: Vec<contacts::Contact>,
}

#[derive(FromXmlEventsBorrowed)]
struct BorrowedContact<'a> {
    #[xml(borrow)]
    name: Cow<'a, str>,
    age: u8,
    #[xml(borrow)]
    phone: Cow<'a, str>,
}

#[derive(FromXmlEventsBorrowed)]
struct BorrowedContacts<'a> {
    #[xml(borrow)]
    contact: Vec<BorrowedContact<'a>>,
}

#[derive(Debug, PartialEq, Eq, FromXmlEvents, ToXmlEvents)]
struct TenFieldRecord {
    #[xml(attribute)]
    id: u32,
    #[xml(attribute)]
    source: String,
    #[xml(attribute)]
    enabled: bool,
    #[xml(attribute)]
    revision: u32,
    #[xml(attribute)]
    category: String,
    name: String,
    age: u8,
    phone: String,
    city: String,
    note: String,
}

#[derive(Debug, PartialEq, Eq, FromXmlEvents, ToXmlEvents)]
struct TenFieldRecords {
    record: Vec<TenFieldRecord>,
}

#[derive(FromXmlEventsBorrowed)]
struct BorrowedTenFieldRecord<'a> {
    #[xml(attribute)]
    id: u32,
    #[xml(attribute, borrow)]
    source: Cow<'a, str>,
    #[xml(attribute)]
    enabled: bool,
    #[xml(attribute)]
    revision: u32,
    #[xml(attribute, borrow)]
    category: Cow<'a, str>,
    #[xml(borrow)]
    name: Cow<'a, str>,
    age: u8,
    #[xml(borrow)]
    phone: Cow<'a, str>,
    #[xml(borrow)]
    city: Cow<'a, str>,
    #[xml(borrow)]
    note: Cow<'a, str>,
}

#[derive(FromXmlEventsBorrowed)]
struct BorrowedTenFieldRecords<'a> {
    #[xml(borrow)]
    record: Vec<BorrowedTenFieldRecord<'a>>,
}

fn contacts500() -> Contacts {
    let value = Contacts {
        contact: contacts::contacts(500),
    };
    let xml = value.to_xml_string(XmlName::new("contacts")).unwrap();
    assert_eq!(Contacts::from_xml_str(&xml).unwrap(), value);
    let borrowed = BorrowedContacts::from_xml_str_borrowed(&xml).unwrap();
    assert_eq!(borrowed.contact.len(), value.contact.len());
    for (borrowed, owned) in borrowed.contact.iter().zip(&value.contact) {
        assert_eq!(borrowed.name, owned.name);
        assert_eq!(borrowed.age, owned.age);
        assert_eq!(borrowed.phone, owned.phone);
        assert!(matches!(borrowed.phone, Cow::Borrowed(_)));
    }
    value
}

fn ten_field_records500() -> TenFieldRecords {
    let value = TenFieldRecords {
        record: contacts::contacts(500)
            .into_iter()
            .enumerate()
            .map(|(index, contact)| TenFieldRecord {
                id: u32::try_from(index).unwrap(),
                source: "benchmark".into(),
                enabled: index % 2 == 0,
                revision: 3,
                category: "people & contacts".into(),
                name: contact.name,
                age: contact.age,
                phone: contact.phone,
                city: "New York".into(),
                note: format!("record <{index}>"),
            })
            .collect(),
    };
    let xml = value.to_xml_string(XmlName::new("records")).unwrap();
    assert_eq!(TenFieldRecords::from_xml_str(&xml).unwrap(), value);
    let borrowed = BorrowedTenFieldRecords::from_xml_str_borrowed(&xml).unwrap();
    assert_eq!(borrowed.record.len(), value.record.len());
    for (borrowed, owned) in borrowed.record.iter().zip(&value.record) {
        assert_eq!(borrowed.id, owned.id);
        assert_eq!(borrowed.source, owned.source);
        assert_eq!(borrowed.enabled, owned.enabled);
        assert_eq!(borrowed.revision, owned.revision);
        assert_eq!(borrowed.category, owned.category);
        assert_eq!(borrowed.name, owned.name);
        assert_eq!(borrowed.age, owned.age);
        assert_eq!(borrowed.phone, owned.phone);
        assert_eq!(borrowed.city, owned.city);
        assert_eq!(borrowed.note, owned.note);
        assert!(matches!(borrowed.source, Cow::Borrowed(_)));
        assert!(matches!(borrowed.category, Cow::Owned(_)));
    }
    value
}

fn snapshot_events(count: usize) -> BufferedElement {
    let xml = format!("<v>{}</v>", "<!--event-->".repeat(count - 2));
    let value = BufferedElement::from_xml_str(&xml).unwrap();
    assert_eq!(value.events().count(), count);
    value
}

fn snapshot_refcell(count: usize) -> Snapshot<RefCell<BufferedElement>> {
    Snapshot::new(RefCell::new(snapshot_events(count)))
}

fn snapshot_mutex(count: usize) -> Snapshot<Mutex<BufferedElement>> {
    Snapshot::new(Mutex::new(snapshot_events(count)))
}

fn consume_snapshot(value: &impl ToXmlEvents) -> usize {
    let mut encoder = value.element_encoder(XmlName::new("v"));
    let mut count = 0;
    while let Some(event) = encoder.next_event().unwrap() {
        black_box(event);
        count += 1;
    }
    count
}
