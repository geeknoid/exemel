use exemel::dom::{Document, NodeHandle, ReadOnlyDocument};
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::{Value, XPath};
use std::fmt::Write as _;

pub(crate) struct PredicatedInputs {
    query: XPath,
    mutable: Document,
    readonly: ReadOnlyDocument,
    expected_mutable: Vec<NodeHandle>,
    expected_readonly: Vec<NodeHandle>,
}

impl PredicatedInputs {
    pub(crate) fn new(records: usize) -> Self {
        let xml = Self::source_xml(records);
        let mutable = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let readonly = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
        let expected_mutable = mutable
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .enumerate()
            .filter(|(index, _)| !index.is_multiple_of(3))
            .map(|(_, item)| {
                item.as_node()
                    .child_elements()
                    .next()
                    .unwrap()
                    .as_node()
                    .handle()
            })
            .collect();
        let expected_readonly = readonly
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .enumerate()
            .filter(|(index, _)| !index.is_multiple_of(3))
            .map(|(_, item)| {
                item.as_node()
                    .child_elements()
                    .next()
                    .unwrap()
                    .as_node()
                    .handle()
            })
            .collect();
        let input = Self {
            query: XPath::compile("//item[@id]/name").unwrap(),
            mutable,
            readonly,
            expected_mutable,
            expected_readonly,
        };
        input.verify_mutable(&input.mutable());
        input.verify_readonly(&input.readonly());
        input
    }

    pub(crate) fn source_xml(records: usize) -> String {
        let mut xml = String::from("<root>");
        for index in 0..records {
            if index.is_multiple_of(3) {
                write!(xml, "<item><name>n{index}</name></item>").unwrap();
            } else {
                write!(xml, "<item id='{index}'><name>n{index}</name></item>").unwrap();
            }
        }
        xml.push_str("</root>");
        xml
    }

    pub(crate) fn mutable(&self) -> Value {
        self.query.evaluate(self.mutable.root().as_node()).unwrap()
    }

    pub(crate) fn readonly(&self) -> Value {
        self.query.evaluate(self.readonly.root().as_node()).unwrap()
    }

    pub(crate) fn verify_mutable(&self, value: &Value) {
        let Value::Nodes(nodes) = value else {
            panic!("predicated path did not return nodes");
        };
        assert_eq!(nodes.as_slice(), self.expected_mutable);
    }

    pub(crate) fn verify_readonly(&self, value: &Value) {
        let Value::Nodes(nodes) = value else {
            panic!("predicated path did not return nodes");
        };
        assert_eq!(nodes.as_slice(), self.expected_readonly);
    }
}
