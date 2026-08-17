use exemel::dom::{Document, ReadOnlyDocument};
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::{Context, XPath};
use std::fmt::Write as _;

pub(crate) struct DomIndexInputs {
    xml: String,
    detail: String,
    size: usize,
    mutable: Document,
    readonly: ReadOnlyDocument,
    fresh: Vec<Document>,
    ids: Vec<String>,
    missing: Vec<String>,
    query: XPath,
    context: Context,
}

impl DomIndexInputs {
    pub(crate) fn new(size: usize, detail: &str, calls: usize) -> Self {
        let mut xml = String::from("<r>");
        let mut ids = Vec::with_capacity(size);
        let mut missing = Vec::with_capacity(size);
        for index in 0..size {
            let id = format!("id-{index:06}");
            write!(xml, "<item xml:id='{id}'><leaf>v</leaf></item>").unwrap();
            ids.push(id);
            missing.push(format!("missing-{index:06}"));
        }
        xml.push_str("</r>");
        let mutable = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let query = XPath::compile("//item").unwrap();
        let context = Context::new();
        let readonly = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
        let fresh = if detail == "mutable-name-first" {
            (0..calls)
                .map(|_| Document::parse(StringEventReader::from_str(&xml)).unwrap())
                .collect()
        } else {
            Vec::new()
        };
        if detail == "mutable-name-warm" {
            assert_eq!(
                query
                    .select_nodes_with(mutable.root().as_node(), &context)
                    .unwrap()
                    .len(),
                size
            );
        }
        Self {
            xml,
            detail: detail.into(),
            size,
            mutable,
            readonly,
            fresh,
            ids,
            missing,
            query,
            context,
        }
    }

    pub(crate) fn run(&self, call: usize) {
        match self.detail.as_str() {
            "mutable-parse" => {
                let document = Document::parse(StringEventReader::from_str(&self.xml)).unwrap();
                assert_eq!(
                    document
                        .document_element()
                        .unwrap()
                        .as_node()
                        .child_elements()
                        .count(),
                    self.size
                );
            }
            "mutable-parse-query" => {
                let document = Document::parse(StringEventReader::from_str(&self.xml)).unwrap();
                assert_eq!(
                    self.query
                        .select_nodes_with(document.root().as_node(), &self.context)
                        .unwrap()
                        .len(),
                    self.size
                );
            }
            "mutable-name-first" => {
                assert_eq!(
                    self.query
                        .select_nodes_with(self.fresh[call].root().as_node(), &self.context)
                        .unwrap()
                        .len(),
                    self.size
                );
            }
            "mutable-name-warm" => {
                assert_eq!(
                    self.query
                        .select_nodes_with(self.mutable.root().as_node(), &self.context)
                        .unwrap()
                        .len(),
                    self.size
                );
            }
            "mutable-traverse" => {
                assert_eq!(
                    self.mutable
                        .root()
                        .as_node()
                        .descendants()
                        .filter(|node| node.is_element())
                        .count(),
                    self.size * 2 + 1
                );
            }
            "ro-parse" => {
                let document =
                    ReadOnlyDocument::parse(StringEventReader::from_str(&self.xml)).unwrap();
                assert!(document.element_by_id(self.ids.last().unwrap()).is_some());
            }
            "ro-copy" => {
                let document = ReadOnlyDocument::from_document(&self.mutable).unwrap();
                assert!(document.element_by_id(self.ids.last().unwrap()).is_some());
            }
            "ro-id-hit" => {
                for id in &self.ids {
                    assert!(self.readonly.element_by_id(id).is_some());
                }
            }
            "ro-id-miss" => {
                for id in &self.missing {
                    assert!(self.readonly.element_by_id(id).is_none());
                }
            }
            _ => panic!("unknown DOM index study"),
        }
    }
}
