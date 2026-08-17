//! The `NodeRef` query API: axes, accessors, typed scalars, and kind conversions.
#![expect(
    clippy::many_single_char_names,
    clippy::redundant_closure_for_method_calls,
    clippy::too_many_lines,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use std::iter;

use crate::support::parse;
use bytesbuf::mem::GlobalPool;
use core::cmp::Ordering;
use exemel::dom::ElementHandle;
use exemel::dom::ReadOnlyDocument;
use exemel::dom::{
    AttributeMut, AttributeRef, CDataMut, CDataRef, CommentMut, CommentRef, Document, DocumentMut,
    DocumentRef, DocumentTypeMut, DocumentTypeRef, ElementMut, ElementRef, NamespaceMut,
    NamespaceRef, Navigator, NavigatorExt, NodeAccessError, NodeHandle, NodeMut, NodeRef,
    ProcessingInstructionMut, ProcessingInstructionRef, TextMut, TextRef,
};
use exemel::model::NodeKind;
use exemel::stream::adapters::StringEventReader;
use exemel::stream::{OutputEncoding, WriterOptions};
use std::borrow::{Borrow, Cow};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

fn doc(xml: &str) -> Document {
    Document::parse(StringEventReader::from_str(xml)).unwrap()
}

#[test]
fn callback_traversal_tracks_native_edits_and_never_descends_from_attributes() {
    let mut source = doc("<r id='root'><a/>middle<b/></r>");
    let names = |source: &Document| {
        let mut visited = Vec::new();
        source
            .document_element()
            .unwrap()
            .as_node()
            .for_each_descendant(|node| {
                visited.push(
                    node.local_name()
                        .map_or_else(|| node.string_value().into_owned(), str::to_owned),
                );
            });
        visited
    };
    assert_eq!(names(&source), ["a", "middle", "b"]);
    assert_eq!(
        source
            .document_element()
            .unwrap()
            .attributes()
            .next()
            .unwrap()
            .as_node()
            .descendants()
            .count(),
        0
    );
    let root = source.document_element().unwrap().as_node().handle();
    source
        .edit(root)
        .unwrap()
        .append_element("c")
        .unwrap()
        .append_text("nested")
        .unwrap();
    assert_eq!(names(&source), ["a", "middle", "b", "c", "nested"]);
    let root = source.document_element().unwrap();
    let attribute = root.attributes().next().unwrap().as_node();
    assert_eq!(attribute.descendants().count(), 0);
    let mut visited = Vec::new();
    attribute.for_each_descendant(|node| visited.push(node.handle()));
    assert_eq!(visited, Vec::<NodeHandle>::new());
}

#[test]
fn string_values_borrow_single_runs_and_own_concatenated_text() {
    let source = doc("<r><single>value</single><joined>a<x>b</x>c</joined></r>");
    let root = source.document_element().unwrap();
    let single = root
        .as_node()
        .child_elements_named("single")
        .next()
        .unwrap()
        .as_node()
        .string_value();
    assert!(matches!(single, Cow::Borrowed("value")));
    let joined = root
        .as_node()
        .child_elements_named("joined")
        .next()
        .unwrap()
        .as_node()
        .string_value();
    assert!(matches!(joined, Cow::Owned(_)));
    assert_eq!(joined, "abc");

    #[cfg(feature = "readonly-dom")]
    {
        let compact = ReadOnlyDocument::try_from(&source).unwrap();
        let root = compact.document_element().unwrap();
        let single = root
            .as_node()
            .child_elements_named("single")
            .next()
            .unwrap()
            .as_node()
            .string_value();
        assert!(matches!(single, Cow::Borrowed("value")));
        let joined = root
            .as_node()
            .child_elements_named("joined")
            .next()
            .unwrap()
            .as_node()
            .string_value();
        assert!(matches!(joined, Cow::Owned(_)));
        assert_eq!(joined, "abc");
    }
}

#[test]
fn copied_node_refs_keep_their_source_and_node_identity() {
    let source = doc("<r><first/><second/></r>");
    let first = source
        .document_element()
        .unwrap()
        .as_node()
        .child_elements_named("first")
        .next()
        .unwrap();
    let cloned = first;
    let copied = first;
    assert_eq!(cloned.handle(), copied.handle());
    assert_eq!(cloned.local_name(), "first");
    assert_eq!(
        cloned.as_node().next_sibling().unwrap().local_name(),
        Some("second")
    );
}

#[test]
fn erased_node_identity_matches_direct_and_library_created_views() {
    let source = doc("<r><first/><second/></r>");
    let from_library = Navigator::root(&source);
    let downstream: &dyn Navigator = &source;
    let direct = downstream.resolve(from_library.handle()).unwrap();
    assert_eq!(from_library, direct);
    assert_eq!(hash(&from_library), hash(&direct));
    assert_eq!(
        from_library.document_order(direct).unwrap(),
        Ordering::Equal
    );
    assert_eq!(
        from_library
            .in_document_order([direct, from_library])
            .unwrap(),
        [direct]
    );
    let child = direct.child_elements().next().unwrap().as_node();
    assert_ne!(from_library, child);
    assert_eq!(from_library.document_order(child).unwrap(), Ordering::Less);
    let other = doc("<r><first/><second/></r>");
    let foreign = Navigator::root(&other);
    assert_ne!(from_library, foreign);
    assert_eq!(
        from_library.document_order(foreign),
        Err(NodeAccessError::DifferentSource)
    );
}

#[test]
fn axes_and_accessors() {
    let d = doc("<r><a id='1'>x</a><b/><a id='2'>y</a></r>");
    let r = d.document_element().unwrap();
    assert_eq!(r.local_name(), "r");
    assert!(r.as_node().is_element());

    // child_elements vs elements(name)
    assert_eq!(r.as_node().child_elements().count(), 3);
    let a_ids: Vec<_> = r
        .as_node()
        .child_elements_named("a")
        .map(|n| n.attribute("id").unwrap().to_string())
        .collect();
    assert_eq!(a_ids, ["1", "2"]);

    // String values and scalar conversion.
    let first_a = r.as_node().child_elements_named("a").next().unwrap();
    assert_eq!(first_a.as_node().string_value(), "x");
    assert_eq!(first_a.attribute_as::<u32>("id").unwrap().unwrap(), 1);

    // navigation
    assert_eq!(first_a.as_node().parent().unwrap().local_name(), Some("r"));
    assert_eq!(
        first_a.as_node().next_sibling().unwrap().local_name(),
        Some("b")
    );
    assert!(first_a.as_node().prev_sibling().is_none());
}

#[test]
fn descendants_and_ancestors_are_lazy_and_ordered() {
    let d = doc("<r><a><a1/><a2/></a><b><b1/></b></r>");
    let r = d.document_element().unwrap();
    let names: Vec<_> = r
        .as_node()
        .descendants()
        .filter_map(|n| n.local_name())
        .map(str::to_string)
        .collect();
    assert_eq!(names, ["a", "a1", "a2", "b", "b1"]);

    // descendant_elements(name)
    assert_eq!(r.as_node().descendant_elements_named("a1").count(), 1);

    // ancestors nearest-first
    let a1 = r.as_node().descendant_elements_named("a1").next().unwrap();
    let anc: Vec<_> = a1
        .as_node()
        .ancestors()
        .filter_map(|n| n.local_name())
        .map(str::to_string)
        .collect();
    assert_eq!(anc, ["a", "r"]);

    // laziness: take just the first two descendants without materializing the rest
    let two: Vec<_> = r
        .as_node()
        .descendants()
        .take(2)
        .filter_map(|n| n.local_name())
        .collect();
    assert_eq!(two, ["a", "a1"]);
}

#[test]
fn siblings_and_attributes() {
    let d = doc("<r><a/><b/><c/></r>");
    let r = d.document_element().unwrap();
    let b = r.as_node().child_elements_named("b").next().unwrap();
    let after: Vec<_> = b
        .as_node()
        .following_siblings()
        .filter_map(|n| n.local_name())
        .map(str::to_string)
        .collect();
    assert_eq!(after, ["c"]);
    let before: Vec<_> = b
        .as_node()
        .preceding_siblings()
        .filter_map(|n| n.local_name())
        .map(str::to_string)
        .collect();
    assert_eq!(before, ["a"]);

    let d2 = doc("<e x='1' y='2' z='3'/>");
    let e = d2.document_element().unwrap();
    assert_eq!(e.attributes().count(), 3);
    assert_eq!(e.attribute("y").as_deref(), Some("2"));
    assert_eq!(e.attribute("missing"), None);
}

#[test]
fn elements_filter_respects_namespaces_and_absent_names() {
    let d = doc(r#"<r xmlns:p="urn:p"><x/><p:x/><x/></r>"#);
    let r = d.document_element().unwrap();
    // No-namespace `x` only (not p:x).
    assert_eq!(r.as_node().child_elements_named("x").count(), 2);
    // A name that appears nowhere yields an empty iterator (no panic).
    assert_eq!(r.as_node().child_elements_named("nope").count(), 0);
    assert_eq!(r.as_node().descendant_elements_named("nope").count(), 0);
}

#[test]
fn linq_style_projection() {
    // The motivating example: project a subset with a predicate, LINQ-to-XML style.
    let d = doc("<catalog>\
           <item qty='5'><name>A</name></item>\
           <item qty='1'><name>B</name></item>\
           <item qty='9'><name>C</name></item>\
         </catalog>");
    let names: Vec<String> = d
        .document_element()
        .unwrap()
        .as_node()
        .child_elements_named("item")
        .filter(|item| {
            item.attribute_as::<u32>("qty")
                .and_then(Result::ok)
                .unwrap_or(0)
                >= 5
        })
        .filter_map(|item| item.as_node().child_elements_named("name").next())
        .map(|name| name.as_node().string_value().into_owned())
        .collect();
    assert_eq!(names, ["A", "C"]);
}

#[test]
fn scalar_helpers_and_children_axis_report_values_and_names() {
    let d = doc(r#"<r xmlns:p="urn:p"><p:a n="42">7</p:a><b>bad</b></r>"#);
    let r = d.document_element().unwrap();
    assert!(format!("{r:?}").contains("NodeRef"));
    assert_eq!(
        r.handle().as_node(),
        d.document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap()
    );
    assert_eq!(r.as_node().document().root_handle(), d.root_handle());
    let a = r.as_node().first_child().unwrap();
    assert_eq!(a.namespace_uri(), Some("urn:p"));
    let name = a.expanded_name_of_kind(NodeKind::Element).unwrap();
    assert_eq!(name.namespace, Some("urn:p"));
    assert_eq!(name.local, "a");
    assert_eq!(a.expanded_name_of_kind(NodeKind::Attribute), None);
    assert_eq!(a.value_as::<u32>().unwrap(), 7);
    assert!(r.as_node().parent().is_some());
    let children: Vec<_> = r
        .as_node()
        .children()
        .map(|n| n.local_name().unwrap().to_string())
        .collect();
    assert_eq!(children, ["a", "b"]);
    let attr = a.as_element().unwrap().attributes().next().unwrap();
    assert_eq!(
        attr.as_node().expanded_name_of_kind(NodeKind::Attribute),
        attr.as_node().expanded_name()
    );
    assert_eq!(
        attr.as_node().expanded_name_of_kind(NodeKind::Element),
        None
    );
    assert_eq!(
        attr.handle().as_node(),
        d.cursor_attributes(a.handle()).next().unwrap()
    );
    assert_eq!(attr.as_node().value_as::<u32>().unwrap(), 42);
    assert!(r.attribute_as::<u32>("missing").is_none());
    assert!(
        r.as_node()
            .child_elements_named("not-interned")
            .next()
            .is_none()
    );
    assert!(
        r.as_node()
            .descendant_elements_named("not-interned")
            .next()
            .is_none()
    );
}

#[test]
fn is_element_and_prev_sibling_reflect_kind_and_position() {
    let d = doc("<r><a/>text<b/></r>");
    let r = d.document_element().unwrap();
    let a = r.as_node().first_child().unwrap(); // element <a>
    let text = a.next_sibling().unwrap(); // text node
    let b = text.next_sibling().unwrap(); // element <b>

    // is_element distinguishes elements from other node kinds.
    assert!(a.is_element());
    assert!(!text.is_element());

    // prev_sibling walks backwards; it is None only at the first child.
    assert_eq!(b.prev_sibling().unwrap().string_value(), "text");
    assert_eq!(text.prev_sibling().unwrap().local_name(), Some("a"));
    assert!(a.prev_sibling().is_none());
}

#[cfg(feature = "readonly-dom")]
#[test]
fn fluent_queries_match_on_both_document_stores() {
    fn project<S: Navigator + ?Sized>(root: ElementRef<'_, S>) -> Vec<(String, u32, String)> {
        root.as_node()
            .child_elements_named("item")
            .map(|item| {
                let name = item
                    .as_node()
                    .child_elements_named("name")
                    .next()
                    .unwrap()
                    .as_node()
                    .string_value()
                    .into_owned();
                let quantity = item.attribute_as::<u32>("qty").unwrap().unwrap();
                let ancestor = item
                    .as_node()
                    .ancestors()
                    .next()
                    .unwrap()
                    .local_name()
                    .unwrap();
                (name, quantity, ancestor.to_string())
            })
            .collect()
    }

    let xml = r#"<catalog xmlns:p="urn:p"><item qty="5"><name>A</name></item><p:item qty="0"/><item qty="9"><name>C</name></item></catalog>"#;
    let mutable = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let read_only = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
    let expected = vec![
        ("A".to_string(), 5, "catalog".to_string()),
        ("C".to_string(), 9, "catalog".to_string()),
    ];

    assert_eq!(project(mutable.document_element().unwrap()), expected);
    let root = read_only.document_element().unwrap();
    assert_eq!(project(root), expected);
    assert_eq!(
        root.as_node().document().root_handle(),
        read_only.root_handle()
    );
    assert_eq!(
        read_only.resolve(root.handle()).unwrap().children().count(),
        3
    );
    assert_eq!(read_only.root().as_node().child_elements().count(), 1);
    assert_eq!(
        root.as_node().descendants().count(),
        mutable
            .document_element()
            .unwrap()
            .as_node()
            .descendants()
            .count()
    );

    let last = root.as_node().child_elements_named("item").last().unwrap();
    let first = root.as_node().child_elements_named("item").next().unwrap();
    let value = first.attribute("qty");
    let borrowed: Option<&str> = value.as_deref();
    assert_eq!(borrowed, Some("5"));
    assert_eq!(first.attribute_as::<u32>("qty").unwrap().unwrap(), 5);
    assert_eq!(
        last.as_node()
            .preceding_siblings()
            .next()
            .unwrap()
            .local_name(),
        Some("item")
    );
    assert_eq!(
        first
            .as_node()
            .following_siblings()
            .next()
            .unwrap()
            .namespace_uri(),
        Some("urn:p")
    );
    assert_eq!(
        last.as_node()
            .child_elements_named("name")
            .next()
            .unwrap()
            .as_node()
            .value_as::<String>()
            .unwrap(),
        "C"
    );
}

#[test]
fn wider_axes_keep_attribute_namespace_and_document_boundaries_in_document_order() {
    fn check<S: Navigator + ?Sized>(source: &S) {
        let document = source.root();
        let root = source.document_element().unwrap();
        let mut children = root.as_node().child_elements();
        let a = children.next().unwrap().as_node();
        let b = children.next().unwrap();
        let c = children.next().unwrap().as_node();
        let before = document.first_child().unwrap();
        let after = root.as_node().next_sibling().unwrap();
        let preceding = [
            before.handle(),
            a.handle(),
            a.first_child().unwrap().handle(),
        ];
        let following = [
            b.as_node().first_child().unwrap().handle(),
            c.handle(),
            after.handle(),
        ];
        for context in b
            .attributes()
            .map(|attribute| attribute.as_node())
            .chain(b.namespaces().map(|namespace| namespace.as_node()))
        {
            assert_eq!(
                context.preceding().map(NodeRef::handle).collect::<Vec<_>>(),
                preceding
            );
            assert_eq!(
                context.following().map(NodeRef::handle).collect::<Vec<_>>(),
                following
            );
        }
        assert_eq!(
            b.as_node()
                .following()
                .map(NodeRef::handle)
                .collect::<Vec<_>>(),
            [c.handle(), after.handle()]
        );
        assert!(document.preceding().next().is_none());
        assert!(document.following().next().is_none());
    }

    let xml = "<!--before--><r><a><x/></a><b p='v' xmlns:n='urn:n'><y/></b><c/></r><?after z?>";
    check(&doc(xml));
    check(&crate::tiny_document::TinyDocument::parse(xml));
    #[cfg(feature = "readonly-dom")]
    check(&ReadOnlyDocument::from_document(&doc(xml)).unwrap());
}

fn check_scalars<S: Navigator + ?Sized>(source: &S) {
    let document = source.root().as_document().unwrap();
    assert_eq!(document.direct_text(), "");
    let element = source.document_element().unwrap();
    assert_eq!(element.local_name(), "r");
    assert_eq!(element.display_name(), "p:r");
    assert_eq!(element.namespace_uri(), Some("urn:p"));
    assert_eq!(
        element.qname(),
        source.qname(element.as_node().handle()).unwrap()
    );
    assert_eq!(
        element.expanded_name(),
        source.expanded_name(element.as_node().handle()).unwrap()
    );
    assert_eq!(element.direct_text(), "ab");

    let attr = element.first_attribute().unwrap();
    assert_eq!(attr.local_name(), "empty");
    assert_eq!(attr.display_name(), "empty");
    assert_eq!(attr.namespace_uri(), None);
    assert_eq!(attr.qname(), source.qname(attr.handle().as_node()).unwrap());
    assert_eq!(
        attr.expanded_name(),
        source.expanded_name(attr.handle().as_node()).unwrap()
    );
    assert_eq!(attr.value(), "");
    let qualified = element.attributes().nth(1).unwrap();
    assert_eq!(qualified.display_name(), "p:n");
    assert_eq!(qualified.namespace_uri(), Some("urn:p"));
    assert_eq!(qualified.value(), "value");

    let mut children = element.as_node().children();
    assert_eq!(children.next().unwrap().as_text().unwrap().data(), "a");
    assert_eq!(children.next().unwrap().as_comment().unwrap().data(), "");
    assert_eq!(children.next().unwrap().as_cdata().unwrap().data(), "b");
    let pi = children
        .next()
        .unwrap()
        .as_processing_instruction()
        .unwrap();
    assert_eq!(pi.target(), "target");
    assert_eq!(pi.data(), "");
    let nested = children.next().unwrap().as_element().unwrap();
    assert_eq!(nested.local_name(), "nested");
    assert_eq!(nested.namespace_uri(), None);
    assert_eq!(nested.direct_text(), "not-direct");
    let binding = element.first_namespace().unwrap();
    assert_eq!(binding.name(), "p");
    assert_eq!(binding.prefix(), Some("p"));
    assert_eq!(binding.uri(), "urn:p");
    assert_eq!(
        Some(binding.binding()),
        source.namespace_binding(binding.handle().as_node())
    );
}

const SCALARS_XML: &str = "<p:r xmlns:p='urn:p' empty='' p:n='value'>a<!----><![CDATA[b]]><?target?><nested>not-direct</nested></p:r>";

#[test]
fn mutable_kind_specific_scalars() {
    let doc = Document::parse(StringEventReader::from_str(SCALARS_XML)).unwrap();
    check_scalars(&doc);
    check_scalars(&doc as &dyn Navigator);
}

#[cfg(feature = "readonly-dom")]
#[test]
fn read_only_kind_specific_scalars() {
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(SCALARS_XML)).unwrap();
    check_scalars(&doc);
    check_scalars(&doc as &dyn Navigator);
}

fn fixture() -> Document {
    Document::parse(StringEventReader::from_str(
        "<!DOCTYPE r><r xmlns:p='urn:p' a='v'>text<!--comment--><![CDATA[cdata]]><?pi data?></r>",
    ))
    .unwrap()
}

fn nodes<S: Navigator + ?Sized>(root: NodeRef<'_, S>) -> Vec<NodeRef<'_, S>> {
    let element = root.children().find_map(NodeRef::as_element).unwrap();
    iter::once(root)
        .chain(root.descendants())
        .chain(element.attributes().map(AttributeRef::as_node))
        .chain(element.namespaces().map(NamespaceRef::as_node))
        .collect()
}

fn via_as_ref<'a, S: Navigator + ?Sized>(view: impl AsRef<NodeRef<'a, S>>) -> NodeRef<'a, S> {
    *view.as_ref()
}

fn via_clone<T: Clone>(view: &T) -> T {
    view.clone()
}

fn check_read_conversions<S: Navigator + ?Sized>(root: NodeRef<'_, S>) {
    let nodes = nodes(root);
    macro_rules! check {
        ($view:ident, $kind:ident) => {{
            let node = *nodes.iter().find(|n| n.kind() == NodeKind::$kind).unwrap();
            let view: $view<'_, S> = node.try_into().unwrap();
            assert_eq!(via_clone(&view).as_node(), node);
            assert_eq!(via_clone(&node), node);
            let erased: NodeRef<'_, S> = view.into();
            assert_eq!(erased, node);
            assert_eq!(via_as_ref(view), node);
            assert_eq!(via_as_ref(node), node);
            assert_eq!(view.as_node().handle(), node.handle());
            let wrong = *nodes.iter().find(|n| n.kind() != NodeKind::$kind).unwrap();
            assert_eq!(
                $view::try_from(wrong).unwrap_err(),
                NodeAccessError::WrongKind {
                    expected: NodeKind::$kind,
                    actual: wrong.kind(),
                }
            );
        }};
    }
    check!(DocumentRef, Document);
    check!(ElementRef, Element);
    check!(AttributeRef, Attribute);
    check!(TextRef, Text);
    check!(CDataRef, CData);
    check!(CommentRef, Comment);
    check!(ProcessingInstructionRef, ProcessingInstruction);
    check!(NamespaceRef, Namespace);
    check!(DocumentTypeRef, DocumentType);
    let doctype = nodes
        .iter()
        .find_map(|node| node.as_document_type())
        .unwrap();
    assert_eq!(doctype.declaration(), ("r", None, None));
}

#[test]
fn all_read_kinds_convert_for_native_and_dynamic_sources() {
    let doc = fixture();
    check_read_conversions(doc.root().as_node());
    check_read_conversions((&doc as &dyn Navigator).root());
}

#[cfg(feature = "readonly-dom")]
#[test]
fn all_read_kinds_convert_for_packed_sources() {
    let doc = ReadOnlyDocument::from_document(&fixture()).unwrap();
    check_read_conversions(doc.root().as_node());
    check_read_conversions((&doc as &dyn Navigator).root());
}

#[test]
fn all_mutable_kinds_convert_reborrow_and_freeze() {
    let mut doc = fixture();
    let retained: Vec<(NodeKind, NodeHandle)> = nodes(doc.root().as_node())
        .into_iter()
        .map(|node| (node.kind(), node.handle()))
        .collect();
    macro_rules! check {
        ($edit:ident, $view:ident, $kind:ident, $borrow:ident) => {{
            let handle = retained
                .iter()
                .find(|(k, _)| *k == NodeKind::$kind)
                .unwrap()
                .1;
            let mut node = doc.edit(handle).unwrap();
            assert_eq!(node.$borrow().unwrap().handle().as_node(), handle);
            let mut edit: $edit<'_> = node.try_into().unwrap();
            {
                let borrowed: $edit<'_> = edit.reborrow();
                assert_eq!(borrowed.as_ref().as_node().handle(), handle);
            }
            assert_eq!(edit.as_node_mut().handle(), handle);
            let generic: NodeMut<'_> = edit.into();
            let edit: $edit<'_> = generic.try_into().unwrap();
            let read: $view<'_, Document> = edit.into();
            assert_eq!(read.as_node().handle(), handle);
            let read = $edit::try_from(doc.edit(handle).unwrap())
                .unwrap()
                .into_ref();
            assert_eq!(read.as_node().handle(), handle);

            let &(wrong_kind, wrong_handle) = retained
                .iter()
                .find(|(k, _)| *k != NodeKind::$kind)
                .unwrap();
            let expected = NodeAccessError::WrongKind {
                expected: NodeKind::$kind,
                actual: wrong_kind,
            };
            let mut wrong = doc.edit(wrong_handle).unwrap();
            assert_eq!(wrong.$borrow().unwrap_err(), expected);
            assert_eq!(wrong.kind(), wrong_kind);
            assert_eq!($edit::try_from(wrong).unwrap_err(), expected);
        }};
    }
    check!(DocumentMut, DocumentRef, Document, as_document_mut);
    check!(ElementMut, ElementRef, Element, as_element_mut);
    check!(AttributeMut, AttributeRef, Attribute, as_attribute_mut);
    check!(TextMut, TextRef, Text, as_text_mut);
    check!(CDataMut, CDataRef, CData, as_cdata_mut);
    check!(CommentMut, CommentRef, Comment, as_comment_mut);
    check!(
        ProcessingInstructionMut,
        ProcessingInstructionRef,
        ProcessingInstruction,
        as_processing_instruction_mut
    );
    check!(NamespaceMut, NamespaceRef, Namespace, as_namespace_mut);
    check!(
        DocumentTypeMut,
        DocumentTypeRef,
        DocumentType,
        as_document_type_mut
    );
}

#[test]
fn consuming_edits_return_reads_with_the_original_lifetime() {
    fn freeze(node: NodeMut<'_>) -> NodeRef<'_, Document> {
        node.into()
    }
    fn freeze_element(element: ElementMut<'_>) -> ElementRef<'_, Document> {
        element.into_ref()
    }
    let mut doc = Document::new().unwrap();
    let mut element = doc.create_element("item").unwrap();
    element.reborrow().set_attribute("key", "value").unwrap();
    let read = freeze_element(element);
    assert_eq!(read.attribute("key").as_deref(), Some("value"));
    let root = freeze(doc.root_mut().into());
    assert_eq!(root.kind(), NodeKind::Document);
}

fn hash(value: &impl Hash) -> u64 {
    let mut state = DefaultHasher::new();
    value.hash(&mut state);
    state.finish()
}

fn check_borrowed_keys<S: Navigator + ?Sized>(root: NodeRef<'_, S>, other_root: NodeRef<'_, S>) {
    let source_nodes = nodes(root);
    let other_nodes = nodes(other_root);
    macro_rules! check {
        ($view:ident, $kind:ident) => {{
            let node = *source_nodes
                .iter()
                .find(|n| n.kind() == NodeKind::$kind)
                .unwrap();
            let other = *other_nodes
                .iter()
                .find(|n| n.kind() == NodeKind::$kind)
                .unwrap();
            let view: $view<'_, S> = node.try_into().unwrap();
            let same: $view<'_, S> = node.try_into().unwrap();
            let foreign: $view<'_, S> = other.try_into().unwrap();
            let borrowed: &NodeRef<'_, S> = view.borrow();
            assert_eq!(*borrowed, node);
            assert_eq!(view, same);
            assert_ne!(view, foreign);
            assert_eq!(hash(&view), hash(&node));
            let map = HashMap::from([(view, 42)]);
            assert_eq!(map.get(&node), Some(&42));
            assert_eq!(map.get(&other), None);
            let mut set = HashSet::from([view]);
            assert!(!set.insert(same));
            assert!(set.contains(&node));
            assert!(!set.contains(&other));

            let handle = view.handle();
            let other_handle = foreign.handle();
            let raw = node.handle();
            let other_raw = other.handle();
            let borrowed: &NodeHandle = handle.borrow();
            assert_eq!(*borrowed, raw);
            assert_eq!(hash(&handle), hash(&raw));
            assert_eq!(handle.cmp(&other_handle), raw.cmp(&other_raw));
            let map = HashMap::from([(handle, 42)]);
            assert_eq!(map.get(&raw), Some(&42));
            assert_eq!(map.get(&other_raw), None);
            let ordered = BTreeMap::from([(handle, 42), (other_handle, 99)]);
            assert_eq!(ordered.get(&raw), Some(&42));
            assert_eq!(ordered.get(&other_raw), Some(&99));
        }};
    }
    check!(DocumentRef, Document);
    check!(ElementRef, Element);
    check!(AttributeRef, Attribute);
    check!(TextRef, Text);
    check!(CDataRef, CData);
    check!(CommentRef, Comment);
    check!(ProcessingInstructionRef, ProcessingInstruction);
    check!(NamespaceRef, Namespace);
    check!(DocumentTypeRef, DocumentType);
}

#[test]
fn borrowed_keys_preserve_identity_for_every_node_kind() {
    let doc = fixture();
    let clone = doc.clone_deep().unwrap();
    check_borrowed_keys(doc.root().as_node(), clone.root().as_node());
    check_borrowed_keys(
        (&doc as &dyn Navigator).root(),
        (&clone as &dyn Navigator).root(),
    );
}

#[cfg(feature = "readonly-dom")]
#[test]
fn borrowed_keys_support_packed_and_dynamic_sources_without_eq_or_hash_bounds() {
    let original = fixture();
    let doc = ReadOnlyDocument::from_document(&original).unwrap();
    let copy = ReadOnlyDocument::from_document(&original).unwrap();
    check_borrowed_keys(doc.root().as_node(), copy.root().as_node());
    check_borrowed_keys(
        (&doc as &dyn Navigator).root(),
        (&copy as &dyn Navigator).root(),
    );
}

#[test]
#[cfg_attr(
    feature = "std",
    expect(
        clippy::mutable_key_type,
        reason = "node keys hash immutable retained identities, not document caches"
    )
)]
fn equal_text_in_distinct_nodes_is_not_equal_identity() {
    let doc = Document::parse(StringEventReader::from_str("<r>same<!--gap-->same</r>")).unwrap();
    let element = doc.document_element().unwrap();
    let mut texts = element.as_node().children().filter_map(NodeRef::as_text);
    let first = texts.next().unwrap();
    let second = texts.next().unwrap();
    assert_eq!(first.data(), second.data());
    assert_ne!(first, second);
    let map = HashMap::from([(first, 1), (second, 2)]);
    assert_eq!(map.get(&first.as_node()), Some(&1));
    assert_eq!(map.get(&second.as_node()), Some(&2));
}

fn mixed_contract<S: Navigator + ?Sized>(source: &S) {
    let root = source.root();
    let nodes: Vec<_> = root.descendants_and_self().collect();
    assert_eq!(nodes.len(), 7);
    assert_eq!(nodes[0].kind(), NodeKind::Document);
    assert_eq!(nodes[2].value_as::<u32>().unwrap(), 12);
    assert_eq!(nodes[3].kind(), NodeKind::Comment);
    assert_eq!(nodes[4].kind(), NodeKind::ProcessingInstruction);
    assert_eq!(nodes[6].string_value(), "child");
    assert_eq!(nodes[6].ancestors_and_self().count(), 4);
    assert_eq!(nodes[6].root_of(), root);
    assert_eq!(nodes[2].following_siblings().count(), 3);
    assert_eq!(nodes[5].preceding_siblings().count(), 3);
    let mut visited = Vec::new();
    root.for_each_descendant(|node| visited.push(node));
    assert_eq!(visited, nodes[1..]);
    let mut counted = Vec::new();
    root.for_each_descendant_with_attribute_count(|node, count| counted.push((node, count)));
    assert_eq!(
        counted.iter().map(|(node, _)| *node).collect::<Vec<_>>(),
        visited
    );
    assert_eq!(
        counted.iter().map(|(_, count)| *count).collect::<Vec<_>>(),
        [1, 0, 0, 0, 0, 0]
    );
    let ordered = root
        .in_document_order([nodes[5], nodes[2], nodes[5]])
        .unwrap();
    assert_eq!(ordered, [nodes[2], nodes[5]]);
    assert!(nodes[2].document_order(nodes[5]).unwrap().is_lt());

    let memory = GlobalPool::new();
    let expected = root.to_bytes().unwrap();
    let mut chunked = Vec::new();
    let chunks = root.to_chunks(&memory);
    assert!(format!("{chunks:?}").starts_with("WriterChunks {"));
    for chunk in chunks {
        chunk
            .unwrap()
            .consume_all_slices(|bytes| chunked.extend_from_slice(bytes));
    }
    assert_eq!(chunked, expected);
    assert_eq!(root.to_xml_string().unwrap().as_bytes(), expected);
    let options = WriterOptions::default().with_encoding(OutputEncoding::Utf16Le);
    let expected = root.to_bytes_with_options(&options).unwrap();
    let mut chunked = Vec::new();
    for chunk in root.to_chunks_with_options(options.clone(), &memory) {
        chunk
            .unwrap()
            .consume_all_slices(|bytes| chunked.extend_from_slice(bytes));
    }
    assert_eq!(chunked, expected);
    root.to_xml_string_with_options(&options).unwrap_err();
}

#[test]
fn mixed_operations_preserve_both_stores_and_trait_objects() {
    let doc = Document::parse(StringEventReader::from_str(
        "<r a='1'>12<!--c--><?pi data?><x>child</x></r>",
    ))
    .unwrap();
    mixed_contract(&doc);
    mixed_contract(&doc as &dyn Navigator);
    #[cfg(feature = "readonly-dom")]
    mixed_contract(&ReadOnlyDocument::from_document(&doc).unwrap());
}

#[test]
fn independently_borrowed_views_reject_incompatible_sources() {
    let left = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let right = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let a = left.root().as_node();
    let b = right.root().as_node();
    assert_ne!(a, b);
    assert_eq!(
        a.document_order(b).unwrap_err(),
        NodeAccessError::DifferentSource
    );
    assert!(a.deep_equals(b).unwrap());
    assert_eq!(
        a.in_document_order([a, b]).unwrap_err(),
        NodeAccessError::DifferentSource
    );
    assert_eq!(
        a.in_document_order([b]).unwrap_err(),
        NodeAccessError::DifferentSource
    );
    let left: &dyn Navigator = &left;
    let right: &dyn Navigator = &right;
    assert_eq!(
        left.root().document_order(right.root()).unwrap_err(),
        NodeAccessError::DifferentSource
    );
}

#[test]
fn detached_views_retain_annotations_order_and_mixed_edits() {
    let mut doc = Document::parse(StringEventReader::from_str(
        "<r><a>same</a><b/><a>same</a></r>",
    ))
    .unwrap();
    let root = doc.document_element().unwrap().handle();
    let handles: Vec<_> = doc
        .resolve_element(root)
        .unwrap()
        .as_node()
        .children()
        .map(NodeRef::handle)
        .collect();
    doc.edit(handles[0])
        .unwrap()
        .add_annotation(String::from("annotation"));
    doc.edit_element(root).unwrap().detach();
    let a = doc.resolve(handles[0]).unwrap();
    let b = doc.resolve(handles[1]).unwrap();
    let c = doc.resolve(handles[2]).unwrap();
    assert_eq!(a.root_of().handle(), root.as_node());
    assert_eq!(a.annotation::<String>().unwrap(), "annotation");
    assert_ne!(a.node_ordinal(), b.node_ordinal());
    assert!(a.deep_equals(c).unwrap());
    assert!(!a.deep_equals(b).unwrap());
    assert_eq!(
        a.following().map(NodeRef::handle).collect::<Vec<_>>(),
        [handles[1], handles[2], c.first_child().unwrap().handle()]
    );
    assert_eq!(
        b.preceding().map(NodeRef::handle).collect::<Vec<_>>(),
        [handles[0], a.first_child().unwrap().handle()]
    );
    let mut edit = doc.edit(handles[1]).unwrap();
    let child = edit.append_text("added").unwrap().into_handle();
    assert_eq!(
        edit.as_ref().first_child().unwrap().handle(),
        child.as_node()
    );
}

fn borrowed_leaf_text(doc: &(impl Navigator + ?Sized)) {
    let root = doc.document_element().unwrap();
    assert!(root.as_node().node_text().is_none());
    assert!(doc.root().node_text().is_none());
    assert!(
        doc.root()
            .children()
            .filter(|node| !node.is_element())
            .all(|node| node.node_text().is_none())
    );
    assert!(
        root.namespaces()
            .all(|node| node.as_node().node_text().is_none())
    );
    assert!(matches!(
        root.attributes().next().unwrap().as_node().node_text(),
        Some(Cow::Borrowed("attribute"))
    ));
    let values: Vec<_> = root
        .as_node()
        .children()
        .map(|node| node.node_text().unwrap())
        .collect();
    assert_eq!(values, ["text", "comment", "cdata", "data"]);
    assert!(values.iter().all(|value| matches!(value, Cow::Borrowed(_))));
}

#[test]
fn native_leaf_text_is_borrowed_in_both_stores() {
    let doc = parse(
        "<!DOCTYPE r><r xmlns:p='urn:p' a='attribute'>text<!--comment--><![CDATA[cdata]]><?pi data?></r>",
    );
    borrowed_leaf_text(&doc);
    #[cfg(feature = "readonly-dom")]
    borrowed_leaf_text(&ReadOnlyDocument::from_document(&doc).unwrap());
}

#[test]
fn filtered_axes_distinguish_unqualified_and_expanded_names() {
    let doc = parse("<r xmlns:p='urn:p'><item/><p:item/><nested><item/></nested><item/></r>");
    let root = doc.document_element().unwrap();
    assert_eq!(root.as_node().child_elements_named("item").count(), 2);
    assert_eq!(root.as_node().child_elements_named("p:item").count(), 0);
    assert_eq!(root.as_node().descendant_elements_named("item").count(), 3);
    let namespaced = root.as_node().child_elements().nth(1).unwrap();
    assert_eq!(
        root.as_node()
            .child_elements_expanded(namespaced.expanded_name())
            .map(ElementRef::handle)
            .collect::<Vec<_>>(),
        [namespaced.handle()]
    );
}

#[test]
fn axes_support_xpath_navigation_shapes() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns="urn:d" xmlns:p="urn:p"><a/><b><c/><d/></b><p:e xmlns:p="urn:p2"/></r>"#,
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let a = doc
        .resolve(root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let b = doc
        .resolve(root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .nth(1)
        .unwrap();
    let e = doc
        .resolve(root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .nth(2)
        .unwrap();
    let c = doc
        .resolve(b)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let d = doc
        .resolve(b)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .nth(1)
        .unwrap();

    assert_eq!(
        doc.resolve(c)
            .unwrap()
            .ancestors_and_self()
            .map(NodeRef::handle)
            .filter_map(|n| doc.local_name(n))
            .collect::<Vec<_>>(),
        ["c", "b", "r"]
    );
    assert_eq!(
        doc.resolve(b)
            .unwrap()
            .descendants_and_self()
            .map(NodeRef::handle)
            .filter_map(|n| doc.local_name(n))
            .collect::<Vec<_>>(),
        ["b", "c", "d"]
    );
    let a_name = doc.expanded_name(a).unwrap();
    assert_eq!(
        doc.resolve(root)
            .unwrap()
            .child_elements_expanded(a_name)
            .map(|element| element.as_node().handle())
            .collect::<Vec<_>>(),
        [a]
    );
    assert_eq!(
        doc.resolve(a)
            .unwrap()
            .following_sibling_elements()
            .map(|element| element.as_node().handle())
            .collect::<Vec<_>>(),
        [b, e]
    );
    assert_eq!(
        doc.resolve(e)
            .unwrap()
            .preceding_sibling_elements()
            .map(|element| element.as_node().handle())
            .collect::<Vec<_>>(),
        [b, a]
    );
    assert_eq!(
        doc.resolve(c)
            .unwrap()
            .following()
            .map(NodeRef::handle)
            .collect::<Vec<_>>()
            .iter()
            .filter_map(|&n| doc.local_name(n))
            .collect::<Vec<_>>(),
        ["d", "e"]
    );
    assert_eq!(
        doc.resolve(d)
            .unwrap()
            .preceding()
            .map(NodeRef::handle)
            .collect::<Vec<_>>()
            .iter()
            .filter_map(|&n| doc.local_name(n))
            .collect::<Vec<_>>(),
        ["a", "c"]
    );

    // Two declared bindings plus the implicit `xml` one (XPath 1.0 §5.4), which comes last.
    let in_scope = doc.cursor_namespaces_in_scope(e);
    assert_eq!(in_scope.len(), 3);
    assert_eq!(doc.namespace_node_name(in_scope[2]), Some("xml"));
    assert_eq!(
        doc.resolve(e)
            .unwrap()
            .as_element()
            .unwrap()
            .prefix_for_namespace("urn:p2"),
        Some("p")
    );
    assert_eq!(
        doc.resolve(e)
            .unwrap()
            .as_element()
            .unwrap()
            .default_namespace(),
        Some("urn:d")
    );
    assert_eq!(doc.cursor_in_document_order([e, a, b, a]), [a, b, e]);
}

#[test]
fn each_leaf_conversion_checks_its_kind() {
    let doc = Document::parse(StringEventReader::from_str(
        "<root xmlns:p='urn:p'>text<a/><![CDATA[data]]><!--comment--><?target data?></root>",
    ))
    .unwrap();
    assert!(doc.root().as_node().as_document().is_some());
    let root = doc.document_element().unwrap();
    let mut children = root.as_node().children();
    let text = children.next().unwrap();
    assert_eq!(text.as_text().unwrap().as_node().string_value(), "text");
    assert!(text.as_comment().is_none());
    assert!(text.as_cdata().is_none());
    assert!(children.next().unwrap().as_element().is_some());
    assert_eq!(
        children
            .next()
            .unwrap()
            .as_cdata()
            .unwrap()
            .as_node()
            .string_value(),
        "data"
    );
    assert_eq!(
        children
            .next()
            .unwrap()
            .as_comment()
            .unwrap()
            .as_node()
            .string_value(),
        "comment"
    );
    assert_eq!(
        children
            .next()
            .unwrap()
            .as_processing_instruction()
            .unwrap()
            .target(),
        "target"
    );
    let namespace = root
        .namespaces()
        .find(|node| node.prefix() == Some("p"))
        .unwrap();
    assert_eq!(namespace.uri(), "urn:p");
}
