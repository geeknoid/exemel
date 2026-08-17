#![expect(
    clippy::format_push_string,
    reason = "bounded fixture oracles keep significant source and result whitespace explicit"
)]

use super::{Document, LegacyNavigator, LegacyNavigatorExt, NodeHandle, NodeKind};
use std::iter;

use exemel::stream::adapters::StringEventReader;

const XSL: &str = "http://www.w3.org/1999/XSL/Transform";
const XML: &str = "http://www.w3.org/XML/1998/namespace";

fn parse(text: &str) -> Document {
    Document::parse(StringEventReader::from_str(text)).unwrap()
}

fn attribute(doc: &Document, node: NodeHandle, namespace: &str, name: &str) -> Option<String> {
    doc.cursor_attributes(node)
        .find(|&attr| {
            doc.local_name(attr) == Some(name) && doc.namespace_uri(attr).unwrap_or("") == namespace
        })
        .map(|attr| doc.node_text(attr).unwrap_or_default())
}

fn space(doc: &Document, node: NodeHandle, inherited: bool) -> bool {
    match attribute(doc, node, XML, "space").as_deref() {
        Some("preserve") => true,
        Some("default") => false,
        _ => inherited,
    }
}

fn child(doc: &Document, node: NodeHandle, name: &str) -> NodeHandle {
    doc.cursor_children(node)
        .find(|&node| doc.kind(node) == NodeKind::Element && doc.local_name(node) == Some(name))
        .unwrap()
}

fn whitespace(text: &str) -> bool {
    text.bytes()
        .all(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r'))
}

pub(super) fn scalar_fragment(actual: &str) -> Option<String> {
    let doc = Document::parse(StringEventReader::from_str(&format!(
        "<wrap>{actual}</wrap>"
    )))
    .ok()?;
    let root = doc.document_element_handle()?.as_node();
    doc.cursor_children(root)
        .all(|node| doc.kind(node).is_character_data())
        .then(|| doc.string_value(root).to_string())
}

pub(super) fn built_in(source: &str, actual: &str) -> bool {
    let source = parse(source);
    scalar_fragment(super::without_xml_declaration(actual)).as_deref()
        == Some(
            source
                .string_value(source.document_element_handle().unwrap().as_node())
                .as_ref(),
        )
}

pub(super) fn copied_root(source: &str, actual: &str) -> bool {
    let source = super::parse_independent(source).unwrap();
    let Ok(actual) = super::parse_independent(actual) else {
        return false;
    };
    actual.root().children().count() == 1
        && super::same_infoset(source.root_element(), actual.root_element())
}

pub(super) fn copied_document(source: &str, actual: &str) -> bool {
    let source = super::parse_independent(source).unwrap();
    let Ok(actual) = super::parse_independent(actual) else {
        return false;
    };
    super::same_infoset(source.root(), actual.root())
}

pub(super) fn copied_root_reference(source: &str, reference: &str) -> String {
    let source_document = super::parse_independent(source).unwrap();
    let root = source_document.root_element();
    assert_eq!(root.tag_name().name(), "xslTutorial");
    let prefix = "<wrap>";
    let body = super::without_xml_declaration(reference);
    let wrapped = format!("{prefix}{body}</wrap>");
    let reference_document = super::parse_independent(&wrapped).unwrap();
    let mut copies = reference_document
        .descendants()
        .filter(|node| node.has_tag_name("xslTutorial"));
    let range = copies.next().unwrap().range();
    assert!(
        copies.next().is_none(),
        "exactly one copied root is expected"
    );
    let mut result = body.to_owned();
    result.replace_range(
        range.start - prefix.len()..range.end - prefix.len(),
        &source[root.range()],
    );
    result
}

#[test]
fn copied_root_preserves_all_whitespace_and_omits_outside_instructions() {
    let source = "<?source?>\n<r> <v> </v> </r>\n";
    assert!(copied_root(source, "<r> <v> </v> </r>"));
    assert!(!copied_root(source, "<r><v> </v> </r>"));
    assert!(!copied_root(source, "<r> <v/> </r>"));
    assert!(!copied_root(source, "<?extra?><r> <v> </v> </r>"));
    assert!(copied_document(
        "<!--source--><r> <v> </v> </r>",
        "<!--source--><r> <v> </v> </r>"
    ));
    assert!(!copied_document(
        "<!--source--><r> <v> </v> </r>",
        "<r> <v> </v> </r>"
    ));
}

#[test]
fn copied_reference_restores_source_whitespace_without_changing_other_content() {
    let source = "<xslTutorial> <HR> </HR></xslTutorial>";
    let corrected = copied_root_reference(
        source,
        "<before/><xslTutorial>\n<HR>\n</HR>\n</xslTutorial><after>kept</after>",
    );
    assert!(exact_xml(
        &corrected,
        "<before/><xslTutorial> <HR> </HR></xslTutorial><after>kept</after>"
    ));
    assert!(!exact_xml(
        &corrected,
        "<before/><xslTutorial> <HR/></xslTutorial><after>kept</after>"
    ));
}

pub(super) fn named_elements(source: &str, actual: &str) -> bool {
    fn visit(doc: &Document, node: NodeHandle, output: &mut String) {
        for node in doc.cursor_children(node) {
            if doc.kind(node).is_character_data() {
                output.push_str(&doc.node_text(node).unwrap());
            } else if doc.kind(node) == NodeKind::Element {
                assert_eq!(doc.namespace_uri(node).unwrap_or(""), "");
                output.push_str(doc.local_name(node).unwrap());
                visit(doc, node, output);
            }
        }
    }
    let doc = parse(source);
    let root = doc.document_element_handle().unwrap().as_node();
    assert_eq!(doc.local_name(root), Some("xslTutorial"));
    let mut expected = String::new();
    visit(&doc, root, &mut expected);
    scalar_fragment(super::without_xml_declaration(actual)).as_deref() == Some(expected.as_str())
}

pub(super) fn escape_characters(source: &str, actual: &str) -> bool {
    let doc = parse(source);
    let root = doc.document_element_handle().unwrap().as_node();
    assert_eq!(doc.local_name(root), Some("EscapeChars"));
    assert!(
        doc.child_elements(root)
            .all(|node| doc.local_name(node.as_node().handle()) == Some("char"))
    );
    actual == doc.string_value(root)
}

pub(super) fn escaped(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\r', "&#13;")
}

pub(super) fn exact_xml(actual: &str, expected: &str) -> bool {
    let actual = format!("<wrap>{}</wrap>", super::without_xml_declaration(actual));
    let expected = format!("<wrap>{expected}</wrap>");
    let (Ok(actual), Ok(expected)) = (
        super::parse_independent(&actual),
        super::parse_independent(&expected),
    ) else {
        return false;
    };
    super::same_infoset(actual.root(), expected.root())
}

pub(super) fn literal_line_endings(sheet: &str, actual: &str) -> bool {
    let doc = parse(sheet);
    let template = child(
        &doc,
        doc.document_element_handle().unwrap().as_node(),
        "template",
    );
    let mut expected = String::new();
    for node in doc
        .child_elements(template)
        .map(|node| node.as_node().handle())
    {
        assert_eq!(doc.namespace_uri(node).unwrap_or(""), "");
        let name = doc.local_name(node).unwrap();
        let content = child(&doc, node, "text");
        assert_eq!(doc.namespace_uri(content), Some(XSL));
        expected.push_str(&format!(
            "<{name}>{}</{name}>",
            escaped(&doc.string_value(content))
        ));
    }
    exact_xml(actual, &expected)
}

pub(super) fn text_children(source: &str, actual: &str) -> bool {
    let doc = parse(source);
    let root = doc.document_element_handle().unwrap().as_node();
    assert_eq!(doc.local_name(root), Some("test"));
    let mut expected = String::from("<test>&#13;\n");
    for node in doc.child_elements(root).map(|node| node.as_node().handle()) {
        assert_eq!(doc.local_name(node), Some("case"));
        expected.push_str(&format!(
            "<ws><case>{}</case></ws>",
            escaped(&doc.string_value(node))
        ));
    }
    expected.push_str("\t </test>");
    exact_xml(actual, &expected)
}

pub(super) fn variable_text_nodes(source: &str, actual: &str) -> bool {
    let doc = parse(source);
    let root = doc.document_element_handle().unwrap().as_node();
    let mut first = None;
    let mut text = String::new();
    for aaa in doc.child_elements(root).map(|node| node.as_node().handle()) {
        assert_eq!(doc.local_name(aaa), Some("AAA"));
        for ccc in doc
            .child_elements(aaa)
            .map(|node| node.as_node().handle())
            .filter(|&node| doc.local_name(node) == Some("CCC"))
        {
            for node in doc.cursor_children(ccc) {
                if doc.kind(node).is_character_data() {
                    text.push_str(&doc.node_text(node).unwrap());
                    text.push(' ');
                } else if doc.local_name(node) == Some("DDD") && first.is_none() {
                    first = Some(doc.string_value(node).to_string());
                }
            }
        }
    }
    exact_xml(
        actual,
        &format!(
            "<P>//AAA/CCC/DDD : {}</P><P>//AAA/CCC/text() : {}</P>",
            escaped(first.as_deref().unwrap()),
            escaped(&text)
        ),
    )
}

pub(super) fn computed_wrapper(id: &str, source: &str, actual: &str) -> bool {
    let doc = parse(source);
    let root = doc.document_element_handle().unwrap().as_node();
    let (text, namespace) = if id == "Elements_Element_ElementWithNSFromNameFn" {
        let mut text = String::new();
        for node in doc.cursor_children(root) {
            if doc.kind(node).is_character_data() {
                text.push_str(&doc.node_text(node).unwrap());
            } else {
                assert_eq!(doc.local_name(node), Some("AAA"));
                assert_eq!(doc.namespace_uri(node), Some("ns1"));
            }
        }
        (text, r#" xmlns:p1="ns1""#)
    } else {
        let node = child(&doc, root, "Item1");
        assert_eq!(doc.namespace_uri(node), Some("ns1"));
        (doc.string_value(root).to_string(), "")
    };
    exact_xml(
        actual,
        &format!("<root{namespace}>{}</root>", escaped(&text)),
    )
}

pub(super) fn literal_attribute(sheet: &str, actual: &str) -> bool {
    let sheet = parse(sheet);
    let actual = parse(super::without_xml_declaration(actual));
    let template = child(
        &sheet,
        sheet.document_element_handle().unwrap().as_node(),
        "template",
    );
    let mut definition = sheet
        .child_elements(template)
        .next()
        .unwrap()
        .as_node()
        .handle();
    let mut result = actual.document_element_handle().unwrap().as_node();
    if sheet.local_name(definition) == Some("html") {
        if actual.local_name(result) != Some("html") || actual.child_elements(result).count() != 1 {
            return false;
        }
        definition = child(&sheet, definition, "root");
        result = child(&actual, result, "root");
    }
    assert_eq!(sheet.local_name(definition), Some("root"));
    let instruction = child(&sheet, definition, "attribute");
    assert!(sheet.child_elements(instruction).next().is_none());
    let name = attribute(&sheet, instruction, "", "name").unwrap();
    let namespace = attribute(&sheet, instruction, "", "namespace").unwrap();
    let value = sheet.string_value(instruction);
    let attributes: Vec<_> = actual.cursor_attributes(result).collect();
    actual.local_name(result) == Some("root")
        && actual.namespace_uri(result).unwrap_or("").is_empty()
        && actual.cursor_children(result).next().is_none()
        && attributes.len() == 1
        && actual.local_name(attributes[0]) == name.rsplit(':').next()
        && actual.namespace_uri(attributes[0]) == Some(namespace.as_str())
        && actual.node_text(attributes[0]).as_deref() == Some(value.as_ref())
}

pub(super) fn dynamic_attributes(source: &str, actual: &str) -> bool {
    let doc = parse(source);
    let root = doc.document_element_handle().unwrap().as_node();
    let a = doc.string_value(child(&doc, root, "a"));
    let b = doc.string_value(child(&doc, root, "b"));
    let c = child(&doc, root, "c");
    let local = attribute(&doc, c, "", "c2").unwrap();
    assert_eq!(a, "xmlns");
    assert_eq!(b, "bbb");
    assert_eq!(local, "c2");
    let namespace = format!("{a}::{{{b}{}}}", doc.string_value(c));
    let expected = format!(
        r#"<a xmlns:n0="{a}" n0:a="" xmlns:n1="{b}" n1:{b}="{{.//b}}"><{a} xmlns="{a}" xmlns:n2="{namespace}" n2:{local}="{{.//c}}"/></a>"#
    );
    // XML indent="yes" may add separators between these element-only children.
    super::output_equal(actual, &expected)
}

/// These three templates apply built-in rules to the children of `test`, not its template.
pub(super) fn text_case(id: &str, sheet: &str, source: &str, actual: &str) -> bool {
    let sheet = parse(sheet);
    let source = parse(source);
    let root = sheet.document_element_handle().unwrap().as_node();
    let template = child(&sheet, root, "template");
    let preserve = id == "Text__78275";
    assert_eq!(
        attribute(&sheet, template, XML, "space").as_deref(),
        Some(if preserve { "preserve" } else { "default" })
    );
    let mut expected = String::new();
    for node in sheet.cursor_children(template) {
        if sheet.kind(node).is_character_data() {
            if preserve {
                expected.push_str(&sheet.node_text(node).unwrap());
            }
        } else if sheet.kind(node) == NodeKind::Element {
            assert_eq!(sheet.local_name(node), Some("for-each"));
            assert_eq!(
                attribute(&sheet, node, "", "select").as_deref(),
                Some("test")
            );
            for instruction in sheet.cursor_children(node) {
                if sheet.kind(instruction).is_character_data() {
                    if preserve {
                        expected.push_str(&sheet.node_text(instruction).unwrap());
                    }
                } else if sheet.kind(instruction) == NodeKind::Element {
                    assert_eq!(sheet.local_name(instruction), Some("apply-templates"));
                    assert!(attribute(&sheet, instruction, "", "select").is_none());
                    expected.push_str(
                        &source.string_value(source.document_element_handle().unwrap().as_node()),
                    );
                }
            }
        }
    }
    scalar_fragment(actual).as_deref() == Some(expected.as_str())
}

/// Project XPath text-node groups independently of the stylesheet evaluator.
fn source_text(
    doc: &Document,
    node: NodeHandle,
    preserve: bool,
    stripped: &[&str],
    first_only: bool,
) -> String {
    let preserve = space(doc, node, preserve);
    let keep_whitespace = preserve || !stripped.contains(&doc.local_name(node).unwrap_or(""));
    let mut result = String::new();
    let mut pending = String::new();
    for child in doc.cursor_children(node).chain(iter::once(node)) {
        if child != node && doc.kind(child).is_character_data() {
            pending.push_str(&doc.node_text(child).unwrap());
            continue;
        }
        if !pending.is_empty() && (keep_whitespace || !whitespace(&pending)) {
            result.push_str(&pending);
            if first_only {
                return result;
            }
        }
        pending.clear();
        if child != node && !first_only && doc.kind(child) == NodeKind::Element {
            result.push_str(&source_text(doc, child, preserve, stripped, false));
        }
    }
    result
}

fn variable_text(sheet: &Document, node: NodeHandle, preserve: bool, selected: &str) -> String {
    let preserve = space(sheet, node, preserve);
    let mut result = String::new();
    for node in sheet.cursor_children(node) {
        match sheet.kind(node) {
            NodeKind::Text | NodeKind::CData => {
                let text = sheet.node_text(node).unwrap();
                if preserve || !whitespace(&text) {
                    result.push_str(&text);
                }
            }
            NodeKind::Element if sheet.namespace_uri(node) == Some(XSL) => {
                assert_eq!(sheet.local_name(node), Some("value-of"));
                assert_eq!(
                    attribute(sheet, node, "", "select").as_deref(),
                    Some("html/div/p/u")
                );
                result.push_str(selected);
            }
            NodeKind::Element => result.push_str(&variable_text(sheet, node, preserve, selected)),
            _ => {}
        }
    }
    result
}

/// §3.4 source stripping is separate from preservation in constructed variable content.
pub(super) fn scalar_fields(sheet: &str, source: &str, actual: &str) -> bool {
    let sheet = parse(sheet);
    let source = parse(source);
    let sheet_root = sheet.document_element_handle().unwrap().as_node();
    let strip = child(&sheet, sheet_root, "strip-space");
    let strip_names = attribute(&sheet, strip, "", "elements").unwrap();
    assert_eq!(strip_names, "strip nums treebuilder u p span table tr");
    let stripped: Vec<_> = strip_names.split_ascii_whitespace().collect();
    let root = source.document_element_handle().unwrap().as_node();
    let div = child(&source, root, "div");
    let p = child(&source, div, "p");
    let u = child(&source, p, "u");
    let root_space = space(&source, root, false);
    let div_space = space(&source, div, root_space);
    let p_space = space(&source, p, div_space);
    let variable = child(&sheet, sheet_root, "variable");
    let selected = source_text(&source, u, p_space, &stripped, false);
    let first_node_value = |kind| {
        source
            .cursor_children(source.root_handle().as_node())
            .find(|&node| source.kind(node) == kind)
            .map_or_else(String::new, |node| {
                source.node_text(node).unwrap_or_default()
            })
    };
    let expected = [
        ("docfrag", variable_text(&sheet, variable, false, &selected)),
        (
            "document",
            source_text(&source, root, false, &stripped, false),
        ),
        ("comment", first_node_value(NodeKind::Comment)),
        ("pi", first_node_value(NodeKind::ProcessingInstruction)),
        (
            "attribute",
            attribute(&source, div, XML, "space").unwrap_or_default(),
        ),
        (
            "cdata",
            source_text(
                &source,
                child(&source, div, "span"),
                div_space,
                &stripped,
                true,
            ),
        ),
        (
            "pcdata-notws",
            source_text(
                &source,
                child(&source, root, "h1"),
                root_space,
                &stripped,
                true,
            ),
        ),
        (
            "pcdata-stripws",
            source_text(&source, p, div_space, &stripped, true),
        ),
        (
            "pcdata-preservews",
            source_text(&source, div, root_space, &stripped, true),
        ),
    ];
    let Ok(result) = Document::parse(StringEventReader::from_str(&format!(
        "<wrap>{actual}</wrap>"
    ))) else {
        return false;
    };
    let root = result.document_element_handle().unwrap().as_node();
    let nodes: Vec<_> = result.cursor_children(root).collect();
    nodes.len() == expected.len()
        && nodes
            .into_iter()
            .zip(expected)
            .all(|(node, (name, value))| {
                result.kind(node) == NodeKind::Element
                    && result.local_name(node) == Some(name)
                    && result.namespace_uri(node).unwrap_or("").is_empty()
                    && result.cursor_attributes(node).next().is_none()
                    && result
                        .cursor_children(node)
                        .all(|child| result.kind(child).is_character_data())
                    && result.string_value(node) == value
            })
}

#[test]
fn scalar_comparison_preserves_boundary_whitespace_and_rejects_markup() {
    assert_eq!(scalar_fragment(" \n&#13;\t"), Some(" \n\r\t".into()));
    assert_ne!(scalar_fragment(" a "), scalar_fragment("a"));
    assert_eq!(scalar_fragment("<a/>"), None);
    let doc = parse("<a> <![CDATA[x]]><!--break--> <b xml:space='preserve'> </b></a>");
    let root = doc.document_element_handle().unwrap().as_node();
    assert_eq!(source_text(&doc, root, false, &["a", "b"], false), " x ");
    assert_eq!(source_text(&doc, root, false, &["a", "b"], true), " x");
}
