#![expect(
    clippy::format_push_string,
    reason = "bounded fixture oracles keep the independently expected XML structure explicit"
)]

use super::{Document, LegacyNavigator, LegacyNavigatorExt, NodeHandle, NodeKind, whitespace};
use std::collections::BTreeMap;
use std::collections::BTreeSet;

use exemel::dom::{NavigatorExt as _, NodeRef};
use exemel::stream::adapters::StringEventReader;

fn parsed(xml: &str) -> Document {
    Document::parse(StringEventReader::from_str(xml)).unwrap()
}

fn attr(doc: &Document, node: NodeHandle, name: &str) -> String {
    doc.cursor_attributes(node)
        .find(|&node| doc.local_name(node) == Some(name))
        .and_then(|node| doc.node_text(node))
        .unwrap()
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\r', "&#13;")
}

fn named(doc: &Document, name: &str) -> Vec<NodeHandle> {
    doc.node(doc.root_handle().as_node())
        .unwrap()
        .descendants()
        .filter(|node| node.local_name() == Some(name) && node.namespace_uri().is_none())
        .map(NodeRef::handle)
        .collect()
}

pub(super) fn last_text_output(sheet: &str, source: &str, actual: &str) -> bool {
    let sheet = parsed(sheet);
    let source = parsed(source);
    let output = sheet
        .node(sheet.root_handle().as_node())
        .unwrap()
        .descendants()
        .filter(|node| node.local_name() == Some("output"))
        .last()
        .unwrap()
        .handle();
    assert_eq!(attr(&sheet, output, "method"), "text");
    let template = sheet
        .node(sheet.root_handle().as_node())
        .unwrap()
        .descendants()
        .find(|node| {
            node.local_name() == Some("template") && attr(&sheet, node.handle(), "match") == "AAA"
        })
        .unwrap()
        .handle();
    let root = source.document_element_handle().unwrap().as_node();
    let mut expected = String::new();
    for node in source.cursor_children(root) {
        if source.local_name(node) == Some("AAA") {
            for instruction in sheet.cursor_children(template) {
                if sheet.kind(instruction).is_character_data() {
                    let value = sheet.node_text(instruction).unwrap();
                    if !value
                        .bytes()
                        .all(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
                    {
                        expected.push_str(&value);
                    }
                    continue;
                }
                if sheet.kind(instruction) != NodeKind::Element {
                    continue;
                }
                match sheet.local_name(instruction).unwrap() {
                    "text" => expected.push_str(&sheet.string_value(instruction)),
                    "value-of" => {
                        expected.push_str(&match attr(&sheet, instruction, "select").as_str() {
                            "name()" => source.display_name(node).unwrap(),
                            "name(@*)" => source
                                .display_name(source.cursor_attributes(node).next().unwrap())
                                .unwrap(),
                            selector => panic!("unreviewed selector {selector}"),
                        });
                    }
                    instruction => panic!("unreviewed instruction {instruction}"),
                }
            }
        } else if source.kind(node).is_character_data() || source.kind(node) == NodeKind::Element {
            expected.push_str(&source.string_value(node));
        }
    }
    actual == expected
}

#[test]
fn last_text_output_keeps_literal_template_text_and_source_whitespace() {
    let sheet = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="xml"/><xsl:output method="text"/><xsl:template match="AAA"><xsl:text>[</xsl:text><xsl:value-of select="name()"/>]&lt;tag/&gt;</xsl:template></xsl:stylesheet>"#;
    let source = "<r> <AAA/> <v>x</v></r>";
    assert!(last_text_output(sheet, source, " [AAA]<tag/> x"));
    assert!(!last_text_output(sheet, source, " [AAA] x"));
    assert!(!last_text_output(sheet, source, "[AAA]<tag/> x"));
}

pub(super) fn nested_stories(source: &str, actual: &str) -> bool {
    let source = parsed(source);
    let stories = |name| {
        let mut values: Vec<_> = named(&source, name)
            .into_iter()
            .map(|node| source.string_value(node).to_string())
            .collect();
        values.sort_by_key(|value| value.to_lowercase());
        values
    };
    let first = stories("story1");
    let second = stories("story2");
    let nested = format!(
        "<p>{}</p>",
        second
            .iter()
            .map(|value| escape(value))
            .collect::<String>()
            .repeat(second.len())
    );
    let mut row = String::new();
    for value in &first {
        row.push_str(&escape(value));
        row.push_str(&nested);
    }
    whitespace::exact_xml(actual, &format!("<p>{}</p>", row.repeat(first.len())))
}

pub(super) fn periodic_table(source: &str, actual: &str) -> bool {
    let source = parsed(source);
    assert_eq!(
        source.local_name(source.document_element_handle().unwrap().as_node()),
        Some("PERIODIC_TABLE")
    );
    let mut rows = String::new();
    let mut position = 0;
    for atom in named(&source, "ATOM") {
        assert_eq!(
            source.cursor_parent(atom),
            Some(source.document_element_handle().unwrap().as_node())
        );
        rows.push_str("<tr>");
        for name in source
            .child_elements(atom)
            .map(|node| node.as_node().handle())
            .filter(|&node| source.local_name(node) == Some("NAME"))
        {
            position += 1;
            rows.push_str(&format!(
                "<td>{position}</td><td>{}</td>",
                escape(&source.string_value(name))
            ));
        }
        rows.push_str("</tr>");
    }
    assert_eq!(position, named(&source, "NAME").len());
    actual
        == format!(
            r#"<html><head><META http-equiv="Content-Type" content="text/html; charset=utf-8"><title>The Elements</title></head><body><table><tr>{rows}</tr></table></body></html>"#
        )
}

pub(super) fn chapter_numbers(id: &str, source: &str, actual: &str) -> bool {
    let source = parsed(source);
    let mut expected = String::from(r#"<TABLE BORDER="1">"#);
    if id == "Number__84687" {
        expected.push_str("<TR><TH>Formatting</TH><TH>text</TH></TR>");
    }
    for chapter in named(&source, "chapter") {
        let node = source.node(chapter).unwrap();
        let mut numbers = Vec::new();
        for ancestor in node
            .ancestors_and_self()
            .filter(|node| node.local_name() == Some("chapter"))
        {
            let position = ancestor
                .parent()
                .unwrap()
                .children()
                .take_while(|node| node.handle() != ancestor.handle())
                .filter(|node| node.local_name() == Some("chapter"))
                .count()
                + 1;
            assert!(position <= 3);
            numbers.push(position);
        }
        numbers.reverse();
        assert!(numbers.len() <= 3);
        expected.push_str("<TR>");
        if id == "Number__84687" {
            // The documented no-from-match policy leaves the ancestor search unbounded.
            expected.push_str(&format!("<TD>{}</TD>", numbers.last().unwrap()));
        } else {
            for picture in 0..8 {
                let mut value = String::new();
                if picture == 5 {
                    value.push('@');
                }
                for (index, &number) in numbers.iter().enumerate() {
                    if index != 0 {
                        value.push(match picture {
                            5 => '@',
                            6 => '*',
                            7 if index == 1 => '>',
                            7 => '?',
                            _ => '.',
                        });
                    }
                    let upper = ["", "A", "B", "C"][number];
                    let lower = ["", "a", "b", "c"][number];
                    let roman = ["", "i", "ii", "iii"][number];
                    value.push_str(&match picture {
                        0 if index < 2 => lower.to_owned(),
                        1 if index == 0 => lower.to_owned(),
                        2 => number.to_string(),
                        4 => roman.to_uppercase(),
                        5..=7 if index == 0 => number.to_string(),
                        6 if index == 1 => roman.to_uppercase(),
                        7 if index == 1 => lower.to_owned(),
                        0 | 1 | 5 | 6 => upper.to_owned(),
                        3 | 7 => roman.to_owned(),
                        _ => unreachable!(),
                    });
                }
                expected.push_str(&format!("<TD>{}</TD>", escape(&value)));
            }
        }
        let first = source
            .cursor_children(chapter)
            .find(|&node| source.kind(node).is_character_data())
            .unwrap();
        expected.push_str(&format!(
            "<TD>{}</TD></TR>",
            escape(&source.node_text(first).unwrap())
        ));
    }
    expected.push_str("</TABLE>");
    whitespace::exact_xml(actual, &expected)
}

pub(super) fn included_header(sheet: &str, included: &str, source: &str, actual: &str) -> bool {
    let sheet = parsed(sheet);
    let included = parsed(included);
    let source = parsed(source);
    let variables: BTreeMap<_, _> = sheet
        .node(sheet.root_handle().as_node())
        .unwrap()
        .descendants()
        .filter(|node| node.local_name() == Some("variable"))
        .map(|node| {
            (
                attr(&sheet, node.handle(), "name"),
                sheet.string_value(node.handle()).to_string(),
            )
        })
        .collect();
    let template = included
        .node(included.root_handle().as_node())
        .unwrap()
        .descendants()
        .find(|node| {
            node.local_name() == Some("template")
                && attr(&included, node.handle(), "match") == "xslTutorial"
        })
        .unwrap()
        .handle();
    let mut expected = String::new();
    for node in included.cursor_children(template) {
        if included.kind(node).is_character_data() {
            let value = included.node_text(node).unwrap();
            if !value.chars().all(char::is_whitespace) {
                expected.push_str(&value);
            }
        } else if included.kind(node) == NodeKind::Element {
            match included.local_name(node).unwrap() {
                "value-of" => expected.push_str(
                    &variables[attr(&included, node, "select").strip_prefix('$').unwrap()],
                ),
                "apply-templates" => {
                    for child in
                        source.cursor_children(source.document_element_handle().unwrap().as_node())
                    {
                        if source.kind(child) == NodeKind::Element {
                            assert_eq!(source.local_name(child), Some("HR"));
                            expected.push_str("HR");
                        }
                        if source.kind(child) == NodeKind::Element
                            || source.kind(child).is_character_data()
                        {
                            expected.push_str(&source.string_value(child));
                        }
                    }
                }
                instruction => panic!("unreviewed header instruction {instruction}"),
            }
        }
    }
    whitespace::scalar_fragment(super::without_xml_declaration(actual)).as_deref()
        == Some(&expected)
}

pub(super) fn escaping(id: &str, sheet: &str, source: &str, actual: &str) -> bool {
    let sheet = parsed(sheet);
    if id == "Copying_ResultTreeFragmentWithEscapedText" {
        let text = sheet
            .node(sheet.root_handle().as_node())
            .unwrap()
            .descendants()
            .find(|node| node.local_name() == Some("text"))
            .unwrap()
            .handle();
        assert_eq!(attr(&sheet, text, "disable-output-escaping"), "yes");
        let value = sheet.string_value(text);
        // String conversion recovers with escaping; the separate copy preserves the RTF flag.
        return super::without_xml_declaration(actual)
            == format!("<bareroot>{}<foo>{value}</foo></bareroot>", escape(&value));
    }
    let source = parsed(source);
    let a = named(&source, "a");
    assert_eq!(a.len(), 2);
    let value = source.string_value(a[0]);
    let raw = format!("<out3>{value}</out3>");
    if actual.matches(&raw).count() != 1 {
        return false;
    }
    let escaped = escape(&value);
    let actual = actual.replacen(&raw, &format!("<out3>{escaped}</out3>"), 1);
    whitespace::exact_xml(
        &actual,
        &format!(
            "<xml>\n<out1 attrib1=\"_&lt;Whoa-No&gt;_\" attrib2=\"{escaped}\"/>\n<out2 attrib3=\"_&lt;Whoa-Yes&gt;_\" attrib4=\"{escaped}\"/>\n<out3>{escaped}</out3>\n</xml>"
        ),
    )
}

pub(super) fn unicode_pictures(id: &str, source: &str, reference: &str, actual: &str) -> bool {
    fn grouped(digits: &str, separator: char, size: usize, zero: char) -> String {
        let mut result = String::new();
        for (index, digit) in digits.chars().enumerate() {
            if index > 0 && (digits.len() - index).is_multiple_of(size) {
                result.push(separator);
            }
            result.push(char::from_u32(u32::from(zero) + digit.to_digit(10).unwrap()).unwrap());
        }
        result
    }
    let (picture_name, zero, minus) = match id {
        "XSLTFunctions__percentPattern" => ("percentPattern", '0', "-"),
        "XSLTFunctions__Pattern-separator" => ("patternPattern", '0', "-"),
        "XSLTFunctions__defaultPattern" => ("defaultPattern", '0', "-"),
        "XSLTFunctions__EuropeanPattern" => ("europeanPattern", '0', "-"),
        "XSLTFunctions__Non_DigitPattern" => ("non_digitPattern", 'a', "~"),
        other => panic!("unreviewed format-number table {other}"),
    };
    let source = parsed(source);
    let reference = parsed(&format!("<root>{reference}</root>"));
    let rows = named(&reference, "test");
    let pictures = named(&source, picture_name);
    assert_eq!(rows.len(), pictures.len() + 2);
    let mut expected = String::new();
    for (index, row) in rows.iter().enumerate() {
        let value = reference.string_value(*row).to_string();
        let corrected = if let Some(&picture) = pictures.get(index) {
            let pattern = source.string_value(picture);
            let number = attr(&source, source.cursor_parent(picture).unwrap(), "number");
            let lossy: String = pattern
                .chars()
                .map(|ch| match ch {
                    '\u{fffd}' | '\u{1234}' => '?',
                    '\u{2030}' => '\u{89}',
                    ch => {
                        assert!(ch.is_ascii());
                        ch
                    }
                })
                .collect();
            assert!(value.starts_with(&format!("{number}***{lossy}***")));
            let characters: BTreeSet<_> = pattern.chars().filter(|ch| !ch.is_ascii()).collect();
            let mut corrected = if let Some(&ch) = characters.first() {
                assert_eq!(characters.len(), 1);
                assert!(!pattern.contains('?'));
                value.replace(
                    if ch == '\u{2030}' { '\u{89}' } else { '?' },
                    &ch.to_string(),
                )
            } else {
                value
            };
            if number.len() == 70 && number.bytes().all(|byte| byte == b'9') {
                let (separator, size) = match pattern.as_ref() {
                    "#,##,###,###" | "-,--,---,---" => (',', 3),
                    "######,####" | "-----,----" => (',', 4),
                    "#.##.###.###" => ('.', 3),
                    "######.####" => ('.', 4),
                    other => panic!("unreviewed large-integer pattern {other}"),
                };
                let prefix = format!("{number}***{pattern}***");
                let rounded_reference = format!("1{}", "0".repeat(number.len()));
                assert_eq!(
                    corrected.strip_prefix(&prefix).unwrap(),
                    grouped(&rounded_reference, separator, size, zero)
                );
                // Preserve the rounded binary64 value's full integer, independently
                // of the engine formatter and the reference's decimal power of ten.
                let integer = format!("{:.0}", number.parse::<f64>().unwrap());
                corrected = format!("{prefix}{}", grouped(&integer, separator, size, zero));
            }
            corrected
        } else {
            assert_eq!(
                value,
                if index == pictures.len() {
                    "1 div 0***#***Infinity".to_owned()
                } else {
                    format!("-1 div 0***#***{minus}Infinity")
                }
            );
            value
        };
        expected.push_str(&format!("<test>{}</test>", escape(&corrected)));
    }
    let matches = whitespace::exact_xml(actual, &expected);
    if !matches {
        let actual = super::without_xml_declaration(actual);
        let offset = actual
            .chars()
            .zip(expected.chars())
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| actual.chars().count().min(expected.chars().count()));
        eprintln!(
            "{id} format table differs at {offset}: actual {:?}; expected {:?}",
            actual.chars().skip(offset).take(120).collect::<String>(),
            expected.chars().skip(offset).take(120).collect::<String>()
        );
    }
    matches
}

pub(super) fn legacy_rtf(sheet: &str, actual: &str) -> bool {
    const XSL: &str = "http://www.w3.org/1999/XSL/Transform";
    fn body(sheet: &Document, parent: NodeHandle, xml: &mut String, scalar: &mut String) {
        for node in sheet.cursor_children(parent) {
            if sheet.kind(node).is_character_data() {
                let value = sheet.node_text(node).unwrap();
                if !value.chars().all(char::is_whitespace) {
                    xml.push_str(&escape(&value));
                    scalar.push_str(&value);
                }
            } else if sheet.kind(node) == NodeKind::Element {
                if sheet.namespace_uri(node) == Some(XSL) {
                    assert_eq!(sheet.local_name(node), Some("text"));
                    let value = sheet.string_value(node);
                    xml.push_str(&escape(&value));
                    scalar.push_str(&value);
                } else {
                    assert!(sheet.namespace_uri(node).is_none());
                    let name = sheet.local_name(node).unwrap();
                    assert!(matches!(name, "elt" | "cdata"));
                    xml.push_str(&format!("<{name}"));
                    for attribute in sheet.cursor_attributes(node) {
                        assert!(sheet.namespace_uri(attribute).is_none());
                        xml.push_str(&format!(
                            " {}=\"{}\"",
                            sheet.local_name(attribute).unwrap(),
                            escape(&sheet.node_text(attribute).unwrap()).replace('"', "&quot;")
                        ));
                    }
                    xml.push('>');
                    body(sheet, node, xml, scalar);
                    xml.push_str(&format!("</{name}>"));
                }
            }
        }
    }
    let sheet = parsed(sheet);
    let root = sheet.document_element_handle().unwrap().as_node();
    let element = |name| {
        sheet
            .cursor_children(root)
            .find(|&node| {
                sheet.local_name(node) == Some(name) && sheet.namespace_uri(node) == Some(XSL)
            })
            .unwrap()
    };
    let output = element("output");
    let method = attr(&sheet, output, "method");
    assert!(matches!(method.as_str(), "html" | "xml"));
    if (method == "html" && actual.contains("<![CDATA["))
        || (method == "xml" && actual.matches("<cdata><![CDATA[").count() != 2)
    {
        return false;
    }
    let variable = element("variable");
    assert_eq!(attr(&sheet, variable, "name"), "xml");
    let mut xml = String::new();
    let mut scalar = String::new();
    body(&sheet, variable, &mut xml, &mut scalar);
    let template = element("template");
    assert_eq!(attr(&sheet, template, "match"), "/");
    let mut expected = String::new();
    let mut raw = None;
    for node in sheet.cursor_children(template) {
        if sheet.kind(node) != NodeKind::Element {
            continue;
        }
        assert_eq!(sheet.namespace_uri(node), Some(XSL));
        match sheet.local_name(node).unwrap() {
            "text" => expected.push_str(&escape(&sheet.string_value(node))),
            "copy-of" => {
                assert_eq!(attr(&sheet, node, "select"), "$xml");
                expected.push_str(&xml);
            }
            "value-of" => {
                let select = attr(&sheet, node, "select");
                let arguments = select
                    .strip_prefix("concat(")
                    .unwrap()
                    .strip_suffix(')')
                    .unwrap();
                let (prefix, suffix) = arguments.split_once(", string($xml), ").unwrap();
                let literal = |value: &str| {
                    value
                        .strip_prefix('\'')
                        .unwrap()
                        .strip_suffix('\'')
                        .unwrap()
                        .to_owned()
                };
                let value = format!("{}{scalar}{}", literal(prefix), literal(suffix));
                expected.push_str(&escape(&value));
                if sheet.cursor_attributes(node).any(|attribute| {
                    sheet.local_name(attribute) == Some("disable-output-escaping")
                        && sheet.node_text(attribute).as_deref() == Some("yes")
                }) {
                    assert!(raw.replace(value).is_none());
                }
            }
            instruction => panic!("unreviewed legacy RTF instruction {instruction}"),
        }
    }
    let raw = raw.unwrap();
    if actual.matches(&raw).count() != 1 {
        return false;
    }
    let actual = actual.replacen(&raw, &escape(&raw), 1);
    super::constructors::matches_expected_xml(&expected, &actual)
}

#[test]
fn legacy_rtf_projection_checks_unicode_and_the_raw_segment() {
    let sheet = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="html"/><xsl:variable name="xml"><elt attr="&#218;">&#32000;</elt><xsl:text>&#10;</xsl:text><cdata>&#218;</cdata></xsl:variable><xsl:template match="/"><xsl:copy-of select="$xml"/><xsl:value-of disable-output-escaping="yes" select="concat('&#10;&lt;', string($xml), '&#10;&gt;')"/><xsl:copy-of select="$xml"/></xsl:template></xsl:stylesheet>"#;
    let copy = "<elt attr=\"Ú\">紀</elt>\n<cdata>Ú</cdata>";
    let raw = "\n<紀\nÚ\n>";
    let expected = format!("{copy}{raw}{copy}");
    assert!(legacy_rtf(sheet, &expected));
    for wrong in [
        expected.replace("attr=\"Ú\"", "attr=\"U\""),
        expected.replace(raw, &escape(raw)),
        expected.replace("<cdata>Ú</cdata>", "<cdata><![CDATA[Ú]]></cdata>"),
    ] {
        assert!(!legacy_rtf(sheet, &wrong));
    }
}

#[test]
fn unicode_picture_projection_preserves_numbers_and_infinity_signs() {
    let source =
        "<r><testcase number=\"0.25\"><defaultPattern>#00&#x2030;</defaultPattern></testcase></r>";
    let reference = "<test>0.25***#00&#x89;***250&#x89;</test><test>1 div 0***#***Infinity</test><test>-1 div 0***#***-Infinity</test>";
    let expected = "<test>0.25***#00‰***250‰</test><test>1 div 0***#***Infinity</test><test>-1 div 0***#***-Infinity</test>";
    assert!(unicode_pictures(
        "XSLTFunctions__defaultPattern",
        source,
        reference,
        expected
    ));
    for wrong in [
        expected.replace("250‰", "249‰"),
        expected.replace("-Infinity", "Infinity"),
    ] {
        assert!(!unicode_pictures(
            "XSLTFunctions__defaultPattern",
            source,
            reference,
            &wrong
        ));
    }
}

pub(super) fn priority(sheet: &str, source: &str, actual: &str) -> bool {
    fn body(
        sheet: &Document,
        template: NodeHandle,
        source: &Document,
        current: NodeHandle,
        templates: &BTreeMap<String, NodeHandle>,
        out: &mut String,
    ) {
        for node in sheet.cursor_children(template) {
            if sheet.kind(node).is_character_data() {
                let value = sheet.node_text(node).unwrap();
                if !value.chars().all(char::is_whitespace) {
                    out.push_str(&escape(&value));
                }
            } else if sheet.kind(node) == NodeKind::Element {
                if sheet.namespace_uri(node) == Some("http://www.w3.org/1999/XSL/Transform") {
                    match sheet.local_name(node).unwrap() {
                        "apply-templates" => {
                            for child in source.cursor_children(current) {
                                walk(sheet, source, child, templates, out);
                            }
                        }
                        "value-of" => {
                            let selector = attr(sheet, node, "select");
                            let value = match selector.as_str() {
                                "name()" => source.display_name(current).unwrap(),
                                "." => source.string_value(current).to_string(),
                                "*" | "title" => source
                                    .child_elements(current)
                                    .map(|node| node.as_node().handle())
                                    .find(|&node| {
                                        selector == "*"
                                            || (source.local_name(node) == Some("title")
                                                && source.namespace_uri(node).is_none())
                                    })
                                    .map_or_else(String::new, |node| {
                                        source.string_value(node).to_string()
                                    }),
                                _ => panic!("unreviewed priority selector {selector}"),
                            };
                            out.push_str(&escape(&value));
                        }
                        instruction => panic!("unreviewed priority instruction {instruction}"),
                    }
                } else {
                    assert!(sheet.namespace_uri(node).is_none());
                    let name = sheet.local_name(node).unwrap();
                    out.push_str(&format!("<{name}"));
                    for attribute in sheet.cursor_attributes(node) {
                        out.push_str(&format!(
                            " {}=\"{}\"",
                            sheet.local_name(attribute).unwrap(),
                            escape(&sheet.node_text(attribute).unwrap()).replace('"', "&quot;")
                        ));
                    }
                    out.push('>');
                    body(sheet, node, source, current, templates, out);
                    out.push_str(&format!("</{name}>"));
                }
            }
        }
    }
    fn walk(
        sheet: &Document,
        source: &Document,
        node: NodeHandle,
        templates: &BTreeMap<String, NodeHandle>,
        out: &mut String,
    ) {
        if source.kind(node) != NodeKind::Element {
            return;
        }
        let parent = source
            .cursor_parent(node)
            .filter(|&node| source.namespace_uri(node).is_none())
            .and_then(|node| source.local_name(node));
        let selected = match (source.namespace_uri(node), source.local_name(node), parent) {
            (None, Some("book"), _) => Some("book|book/title"),
            (None, Some("title"), Some("book")) => Some("book/title"),
            (None, Some("magazine"), _) | (None, Some("title"), Some("magazine")) => {
                Some("magazine|magazine/title")
            }
            _ => None,
        };
        if let Some(selected) = selected {
            body(sheet, templates[selected], source, node, templates, out);
        } else {
            for child in source.cursor_children(node) {
                walk(sheet, source, child, templates, out);
            }
        }
    }
    let sheet = parsed(sheet);
    let source = parsed(source);
    let templates: BTreeMap<_, _> = sheet
        .node(sheet.root_handle().as_node())
        .unwrap()
        .descendants()
        .filter(|node| node.local_name() == Some("template"))
        .map(|node| (attr(&sheet, node.handle(), "match"), node.handle()))
        .collect();
    assert_eq!(
        attr(&sheet, templates["book|book/title"], "priority"),
        "0.25"
    );
    assert_eq!(
        attr(&sheet, templates["magazine|magazine/title"], "priority"),
        "0.6"
    );
    let mut expected = String::new();
    walk(
        &sheet,
        &source,
        source.document_element_handle().unwrap().as_node(),
        &templates,
        &mut expected,
    );
    whitespace::exact_xml(actual, &expected)
}

pub(super) fn included_avts(sheet: &str, source: &str, reference: &str, actual: &str) -> bool {
    let sheet = parsed(sheet);
    let source = parsed(source);
    let sr = source.document_element_handle().unwrap().as_node();
    let descendant = |node, name| {
        source
            .node(node)
            .unwrap()
            .descendants()
            .find(|node| node.local_name() == Some(name) && node.namespace_uri().is_none())
            .map_or_else(String::new, |node| {
                source.string_value(node.handle()).to_string()
            })
    };
    assert_eq!(descendant(sr, "last-name"), "Bob");
    assert_eq!(descendant(sr, "first-name"), "Joe");
    let books: Vec<_> = source
        .child_elements(sr)
        .map(|node| node.as_node().handle())
        .filter(|&node| {
            source.local_name(node) == Some("book") && source.namespace_uri(node).is_none()
        })
        .collect();
    let title = descendant(books[0], "title");
    let mut sorted: Vec<_> = books
        .iter()
        .map(|&book| {
            (
                descendant(book, "last-name"),
                descendant(book, "price"),
                descendant(book, "title"),
            )
        })
        .collect();
    sorted.sort_by(|a, b| {
        a.0.to_lowercase()
            .cmp(&b.0.to_lowercase())
            .reverse()
            .then_with(|| {
                a.1.parse::<f64>()
                    .unwrap()
                    .total_cmp(&b.1.parse::<f64>().unwrap())
            })
            .then_with(|| a.2.to_lowercase().cmp(&b.2.to_lowercase()))
    });
    let template = sheet
        .node(sheet.root_handle().as_node())
        .unwrap()
        .descendants()
        .find(|node| {
            node.local_name() == Some("template") && attr(&sheet, node.handle(), "match") == "/"
        })
        .unwrap()
        .handle();
    let mut expected = String::new();
    for node in sheet.cursor_children(template) {
        if sheet.kind(node).is_character_data() {
            let value = sheet.node_text(node).unwrap();
            if !value.chars().all(char::is_whitespace) {
                expected.push_str(&escape(&value));
            }
        } else if sheet.kind(node) == NodeKind::Element {
            match sheet.local_name(node).unwrap() {
                "comment" => expected.push_str(&format!("<!--{}-->", sheet.string_value(node))),
                "processing-instruction" => expected.push_str(&format!(
                    "<?{} {}?>",
                    attr(&sheet, node, "name"),
                    sheet.string_value(node)
                )),
                "p" => {
                    let namespace = sheet
                        .node(node)
                        .unwrap()
                        .namespace_for_prefix(Some("my"))
                        .unwrap();
                    let p2 = sheet.string_value(named(&sheet, "p2")[0]);
                    expected.push_str(&format!("<p xmlns:my=\"{namespace}\" attr=\"{}, Book 2\">\n  <p2>{}</p2>\n  <p3>{}&lt;/element&gt;</p3>{}<element/></p>", escape(&title), escape(&p2), escape(&title), escape(&title)));
                }
                "apply-templates" => {
                    for (name, price, _) in &sorted {
                        expected.push_str(&format!("{}    {}", escape(name), escape(price)));
                    }
                    let tail = &reference[reference.find("<test1").unwrap()..];
                    assert_eq!(tail.matches("current: Book 1, document: 1.0").count(), 1);
                    for line in tail.lines() {
                        assert!(line.trim().starts_with('<') && line.trim().ends_with('>'));
                        expected.push_str(&line.trim().replace(
                            "current: Book 1, document: 1.0",
                            &format!("current: {}, document: 1.0", escape(&title)),
                        ));
                    }
                }
                "for-each" => {
                    assert_eq!(attr(&sheet, node, "select"), "bookstore/book/author");
                    let mut countries: Vec<_> = books
                        .iter()
                        .flat_map(|&book| source.child_elements(book))
                        .filter(|node| node.as_node().local_name() == Some("author"))
                        .map(|author| {
                            author
                                .as_node()
                                .children()
                                .find(|node| {
                                    node.local_name() == Some("country")
                                        && node.namespace_uri()
                                            == Some(
                                                "urn:http//www.placeholder-name-here.com/schema/",
                                            )
                                })
                                .map_or_else(String::new, |node| node.string_value().to_string())
                        })
                        .collect();
                    countries.sort_by_key(|value| value.to_lowercase());
                    for country in countries {
                        expected.push_str(&escape(&country));
                    }
                }
                instruction => panic!("unreviewed output instruction {instruction}"),
            }
        }
    }
    whitespace::exact_xml(actual, &expected)
}

#[test]
fn source_projections_reject_lost_text_wrong_counts_and_changed_numeric_results() {
    let source = "<PERIODIC_TABLE><ATOM><NAME> A </NAME></ATOM></PERIODIC_TABLE>";
    let expected = r#"<html><head><META http-equiv="Content-Type" content="text/html; charset=utf-8"><title>The Elements</title></head><body><table><tr><tr><td>1</td><td> A </td></tr></tr></table></body></html>"#;
    assert!(periodic_table(source, expected));
    assert!(!periodic_table(source, &expected.replace(" A ", "A")));
    assert!(!periodic_table(source, &expected.replace("<td>1", "<td>0")));
    let source = "<testcases><testcase number='123'><percentPattern>ሴ0ሴ</percentPattern></testcase></testcases>";
    let reference = "<test>123***?0?***?123?</test><test>1 div 0***#***Infinity</test><test>-1 div 0***#***-Infinity</test>";
    let expected = reference.replace('?', "ሴ");
    assert!(unicode_pictures(
        "XSLTFunctions__percentPattern",
        source,
        reference,
        &expected
    ));
    assert!(!unicode_pictures(
        "XSLTFunctions__percentPattern",
        source,
        reference,
        reference
    ));
    assert!(!unicode_pictures(
        "XSLTFunctions__percentPattern",
        source,
        reference,
        &expected.replace("ሴ123ሴ", "ሴ124ሴ")
    ));
}
