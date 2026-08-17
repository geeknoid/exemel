//! Structural equality across node kinds and document stores.
#![expect(clippy::unwrap_used, reason = "test code")]

use crate::legacy_dom::LegacyNavigatorExt as _;
use crate::support::parse;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::dom::{Document, Navigator, NodeAccessError, NodeHandle};
use exemel::stream::adapters::StringEventReader;

#[test]
fn large_member_sets_ignore_order_but_keep_namespaces_and_values_distinct() {
    use core::fmt::Write as _;

    for count in [16, 17, 64] {
        let source = |reverse: bool, changed: bool| {
            let mut xml = String::from("<r");
            let order: Vec<_> = if reverse {
                (0..count).rev().collect()
            } else {
                (0..count).collect()
            };
            for &index in &order {
                write!(xml, " xmlns:p{index}='urn:{index}'").unwrap();
            }
            for &index in &order {
                let prefix = if index % 2 == 0 { "" } else { "p0:" };
                let value = if changed && index == count - 1 {
                    999
                } else {
                    index
                };
                write!(xml, " {prefix}a{}='{value}'", index / 2).unwrap();
            }
            xml.push_str("/>");
            xml
        };
        let left = parse(&source(false, false));
        for changed in [false, true] {
            let right = crate::tiny_document::TinyDocument::parse(&source(true, changed));
            assert_eq!(
                left.root().as_node().deep_equals(right.root()).unwrap(),
                !changed,
                "count={count}, changed={changed}"
            );
            assert_eq!(
                right.root().deep_equals(left.root().as_node()).unwrap(),
                !changed
            );
        }
    }
}

#[test]
fn structural_mismatches_precede_metadata_errors_in_the_original_reverse_child_order() {
    use crate::tiny_document::TinyDocument;
    use exemel::dom::SourceDocument;
    use exemel::model::NodeKind;

    let mut provider = TinyDocument::parse_provider("<r><a x='1'/><z/></r>");
    provider
        .rows
        .iter_mut()
        .find(|row| row.kind == NodeKind::Attribute)
        .unwrap()
        .expanded = None;
    let left = SourceDocument::new(provider).unwrap();
    for (xml, expected) in [
        ("<r><a x='1'/><different/></r>", Ok(false)),
        ("<r><a x='1'/><z/><extra/></r>", Ok(false)),
        (
            "<r><a x='1'/><z/></r>",
            Err(NodeAccessError::InvalidMetadata),
        ),
    ] {
        let right = parse(xml);
        assert_eq!(left.root().deep_equals(right.root().as_node()), expected);
    }
}

#[test]
fn large_member_index_preserves_short_circuiting_with_duplicate_names_and_invalid_metadata() {
    use crate::tiny_document::TinyDocument;
    use exemel::dom::SourceDocument;
    use exemel::model::NodeKind;
    use std::fmt::Write as _;

    let mut xml = String::from("<r");
    for index in 0..17 {
        write!(xml, " a{index}='same'").unwrap();
    }
    xml.push_str("/>");
    let mut left = TinyDocument::parse_provider(&xml);
    let name = left
        .rows
        .iter()
        .find(|row| row.kind == NodeKind::Attribute)
        .unwrap()
        .expanded
        .clone();
    for row in &mut left.rows {
        if row.kind == NodeKind::Attribute {
            row.expanded = name.clone();
        }
    }
    let left = SourceDocument::new(left).unwrap();
    for invalid_first in [false, true] {
        let mut right = TinyDocument::parse_provider(&xml);
        let mut attributes = right
            .rows
            .iter_mut()
            .filter(|row| row.kind == NodeKind::Attribute);
        let invalid = if invalid_first {
            attributes.next().unwrap()
        } else {
            attributes.last().unwrap()
        };
        invalid.expanded = None;
        let right = SourceDocument::new(right).unwrap();
        assert_eq!(
            left.root().deep_equals(right.root()),
            if invalid_first {
                Err(NodeAccessError::InvalidMetadata)
            } else {
                Ok(true)
            }
        );
    }
}

#[test]
fn scalar_nodes_with_equal_values_but_different_kinds_are_not_equal() {
    let doc = parse("<r>same<!--same--></r>");
    let root = doc.document_element().unwrap().as_node();
    let mut children = root.children();
    let text = children.next().unwrap();
    let comment = children.next().unwrap();
    assert_eq!(text.string_value(), comment.string_value());
    assert!(!text.deep_equals(comment).unwrap());
    assert!(!comment.deep_equals(text).unwrap());
}

#[test]
fn attributes_with_equal_values_but_different_names_are_not_equal() {
    let doc = parse("<r first='same' second='same'/>");
    let mut attributes = doc.document_element().unwrap().attributes();
    let first = attributes.next().unwrap().as_node();
    let second = attributes.next().unwrap().as_node();
    assert!(!first.deep_equals(second).unwrap());
    assert!(!second.deep_equals(first).unwrap());
}

#[test]
fn missing_scalar_metadata_is_an_error_on_either_side_of_equality() {
    use crate::tiny_document::{Row, TinyDocument};
    use exemel::dom::SourceDocument;
    use exemel::model::NodeKind;

    let doc = parse("<!DOCTYPE r><r xmlns:p='urn:p' a='same'><?pi same?></r>");
    let root = doc.document_element().unwrap();
    for kind in [
        NodeKind::Attribute,
        NodeKind::Namespace,
        NodeKind::ProcessingInstruction,
        NodeKind::DocumentType,
    ] {
        let valid = match kind {
            NodeKind::Attribute => root.first_attribute().unwrap().as_node(),
            NodeKind::Namespace => root.first_namespace().unwrap().as_node(),
            NodeKind::ProcessingInstruction => root.as_node().first_child().unwrap(),
            NodeKind::DocumentType => doc
                .root()
                .as_node()
                .children()
                .find(|node| node.kind() == NodeKind::DocumentType)
                .unwrap(),
            _ => unreachable!(),
        };
        let mut provider = TinyDocument::parse_provider("<r/>");
        let parent = u32::from(kind != NodeKind::DocumentType);
        let index = provider.append(Row::new(kind, Some(parent)));
        let handle = provider.handle(index);
        let source = SourceDocument::new(provider).unwrap();
        let invalid = source.resolve(handle).unwrap();
        assert_eq!(
            valid.deep_equals(invalid),
            Err(NodeAccessError::InvalidMetadata),
            "{kind:?}"
        );
        assert_eq!(
            invalid.deep_equals(valid),
            Err(NodeAccessError::InvalidMetadata),
            "{kind:?}"
        );
    }
}

#[test]
fn malformed_attribute_and_namespace_members_return_their_error_through_structural_equality() {
    use crate::tiny_document::TinyDocument;
    use exemel::dom::SourceDocument;
    use exemel::model::NodeKind;

    for (xml, kind) in [
        ("<r a='same'/>", NodeKind::Attribute),
        ("<r xmlns:p='urn:p'/>", NodeKind::Namespace),
    ] {
        let valid = TinyDocument::parse(xml);
        let mut provider = TinyDocument::parse_provider(xml);
        let malformed = provider
            .rows
            .iter_mut()
            .find(|row| row.kind == kind)
            .unwrap();
        if kind == NodeKind::Attribute {
            malformed.expanded = None;
        } else {
            malformed.binding = None;
        }
        let invalid = SourceDocument::new(provider).unwrap();
        let left = NavigatorExt::document_element(&valid).unwrap().as_node();
        let right = NavigatorExt::document_element(&invalid).unwrap().as_node();
        assert_eq!(
            left.deep_equals(right),
            Err(NodeAccessError::InvalidMetadata)
        );
        assert_eq!(
            right.deep_equals(left),
            Err(NodeAccessError::InvalidMetadata)
        );
    }
}

#[test]
fn compares_every_node_kind() {
    let xml = r#"<r xmlns:p="urn:p" a="1"><![CDATA[cd]]><!--c--><?pt pd?>text<c/></r>"#;
    // Compare identical and differing sibling subtrees in the same document.
    let mut doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();

    let same_holder = doc.create_element("same").unwrap().into_handle().as_node();
    doc.edit(doc.root_handle())
        .unwrap()
        .append_child(same_holder)
        .unwrap();
    let mut reader = StringEventReader::from_str(xml);
    doc.edit(same_holder)
        .unwrap()
        .append_events(&mut reader)
        .unwrap();
    let same = doc
        .child_elements(same_holder)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert!(
        doc.resolve(root)
            .unwrap()
            .deep_equals(doc.resolve(same).unwrap())
            .unwrap()
    );

    // Differing attribute value, namespace, and child content each break equality.
    for variant in [
        r#"<r xmlns:p="urn:p" a="2"><![CDATA[cd]]><!--c--><?pt pd?>text<c/></r>"#,
        r#"<r xmlns:p="urn:q" a="1"><![CDATA[cd]]><!--c--><?pt pd?>text<c/></r>"#,
        r#"<r xmlns:p="urn:p" a="1"><c/></r>"#,
        r#"<r xmlns:p="urn:p" a="1"><![CDATA[DIFF]]><!--c--><?pt pd?>text<c/></r>"#,
    ] {
        let holder = doc.create_element("diff").unwrap().into_handle().as_node();
        doc.edit(doc.root_handle())
            .unwrap()
            .append_child(holder)
            .unwrap();
        let mut reader = StringEventReader::from_str(variant);
        doc.edit(holder)
            .unwrap()
            .append_events(&mut reader)
            .unwrap();
        let other = doc
            .child_elements(holder)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        assert!(
            !doc.resolve(root)
                .unwrap()
                .deep_equals(doc.resolve(other).unwrap())
                .unwrap(),
            "variant should differ: {variant}"
        );
    }
}

#[test]
fn reports_every_kind_of_mismatch() {
    // Build comparable subtrees in one document so interned names are consistent.
    fn mk(
        doc: &mut Document,
        attr: &str,
        text: &str,
        comment: &str,
        pi: &str,
        extra: bool,
    ) -> NodeHandle {
        let r = doc.create_element("r").unwrap().into_handle().as_node();
        doc.edit(r)
            .unwrap()
            .into_element()
            .unwrap()
            .set_attribute("x", attr)
            .unwrap();
        if extra {
            doc.edit(r)
                .unwrap()
                .into_element()
                .unwrap()
                .set_attribute("y", "2")
                .unwrap();
        }
        let c = doc.create_element("c").unwrap().into_handle().as_node();
        let t = doc.create_text(text).unwrap().into_handle();
        doc.edit(c).unwrap().append_child(t).unwrap();
        doc.edit(r).unwrap().append_child(c).unwrap();
        let cm = doc.create_comment(comment).unwrap().into_handle();
        doc.edit(r).unwrap().append_child(cm).unwrap();
        let p = doc.create_pi("p", pi).unwrap().into_handle();
        doc.edit(r).unwrap().append_child(p).unwrap();
        r
    }
    let mut doc = Document::new().unwrap();
    let base = mk(&mut doc, "1", "t", "k", "d", false);
    let same = mk(&mut doc, "1", "t", "k", "d", false);
    assert!(
        doc.resolve(base)
            .unwrap()
            .deep_equals(doc.resolve(same).unwrap())
            .unwrap()
    );
    // Each field varied in turn must make them unequal.
    let diff_attr = mk(&mut doc, "2", "t", "k", "d", false);
    let diff_text = mk(&mut doc, "1", "DIFF", "k", "d", false);
    let diff_comment = mk(&mut doc, "1", "t", "DIFF", "d", false);
    let diff_pi = mk(&mut doc, "1", "t", "k", "DIFF", false);
    let extra_attr = mk(&mut doc, "1", "t", "k", "d", true);
    for other in [diff_attr, diff_text, diff_comment, diff_pi, extra_attr] {
        assert!(
            !doc.resolve(base)
                .unwrap()
                .deep_equals(doc.resolve(other).unwrap())
                .unwrap()
        );
    }
    // Different node kinds (element vs text).
    let txt = doc.create_text("z").unwrap().into_handle();
    assert!(
        !doc.resolve(base)
            .unwrap()
            .deep_equals(doc.resolve(txt.as_node()).unwrap())
            .unwrap()
    );
}

#[test]
fn structural_equality_resolves_names_across_native_stores() {
    let left =
        parse("<r xmlns:p='urn:p' a='1' b='2'><p:item>text</p:item><!--note--><?pi data?></r>");
    let mut right = Document::new().unwrap();
    for index in 0..32 {
        right.create_element(format!("unused{index}")).unwrap();
    }
    right
        .append_events(StringEventReader::from_str(
            "<r b='2' a='1' xmlns:p='urn:p'><p:item>text</p:item><!--note--><?pi data?></r>",
        ))
        .unwrap();
    assert_ne!(
        left.document_element()
            .unwrap()
            .attributes()
            .next()
            .unwrap()
            .expanded_name(),
        right
            .document_element()
            .unwrap()
            .attributes()
            .next()
            .unwrap()
            .expanded_name()
    );
    assert!(
        left.root()
            .as_node()
            .deep_equals(right.root().as_node())
            .unwrap()
    );
    let object: &dyn Navigator = &right;
    assert!(left.root().as_node().deep_equals(object.root()).unwrap());
    assert_eq!(
        left.root().as_node().document_order(right.root().as_node()),
        Err(NodeAccessError::DifferentSource)
    );
    #[cfg(feature = "readonly-dom")]
    {
        let compact = ReadOnlyDocument::from_document(&right).unwrap();
        assert!(
            left.root()
                .as_node()
                .deep_equals(compact.root().as_node())
                .unwrap()
        );
        assert!(
            compact
                .root()
                .as_node()
                .deep_equals(left.root().as_node())
                .unwrap()
        );
    };
    for different in [
        "<r xmlns:p='urn:other' a='1' b='2'><p:item>text</p:item><!--note--><?pi data?></r>",
        "<r xmlns:p='urn:p' a='9' b='2'><p:item>text</p:item><!--note--><?pi data?></r>",
        "<r xmlns:p='urn:p' a='1' b='2'><p:item>changed</p:item><!--note--><?pi data?></r>",
        "<r xmlns:p='urn:p' a='1' b='2'><!--note--><p:item>text</p:item><?pi data?></r>",
        "<r xmlns:p='urn:p' a='1' b='2'><p:item>text</p:item><!--note--><?other data?></r>",
    ] {
        assert!(
            !left
                .root()
                .as_node()
                .deep_equals(parse(different).root().as_node())
                .unwrap()
        );
    }
}

#[test]
fn deep_equals_rejects_different_attribute_counts_and_large_unmatched_keys() {
    use core::fmt::Write as _;

    let two = parse("<r a='1' b='2'/>");
    let three = parse("<r a='1' b='2' c='3'/>");
    assert!(
        !two.root()
            .as_node()
            .deep_equals(three.root().as_node())
            .unwrap()
    );

    let mut left_xml = String::from("<r");
    let mut right_xml = String::from("<r");
    for i in 0..16 {
        let _ = write!(left_xml, " a{i}='{i}'");
        let _ = write!(right_xml, " a{i}='{i}'");
    }
    left_xml.push_str(" only_left='1'/>");
    right_xml.push_str(" only_right='1'/>");
    let left = parse(&left_xml);
    let right = parse(&right_xml);
    assert!(
        !left
            .root()
            .as_node()
            .deep_equals(right.root().as_node())
            .unwrap()
    );
}
