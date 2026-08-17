#![expect(
    clippy::format_push_string,
    reason = "bounded fixture oracles keep the independently expected HTML structure explicit"
)]

use super::{Document, LegacyNavigator, LegacyNavigatorExt, NodeHandle, NodeKind};
use exemel::stream::adapters::StringEventReader;
use std::collections::BTreeMap;

const XSL: &str = "http://www.w3.org/1999/XSL/Transform";
const META: &str = r#"<META http-equiv="Content-Type" content="text/html; charset=utf-8">"#;

fn attribute(doc: &Document, node: NodeHandle, name: &str) -> String {
    optional_attribute(doc, node, name).unwrap()
}

fn optional_attribute(doc: &Document, node: NodeHandle, name: &str) -> Option<String> {
    doc.cursor_attributes(node)
        .find(|&node| doc.local_name(node) == Some(name))
        .and_then(|node| doc.node_text(node))
}

fn quoted(value: &str, uri: bool) -> String {
    let value = if uri {
        value
            .as_bytes()
            .iter()
            .map(|&byte| {
                if byte >= 128 || byte == b'"' {
                    format!("%{byte:02X}")
                } else {
                    char::from(byte).to_string()
                }
            })
            .collect::<String>()
    } else {
        value.to_owned()
    };
    value
        .replace('&', "&amp;")
        .replace("&amp;{", "&{")
        .replace('"', "&quot;")
}

fn xml_quoted(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('"', "&quot;")
}

fn uri_attribute(element: &str, attribute: &str) -> bool {
    matches!(
        (element, attribute),
        ("area" | "link" | "a" | "base", "href")
            | ("script" | "input" | "img" | "frame" | "iframe", "src")
            | ("img" | "frame" | "iframe", "longdesc")
            | ("input" | "img" | "object", "usemap")
            | ("object", "classid" | "codebase" | "data")
            | ("q" | "blockquote" | "ins" | "del", "cite")
            | ("form", "action")
            | ("head", "profile")
    )
}

fn meta(doc: &Document, stylesheet: bool) -> String {
    if !stylesheet {
        return META.to_owned();
    }
    let root = doc.document_element_handle().unwrap().as_node();
    let output = doc.cursor_children(root).find(|&node| {
        doc.namespace_uri(node) == Some(XSL) && doc.local_name(node) == Some("output")
    });
    let media = output
        .and_then(|node| optional_attribute(doc, node, "media-type"))
        .unwrap_or_else(|| "text/html".to_owned());
    let encoding = output
        .and_then(|node| optional_attribute(doc, node, "encoding"))
        .unwrap_or_else(|| "utf-8".to_owned());
    format!(
        "<META http-equiv=\"Content-Type\" content=\"{}\">",
        quoted(&format!("{media}; charset={encoding}"), false)
    )
}

fn void(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "basefont"
            | "br"
            | "col"
            | "frame"
            | "hr"
            | "img"
            | "input"
            | "isindex"
            | "link"
            | "meta"
            | "param"
    )
}

fn serialize(
    doc: &Document,
    node: NodeHandle,
    selected_uri_attribute: Option<&str>,
    raw: bool,
    stylesheet: bool,
    output: &mut String,
) {
    if stylesheet
        && matches!(
            doc.kind(node),
            NodeKind::Comment | NodeKind::ProcessingInstruction
        )
    {
        return;
    }
    if stylesheet && doc.namespace_uri(node) == Some(XSL) {
        match doc.local_name(node).unwrap() {
            "text" => {
                output.push_str(
                    &doc.string_value(node)
                        .replace('&', "&amp;")
                        .replace('<', "&lt;")
                        .replace('>', "&gt;"),
                );
                return;
            }
            "attribute" => return,
            instruction => panic!("unreviewed nested literal HTML instruction {instruction}"),
        }
    }
    if doc.kind(node).is_character_data() {
        let value = doc.node_text(node).unwrap();
        if stylesheet && value.chars().all(char::is_whitespace) {
            return;
        }
        if raw {
            output.push_str(&value);
        } else {
            output.push_str(
                &value
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;"),
            );
        }
        return;
    }
    assert_eq!(doc.kind(node), NodeKind::Element);
    let html = doc.namespace_uri(node).unwrap_or("").is_empty();
    if !html {
        assert!(
            doc.child_elements(node).next().is_none(),
            "unreviewed nested namespace"
        );
    }
    let name = doc.display_name(node).unwrap();
    let lower = doc.local_name(node).unwrap().to_ascii_lowercase();
    output.push_str(&format!("<{name}"));
    let mut bindings = BTreeMap::new();
    if let Some(uri) = doc.namespace_uri(node) {
        bindings.insert(
            name.split_once(':')
                .map_or("", |(prefix, _)| prefix)
                .to_owned(),
            uri,
        );
    }
    for attr in doc.cursor_attributes(node) {
        if let Some(uri) = doc.namespace_uri(attr) {
            let name = doc.display_name(attr).unwrap();
            let prefix = name.split_once(':').unwrap().0.to_owned();
            if prefix != "xml" {
                bindings.insert(prefix, uri);
            }
        }
    }
    for (prefix, uri) in bindings {
        output.push_str(&format!(
            " xmlns{}=\"{}\"",
            if prefix.is_empty() {
                String::new()
            } else {
                format!(":{prefix}")
            },
            xml_quoted(uri)
        ));
    }
    let mut attributes: Vec<_> = doc
        .cursor_attributes(node)
        .map(|attr| {
            let mut value = doc.node_text(attr).unwrap();
            if stylesheet {
                let unescaped = value.replace("{{", "").replace("}}", "");
                assert!(!unescaped.contains(['{', '}']), "unreviewed literal AVT");
                value = value.replace("{{", "{").replace("}}", "}");
            }
            (
                doc.display_name(attr).unwrap(),
                value,
                doc.namespace_uri(attr).is_none(),
            )
        })
        .collect();
    if stylesheet {
        for attr in doc.child_elements(node).map(|node| node.as_node().handle()) {
            if doc.namespace_uri(attr) != Some(XSL) || doc.local_name(attr) != Some("attribute") {
                continue;
            }
            assert_eq!(doc.local_name(node), Some("BODY"));
            assert_eq!(attribute(doc, attr, "name"), "bgcolor");
            let mut value = String::new();
            for child in doc.cursor_children(attr) {
                if doc.kind(child).is_character_data() {
                    let text = doc.node_text(child).unwrap();
                    if !text.chars().all(char::is_whitespace) {
                        value.push_str(&text);
                    }
                } else {
                    assert_eq!(doc.namespace_uri(child), Some(XSL));
                    assert_eq!(doc.local_name(child), Some("value-of"));
                    let select = attribute(doc, child, "select");
                    let literal = select
                        .strip_prefix('\'')
                        .unwrap()
                        .strip_suffix('\'')
                        .unwrap();
                    assert!(!literal.contains('\''));
                    value.push_str(literal);
                }
            }
            attributes.push(("bgcolor".to_owned(), value, true));
        }
    }
    for (name, value, unqualified) in attributes {
        output.push(' ');
        output.push_str(&name);
        let boolean = [
            ("checked", "input"),
            ("compact", "dir dl menu ol ul"),
            ("declare", "object"),
            ("defer", "script"),
            ("disabled", "button input optgroup option select textarea"),
            ("ismap", "img input"),
            ("multiple", "select"),
            ("nohref", "area"),
            ("noresize", "frame"),
            ("noshade", "hr"),
            ("nowrap", "td th"),
            ("readonly", "input textarea"),
            ("selected", "option"),
        ]
        .iter()
        .any(|(attribute, elements)| {
            name.eq_ignore_ascii_case(attribute)
                && elements
                    .split_ascii_whitespace()
                    .any(|element| element == lower)
        });
        if !(html && unqualified && boolean && value.eq_ignore_ascii_case(&name)) {
            output.push_str(&format!(
                "=\"{}\"",
                if html {
                    quoted(
                        &value,
                        unqualified
                            && (selected_uri_attribute
                                .is_some_and(|uri| name.eq_ignore_ascii_case(uri))
                                || uri_attribute(&lower, &name.to_ascii_lowercase())),
                    )
                } else {
                    xml_quoted(&value)
                }
            ));
        }
    }
    output.push('>');
    if html && lower == "head" {
        output.push_str(&meta(doc, stylesheet));
    }
    for child in doc.cursor_children(node) {
        serialize(
            doc,
            child,
            selected_uri_attribute,
            html && matches!(lower.as_str(), "script" | "style"),
            stylesheet,
            output,
        );
    }
    if !html || !void(&lower) {
        output.push_str(&format!("</{name}>"));
    }
}

/// Read the fixture's literal nodes rather than its lossy reference rendering.
/// Only the asserted copy-of / scalar-attribute template shapes are supported.
pub(super) fn matches(id: &str, sheet: &str, source: &str, actual: &str) -> bool {
    let sheet = Document::parse(StringEventReader::from_str(sheet)).unwrap();
    let source = Document::parse(StringEventReader::from_str(source)).unwrap();
    let sheet_root = sheet.document_element_handle().unwrap().as_node();
    let templates: Vec<_> = sheet
        .child_elements(sheet_root)
        .map(|node| node.as_node().handle())
        .filter(|&node| sheet.local_name(node) == Some("template"))
        .collect();
    assert_eq!(attribute(&sheet, templates[0], "match"), "/");
    let uri_attribute = match id {
        "Output__84452" => Some("src"),
        "Output__84453" => Some("longdesc"),
        "Output__84454" => Some("usemap"),
        "Output__84455" => Some("classid"),
        "Output__84456" => Some("codebase"),
        "Output__84457" => Some("data"),
        "Output__84458" => Some("cite"),
        "Output__84459" => Some("action"),
        "Output__84460" => Some("profile"),
        _ => None,
    };
    let root = source.document_element_handle().unwrap().as_node();
    let mut expected = String::new();
    if matches!(id, "output_output40" | "BVTs_bvt067") {
        let output = sheet
            .child_elements(sheet_root)
            .find(|node| sheet.local_name(node.as_node().handle()) == Some("output"))
            .unwrap()
            .as_node()
            .handle();
        expected.push_str(&format!(
            "<!DOCTYPE html PUBLIC \"{}\"{}>",
            attribute(&sheet, output, "doctype-public"),
            optional_attribute(&sheet, output, "doctype-system")
                .map_or_else(String::new, |system| format!(" \"{system}\"")),
        ));
    }
    for node in sheet.cursor_children(templates[0]) {
        if sheet.kind(node).is_character_data() {
            let value = sheet.node_text(node).unwrap();
            if !value.chars().all(char::is_whitespace) {
                expected.push_str(&value);
            }
        } else if sheet.kind(node) == NodeKind::Element && sheet.namespace_uri(node) != Some(XSL) {
            serialize(&sheet, node, None, false, true, &mut expected);
        } else if sheet.kind(node) == NodeKind::Element {
            match sheet.local_name(node).unwrap() {
                "text" => expected.push_str(&sheet.string_value(node)),
                "copy-of" => {
                    assert_eq!(
                        attribute(&sheet, node, "select"),
                        format!("/{}", source.local_name(root).unwrap())
                    );
                    serialize(&source, root, uri_attribute, false, false, &mut expected);
                }
                "apply-templates" => {
                    assert_eq!(templates.len(), 2);
                    let selection = attribute(&sheet, node, "select");
                    assert_eq!(attribute(&sheet, templates[1], "match"), selection);
                    let element = selection.strip_prefix("//").unwrap();
                    let literal = sheet
                        .child_elements(templates[1])
                        .next()
                        .unwrap()
                        .as_node()
                        .handle();
                    assert_eq!(sheet.local_name(literal), Some(element));
                    let attr = sheet
                        .child_elements(literal)
                        .next()
                        .unwrap()
                        .as_node()
                        .handle();
                    assert_eq!(sheet.local_name(attr), Some("attribute"));
                    let name = attribute(&sheet, attr, "name");
                    let value_of = sheet
                        .child_elements(attr)
                        .next()
                        .unwrap()
                        .as_node()
                        .handle();
                    assert_eq!(sheet.local_name(value_of), Some("value-of"));
                    assert_eq!(attribute(&sheet, value_of, "select"), ".");
                    for child in source
                        .child_elements(root)
                        .map(|node| node.as_node().handle())
                    {
                        assert!(source.child_elements(child).next().is_none());
                        if source.local_name(child) != Some(element) {
                            continue;
                        }
                        let value = quoted(&source.string_value(child), uri_attribute.is_some());
                        expected.push_str(&format!("<{element} {name}=\"{value}\">"));
                        if element.eq_ignore_ascii_case("head") {
                            expected.push_str(META);
                        }
                        if !void(&element.to_ascii_lowercase()) {
                            expected.push_str(&format!("</{element}>"));
                        }
                    }
                }
                instruction => panic!("unreviewed literal HTML instruction: {instruction}"),
            }
        }
    }
    if actual != expected {
        let index = actual
            .chars()
            .zip(expected.chars())
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| actual.chars().count().min(expected.chars().count()));
        eprintln!(
            "{id}: literal output differs at {index}: actual {:?}, expected {:?}",
            actual.chars().skip(index).take(120).collect::<String>(),
            expected.chars().skip(index).take(120).collect::<String>()
        );
    }
    actual == expected
}

#[test]
fn uri_bytes_and_literal_text_are_not_replaced_or_trimmed() {
    assert_eq!(quoted(" 日é ", true), " %E6%97%A5%C3%A9 ");
    assert_eq!(quoted(" 日é ", false), " 日é ");
    let doc = Document::parse(StringEventReader::from_str("<SCRIPT> x &lt; 日 </SCRIPT>")).unwrap();
    let mut output = String::new();
    serialize(
        &doc,
        doc.document_element_handle().unwrap().as_node(),
        None,
        false,
        false,
        &mut output,
    );
    assert_eq!(output, "<SCRIPT> x < 日 </SCRIPT>");
}

#[test]
fn projection_preserves_namespaces_duplicate_case_attributes_and_computed_values() {
    let sheet = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:foo="urn:x"><xsl:output method="html" encoding="iso-8859-1" doctype-public="public" doctype-system="system"/><xsl:template match="/"><foo:AREA href="&amp;{{x}}"/><INPUT Checked="CHECKED" checked="checked"/><BODY><xsl:attribute name="bgcolor">&amp;<xsl:value-of select="'{x}'"/></xsl:attribute></BODY><HEAD/></xsl:template></xsl:stylesheet>"#;
    let expected = r#"<!DOCTYPE html PUBLIC "public" "system"><foo:AREA xmlns:foo="urn:x" href="&amp;{x}"></foo:AREA><INPUT Checked checked><BODY bgcolor="&{x}"></BODY><HEAD><META http-equiv="Content-Type" content="text/html; charset=iso-8859-1"></HEAD>"#;
    assert!(matches("BVTs_bvt067", sheet, "<r/>", expected));
    for wrong in [
        expected.replace("urn:x", "urn:wrong"),
        expected.replace(" Checked", ""),
        expected.replace("&{x}", "&{changed}"),
        expected.replace("charset=iso-8859-1", "charset=utf-8"),
    ] {
        assert!(!matches("BVTs_bvt067", sheet, "<r/>", &wrong));
    }
}
