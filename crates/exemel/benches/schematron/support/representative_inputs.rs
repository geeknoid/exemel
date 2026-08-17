use exemel::dom::{Document, ReadOnlyDocument};
use exemel::schematron::{
    MessageKind, Schematron, ValidationItem, ValidationMessage, ValidationOptions,
};
use exemel::stream::adapters::StringEventReader;
use std::fmt::Write as _;

pub(crate) struct RepresentativeInputs {
    schema: Schematron,
    mutable: Document,
    readonly: ReadOnlyDocument,
    options: ValidationOptions,
    records: usize,
}

impl RepresentativeInputs {
    pub(crate) fn new(records: usize) -> Self {
        let schema = Schematron::compile(
            ReadOnlyDocument::parse(StringEventReader::from_str(
                "<schema>\
                 <pattern><rule context='item'><assert id='id' test='@id'>missing id</assert></rule></pattern>\
                 <pattern><rule context='item'><assert id='child' test='a/b'>missing child</assert></rule></pattern>\
                 <pattern><rule context='item'><report id='state' test=\"@state = 'bad'\">bad state</report></rule></pattern>\
                 </schema>",
            )).unwrap(),
        ).unwrap().into_result().unwrap();
        let mut xml = String::from("<root>");
        for index in 0..records {
            if index.is_multiple_of(10) {
                xml.push_str("<item state='bad'><a/></item>");
            } else {
                write!(xml, "<item id='{index}' state='good'><a><b/></a></item>").unwrap();
            }
        }
        xml.push_str("</root>");
        let input = Self {
            schema,
            mutable: Document::parse(StringEventReader::from_str(&xml)).unwrap(),
            readonly: ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap(),
            options: ValidationOptions::new().with_max_work(1_000_000_000),
            records,
        };
        input.verify(&input.mutable());
        input.verify(&input.readonly());
        input
    }

    pub(crate) fn mutable(&self) -> Vec<ValidationMessage> {
        self.schema
            .validate_with_options(&self.mutable, self.options.clone())
            .map(message)
            .collect()
    }

    pub(crate) fn readonly(&self) -> Vec<ValidationMessage> {
        self.schema
            .validate_with_options(&self.readonly, self.options.clone())
            .map(message)
            .collect()
    }

    pub(crate) fn verify(&self, messages: &[ValidationMessage]) {
        assert_eq!(messages.len(), self.records.div_ceil(10) * 3);
        for (index, message) in messages.iter().enumerate() {
            let row = index / 3 * 10;
            let (id, kind, condition, expected_text) = [
                ("id", MessageKind::Assert, "@id", "missing id"),
                ("child", MessageKind::Assert, "a/b", "missing child"),
                ("state", MessageKind::Report, "@state = 'bad'", "bad state"),
            ][index % 3];
            assert_eq!(message.id(), Some(id));
            assert_eq!(message.kind(), kind);
            assert_eq!(message.test(), condition);
            assert_eq!(message.text(), expected_text);
            assert_eq!(
                message.location(),
                format!(
                    "/*[local-name()='root'][namespace-uri()=''][1]/*[local-name()='item'][namespace-uri()=''][{}]",
                    row + 1
                )
            );
        }
    }
}

fn message(item: exemel::Result<ValidationItem>) -> ValidationMessage {
    match item.unwrap() {
        ValidationItem::Message(message) => message,
        ValidationItem::Document(_) => panic!("unexpected representative Schematron request"),
    }
}
