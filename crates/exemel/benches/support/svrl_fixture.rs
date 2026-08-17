use exemel::dom::ReadOnlyDocument;
use exemel::schematron::{MessageKind, Schematron, ValidationItem, ValidationMessage};
use exemel::stream::adapters::StringEventReader;

pub(crate) const HEADER: &str =
    "<svrl:schematron-output xmlns:svrl=\"http://purl.oclc.org/dsdl/svrl\">";
pub(crate) const FOOTER: &str = "</svrl:schematron-output>";

pub(crate) fn finding_fixture() -> Vec<ValidationMessage> {
    let source = "<schema><pattern><rule context='r'><assert id='first' test='false()'>first</assert><assert id='second' test='false()'>second</assert></rule></pattern></schema>";
    let schema =
        Schematron::compile(ReadOnlyDocument::parse(StringEventReader::from_str(source)).unwrap())
            .unwrap()
            .into_result()
            .unwrap();
    let document = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).unwrap();
    let messages: Vec<_> = schema
        .validate(&document)
        .map(|item| match item.unwrap() {
            ValidationItem::Message(message) => message,
            ValidationItem::Document(_) => panic!("unexpected fixture request"),
        })
        .collect();
    assert_eq!(messages.len(), 2);
    for (message, id) in messages.iter().zip(["first", "second"]) {
        assert_eq!(message.kind(), MessageKind::Assert);
        assert_eq!(message.id(), Some(id));
        assert_eq!(message.text(), id);
        assert_eq!(message.test(), "false()");
        assert_eq!(
            message.location(),
            "/*[local-name()='r'][namespace-uri()=''][1]"
        );
    }
    messages
}

pub(crate) fn rendered_fragment(id: &str) -> String {
    format!(
        "<svrl:failed-assert test=\"false()\" id=\"{id}\" location=\"/*[local-name()='r'][namespace-uri()=''][1]\"><svrl:text>{id}</svrl:text></svrl:failed-assert>"
    )
}
