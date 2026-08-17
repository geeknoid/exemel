use super::{Document, LegacyNavigator, LegacyNavigatorExt, NodeHandle, NodeKind, whitespace};
use std::fmt::Write as _;
use std::iter;

use exemel::dom::{NavigatorExt as _, NodeRef};
use exemel::stream::adapters::StringEventReader;

fn attribute(doc: &Document, node: NodeHandle, name: &str) -> Option<String> {
    doc.cursor_attributes(node)
        .find(|&node| doc.local_name(node) == Some(name))
        .and_then(|node| doc.node_text(node))
}

fn matches(doc: &Document, node: NodeHandle, pattern: &str) -> bool {
    pattern.split('|').any(|part| match part.trim() {
        "/" => doc.kind(node) == NodeKind::Document,
        "*" => doc.kind(node) == NodeKind::Element,
        "@*" => doc.kind(node) == NodeKind::Attribute,
        "node()" => !matches!(
            doc.kind(node),
            NodeKind::Document | NodeKind::Attribute | NodeKind::Namespace | NodeKind::DocumentType
        ),
        "*/first-name[1]" => {
            doc.local_name(node) == Some("first-name")
                && doc.namespace_uri(node).is_none()
                && doc.cursor_parent(node).is_some_and(|parent| {
                    doc.kind(parent) == NodeKind::Element
                        && doc.cursor_children(parent).find(|&child| {
                            doc.local_name(child) == Some("first-name")
                                && doc.namespace_uri(child).is_none()
                        }) == Some(node)
                })
        }
        name => {
            let (namespace, local) = name
                .strip_prefix("my:")
                .map_or((None, name), |name| (Some("http://my.com"), name));
            doc.kind(node) == NodeKind::Element
                && doc.local_name(node) == Some(local)
                && doc.namespace_uri(node) == namespace
        }
    })
}

fn same_class(doc: &Document, candidate: NodeHandle, target: NodeHandle) -> bool {
    let a = doc.kind(candidate);
    let b = doc.kind(target);
    (a == b || a.is_character_data() && b.is_character_data())
        && match a {
            NodeKind::Element | NodeKind::Attribute => {
                doc.local_name(candidate) == doc.local_name(target)
                    && doc.namespace_uri(candidate) == doc.namespace_uri(target)
            }
            NodeKind::ProcessingInstruction => doc.pi_target(candidate) == doc.pi_target(target),
            _ => true,
        }
}

fn position(doc: &Document, target: NodeHandle, count: Option<&str>, context: NodeHandle) -> usize {
    if matches!(
        doc.kind(target),
        NodeKind::Document | NodeKind::Attribute | NodeKind::Namespace
    ) {
        return 1;
    }
    1 + doc
        .cursor_children(doc.cursor_parent(target).unwrap())
        .take_while(|&node| node != target)
        .filter(|&node| {
            count.map_or_else(
                || same_class(doc, node, context),
                |pattern| matches(doc, node, pattern),
            )
        })
        .count()
}

fn numbers(
    sheet: &Document,
    instruction: NodeHandle,
    doc: &Document,
    context: NodeHandle,
) -> Vec<String> {
    let count = attribute(sheet, instruction, "count");
    let from = attribute(sheet, instruction, "from");
    let counts = |node| {
        count.as_deref().map_or_else(
            || same_class(doc, node, context),
            |pattern| matches(doc, node, pattern),
        )
    };
    let boundary = |node| {
        from.as_deref()
            .is_some_and(|pattern| matches(doc, node, pattern))
    };
    let level = attribute(sheet, instruction, "level").unwrap_or_else(|| "single".to_owned());
    if level == "any" {
        let mut candidates: Vec<_> = doc
            .node(doc.root_handle().as_node())
            .unwrap()
            .descendants_and_self()
            .map(NodeRef::handle)
            .filter(|&node| doc.document_order(node, context).is_le())
            .collect();
        if matches!(doc.kind(context), NodeKind::Attribute | NodeKind::Namespace) {
            candidates.push(context);
        }
        let start = candidates
            .iter()
            .rposition(|&node| node != context && boundary(node))
            .map_or(0, |index| index + 1);
        let count = candidates[start..]
            .iter()
            .filter(|&&node| counts(node))
            .count();
        return if count == 0 {
            Vec::new()
        } else {
            vec![count.to_string()]
        };
    }
    let mut ancestors = Vec::new();
    let mut current = Some(context);
    while let Some(node) = current {
        if boundary(node) && (level == "multiple" || node != context) {
            break;
        }
        if counts(node) {
            ancestors.push(position(doc, node, count.as_deref(), context).to_string());
            if level == "single" {
                break;
            }
        }
        current = doc.cursor_parent(node);
    }
    ancestors.reverse();
    ancestors
}

fn avt(value: &str) -> &str {
    match value {
        "{$grouping-size + 1}" => "3",
        "{concat($grouping-separator, '')}" => ",",
        "{$format}" => "א",
        "{''}" => "",
        "{'一'}" => "一",
        value => {
            assert!(!value.contains('{'));
            value
        }
    }
}

fn format(values: &[String], picture: &str) -> String {
    if values.is_empty() {
        return String::new();
    }
    let alpha = |value: &str| {
        let mut value: u64 = value.parse().unwrap();
        assert!(value > 0);
        let mut letters = Vec::new();
        while value > 0 {
            value -= 1;
            letters.push(char::from(b'A' + u8::try_from(value % 26).unwrap()));
            value /= 26;
        }
        letters.into_iter().rev().collect::<String>()
    };
    match picture {
        "" | "1" | "א" | "一" | "2" | "000010" | "000002" => values.join("."),
        "A" | "a" => {
            let label = values
                .iter()
                .map(|value| alpha(value))
                .collect::<Vec<_>>()
                .join(".");
            if picture == "a" {
                label.to_ascii_lowercase()
            } else {
                label
            }
        }
        ";1" => format!(";{}", values.join(".")),
        "*" => format!("*{}*", values.join(".")),
        "A=" => format!(
            "{}=",
            values
                .iter()
                .map(|value| alpha(value))
                .collect::<Vec<_>>()
                .join(".")
        ),
        "A 1 A 1 A 1 A 1 A" => values
            .iter()
            .enumerate()
            .map(|(index, value)| {
                if index % 2 == 0 {
                    alpha(value)
                } else {
                    value.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
        "A.1" => iter::once(alpha(&values[0]))
            .chain(values[1..].iter().cloned())
            .collect::<Vec<_>>()
            .join("."),
        decimal => {
            assert!(
                decimal.ends_with('1')
                    && decimal[..decimal.len() - 1]
                        .bytes()
                        .all(|byte| byte == b'0'),
                "unreviewed picture {decimal}"
            );
            values
                .iter()
                .map(|value| format!("{value:0>width$}", width = decimal.len()))
                .collect::<Vec<_>>()
                .join(".")
        }
    }
}

fn number(
    sheet: &Document,
    instruction: NodeHandle,
    doc: &Document,
    context: NodeHandle,
) -> String {
    let values = if let Some(value) = attribute(sheet, instruction, "value") {
        let value: f64 = value.trim_matches('\'').parse().unwrap();
        if value < 0.5 {
            return value.to_string();
        }
        vec![format!("{:.0}", value.round())]
    } else {
        numbers(sheet, instruction, doc, context)
    };
    let picture = attribute(sheet, instruction, "format").unwrap_or_else(|| "1".to_owned());
    let result = format(&values, avt(&picture));
    let Some(size) = attribute(sheet, instruction, "grouping-size") else {
        return result;
    };
    let Some(separator) = attribute(sheet, instruction, "grouping-separator") else {
        return result;
    };
    let Ok(size) = avt(&size).parse::<usize>() else {
        return result;
    };
    if size == 0 {
        return result;
    }
    assert!(result.bytes().all(|byte| byte.is_ascii_digit()));
    let separator = avt(&separator);
    result
        .chars()
        .enumerate()
        .fold(String::new(), |mut output, (index, ch)| {
            if index != 0 && (result.len() - index).is_multiple_of(size) {
                output.push_str(separator);
            }
            output.push(ch);
            output
        })
}

fn body(
    sheet: &Document,
    template: NodeHandle,
    source: &Document,
    current: NodeHandle,
    out: &mut String,
) {
    for instruction in sheet.cursor_children(template) {
        if sheet.kind(instruction).is_character_data() {
            let value = sheet.node_text(instruction).unwrap();
            if !value.chars().all(char::is_whitespace) {
                out.push_str(&whitespace::escaped(&value));
            }
            continue;
        }
        if sheet.kind(instruction) != NodeKind::Element {
            continue;
        }
        match sheet.local_name(instruction).unwrap() {
            "text" => out.push_str(&whitespace::escaped(&sheet.string_value(instruction))),
            "x" | "TABLE" | "TR" | "TD" => {
                let name = sheet.local_name(instruction).unwrap();
                assert_eq!(sheet.cursor_attributes(instruction).count(), 0);
                write!(out, "<{name}>").unwrap();
                body(sheet, instruction, source, current, out);
                write!(out, "</{name}>").unwrap();
            }
            "BR" => {
                out.push_str("<BR");
                if let Some(namespace) = sheet
                    .node(instruction)
                    .unwrap()
                    .namespace_for_prefix(Some("my"))
                {
                    assert_eq!(namespace, "http://my.com");
                    out.push_str(" xmlns:my=\"http://my.com\"");
                }
                out.push_str("/>");
            }
            "number" => out.push_str(&number(sheet, instruction, source, current)),
            "variable" => {}
            "value-of" => {
                if attribute(sheet, instruction, "select").as_deref() == Some("text()") {
                    let value = source
                        .cursor_children(current)
                        .find(|&node| source.kind(node).is_character_data())
                        .map_or_else(String::new, |node| source.string_value(node).to_string());
                    out.push_str(&whitespace::escaped(&value));
                    continue;
                }
                assert_eq!(
                    attribute(sheet, instruction, "select").as_deref(),
                    Some("concat(../first-name, ' ', .)")
                );
                let first = source
                    .cursor_children(source.cursor_parent(current).unwrap())
                    .find(|&node| {
                        source.local_name(node) == Some("first-name")
                            && source.namespace_uri(node).is_none()
                    });
                out.push_str(
                    &first.map_or_else(String::new, |node| source.string_value(node).to_string()),
                );
                out.push(' ');
                out.push_str(&source.string_value(current));
            }
            "call-template" => {
                let name = attribute(sheet, instruction, "name").unwrap();
                let template = sheet
                    .node(sheet.root_handle().as_node())
                    .unwrap()
                    .descendants()
                    .find(|node| {
                        node.local_name() == Some("template")
                            && attribute(sheet, node.handle(), "name").as_deref() == Some(&name)
                    })
                    .unwrap()
                    .handle();
                body(sheet, template, source, current, out);
            }
            "for-each" => {
                assert_eq!(
                    attribute(sheet, instruction, "select").as_deref(),
                    Some("//humanoid")
                );
                for node in source
                    .node(source.root_handle().as_node())
                    .unwrap()
                    .descendants()
                    .filter(|node| {
                        node.local_name() == Some("humanoid") && node.namespace_uri().is_none()
                    })
                {
                    body(sheet, instruction, source, node.handle(), out);
                }
            }
            "apply-templates" => {
                let select = attribute(sheet, instruction, "select").unwrap();
                let mode = attribute(sheet, instruction, "mode").unwrap();
                let template = sheet
                    .node(sheet.root_handle().as_node())
                    .unwrap()
                    .descendants()
                    .find(|node| {
                        node.local_name() == Some("template")
                            && attribute(sheet, node.handle(), "mode").as_deref() == Some(&mode)
                    })
                    .unwrap()
                    .handle();
                let mut selected: Vec<_> = source
                    .node(source.root_handle().as_node())
                    .unwrap()
                    .descendants()
                    .filter(|node| match select.as_str() {
                        "//last-name" => matches(source, node.handle(), "last-name"),
                        "//title | //my:title" => matches(source, node.handle(), "title|my:title"),
                        "processing-instruction() | comment() | //book/@style" => {
                            node.parent()
                                .is_some_and(|parent| parent.kind() == NodeKind::Document)
                                && matches!(
                                    node.kind(),
                                    NodeKind::ProcessingInstruction | NodeKind::Comment
                                )
                        }
                        _ => panic!("unreviewed selection {select}"),
                    })
                    .map(NodeRef::handle)
                    .collect();
                if mode == "nodetype-tests" {
                    for book in source
                        .node(source.root_handle().as_node())
                        .unwrap()
                        .descendants()
                        .filter(|node| matches(source, node.handle(), "book"))
                    {
                        selected.extend(source.cursor_attributes(book.handle()).filter(|&node| {
                            source.local_name(node) == Some("style")
                                && source.namespace_uri(node).is_none()
                        }));
                    }
                    selected.sort_by(|&a, &b| source.document_order(a, b));
                }
                for node in selected {
                    body(sheet, template, source, node, out);
                }
            }
            instruction => panic!("unreviewed numbering instruction {instruction}"),
        }
    }
}

/// Direct tree walks replace the implementation's caches and patterns for reviewed fixtures.
pub(super) fn bvt(sheet: &str, source: &str, actual: &str) -> bool {
    let sheet = Document::parse(StringEventReader::from_str(sheet)).unwrap();
    let source = Document::parse(StringEventReader::from_str(source)).unwrap();
    let template = sheet
        .node(sheet.root_handle().as_node())
        .unwrap()
        .descendants()
        .find(|node| {
            node.local_name() == Some("template")
                && attribute(&sheet, node.handle(), "match").as_deref() == Some("/")
        })
        .unwrap()
        .handle();
    let mut expected = String::new();
    body(
        &sheet,
        template,
        &source,
        source.root_handle().as_node(),
        &mut expected,
    );
    let matches = whitespace::exact_xml(actual, &expected);
    if !matches {
        let offset = actual
            .chars()
            .zip(expected.chars())
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| actual.len().min(expected.len()));
        eprintln!(
            "bvt061 differs at {offset}: actual {:?}; expected {:?}",
            actual.chars().skip(offset).take(100).collect::<String>(),
            expected.chars().skip(offset).take(100).collect::<String>()
        );
    }
    matches
}

#[test]
fn projection_checks_alphabetic_rollover_and_significant_newline() {
    let sheet = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template match="/"><TABLE><xsl:for-each select="//humanoid"><TD><xsl:number format="A"/> *
<xsl:value-of select="text()"/></TD></xsl:for-each></TABLE></xsl:template></xsl:stylesheet>"#;
    let source = format!("<r>{}</r>", "<humanoid>x</humanoid>".repeat(27));
    let mut expected = String::from("<TABLE>");
    for letter in 'A'..='Z' {
        write!(expected, "<TD>{letter} *\nx</TD>").unwrap();
    }
    expected.push_str("<TD>AA *\nx</TD></TABLE>");
    assert!(bvt(sheet, &source, &expected));
    assert!(!bvt(sheet, &source, &expected.replace("AA *", "Z *")));
    assert!(!bvt(sheet, &source, &expected.replace("*\n", "*\n\n")));
}

#[test]
fn projection_rejects_wrong_root_position_and_missing_grouping() {
    let sheet = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template match="/"><x><xsl:number/></x><x><xsl:number value="1000" grouping-size="3" grouping-separator=","/></x></xsl:template></xsl:stylesheet>"#;
    assert!(bvt(sheet, "<r/>", "<x>1</x><x>1,000</x>"));
    assert!(!bvt(sheet, "<r/>", "<x>0</x><x>1,000</x>"));
    assert!(!bvt(sheet, "<r/>", "<x>1</x><x>1000</x>"));
}
