use exemel::dom::{Document, Navigator, NodeRef, ReadOnlyDocument};
use exemel::stream::adapters::StringEventReader;
use std::fmt::Write as _;

#[path = "copy_fixtures.rs"]
mod fixtures;

pub(crate) struct CopyInputs {
    source: Document,
    expected: Box<str>,
    expected_nodes: usize,
    walk: bool,
    opaque: bool,
    pub(crate) source_bytes: usize,
}

impl CopyInputs {
    pub(crate) fn new(bytes: usize, shape: &str) -> Self {
        let xml = if shape == "canonical-walk" {
            fixtures::canonical_document()
        } else {
            assert!(bytes >= 65_536);
            let mut xml = String::with_capacity(bytes.checked_add(8192).unwrap());
            xml.push_str("<r xmlns:p='urn:conversion:namespace:shared-prefix-0123456789'>");
            let mut index = 0;
            while xml.len() < bytes {
                match shape {
                    "wide" | "opaque-wide" => {
                        write!(
                            xml,
                            "<item xml:id='id{index}' a='one' b='two'><leaf>v{index}</leaf></item>"
                        )
                        .unwrap();
                    }
                    "deep" => {
                        for level in 0..16 {
                            write!(xml, "<n level='{level}'>").unwrap();
                        }
                        write!(xml, "text{index}").unwrap();
                        for _ in 0..16 {
                            xml.push_str("</n>");
                        }
                    }
                    "namespaces" => {
                        write!(xml, "<p:item xmlns:q='urn:detail:{}' q:value='{index}' xml:id='id{index}'><q:child/><p:leaf>text&amp;&lt;{index}</p:leaf></p:item>", index % 8).unwrap();
                    }
                    _ => panic!("unknown read-only copy shape"),
                }
                index += 1;
            }
            xml.push_str("</r>");
            xml
        };
        let source_bytes = xml.len();
        let source = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let expected = source.to_xml_string().unwrap().into_boxed_str();
        let expected_nodes = fixtures::count_nodes(source.root().as_node());
        Self {
            source,
            expected,
            expected_nodes,
            walk: shape == "canonical-walk",
            opaque: shape == "opaque-wide",
            source_bytes,
        }
    }

    pub(crate) fn run(&self) -> ReadOnlyDocument {
        let output = if self.opaque {
            let source: &dyn Navigator = &self.source;
            ReadOnlyDocument::from_document(source).unwrap()
        } else {
            ReadOnlyDocument::from_document(&self.source).unwrap()
        };
        if self.walk {
            assert_eq!(
                fixtures::count_nodes(output.root().as_node()),
                self.expected_nodes
            );
        }
        output
    }

    pub(crate) fn verify(&self, output: &ReadOnlyDocument) {
        assert_eq!(output.to_xml_string().unwrap(), &*self.expected);
        assert_eq!(
            fixtures::count_nodes(output.root().as_node()),
            self.expected_nodes
        );
        for element in output
            .root()
            .as_node()
            .descendants()
            .filter_map(NodeRef::as_element)
        {
            if let Some(id) = element.attributes().find(|attribute| {
                attribute.local_name() == "id"
                    && attribute.namespace_uri() == Some("http://www.w3.org/XML/1998/namespace")
            }) {
                assert_eq!(
                    output
                        .element_by_id(id.as_node().string_value().as_ref())
                        .unwrap()
                        .as_node()
                        .handle(),
                    element.as_node().handle(),
                );
            }
        }
    }
}
