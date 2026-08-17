use exemel::serialization::{FromXmlEvents, ToXmlElement, ToXmlEvents};

#[derive(Debug, PartialEq, Eq, FromXmlEvents, ToXmlElement, ToXmlEvents)]
pub(crate) struct Contact {
    pub(crate) name: String,
    pub(crate) age: u8,
    pub(crate) phone: String,
}

pub(crate) fn contacts(count: usize) -> Vec<Contact> {
    let names = [
        "Alex Smith",
        "Zo\u{00eb} O'Neil",
        "Ren\u{00e9} & Ana",
        "Lee <Junior>",
        "D'Angelo \"Pat\"",
        "\u{674e}\u{660e}",
    ];
    (0..count)
        .map(|index| Contact {
            name: format!("{} {index}", names[index % names.len()]),
            age: u8::try_from(index % 101).unwrap(),
            phone: format!("+1-202-555-{:04}", index % 10_000),
        })
        .collect()
}
