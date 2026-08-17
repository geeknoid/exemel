//! Node factories return exclusive typed mutable views.
#![expect(clippy::unwrap_used, reason = "test code")]

#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::dom::{
    CDataMut, CommentMut, Document, DocumentHandle, DocumentMut, DocumentRef, NodeAccessError,
    ProcessingInstructionMut, TextMut,
};
use exemel::model::NodeKind;
use exemel::stream::adapters::StringEventReader;

#[test]
fn document_callbacks_visit_in_order_and_keep_edits_before_callback_errors() {
    let mut doc = Document::parse(StringEventReader::from_str(
        "<r><a>one</a><b>two</b></r><!--tail-->",
    ))
    .unwrap();
    let mut children = Vec::new();
    doc.root_mut().for_each_child(|mut node| {
        children.push(node.kind());
        if node.kind() == NodeKind::Comment {
            node.set_value("visited").unwrap();
        }
    });
    assert_eq!(children, [NodeKind::Element, NodeKind::Comment]);
    let mut descendants = Vec::new();
    doc.root_mut().for_each_descendant(|mut node| {
        descendants.push(node.kind());
        if node.kind() == NodeKind::Text {
            node.set_value("changed").unwrap();
        }
    });
    assert_eq!(
        descendants,
        [
            NodeKind::Element,
            NodeKind::Element,
            NodeKind::Text,
            NodeKind::Element,
            NodeKind::Text,
            NodeKind::Comment,
        ]
    );
    let mut visited = Vec::new();
    let error = doc.root_mut().try_for_each_descendant(|mut node| {
        visited.push(node.kind());
        if node
            .as_ref()
            .as_element()
            .is_some_and(|element| element.local_name() == "b")
        {
            return Err("stop at b");
        }
        if node.kind() == NodeKind::Text {
            node.set_value("kept").unwrap();
        }
        Ok(())
    });
    assert_eq!(error, Err("stop at b"));
    assert_eq!(
        visited,
        [
            NodeKind::Element,
            NodeKind::Element,
            NodeKind::Text,
            NodeKind::Element
        ]
    );
    let mut child_visits = 0;
    let error = doc.root_mut().try_for_each_child(|node| {
        child_visits += 1;
        node.into_element()
            .unwrap()
            .set_attribute("processed", "yes")
            .unwrap();
        Err("stop after root")
    });
    assert_eq!(error, Err::<(), _>("stop after root"));
    assert_eq!(child_visits, 1);
    assert_eq!(
        doc.to_xml_string().unwrap(),
        "<r processed=\"yes\"><a>kept</a><b>changed</b></r><!--visited-->"
    );
}

#[test]
fn roots_and_character_factories_preserve_kind() {
    let mut doc = Document::new().unwrap();
    let root: DocumentRef<'_, Document> = doc.root();
    assert_eq!(root.as_node().kind(), NodeKind::Document);
    assert_eq!(root.direct_text(), "");
    let text = {
        let mut text: TextMut<'_> = doc.create_text("").unwrap();
        assert_eq!(text.as_ref().as_node().kind(), NodeKind::Text);
        assert_eq!(text.as_ref().data(), "");
        assert!(text.as_ref().as_node().parent().is_none());
        text.set_data("text").unwrap();
        assert!(format!("{text:?}").contains("TextMut"));
        assert!(format!("{:?}", text.as_ref()).contains("TextRef"));
        text.into_handle()
    };
    let cdata = {
        let mut cdata: CDataMut<'_> = doc.create_cdata("a").unwrap();
        cdata.set_value(42).unwrap();
        assert_eq!(cdata.as_ref().data(), "42");
        cdata.into_handle()
    };
    let comment = {
        let mut comment: CommentMut<'_> = doc.create_comment("before").unwrap();
        comment.set_data("after").unwrap();
        assert_eq!(comment.as_ref().data(), "after");
        comment.into_handle()
    };
    let pi = {
        let mut pi: ProcessingInstructionMut<'_> = doc.create_pi("target", "before").unwrap();
        pi.set_data("after").unwrap();
        assert_eq!(pi.as_ref().target(), "target");
        assert_eq!(pi.as_ref().data(), "after");
        pi.into_handle()
    };
    let mut root: DocumentMut<'_> = doc.root_mut();
    for node in [
        text.as_node(),
        cdata.as_node(),
        comment.as_node(),
        pi.as_node(),
    ] {
        root.append_child(node).unwrap();
    }
    root.prepend_child(comment).unwrap();
    let first = root.as_ref().as_node().first_child().unwrap();
    assert_eq!(first.handle(), comment.as_node());
    assert!(first.prev_sibling().is_none());
    assert_eq!(first.next_sibling().unwrap().handle(), text.as_node());
    assert_eq!(root.as_ref().direct_text(), "text42");
    let root = root.into_handle();
    assert_eq!(
        doc.resolve_document(root).unwrap().as_node().kind(),
        NodeKind::Document
    );
    assert_eq!(
        doc.resolve(text.as_node()).unwrap().root_of().handle(),
        root.as_node()
    );
}

#[test]
fn copied_document_handle_preserves_kind_and_identity() {
    let source = Document::parse(StringEventReader::from_str("<source><a/></source>")).unwrap();
    let mut destination = Document::new().unwrap();
    let copied: DocumentHandle = destination.append_document(&source).unwrap();
    let document = destination.resolve_document(copied).unwrap();
    assert_eq!(document.as_node().kind(), NodeKind::Document);
    assert_eq!(
        document
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .local_name(),
        "source"
    );
    assert!(document.as_node().parent().is_none());
    assert_eq!(
        source.resolve_document(copied).unwrap_err(),
        NodeAccessError::InvalidHandle
    );
    assert_ne!(
        document.as_node().handle(),
        source.root().as_node().handle()
    );
    destination
        .edit_document(copied)
        .unwrap()
        .append_element("extra")
        .unwrap();
    assert_eq!(
        destination
            .resolve_document(copied)
            .unwrap()
            .as_node()
            .child_elements()
            .count(),
        2
    );
}

#[cfg(feature = "readonly-dom")]
#[test]
fn packed_root_preserves_document_kind() {
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).unwrap();
    let root: DocumentRef<'_, ReadOnlyDocument> = doc.root();
    assert_eq!(root.as_node().kind(), NodeKind::Document);
    assert_eq!(
        root.as_node().child_elements().next().unwrap().local_name(),
        "r"
    );
}

#[test]
fn construction_returns_exclusive_typed_views() {
    let mut doc = Document::new().unwrap();
    let root = doc.create_element("root").unwrap().into_handle();
    doc.root_mut().append_child(root).unwrap();
    {
        let mut root = doc.edit_element(root).unwrap();
        root.set_attribute("a", "1").unwrap();
        let attribute = root.first_attribute().unwrap();
        assert!(format!("{attribute:?}").contains("AttributeMut"));
        assert!(format!("{:?}", attribute.as_ref()).contains("AttributeRef"));
        assert_eq!(attribute.as_ref().value(), "1");
        let mut child = root.append_element("child").unwrap();
        child.append_text("value").unwrap()
    };
    assert_eq!(
        doc.to_xml_string().unwrap(),
        "<root a=\"1\"><child>value</child></root>"
    );
    let text = doc.create_text("detached").unwrap().into_handle();
    assert!(matches!(
        doc.edit(text).unwrap().into_element(),
        Err(NodeAccessError::WrongKind {
            expected: NodeKind::Element,
            actual: NodeKind::Text
        })
    ));
}

#[test]
fn fallible_kind_conversions_recover_the_same_editable_node() {
    let mut doc = Document::parse(StringEventReader::from_str("<r id='old'>text</r>")).unwrap();
    let root = doc.document_element().unwrap();
    let element = root.handle().as_node();
    let attribute = root.attributes().next().unwrap().handle().as_node();
    let text = root.as_node().first_child().unwrap().handle();

    let node = doc.edit(element).unwrap().try_into_attribute().unwrap_err();
    assert_eq!(node.handle(), element);
    node.try_into_element()
        .unwrap()
        .set_attribute("id", "element edit")
        .unwrap();

    let node = doc.edit(attribute).unwrap().try_into_element().unwrap_err();
    assert_eq!(node.handle(), attribute);
    node.try_into_attribute()
        .unwrap()
        .set_value("attribute edit")
        .unwrap();

    let mut node = doc
        .edit(text)
        .unwrap()
        .try_into_element()
        .unwrap_err()
        .try_into_attribute()
        .unwrap_err();
    assert_eq!(node.handle(), text);
    node.set_value("text edit").unwrap();
    assert_eq!(
        doc.to_xml_string().unwrap(),
        "<r id=\"attribute edit\">text edit</r>"
    );
    assert!(matches!(
        doc.edit(element).unwrap().into_attribute(),
        Err(NodeAccessError::WrongKind {
            expected: NodeKind::Attribute,
            actual: NodeKind::Element,
        })
    ));
}

#[test]
fn mutable_views_retain_identity_annotations_and_sibling_order() {
    let mut doc = Document::parse(StringEventReader::from_str("<root><first/></root>")).unwrap();
    let root = doc.document_element().unwrap().handle();
    let first = doc
        .resolve_element(root)
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap()
        .handle();
    {
        let mut element = doc.edit_element(first).unwrap();
        assert!(format!("{element:?}").contains("ElementMut"));
        assert_eq!(element.as_ref().as_node().kind(), NodeKind::Element);
        element.insert_element_after("second").unwrap()
    };
    let retained = {
        let mut node = doc.edit(first).unwrap();
        assert!(format!("{node:?}").contains("NodeMut"));
        assert_eq!(node.annotation::<String>(), None);
        node.add_annotation(String::from("retained"));
        assert_eq!(
            node.annotation::<String>().map(String::as_str),
            Some("retained")
        );
        assert_eq!(
            node.remove_annotation::<String>().as_deref(),
            Some("retained")
        );
        assert_eq!(node.annotation::<String>(), None);
        node.into_handle()
    };
    assert_eq!(retained, first.as_node());
    assert_eq!(
        doc.to_xml_string().unwrap(),
        "<root><first></first><second></second></root>"
    );
}

#[test]
fn rejected_mutable_attachments_leave_the_document_unchanged() {
    let mut doc = Document::parse(StringEventReader::from_str(
        "<!DOCTYPE root><root><child>text</child></root>",
    ))
    .unwrap();
    let root = doc.document_element().unwrap().handle();
    let child = doc
        .resolve_element(root)
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap()
        .handle();
    let text = doc
        .resolve_element(child)
        .unwrap()
        .as_node()
        .children()
        .next()
        .unwrap()
        .handle();
    let doctype = doc.root().as_node().children().next().unwrap().handle();
    assert_eq!(doc.resolve(doctype).unwrap().kind(), NodeKind::DocumentType);
    let before = doc.to_xml_string().unwrap();
    assert_eq!(
        doc.edit(text).unwrap().append_text("rejected").unwrap_err(),
        NodeAccessError::NotContainer
    );
    assert_eq!(
        doc.edit(child).unwrap().insert_before(child),
        Err(NodeAccessError::Cycle)
    );
    assert_eq!(
        doc.edit(child).unwrap().insert_after(child),
        Err(NodeAccessError::Cycle)
    );
    assert_eq!(
        doc.edit(root).unwrap().append_child(doctype),
        Err(NodeAccessError::NotContentNode)
    );
    assert_eq!(doc.to_xml_string().unwrap(), before);
}

#[test]
fn set_value_rejects_nodes_without_a_text_value_and_replaces_pi_data() {
    let mut doc = Document::parse(StringEventReader::from_str(
        "<!DOCTYPE r><r xmlns:p='urn:p'><?pi old?></r>",
    ))
    .unwrap();
    let document = doc.root().as_node().handle();
    let doctype = doc.root().as_node().children().next().unwrap().handle();
    let element = doc.document_element().unwrap();
    let namespace = element.namespaces().next().unwrap().as_node().handle();
    let pi = element.as_node().children().next().unwrap().handle();
    let before = doc.to_xml_string().unwrap();
    for node in [document, doctype, namespace] {
        assert_eq!(
            doc.edit(node).unwrap().set_value("rejected"),
            Err(NodeAccessError::NotContentNode)
        );
    }
    assert_eq!(doc.to_xml_string().unwrap(), before);
    doc.edit(pi).unwrap().set_value(7).unwrap();
    assert_eq!(doc.to_xml_string().unwrap(), before.replace("old", "7"));
    assert!(doc.to_xml_string().unwrap().ends_with("<?pi 7?></r>"));
}
