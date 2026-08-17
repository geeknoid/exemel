use bytesbuf::mem::GlobalPool;
use exemel::c14n::CanonicalizationEngine;
use exemel::dom::{Document, Navigator, NavigatorExt, NodeHandle, NodeRef};
use exemel::stream::adapters::StringEventReader;
use std::fmt::Write as _;

pub(crate) struct CanonWalkInputs {
    source: Document,
    engine: CanonicalizationEngine,
    memory: GlobalPool,
    detail: String,
    expected: String,
}

impl CanonWalkInputs {
    pub(crate) fn new(size: usize, detail: &str) -> Self {
        let (xml, expected) = match detail {
            "whole-wide" | "subset-wide" => {
                let mut xml = String::from("<r>");
                let mut expected = String::from("<r>");
                for index in 0..size {
                    write!(xml, "<i a='{index}'>v</i>").unwrap();
                    write!(expected, "<i a=\"{index}\">v</i>").unwrap();
                }
                xml.push_str("</r>");
                expected.push_str("</r>");
                (xml, expected)
            }
            "whole-deep" => {
                let xml = format!("<r>{}v{}</r>", "<i>".repeat(size), "</i>".repeat(size));
                (xml.clone(), xml)
            }
            "subtree-boundary" => {
                let expected = format!(
                    "<target>{}v{}</target>",
                    "<i>".repeat(size),
                    "</i>".repeat(size)
                );
                (format!("<r><before/>{expected}<after/></r>"), expected)
            }
            "subset-ns-sparse" => {
                let uri = "urn:instruction-canonical-namespace";
                let xml = format!(
                    "<r><a xmlns:p='{uri}'><c/></a><b>{}<leaf>v</leaf>{}</b></r>",
                    "<i>".repeat(size),
                    "</i>".repeat(size),
                );
                (xml, format!(" xmlns:p=\"{uri}\"<leaf>v</leaf>"))
            }
            _ => panic!("unknown canonical walk case"),
        };
        Self {
            source: Document::parse(StringEventReader::from_str(&xml)).unwrap(),
            engine: CanonicalizationEngine::builder().build(),
            memory: GlobalPool::new(),
            detail: detail.into(),
            expected,
        }
    }

    pub(crate) fn source(&self) -> &Document {
        &self.source
    }

    pub(crate) fn selection(&self, source: &(impl Navigator + ?Sized)) -> Vec<NodeHandle> {
        let root = source.root();
        match self.detail.as_str() {
            "subset-wide" => {
                let mut selected = Vec::new();
                for node in root.descendants() {
                    selected.push(node.handle());
                    if let Some(element) = node.as_element() {
                        selected.extend(
                            element
                                .attributes()
                                .map(|attribute| attribute.as_node().handle()),
                        );
                    }
                }
                selected
            }
            "subset-ns-sparse" => {
                let mut selected = Vec::new();
                for node in root.descendants() {
                    if node.local_name() == Some("a") {
                        let element = node.as_element().unwrap();
                        selected.extend(
                            element
                                .namespaces_in_scope()
                                .filter(|namespace| namespace.prefix() == Some("p"))
                                .map(|namespace| namespace.as_node().handle()),
                        );
                    } else if node.local_name() == Some("leaf") {
                        selected.push(node.handle());
                        selected.extend(node.children().map(NodeRef::handle));
                    }
                }
                selected
            }
            "subtree-boundary" => vec![
                root.descendants()
                    .find(|node| node.local_name() == Some("target"))
                    .unwrap()
                    .handle(),
            ],
            _ => Vec::new(),
        }
    }

    pub(crate) fn run(&self, source: &(impl Navigator + ?Sized), selected: &[NodeHandle]) {
        let chunks = if self.detail.starts_with("subset") {
            self.engine
                .canonicalize_subset(source, selected.iter().copied(), &self.memory)
        } else if self.detail == "subtree-boundary" {
            self.engine
                .canonicalize_subtree(source.node(selected[0]).unwrap(), &self.memory)
        } else {
            self.engine.canonicalize(source, &self.memory)
        };
        let mut output = Vec::new();
        for chunk in chunks {
            chunk
                .unwrap()
                .consume_all_slices(|bytes| output.extend_from_slice(bytes));
        }
        assert_eq!(output, self.expected.as_bytes());
    }
}
