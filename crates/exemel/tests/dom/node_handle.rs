//! Retained node handles: owner identity, provenance checks, and typed handle kinds.
#![expect(clippy::unwrap_used, reason = "test code")]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt, node_provider};
use core::mem;

use crate::support::parse;
use core::cmp::Ordering;
use exemel::Error;
use exemel::ErrorCategory;
use exemel::Position;
use exemel::dom::DocumentHandle;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::dom::{
    Document, ElementHandle, ElementRef, Navigator, NodeAccessError, NodeHandle, NodeProvider,
    NodeRef, SourceDocument,
};
use exemel::model::{ExpandedName, NodeKind, QName};
use exemel::stream::adapters::StringEventReader;
use node_provider::{provider_links, provider_values};
use std::borrow::Cow;
#[cfg(feature = "readonly-dom")]
use std::iter;
use std::panic::{AssertUnwindSafe, catch_unwind};

#[test]
fn node_access_error_diagnostics_identify_the_rejected_operation() {
    for (error, expected) in [
        (
            NodeAccessError::CapacityExceeded {
                resource: "node arena",
            },
            "node arena capacity exceeded",
        ),
        (
            NodeAccessError::InvalidHandle,
            "node handle does not belong to this document",
        ),
        (
            NodeAccessError::DifferentSource,
            "node views belong to different sources",
        ),
        (
            NodeAccessError::InvalidMetadata,
            "node has missing or invalid required metadata",
        ),
        (
            NodeAccessError::WrongKind {
                expected: NodeKind::Element,
                actual: NodeKind::Text,
            },
            "expected Element node, found Text",
        ),
        (
            NodeAccessError::NotContentNode,
            "node cannot be inserted in a child list",
        ),
        (
            NodeAccessError::NotContainer,
            "node cannot contain children",
        ),
        (NodeAccessError::Cycle, "tree edit would create a cycle"),
        (
            NodeAccessError::NoParent,
            "node is not attached to a parent",
        ),
        (
            NodeAccessError::DuplicateAttribute,
            "element already has an attribute with this expanded name",
        ),
    ] {
        assert_eq!(error.to_string(), expected);
        let converted = Error::from(error);
        assert!(converted.to_string().contains(expected), "{converted}");
        assert_eq!(converted.position(), Position::START);
        assert_eq!(
            converted.category(),
            if matches!(error, NodeAccessError::CapacityExceeded { .. }) {
                ErrorCategory::ResourceLimit
            } else {
                ErrorCategory::InvalidInput
            }
        );
    }
}

fn doc(xml: &str) -> Document {
    Document::parse(StringEventReader::from_str(xml)).expect("document parses")
}

#[test]
fn foreign_handles_are_rejected_by_access_fast_paths_and_annotations() {
    let mut a = doc("<a><child/></a>");
    let before = a.to_xml_string().unwrap();
    let b = doc("<b><other/></b>");
    let foreign = b
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    catch_unwind(AssertUnwindSafe(|| a.kind(foreign))).unwrap_err();
    catch_unwind(AssertUnwindSafe(|| a.document_order(foreign, foreign))).unwrap_err();
    catch_unwind(AssertUnwindSafe(|| {
        LegacyNavigator::same_node(&a, foreign, foreign)
    }))
    .unwrap_err();
    catch_unwind(AssertUnwindSafe(|| {
        a.resolve(foreign).unwrap().node_ordinal()
    }))
    .unwrap_err();
    catch_unwind(AssertUnwindSafe(|| {
        a.resolve(foreign).unwrap().annotation::<u32>()
    }))
    .unwrap_err();
    assert_eq!(
        a.resolve(foreign).unwrap_err(),
        NodeAccessError::InvalidHandle
    );
    assert_eq!(a.edit(foreign).unwrap_err(), NodeAccessError::InvalidHandle);
    let foreign_element = b.document_element().unwrap().handle();
    assert_eq!(
        a.resolve_element(foreign_element).unwrap_err(),
        NodeAccessError::InvalidHandle
    );
    assert_eq!(
        a.edit_element(foreign_element).unwrap_err(),
        NodeAccessError::InvalidHandle
    );
    catch_unwind(AssertUnwindSafe(|| {
        LegacyNavigatorExt::cursor_in_document_order(&a, [foreign])
    }))
    .unwrap_err();
    assert_eq!(a.to_xml_string().unwrap(), before);
}

#[cfg(feature = "readonly-dom")]
#[test]
fn read_only_handles_reject_foreign_mutable_and_read_only_owners() {
    use exemel::dom::ReadOnlyDocument;
    let source = doc("<a/>");
    let a = ReadOnlyDocument::from_document(&source).unwrap();
    let b = ReadOnlyDocument::parse(StringEventReader::from_str("<b/>")).unwrap();
    for foreign in [source.root_handle().as_node(), b.root_handle().as_node()] {
        assert_eq!(
            a.resolve(foreign).unwrap_err(),
            NodeAccessError::InvalidHandle
        );
        catch_unwind(|| a.kind(foreign)).unwrap_err();
        catch_unwind(|| a.document_order(foreign, foreign)).unwrap_err();
        catch_unwind(|| LegacyNavigator::same_node(&a, foreign, foreign)).unwrap_err();
        catch_unwind(|| LegacyNavigator::cursor_element_by_id_in(&a, foreign, "absent"))
            .unwrap_err();
        catch_unwind(|| LegacyNavigatorExt::cursor_in_document_order(&a, [foreign])).unwrap_err();
    }
}

#[test]
fn deep_clones_mint_fresh_identity_and_rebind_cached_handles() {
    let mut original = doc("<a xml:id='root' xmlns:p='urn:p'><p:child>text</p:child></a>");
    original.materialize_namespace_nodes().unwrap();
    let root = original
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    original.edit(root).unwrap().add_annotation(7_u32);
    let clone = original.clone_deep().unwrap();
    let cloned_root = clone
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_ne!(root, cloned_root);
    assert_eq!(
        clone
            .element_by_id("root")
            .map(|element| element.as_node().handle()),
        Some(cloned_root)
    );
    assert_eq!(
        clone.resolve(cloned_root).unwrap().annotation::<u32>(),
        None
    );
    catch_unwind(AssertUnwindSafe(|| clone.kind(root))).unwrap_err();
    catch_unwind(AssertUnwindSafe(|| original.kind(cloned_root))).unwrap_err();
    assert_eq!(
        clone.to_xml_string().unwrap(),
        original.to_xml_string().unwrap()
    );
    assert_eq!(clone.cursor_descendants(cloned_root).count(), 2);
    for namespace in LegacyNavigator::cursor_namespace_axis_nodes(&clone, cloned_root).unwrap() {
        assert_eq!(clone.cursor_parent(namespace), Some(cloned_root));
        catch_unwind(AssertUnwindSafe(|| original.kind(namespace))).unwrap_err();
    }
}

#[test]
fn append_document_returns_local_handles() {
    let mut a = doc("<a/>");
    let b = doc("<b><child/></b>");
    let copied = a.append_document(&b).map(DocumentHandle::as_node).unwrap();
    assert!(
        a.resolve(copied)
            .unwrap()
            .deep_equals(a.resolve(copied).unwrap())
            .unwrap()
    );
    assert_eq!(
        a.cursor_descendants(copied).count(),
        b.cursor_descendants(b.root_handle().as_node()).count()
    );
}

#[test]
fn retained_handle_comparison_and_hashing_include_identity() {
    use std::collections::{BTreeSet, HashSet};
    let a = doc("<a/>");
    let b = doc("<b/>");
    let first = a
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let second = b
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_ne!(first, second);
    assert_ne!(first.cmp(&second), Ordering::Equal);
    assert_eq!(BTreeSet::from([first, second]).len(), 2);
    assert_eq!(HashSet::from([first, second]).len(), 2);
}

#[test]
fn synthetic_namespace_handles_are_owned_by_their_view() {
    let document = doc("<a xmlns:p='urn:p'/>");
    let first = document.namespace_axis_view().unwrap();
    let second = document.namespace_axis_view().unwrap();
    let root = document
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let one = LegacyNavigator::cursor_namespace_axis_nodes(&first, root).unwrap()[0];
    let two = LegacyNavigator::cursor_namespace_axis_nodes(&second, root).unwrap()[0];
    assert_ne!(one, two);
    assert_eq!(LegacyNavigator::cursor_parent(&first, one), Some(root));
    catch_unwind(AssertUnwindSafe(|| LegacyNavigator::kind(&first, two))).unwrap_err();
    catch_unwind(AssertUnwindSafe(|| document.kind(one))).unwrap_err();
    catch_unwind(AssertUnwindSafe(|| {
        LegacyNavigator::same_node(&first, two, two)
    }))
    .unwrap_err();
}

#[test]
fn navigation_preserves_the_owner_and_element_kind() {
    let doc = Document::parse(StringEventReader::from_str(
        "<root a='1'>text<child/><child>value</child></root>",
    ))
    .unwrap();
    let root: ElementRef<'_, Document> = doc.document_element().unwrap();
    let _: ElementHandle = root.handle();
    let _: NodeRef<'_, Document> = root.as_node();
    assert_eq!(root.local_name(), "root");
    assert_eq!(root.direct_text(), "text");
    assert_eq!(root.as_node().child_elements().count(), 2);
    assert!(root.as_node().first_child().unwrap().as_element().is_none());
    let attr = root.attributes().next().unwrap();
    assert_eq!(attr.local_name(), "a");
    assert_eq!(attr.value(), "1");
    assert_eq!(attr.owner(), Some(root));
    assert!(attr.as_node().as_element().is_none());
    assert_eq!(attr.as_node().as_attribute(), Some(attr));
    assert_eq!(
        root.as_node().children().last().unwrap().parent().unwrap(),
        root.as_node()
    );
}

#[test]
fn foreign_and_copied_document_handles_are_rejected() {
    let first = Document::parse(StringEventReader::from_str("<first/>")).unwrap();
    let mut second = Document::parse(StringEventReader::from_str("<second/>")).unwrap();
    let original = first.document_element().unwrap().handle();
    let copy = first.clone_deep().unwrap();
    let copied = copy.document_element().unwrap().handle();
    assert_ne!(original, copied);
    assert!(matches!(
        copy.resolve(original),
        Err(NodeAccessError::InvalidHandle)
    ));
    assert!(matches!(
        first.resolve(copied),
        Err(NodeAccessError::InvalidHandle)
    ));
    assert!(matches!(
        second.edit(original),
        Err(NodeAccessError::InvalidHandle)
    ));
    assert!(matches!(
        second.edit_element(original),
        Err(NodeAccessError::InvalidHandle)
    ));
    assert_eq!(
        first.resolve_element(original).unwrap().local_name(),
        "first"
    );
}

#[test]
fn identity_moves_with_the_document_not_its_address() {
    let mut first = Document::parse(StringEventReader::from_str("<first/>")).unwrap();
    let mut second = Document::parse(StringEventReader::from_str("<second/>")).unwrap();
    let handle = first.document_element().unwrap().handle();
    mem::swap(&mut first, &mut second);
    first.resolve(handle).unwrap_err();
    assert_eq!(
        second.resolve_element(handle).unwrap().local_name(),
        "first"
    );
}

#[test]
fn retained_handles_support_edits_without_borrowed_node_aliases() {
    let mut doc = Document::parse(StringEventReader::from_str("<root><child/></root>")).unwrap();
    let root = doc.document_element().unwrap().handle();
    let child = doc
        .resolve_element(root)
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap()
        .handle();
    let mut element = doc.edit_element(child).unwrap();
    element.set_attribute("id", "retained").unwrap();
    element.set_text("updated").unwrap();
    element.rename(None, None, "renamed").unwrap();
    let child = doc.resolve_element(child).unwrap();
    assert_eq!(child.local_name(), "renamed");
    assert_eq!(child.attribute("id").as_deref(), Some("retained"));
    assert_eq!(child.as_node().string_value(), "updated");
    assert_eq!(
        child.as_node().parent().unwrap(),
        doc.resolve(root).unwrap()
    );
}

#[test]
fn detached_nodes_keep_identity_and_can_be_reattached() {
    let mut doc = Document::parse(StringEventReader::from_str("<root><child/></root>")).unwrap();
    let root = doc.document_element().unwrap().handle();
    let child = doc
        .resolve_element(root)
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap()
        .handle();
    doc.edit_element(child).unwrap().detach();
    assert!(doc.resolve(child).unwrap().parent().is_none());
    assert_eq!(
        doc.resolve_element(root)
            .unwrap()
            .as_node()
            .child_elements()
            .count(),
        0
    );
    doc.edit_element(root).unwrap().append_child(child).unwrap();
    assert_eq!(
        doc.resolve(child).unwrap().parent().unwrap(),
        doc.resolve(root).unwrap()
    );
}

#[test]
fn rejected_edits_do_not_change_either_tree() {
    let mut doc =
        Document::parse(StringEventReader::from_str("<root a='1'><child/></root>")).unwrap();
    let other = Document::parse(StringEventReader::from_str("<foreign/>")).unwrap();
    let before = doc.to_xml_string().unwrap();
    let root = doc.document_element().unwrap().handle();
    let child = doc
        .resolve_element(root)
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap()
        .handle();
    let attr = doc
        .resolve_element(root)
        .unwrap()
        .attributes()
        .next()
        .unwrap()
        .handle();
    let foreign = other.document_element().unwrap().handle();
    assert_eq!(
        doc.edit_element(root).unwrap().append_child(foreign),
        Err(NodeAccessError::InvalidHandle)
    );
    assert_eq!(
        doc.edit_element(root).unwrap().append_child(attr),
        Err(NodeAccessError::NotContentNode)
    );
    assert_eq!(
        doc.edit_element(child).unwrap().append_child(root),
        Err(NodeAccessError::Cycle)
    );
    assert_eq!(
        doc.edit_element(root).unwrap().append_child(root),
        Err(NodeAccessError::Cycle)
    );
    assert_eq!(doc.to_xml_string().unwrap(), before);
    assert_eq!(other.document_element().unwrap().local_name(), "foreign");
}

fn names(source: &(impl Navigator + ?Sized)) -> Vec<String> {
    source
        .root()
        .descendants()
        .filter_map(NodeRef::as_element)
        .map(|element| element.local_name().to_owned())
        .collect()
}

#[test]
fn shared_navigation_supports_trait_objects() {
    let doc = Document::parse(StringEventReader::from_str("<root><child/></root>")).unwrap();
    let source: &dyn Navigator = &doc;
    assert_eq!(names(source), ["root", "child"]);
}

#[cfg(feature = "readonly-dom")]
#[test]
fn read_only_views_have_the_same_contract_and_a_distinct_identity() {
    use exemel::dom::ReadOnlyDocument;

    let doc = Document::parse(StringEventReader::from_str(
        "<root a='1'><child>value</child></root>",
    ))
    .unwrap();
    let compact = ReadOnlyDocument::try_from(&doc).unwrap();
    assert_eq!(names(&compact), names(&doc));
    let root = compact.document_element().unwrap();
    assert_eq!(root.local_name(), "root");
    assert_eq!(root.attribute("a").as_deref(), Some("1"));
    assert_eq!(compact.resolve_element(root.handle()).unwrap(), root);
    compact
        .resolve(doc.document_element().unwrap().handle())
        .unwrap_err();
    doc.resolve(root.handle()).unwrap_err();
}

#[test]
fn retained_edits_preserve_kind_and_detached_identity() {
    let mut doc = Document::parse(StringEventReader::from_str("<r a='old'/>")).unwrap();
    let root = doc.document_element().unwrap().handle();
    let attribute = doc
        .edit_element(root)
        .unwrap()
        .remove_attribute("a")
        .unwrap();
    assert!(
        doc.resolve_attribute(attribute)
            .unwrap()
            .as_node()
            .parent()
            .is_none()
    );
    let mut edit = doc.edit_attribute(attribute).unwrap();
    edit.rename(Some("urn:new"), Some("n"), "renamed").unwrap();
    edit.set_value(42).unwrap();
    assert_eq!(edit.into_handle(), attribute);
    assert_eq!(doc.resolve_attribute(attribute).unwrap().value(), "42");
    assert_eq!(
        doc.resolve_attribute(attribute).unwrap().local_name(),
        "renamed"
    );

    let first = doc
        .edit_element(root)
        .unwrap()
        .append_text("first")
        .unwrap()
        .into_handle();
    let second = doc
        .edit_element(root)
        .unwrap()
        .set_text_node("second")
        .unwrap()
        .into_handle();
    assert!(
        doc.resolve_text(first)
            .unwrap()
            .as_node()
            .parent()
            .is_none()
    );
    assert_eq!(doc.resolve_text(first).unwrap().data(), "first");
    let third = doc
        .edit(root)
        .unwrap()
        .append_text("third")
        .unwrap()
        .into_handle();
    doc.edit_text(second).unwrap().set_data("changed").unwrap();
    assert_eq!(doc.resolve_text(second).unwrap().data(), "changed");
    assert_eq!(doc.resolve_text(third).unwrap().data(), "third");
    doc.edit_text(third).unwrap().detach().unwrap();
    assert!(
        doc.resolve_text(third)
            .unwrap()
            .as_node()
            .parent()
            .is_none()
    );

    assert_eq!(
        doc.edit_text(first)
            .unwrap()
            .as_node_mut()
            .append_child(root)
            .unwrap_err(),
        NodeAccessError::NotContainer
    );
    assert_eq!(
        doc.edit_element(root)
            .unwrap()
            .append_child(attribute)
            .unwrap_err(),
        NodeAccessError::NotContentNode
    );
    assert_eq!(
        doc.edit_element(root)
            .unwrap()
            .append_child(root)
            .unwrap_err(),
        NodeAccessError::Cycle
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "keep the retained-node-kind and store-identity matrix together"
)]
fn every_retained_kind_rejects_foreign_and_copied_sources() {
    let mut doc = Document::parse(StringEventReader::from_str(
        "<!DOCTYPE r><r xmlns:p='urn:p' a='x'>text<!----><![CDATA[cdata]]><?pi data?></r>",
    ))
    .unwrap();
    let root = doc.root().handle();
    let element = doc.document_element().unwrap();
    let attribute = element.attributes().next().unwrap().handle();
    let namespace = element.first_namespace().unwrap().handle();
    let text = element
        .as_node()
        .first_child()
        .unwrap()
        .as_text()
        .unwrap()
        .handle();
    let comment = element
        .as_node()
        .children()
        .find_map(NodeRef::as_comment)
        .unwrap()
        .handle();
    let cdata = element
        .as_node()
        .children()
        .find_map(NodeRef::as_cdata)
        .unwrap()
        .handle();
    let pi = element
        .as_node()
        .children()
        .find_map(NodeRef::as_processing_instruction)
        .unwrap()
        .handle();
    let element = element.handle();
    let doctype = doc
        .root()
        .as_node()
        .children()
        .find_map(NodeRef::as_document_type)
        .unwrap()
        .handle();
    let mut foreign = Document::new().unwrap();
    let mut cloned = doc.clone_deep().unwrap();
    let mut converted = Document::from_document(&doc).unwrap();
    #[cfg(feature = "readonly-dom")]
    let packed = ReadOnlyDocument::from_document(&doc).unwrap();

    macro_rules! check {
        ($($handle:ident, $resolve:ident, $edit:ident);+ $(;)?) => {$(
            assert_eq!(doc.$resolve($handle).unwrap().handle(), $handle);
            assert_eq!(doc.$edit($handle).unwrap().into_handle(), $handle);
            for other in [&mut foreign, &mut cloned, &mut converted] {
                assert_eq!(other.$resolve($handle).unwrap_err(), NodeAccessError::InvalidHandle);
                assert_eq!(other.$edit($handle).unwrap_err(), NodeAccessError::InvalidHandle);
            }
            #[cfg(feature = "readonly-dom")]
            assert_eq!(packed.$resolve($handle).unwrap_err(), NodeAccessError::InvalidHandle);
        )+};
    }
    check!(
        root, resolve_document, edit_document;
        element, resolve_element, edit_element;
        attribute, resolve_attribute, edit_attribute;
        namespace, resolve_namespace, edit_namespace;
        text, resolve_text, edit_text;
        cdata, resolve_cdata, edit_cdata;
        comment, resolve_comment, edit_comment;
        pi, resolve_processing_instruction, edit_processing_instruction;
        doctype, resolve_document_type, edit_document_type;
    );

    #[cfg(feature = "readonly-dom")]
    {
        let packed_element = packed.document_element().unwrap();
        let packed_attribute = packed_element.attributes().next().unwrap().handle();
        assert_eq!(
            packed.resolve_attribute(packed_attribute).unwrap().value(),
            "x"
        );
        assert_eq!(
            doc.resolve_attribute(packed_attribute).unwrap_err(),
            NodeAccessError::InvalidHandle
        );
        for node in iter::once(packed.root().as_node()).chain(packed.root().as_node().descendants())
        {
            macro_rules! check_packed {
                ($borrow:ident, $resolve:ident) => {
                    if let Some(typed) = node.$borrow() {
                        assert_eq!(
                            packed.$resolve(typed.handle()).unwrap().handle(),
                            typed.handle()
                        );
                    }
                };
            }
            check_packed!(as_document, resolve_document);
            check_packed!(as_element, resolve_element);
            check_packed!(as_text, resolve_text);
            check_packed!(as_cdata, resolve_cdata);
            check_packed!(as_comment, resolve_comment);
            check_packed!(as_processing_instruction, resolve_processing_instruction);
            check_packed!(as_document_type, resolve_document_type);
        }
        let namespace = packed_element.first_namespace().unwrap().handle();
        assert_eq!(
            packed.resolve_namespace(namespace).unwrap().handle(),
            namespace
        );
    }
}

struct ReportedKind<'a> {
    doc: &'a dyn Navigator,
    handle: NodeHandle,
    reported: NodeKind,
}

impl NodeProvider for ReportedKind<'_> {
    fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
        node_provider::visit(self.doc, visitor);
    }
    fn root_handle(&self) -> NodeHandle {
        self.handle
    }
    fn kind(&self, node: NodeHandle) -> Result<NodeKind, NodeAccessError> {
        let actual = self.doc.resolve(node)?.kind();
        Ok(if node == self.handle {
            self.reported
        } else {
            actual
        })
    }
    provider_links! {
        self => self.doc;
        parent;
        first_child;
        next_sibling;
        prev_sibling;
        first_attribute;
        next_attribute;
        first_namespace;
        next_namespace;
    }
    provider_values! {
        self => self.doc;
        expanded_name -> Option<ExpandedName<'_>>;
        qname -> Option<QName<'_>>;
        string_value -> Cow<'_, str>;
        pi_target -> Option<&str>;
        namespace_node_name -> Option<&str>;
        namespace_binding -> Option<(Option<&str>, &str)>;
    }
}

#[test]
fn retained_custom_source_kinds_are_revalidated_in_every_build() {
    let mut doc = Document::parse(StringEventReader::from_str("<r a='value'/>")).unwrap();
    let element = doc.document_element().unwrap().handle();
    let attribute = doc
        .resolve_element(element)
        .unwrap()
        .attributes()
        .next()
        .unwrap()
        .handle();
    let source = ReportedKind {
        doc: &doc,
        handle: element.as_node(),
        reported: NodeKind::Text,
    };
    let source = SourceDocument::new(source).unwrap();
    let false_text = source.root().as_text().unwrap().handle();
    let source = ReportedKind {
        doc: &doc,
        handle: attribute.as_node(),
        reported: NodeKind::Element,
    };
    let source = SourceDocument::new(source).unwrap();
    let false_element = source.root().as_element().unwrap().handle();
    let source = ReportedKind {
        doc: &doc,
        handle: element.as_node(),
        reported: NodeKind::Attribute,
    };
    let source = SourceDocument::new(source).unwrap();
    let false_attribute = source.root().as_attribute().unwrap().handle();
    let source = SourceDocument::new(ReportedKind {
        doc: &doc,
        handle: element.as_node(),
        reported: NodeKind::Document,
    })
    .unwrap();
    let false_document = source.root().as_document().unwrap().handle();
    macro_rules! rejected {
        ($handle:ident, $resolve:ident, $edit:ident, $expected:ident, $actual:ident) => {
            let error = NodeAccessError::WrongKind {
                expected: NodeKind::$expected,
                actual: NodeKind::$actual,
            };
            assert_eq!(doc.$resolve($handle).unwrap_err(), error);
            assert_eq!(doc.$edit($handle).unwrap_err(), error);
        };
    }
    rejected!(false_text, resolve_text, edit_text, Text, Element);
    rejected!(
        false_element,
        resolve_element,
        edit_element,
        Element,
        Attribute
    );
    rejected!(
        false_attribute,
        resolve_attribute,
        edit_attribute,
        Attribute,
        Element
    );
    rejected!(
        false_document,
        resolve_document,
        edit_document,
        Document,
        Element
    );
}

#[cfg(feature = "readonly-dom")]
#[test]
fn read_only_access_rechecks_kinds_retained_through_custom_providers() {
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r a='value'/>")).unwrap();
    let original = doc.to_xml_string().unwrap();
    let element = doc.document_element().unwrap();
    let attribute = element.attributes().next().unwrap();
    macro_rules! rejected {
        ($node:expr, $reported:ident, $borrow:ident, $resolve:ident) => {
            let original = $node.as_node();
            let source = SourceDocument::new(ReportedKind {
                doc: &doc,
                handle: original.handle(),
                reported: NodeKind::$reported,
            })
            .unwrap();
            let handle = source.root().$borrow().unwrap().handle();
            assert_eq!(
                doc.$resolve(handle).unwrap_err(),
                NodeAccessError::WrongKind {
                    expected: NodeKind::$reported,
                    actual: original.kind(),
                }
            );
        };
    }
    rejected!(element, Document, as_document, resolve_document);
    rejected!(attribute, Element, as_element, resolve_element);
    rejected!(element, Attribute, as_attribute, resolve_attribute);
    rejected!(element, Text, as_text, resolve_text);
    assert_eq!(doc.to_xml_string().unwrap(), original);
}

#[test]
fn native_root_handles_retain_document_kind_and_provenance() {
    let mut doc = parse("<r/>");
    let handle = doc.root_handle();
    assert_eq!(doc.resolve_document(handle).unwrap().handle(), handle);
    assert_eq!(doc.resolve(handle).unwrap().handle(), handle.as_node());
    assert_eq!(doc.edit_document(handle).unwrap().as_ref().handle(), handle);
    let other = Document::new().unwrap();
    assert_eq!(
        other.resolve_document(handle).unwrap_err(),
        NodeAccessError::InvalidHandle
    );
    #[cfg(feature = "readonly-dom")]
    {
        let compact = ReadOnlyDocument::from_document(&doc).unwrap();
        let compact_handle = compact.root_handle();
        assert_eq!(
            compact.resolve_document(compact_handle).unwrap().handle(),
            compact_handle
        );
        assert_eq!(
            compact.resolve(compact_handle).unwrap().handle(),
            compact_handle.as_node()
        );
        assert_eq!(
            compact.resolve_document(handle).unwrap_err(),
            NodeAccessError::InvalidHandle
        );
        assert_eq!(
            doc.edit_document(compact_handle).unwrap_err(),
            NodeAccessError::InvalidHandle
        );
    }
}
