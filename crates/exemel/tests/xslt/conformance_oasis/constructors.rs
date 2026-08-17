use super::{Document, LegacyNavigator, LegacyNavigatorExt, NodeHandle, NodeKind};
use std::iter;
use std::mem;

use exemel::dom::NavigatorExt as _;
use exemel::stream::adapters::StringEventReader;
use std::collections::BTreeMap;
use std::collections::BTreeSet;

const XSL: &str = "http://www.w3.org/1999/XSL/Transform";
type Attributes = BTreeMap<(String, String), String>;

#[derive(Debug)]
enum Expected {
    Element(String, String, Attributes, Vec<Self>),
    Text(String),
    Comment(String),
    Pi(String, String),
}

fn attribute(doc: &Document, node: NodeHandle, name: &str) -> Option<String> {
    doc.cursor_attributes(node)
        .find(|&node| doc.local_name(node) == Some(name) && doc.namespace_uri(node).is_none())
        .and_then(|node| doc.node_text(node))
}

fn expanded(doc: &Document, node: NodeHandle, name: &str, attribute: bool) -> (String, String) {
    let (prefix, local) = name
        .split_once(':')
        .map_or((None, name), |(prefix, local)| (Some(prefix), local));
    let namespace = self::attribute(doc, node, "namespace").unwrap_or_else(|| {
        if attribute && prefix.is_none() {
            String::new()
        } else {
            doc.node(node)
                .unwrap()
                .namespace_for_prefix(prefix)
                .unwrap_or("")
                .to_owned()
        }
    });
    (namespace, local.to_owned())
}

fn whitespace(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| matches!(byte, b' ' | b'\r' | b'\n' | b'\t'))
}

fn text(nodes: &mut Vec<Expected>, value: String) {
    if let Some(Expected::Text(previous)) = nodes.last_mut() {
        previous.push_str(&value);
    } else if !value.is_empty() {
        nodes.push(Expected::Text(value));
    }
}

fn content(
    doc: &Document,
    parent: NodeHandle,
    text_only: bool,
    empty_selection: Option<&str>,
) -> Vec<Expected> {
    let mut result = Vec::new();
    let mut pending = String::new();
    for node in doc.cursor_children(parent).chain(iter::once(parent)) {
        if node != parent && doc.kind(node).is_character_data() {
            pending.push_str(&doc.node_text(node).unwrap());
            continue;
        }
        if !whitespace(&pending) {
            text(&mut result, mem::take(&mut pending));
        }
        pending.clear();
        if node == parent || doc.kind(node) != NodeKind::Element {
            continue;
        }
        let is_xsl = doc.namespace_uri(node) == Some(XSL);
        let local = doc.local_name(node).unwrap();
        if is_xsl && local == "text" {
            text(&mut result, doc.string_value(node).to_string());
        } else if is_xsl && local == "attribute" {
            // These are handled by the enclosing element, not as child nodes.
        } else if is_xsl && local == "apply-templates" && empty_selection.is_some() {
            assert_eq!(attribute(doc, node, "select").as_deref(), empty_selection);
        } else if !text_only {
            if is_xsl && matches!(local, "comment" | "processing-instruction") {
                let value = content(doc, node, true, empty_selection)
                    .into_iter()
                    .map(|value| {
                        if let Expected::Text(text) = value {
                            text
                        } else {
                            unreachable!()
                        }
                    })
                    .collect();
                result.push(if local == "comment" {
                    Expected::Comment(value)
                } else {
                    Expected::Pi(attribute(doc, node, "name").unwrap(), value)
                });
            } else {
                assert!(
                    !is_xsl || local == "element",
                    "unreviewed constructor {local}"
                );
                let (namespace, local) = if is_xsl {
                    let name = attribute(doc, node, "name").unwrap();
                    assert!(!name.contains(['{', '}']));
                    expanded(doc, node, &name, false)
                } else {
                    (
                        doc.namespace_uri(node).unwrap_or("").to_owned(),
                        local.to_owned(),
                    )
                };
                let mut attributes = Attributes::new();
                if !is_xsl {
                    for attr in doc.cursor_attributes(node) {
                        assert_ne!(doc.namespace_uri(attr), Some(XSL));
                        attributes.insert(
                            (
                                doc.namespace_uri(attr).unwrap_or("").to_owned(),
                                doc.local_name(attr).unwrap().to_owned(),
                            ),
                            doc.node_text(attr).unwrap(),
                        );
                    }
                }
                for attr in doc
                    .child_elements(node)
                    .map(|node| node.as_node().handle())
                    .filter(|&node| {
                        doc.namespace_uri(node) == Some(XSL)
                            && doc.local_name(node) == Some("attribute")
                    })
                {
                    let name = attribute(doc, attr, "name").unwrap();
                    assert!(!name.contains(['{', '}']));
                    if name == "xmlns" {
                        continue;
                    }
                    let value = content(doc, attr, true, empty_selection)
                        .into_iter()
                        .map(|node| {
                            if let Expected::Text(text) = node {
                                text
                            } else {
                                unreachable!()
                            }
                        })
                        .collect();
                    attributes.insert(expanded(doc, attr, &name, true), value);
                }
                result.push(Expected::Element(
                    namespace,
                    local,
                    attributes,
                    content(doc, node, false, empty_selection),
                ));
            }
        }
    }
    result
}

fn same(expected: &Expected, doc: &Document, node: NodeHandle) -> bool {
    let matched = match expected {
        Expected::Text(value) => {
            doc.kind(node).is_character_data() && doc.node_text(node).as_deref() == Some(value)
        }
        Expected::Comment(value) => {
            doc.kind(node) == NodeKind::Comment && doc.node_text(node).as_deref() == Some(value)
        }
        Expected::Pi(name, value) => {
            doc.kind(node) == NodeKind::ProcessingInstruction
                && doc.pi_target(node) == Some(name.as_str())
                // XPath §5.5 excludes target-separating XML whitespace on reparse.
                && doc.node_text(node).as_deref()
                    == Some(value.trim_start_matches([' ', '\r', '\n', '\t']))
        }
        Expected::Element(namespace, name, attributes, children) => {
            let actual: Attributes = doc
                .cursor_attributes(node)
                .map(|node| {
                    (
                        (
                            doc.namespace_uri(node).unwrap_or("").to_owned(),
                            doc.local_name(node).unwrap().to_owned(),
                        ),
                        doc.node_text(node).unwrap(),
                    )
                })
                .collect();
            let mixed = children
                .iter()
                .any(|node| matches!(node, Expected::Text(_)));
            let nodes: Vec<_> = doc
                .cursor_children(node)
                .filter(|&node| {
                    mixed
                        || !doc.kind(node).is_character_data()
                        || !whitespace(&doc.node_text(node).unwrap())
                })
                .collect();
            doc.kind(node) == NodeKind::Element
                && doc.namespace_uri(node).unwrap_or("") == namespace
                && doc.local_name(node) == Some(name.as_str())
                && &actual == attributes
                && nodes.len() == children.len()
                && children
                    .iter()
                    .zip(nodes)
                    .all(|(expected, node)| same(expected, doc, node))
        }
    };
    if !matched && !matches!(expected, Expected::Element(..)) {
        eprintln!(
            "constructor mismatch: expected {expected:?}; actual {:?} {:?}",
            doc.kind(node),
            doc.node_text(node)
        );
    }
    if let Expected::Element(namespace, name, _, children) = expected
        && !matched
    {
        eprintln!(
            "constructor element mismatch: expected {{{namespace}}}{name}, {} children; actual {:?} {:?}, {} children",
            children.len(),
            doc.namespace_uri(node),
            doc.local_name(node),
            doc.cursor_children(node).count()
        );
    }
    matched
}

pub(super) fn matches(sheet: &str, actual: &str) -> bool {
    let sheet = Document::parse(StringEventReader::from_str(sheet)).unwrap();
    let root = sheet.document_element_handle().unwrap().as_node();
    let template = sheet
        .child_elements(root)
        .map(|node| node.as_node().handle())
        .find(|&node| {
            sheet.local_name(node) == Some("template")
                && attribute(&sheet, node, "match").as_deref() == Some("/")
        })
        .unwrap();
    let expected = content(&sheet, template, false, None);
    assert_eq!(expected.len(), 1);
    let Ok(actual) = Document::parse(StringEventReader::from_str(actual)) else {
        return false;
    };
    same(
        &expected[0],
        &actual,
        actual.document_element_handle().unwrap().as_node(),
    )
}

#[test]
fn constructor_oracle_keeps_cdata_groups_and_rejects_lost_content() {
    let sheet = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template match="/"><r>A<![CDATA[ B]]><!-- ignored --> <xsl:comment>keep<bad>drop</bad></xsl:comment><xsl:attribute name="xmlns">ignored</xsl:attribute></r></xsl:template></xsl:stylesheet>"#;
    assert!(matches(sheet, "<r>A B<!--keep--></r>"));
    assert!(!matches(sheet, "<r>A B<!--keepdrop--></r>"));
    assert!(!matches(sheet, "<r>AB<!--keep--></r>"));
}

pub(super) fn included_literal(sheet: &str, source: &str, actual: &str) -> bool {
    let sheet = Document::parse(StringEventReader::from_str(sheet)).unwrap();
    let source = Document::parse(StringEventReader::from_str(source)).unwrap();
    assert!(
        !source
            .root()
            .as_node()
            .descendants()
            .any(|node| node.local_name() == Some("CUSTOMERIDS"))
    );
    let template = sheet
        .root()
        .as_node()
        .descendants()
        .find(|node| {
            node.local_name() == Some("template")
                && attribute(&sheet, node.handle(), "match").as_deref() == Some("/")
        })
        .unwrap()
        .handle();
    let expected = Expected::Element(
        String::new(),
        "root".to_owned(),
        Attributes::new(),
        content(&sheet, template, false, Some("//*/CUSTOMERIDS")),
    );
    let Ok(actual) = Document::parse(StringEventReader::from_str(&format!(
        "<root>{actual}</root>"
    ))) else {
        return false;
    };
    same(
        &expected,
        &actual,
        actual.document_element_handle().unwrap().as_node(),
    )
}

pub(super) fn matches_expected_xml(expected: &str, actual: &str) -> bool {
    fn namespace_uris(doc: &Document, node: NodeHandle) -> BTreeSet<String> {
        doc.cursor_namespaces_in_scope(node)
            .into_iter()
            .filter_map(|namespace| {
                doc.namespace_binding(namespace)
                    .map(|(_, uri)| uri.to_owned())
            })
            .collect()
    }

    fn namespaces(expected: &Document, en: NodeHandle, actual: &Document, an: NodeHandle) -> bool {
        (expected.cursor_children(en).next().is_some()
            || actual.cursor_children(an).next().is_none())
            && namespace_uris(expected, en) == namespace_uris(actual, an)
            && expected
                .cursor_children(en)
                .filter(|&node| expected.kind(node) == NodeKind::Element)
                .zip(
                    actual
                        .cursor_children(an)
                        .filter(|&node| actual.kind(node) == NodeKind::Element),
                )
                .all(|(en, an)| namespaces(expected, en, actual, an))
    }
    fn model(doc: &Document, node: NodeHandle) -> Expected {
        match doc.kind(node) {
            NodeKind::Element => {
                let attributes = doc
                    .cursor_attributes(node)
                    .map(|attr| {
                        (
                            (
                                doc.namespace_uri(attr).unwrap_or("").to_owned(),
                                doc.local_name(attr).unwrap().to_owned(),
                            ),
                            doc.node_text(attr).unwrap(),
                        )
                    })
                    .collect();
                let mut children = Vec::new();
                for child in doc.cursor_children(node) {
                    if doc.kind(child).is_character_data() {
                        text(&mut children, doc.node_text(child).unwrap());
                    } else {
                        children.push(model(doc, child));
                    }
                }
                Expected::Element(
                    doc.namespace_uri(node).unwrap_or("").to_owned(),
                    doc.local_name(node).unwrap().to_owned(),
                    attributes,
                    children,
                )
            }
            NodeKind::Comment => Expected::Comment(doc.node_text(node).unwrap()),
            NodeKind::ProcessingInstruction => Expected::Pi(
                doc.pi_target(node).unwrap().to_owned(),
                doc.node_text(node).unwrap(),
            ),
            other => panic!("unreviewed expected XML node {other:?}"),
        }
    }
    let wrap = |xml| {
        Document::parse(StringEventReader::from_str(&format!(
            "<wrap>{}</wrap>",
            super::without_xml_declaration(xml)
        )))
    };
    let (Ok(expected), Ok(actual)) = (wrap(expected), wrap(actual)) else {
        return false;
    };
    same(
        &model(
            &expected,
            expected.document_element_handle().unwrap().as_node(),
        ),
        &actual,
        actual.document_element_handle().unwrap().as_node(),
    ) && namespaces(
        &expected,
        expected.document_element_handle().unwrap().as_node(),
        &actual,
        actual.document_element_handle().unwrap().as_node(),
    )
}

#[test]
fn expected_xml_ignores_only_element_layout_and_keeps_whitespace_content() {
    assert!(matches_expected_xml(
        "<r><v> </v></r>",
        "<r>\n  <v> </v>\n</r>"
    ));
    assert!(!matches_expected_xml("<r><v> </v></r>", "<r><v/></r>"));
    assert!(!matches_expected_xml("<r><v> </v></r>", "<r><v>  </v></r>"));
    assert!(!matches_expected_xml(
        "<r><v> </v></r>",
        "<r xmlns:extra=\"urn:x\"><v> </v></r>"
    ));
    assert!(!matches_expected_xml("<r><v/></r>", "<r><v> </v></r>"));
}
