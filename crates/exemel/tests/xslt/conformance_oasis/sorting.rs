#![expect(
    clippy::format_push_string,
    reason = "bounded fixture oracles keep the independently expected XML structure explicit"
)]

use super::{Document, LegacyNavigator, LegacyNavigatorExt, NodeHandle, NodeKind, whitespace};
use exemel::stream::adapters::StringEventReader;
use std::cmp::Ordering;

fn attribute(doc: &Document, node: NodeHandle, name: &str) -> String {
    doc.cursor_attributes(node)
        .find(|&node| doc.local_name(node) == Some(name))
        .and_then(|node| doc.node_text(node))
        .unwrap_or_default()
}

fn elements(doc: &Document, node: NodeHandle) -> impl Iterator<Item = NodeHandle> {
    doc.child_elements(node).map(|node| node.as_node().handle())
}

fn escaped(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\r', "&#13;")
}

/// Check the declared deterministic Unicode collation, not the references' platform word sort.
/// §10 permits processor-dependent language/collation choices; no output text is normalized.
pub(super) fn matches(id: &str, sheet: &str, source: &str, actual: &str) -> bool {
    let sheet = Document::parse(StringEventReader::from_str(sheet)).unwrap();
    let source = Document::parse(StringEventReader::from_str(source)).unwrap();
    let sr = source.document_element_handle().unwrap().as_node();
    let root = sheet.document_element_handle().unwrap().as_node();
    let template = elements(&sheet, root)
        .find(|&node| sheet.local_name(node) == Some("template"))
        .unwrap();
    if matches!(id, "Sorting__78286" | "Sorting__78291") {
        let rows: Vec<_> = elements(&source, sr)
            .filter(|&node| matches!(source.local_name(node), Some("a" | "c")))
            .map(|node| {
                let key = elements(&source, node)
                    .find(|&node| matches!(source.local_name(node), Some("b" | "d")))
                    .unwrap();
                (
                    source.string_value(key).to_string(),
                    source.string_value(node).to_string(),
                )
            })
            .collect();
        let mut expected = String::new();
        for node in sheet.cursor_children(template) {
            if sheet.kind(node).is_character_data() {
                let value = sheet.node_text(node).unwrap();
                if !value.chars().all(char::is_whitespace) {
                    expected.push_str(&value);
                }
            } else if sheet.kind(node) == NodeKind::Element {
                assert_eq!(sheet.local_name(node), Some("for-each"));
                assert_eq!(attribute(&sheet, node, "select"), "sorttest/c|sorttest/a");
                let sort = elements(&sheet, node)
                    .find(|&node| sheet.local_name(node) == Some("sort"))
                    .unwrap();
                let mut ordered = rows.clone();
                if attribute(&sheet, sort, "data-type") == "number" {
                    ordered.sort_by(|a, b| {
                        match (a.0.parse::<f64>().ok(), b.0.parse::<f64>().ok()) {
                            (None, None) => Ordering::Equal,
                            (None, Some(_)) => Ordering::Less,
                            (Some(_), None) => Ordering::Greater,
                            (Some(a), Some(b)) => a.partial_cmp(&b).unwrap(),
                        }
                    });
                } else {
                    ordered.sort_by_key(|row| row.0.to_lowercase());
                }
                for (_, value) in ordered {
                    expected.push_str(&value);
                }
            }
        }
        return whitespace::scalar_fragment(actual).as_deref() == Some(expected.as_str());
    }
    let literal = elements(&sheet, template).next().unwrap();
    let name = sheet.local_name(literal).unwrap();
    let mut expected = String::new();
    for node in sheet.cursor_children(literal) {
        if sheet.kind(node).is_character_data() {
            let value = sheet.node_text(node).unwrap();
            if !value.chars().all(char::is_whitespace) {
                expected.push_str(&escaped(&value));
            }
            continue;
        }
        if sheet.kind(node) != NodeKind::Element {
            continue;
        }
        let sort = elements(&sheet, node)
            .find(|&node| sheet.local_name(node) == Some("sort"))
            .unwrap();
        let mut values: Vec<_> = if id == "sort_sort27" {
            assert_eq!(sheet.local_name(node), Some("apply-templates"));
            source
                .cursor_children(sr)
                .filter(|&node| {
                    source.kind(node).is_character_data() || source.local_name(node) == Some("sub")
                })
                .map(|node| source.string_value(node).to_string())
                .collect()
        } else {
            assert_eq!(sheet.local_name(node), Some("for-each"));
            let selected = if id == "sort_sort08" { "t" } else { "text" };
            assert_eq!(attribute(&sheet, node, "select"), selected);
            elements(&source, sr)
                .filter(|&node| source.local_name(node) == Some(selected))
                .map(|node| source.string_value(node).to_string())
                .collect()
        };
        let upper = attribute(&sheet, sort, "case-order") == "upper-first";
        values.sort_by_key(|value| {
            (
                value.to_lowercase(),
                value
                    .chars()
                    .map(|ch| ch.is_lowercase() == upper)
                    .collect::<Vec<_>>(),
            )
        });
        if attribute(&sheet, sort, "order") == "descending" {
            values.reverse();
        }
        for value in values {
            if id == "sort_sort08" {
                expected.push_str(&format!("{}|", escaped(&value)));
            } else if id == "sort_sort27" {
                expected.push_str(&format!("{}-", escaped(&value)));
            } else {
                expected.push_str(&format!("<text>{}</text>", escaped(&value)));
            }
        }
    }
    whitespace::exact_xml(actual, &format!("<{name}>{expected}</{name}>"))
}

fn key_value(source: &Document, node: NodeHandle, select: &str) -> String {
    match select {
        "" | "." => source.string_value(node).to_string(),
        "@tie-breaker" => attribute(source, node, "tie-breaker"),
        other => panic!("unreviewed language-sort selection {other}"),
    }
}

fn ordered_rows(sheet: &Document, instruction: NodeHandle, source: &Document) -> Vec<NodeHandle> {
    let root = source.document_element_handle().unwrap().as_node();
    let selection = attribute(sheet, instruction, "select");
    let name = match selection.as_str() {
        "sorting/data" => {
            assert_eq!(source.local_name(root), Some("sorting"));
            "data"
        }
        "a" => {
            assert_eq!(source.local_name(root), Some("data"));
            "a"
        }
        other => panic!("unreviewed language-sort rows {other}"),
    };
    let keys: Vec<_> = elements(sheet, instruction)
        .filter(|&node| sheet.local_name(node) == Some("sort"))
        .collect();
    assert_ne!(keys, []);
    for &key in &keys {
        assert!(matches!(
            attribute(sheet, key, "data-type").as_str(),
            "" | "text"
        ));
        assert!(!attribute(sheet, key, "lang").contains(['{', '}']));
    }
    let mut rows: Vec<_> = elements(source, root)
        .filter(|&node| {
            source.local_name(node) == Some(name) && source.namespace_uri(node).is_none()
        })
        .collect();
    rows.sort_by(|&a, &b| {
        for &key in &keys {
            let select = attribute(sheet, key, "select");
            let upper = attribute(sheet, key, "case-order") == "upper-first";
            let normalized = |node| {
                let value = key_value(source, node, &select);
                (
                    value.to_lowercase(),
                    value
                        .chars()
                        .map(|ch| ch.is_lowercase() == upper)
                        .collect::<Vec<_>>(),
                )
            };
            let mut order = normalized(a).cmp(&normalized(b));
            if attribute(sheet, key, "order") == "descending" {
                order = order.reverse();
            }
            if order != Ordering::Equal {
                return order;
            }
        }
        Ordering::Equal
    });
    rows
}

fn language_body(
    sheet: &Document,
    parent: NodeHandle,
    source: &Document,
    current: Option<NodeHandle>,
    expected: &mut String,
) {
    for node in sheet.cursor_children(parent) {
        if sheet.kind(node).is_character_data() {
            let value = sheet.node_text(node).unwrap();
            if !value.chars().all(char::is_whitespace) {
                expected.push_str(&escaped(&value));
            }
        } else if sheet.kind(node) == NodeKind::Element {
            if sheet.namespace_uri(node) == Some("http://www.w3.org/1999/XSL/Transform") {
                match sheet.local_name(node).unwrap() {
                    "sort" => {}
                    "text" => expected.push_str(&escaped(&sheet.string_value(node))),
                    "value-of" => expected.push_str(&escaped(&key_value(
                        source,
                        current.expect("sorted row"),
                        &attribute(sheet, node, "select"),
                    ))),
                    "for-each" => {
                        assert!(current.is_none());
                        for row in ordered_rows(sheet, node, source) {
                            language_body(sheet, node, source, Some(row), expected);
                        }
                    }
                    other => panic!("unreviewed language-sort instruction {other}"),
                }
            } else {
                assert!(sheet.namespace_uri(node).is_none());
                assert!(sheet.cursor_attributes(node).next().is_none());
                let name = sheet.local_name(node).unwrap();
                expected.push_str(&format!("<{name}>"));
                language_body(sheet, node, source, current, expected);
                expected.push_str(&format!("</{name}>"));
            }
        }
    }
}

pub(super) fn language_cases(sheet: &str, source: &str, actual: &str) -> bool {
    let sheet = Document::parse(StringEventReader::from_str(sheet)).unwrap();
    let source = Document::parse(StringEventReader::from_str(source)).unwrap();
    let root = sheet.document_element_handle().unwrap().as_node();
    let template = elements(&sheet, root)
        .find(|&node| sheet.local_name(node) == Some("template"))
        .unwrap();
    assert!(matches!(
        attribute(&sheet, template, "match").as_str(),
        "/" | "data"
    ));
    let mut expected = String::new();
    language_body(&sheet, template, &source, None, &mut expected);
    let matches = super::constructors::matches_expected_xml(&expected, actual);
    if !matches {
        eprintln!("language-sort output differs: expected {expected:?}; actual {actual:?}");
    }
    matches
}

#[test]
fn language_projection_preserves_secondary_keys_and_descending_alias_ties() {
    let sheet = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template match="/"><xsl:for-each select="sorting/data"><xsl:sort order="descending" case-order="upper-first"/><xsl:value-of select="."/><xsl:text>,</xsl:text></xsl:for-each></xsl:template></xsl:stylesheet>"#;
    let source = "<sorting><data>K</data><data>\u{212a}</data><data>k</data></sorting>";
    assert!(language_cases(sheet, source, "k,K,\u{212a},"));
    assert!(!language_cases(sheet, source, "k,\u{212a},K,"));
    let sheet = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template match="/"><xsl:for-each select="sorting/data"><xsl:sort/><xsl:sort select="@tie-breaker"/><xsl:value-of select="@tie-breaker"/><xsl:text>,</xsl:text></xsl:for-each></xsl:template></xsl:stylesheet>"#;
    let source =
        "<sorting><data tie-breaker='b'>same</data><data tie-breaker='a'>same</data></sorting>";
    assert!(language_cases(sheet, source, "a,b,"));
    assert!(!language_cases(sheet, source, "b,a,"));
}
