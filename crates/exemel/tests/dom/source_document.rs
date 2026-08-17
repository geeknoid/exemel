//! Source-local identity, independent storage, and checked retention.
#![expect(clippy::unwrap_used, reason = "test assertions")]

use crate::raw_provider;
use std::panic;

use exemel::dom::AttributeRef;
use exemel::dom::ElementRef;
#[cfg(target_pointer_width = "64")]
use exemel::dom::NodeMut;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::dom::{
    Document, DocumentIdentity, NamespaceAxisView, Navigator, NavigatorExt, NodeAccessError,
    NodeHandle, NodeProvider, NodeRef, SourceDocument,
};
#[cfg(feature = "std")]
use exemel::stream::WriterOptions;
#[cfg(feature = "std")]
use exemel::stream::adapters::IoEventWriter;
use exemel::stream::adapters::StringEventReader;
use exemel::{model::ExpandedName, model::NodeKind, model::QName};
use raw_provider::{checked_raw_links, checked_raw_provider, checked_raw_values};
use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::HashSet;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

struct InlineSource {
    identity: DocumentIdentity,
    detached_identity: DocumentIdentity,
    name: &'static str,
    resolutions: AtomicUsize,
    retentions: AtomicUsize,
    bad_link: bool,
    kind: NodeKind,
    bad_metadata: bool,
}

impl InlineSource {
    fn new() -> Self {
        Self {
            identity: DocumentIdentity::new().unwrap(),
            detached_identity: DocumentIdentity::new().unwrap(),
            name: "root",
            resolutions: AtomicUsize::new(0),
            retentions: AtomicUsize::new(0),
            bad_link: false,
            kind: NodeKind::Element,
            bad_metadata: false,
        }
    }
}

impl NodeProvider for InlineSource {
    checked_raw_provider!();
}

/// An element whose first `id` attribute has a lexical name that disagrees with its expanded name.
struct MismatchedAttributeSource {
    identity: DocumentIdentity,
}

impl NodeProvider for MismatchedAttributeSource {
    checked_raw_provider!();
}

#[expect(
    clippy::unused_self,
    reason = "fixture primitives retain uniform checked forwarding receivers"
)]
impl MismatchedAttributeSource {
    fn storage_len(&self) -> usize {
        4
    }
    fn storage_root(&self) -> usize {
        0
    }
    fn storage_resolve(&self, handle: NodeHandle) -> Result<usize, NodeAccessError> {
        self.identity.resolve(handle, 4)
    }
    fn storage_handle(&self, position: usize) -> NodeHandle {
        self.identity
            .handle(u32::try_from(position).unwrap())
            .unwrap()
    }
    fn storage_kind(&self, c: usize) -> NodeKind {
        [
            NodeKind::Document,
            NodeKind::Element,
            NodeKind::Attribute,
            NodeKind::Attribute,
        ][c]
    }
    fn storage_parent(&self, c: usize) -> Option<usize> {
        [None, Some(0), Some(1), Some(1)][c]
    }
    fn storage_first_child(&self, c: usize) -> Option<usize> {
        (c == 0).then_some(1)
    }
    fn storage_next_sibling(&self, _: usize) -> Option<usize> {
        None
    }
    fn storage_prev_sibling(&self, _: usize) -> Option<usize> {
        None
    }
    fn storage_first_attribute(&self, c: usize) -> Option<usize> {
        (c == 1).then_some(2)
    }
    fn storage_next_attribute(&self, c: usize) -> Option<usize> {
        (c == 2).then_some(3)
    }
    fn storage_first_namespace(&self, _: usize) -> Option<usize> {
        None
    }
    fn storage_next_namespace(&self, _: usize) -> Option<usize> {
        None
    }
    fn storage_same_node(&self, a: usize, b: usize) -> bool {
        a == b
    }
    fn storage_document_order(&self, a: usize, b: usize) -> Ordering {
        a.cmp(&b)
    }
    fn storage_expanded_name(&self, c: usize) -> Option<ExpandedName<'_>> {
        [None, Some("e"), Some("id"), Some("id")][c].map(ExpandedName::local)
    }
    fn storage_qname(&self, c: usize) -> Option<QName<'_>> {
        [None, Some("e"), Some("x"), Some("id")][c].map(QName::local)
    }
    fn storage_string_value(&self, c: usize) -> Cow<'_, str> {
        Cow::Borrowed(["", "", "mismatched", "valid"][c])
    }
    fn storage_pi_target(&self, _: usize) -> Option<&str> {
        None
    }
    fn storage_namespace_node_name(&self, _: usize) -> Option<&str> {
        None
    }
    fn storage_namespace_binding(&self, _: usize) -> Option<(Option<&str>, &str)> {
        None
    }
}

#[test]
fn attribute_lookup_skips_attributes_that_iteration_skips() {
    let source = SourceDocument::new(MismatchedAttributeSource {
        identity: DocumentIdentity::new().unwrap(),
    })
    .unwrap();
    let element = source.document_element().unwrap();
    let iterated: Vec<_> = element.attributes().map(AttributeRef::value).collect();
    assert_eq!(iterated, ["valid"]);
    assert_eq!(element.attributes().count(), 1);
    let node = |position| {
        source
            .node(source.provider().identity.handle(position).unwrap())
            .unwrap()
    };
    assert_eq!(node(2).kind(), NodeKind::Attribute);
    assert!(node(2).as_attribute().is_none());
    assert!(node(3).as_attribute().is_some());
    assert_eq!(element.attribute("id").as_deref(), Some("valid"));
    assert_eq!(element.attribute_ns(None, "id").as_deref(), Some("valid"));
    assert_eq!(element.attribute("x"), None);
}

#[test]
fn borrowed_names_compare_across_sources_and_ignore_prefixes() {
    let first = Document::parse(StringEventReader::from_str(
        "<a:root xmlns:a='urn:items' a:id='key'/>",
    ))
    .unwrap();
    let second = Document::parse(StringEventReader::from_str(
        "<b:root xmlns:b='urn:items' b:id='key'/>",
    ))
    .unwrap();
    let first = first.document_element().unwrap();
    let second = second.document_element().unwrap();
    assert_eq!(first.qname(), QName::prefixed("a", "root"));
    assert_eq!(first.qname().to_string(), "a:root");
    assert_eq!(
        first.expanded_name(),
        ExpandedName::new(Some("urn:items"), "root")
    );
    assert_eq!(first.expanded_name(), second.expanded_name());
    assert_ne!(first.qname(), second.qname());
    assert!(ptr::eq(
        first.qname().local.as_ptr(),
        first.expanded_name().local.as_ptr()
    ));
    let first_attribute = first.attributes().next().unwrap();
    let second_attribute = second.attributes().next().unwrap();
    assert_eq!(
        first_attribute.expanded_name(),
        second_attribute.expanded_name()
    );
    let namespace = first.first_namespace().unwrap();
    assert_eq!(namespace.binding(), (Some("a"), "urn:items"));
    assert_eq!(
        namespace.as_node().namespace_binding(),
        Some(namespace.binding())
    );

    let external = SourceDocument::new(InlineSource::new()).unwrap();
    assert_eq!(
        external.document_element().unwrap().expanded_name(),
        ExpandedName::local("root")
    );
}

#[expect(
    clippy::unused_self,
    reason = "fixture primitives retain uniform checked forwarding receivers"
)]
impl InlineSource {
    fn storage_len(&self) -> usize {
        4
    }
    fn storage_root(&self) -> usize {
        0
    }
    fn storage_resolve(&self, handle: NodeHandle) -> Result<usize, NodeAccessError> {
        self.resolutions.fetch_add(1, Relaxed);
        if self.detached_identity.resolve(handle, 1).is_ok() {
            return Ok(3);
        }
        self.identity
            .resolve(handle, 1004)?
            .checked_sub(1000)
            .filter(|&position| position < 3)
            .ok_or(NodeAccessError::InvalidHandle)
    }
    fn storage_handle(&self, position: usize) -> NodeHandle {
        assert!(position < 4);
        self.retentions.fetch_add(1, Relaxed);
        if position == 3 {
            return self.detached_identity.handle(0).unwrap();
        }
        self.identity
            .handle(1000 + u32::try_from(position).unwrap())
            .unwrap()
    }
    fn storage_kind(&self, c: usize) -> NodeKind {
        [
            NodeKind::Document,
            self.kind,
            NodeKind::Text,
            NodeKind::Comment,
        ][c]
    }
    fn storage_parent(&self, c: usize) -> Option<usize> {
        [None, Some(0), Some(1), None][c]
    }
    fn storage_first_child(&self, c: usize) -> Option<usize> {
        if self.bad_link {
            return Some(usize::MAX);
        }
        [Some(1), Some(2), None, None][c]
    }
    fn storage_next_sibling(&self, _: usize) -> Option<usize> {
        None
    }
    fn storage_prev_sibling(&self, _: usize) -> Option<usize> {
        None
    }
    fn storage_first_attribute(&self, _: usize) -> Option<usize> {
        None
    }
    fn storage_next_attribute(&self, _: usize) -> Option<usize> {
        None
    }
    fn storage_first_namespace(&self, _: usize) -> Option<usize> {
        None
    }
    fn storage_next_namespace(&self, _: usize) -> Option<usize> {
        None
    }
    fn storage_same_node(&self, a: usize, b: usize) -> bool {
        a == b
    }
    fn storage_document_order(&self, a: usize, b: usize) -> Ordering {
        a.cmp(&b)
    }
    fn storage_expanded_name(&self, c: usize) -> Option<ExpandedName<'_>> {
        (c == 1 && !self.bad_metadata).then_some(ExpandedName::local(self.name))
    }
    fn storage_qname(&self, c: usize) -> Option<QName<'_>> {
        (c == 1 && !self.bad_metadata).then_some(QName::local(self.name))
    }
    fn storage_string_value(&self, c: usize) -> Cow<'_, str> {
        Cow::Borrowed(if c == 3 { "detached" } else { "value" })
    }
    fn storage_pi_target(&self, _: usize) -> Option<&str> {
        None
    }
    fn storage_namespace_node_name(&self, _: usize) -> Option<&str> {
        None
    }
    fn storage_namespace_binding(&self, _: usize) -> Option<(Option<&str>, &str)> {
        None
    }
}

#[test]
fn independent_and_dynamic_reads_check_provider_boundaries() {
    let source = SourceDocument::new(InlineSource::new()).unwrap();
    for nav in [&source as &dyn Navigator, &source as &dyn Navigator] {
        let root = nav.root();
        let element = root.first_child().unwrap().as_element().unwrap();
        assert_eq!(element.local_name(), "root");
        assert_eq!(element.qname(), QName::local(source.provider().name));
        assert_eq!(element.as_node().string_value(), "value");
        assert_eq!(
            element.as_node().first_child().unwrap().parent(),
            Some(element.as_node())
        );
        assert_eq!(element.as_node().descendants().count(), 1);
        let mut visited = Vec::new();
        root.for_each_descendant_with_attribute_count(|node, count| {
            visited.push((node.handle(), count));
        });
        assert_eq!(
            visited,
            root.descendants()
                .map(|node| (node.handle(), 0))
                .collect::<Vec<_>>()
        );
        assert_eq!(element.as_node().ancestors().count(), 1);
        assert_eq!(root.document_order(element.as_node()), Ok(Ordering::Less));
        assert_eq!(element.as_node().following().count(), 0);
        assert_eq!(
            element.as_node().first_child().unwrap().preceding().count(),
            0
        );
        assert_eq!(
            element.as_node().to_xml_string().unwrap(),
            "<root>value</root>"
        );
        let generic_entry = nav.document_element().unwrap().as_node();
        assert_eq!(generic_entry, element.as_node());
        assert_eq!(HashSet::from([generic_entry, element.as_node()]).len(), 1);
    }
    assert!(source.provider().resolutions.load(Relaxed) > 0);
    assert!(source.provider().retentions.load(Relaxed) >= 4);
    let copied = Document::from_document(&source).unwrap();
    assert_eq!(
        copied.document_element().unwrap().as_node().string_value(),
        "value"
    );
    #[cfg(feature = "readonly-dom")]
    let packed = ReadOnlyDocument::from_document(&source).unwrap();
    #[cfg(feature = "readonly-dom")]
    assert_eq!(
        packed.document_element().unwrap().as_node().string_value(),
        "value"
    );
    let resolutions = source.provider().resolutions.load(Relaxed);
    let retentions = source.provider().retentions.load(Relaxed);
    let retained = source.document_element().unwrap().handle();
    assert!(source.provider().retentions.load(Relaxed) >= retentions);
    let resolutions_after_retention = source.provider().resolutions.load(Relaxed);
    assert!(resolutions_after_retention >= resolutions);
    let node = source.node(retained.as_node()).unwrap();
    assert_eq!(
        source.provider().resolutions.load(Relaxed),
        resolutions_after_retention
    );
    assert_eq!(node.first_child().unwrap().string_value(), "value");
    assert!(source.provider().resolutions.load(Relaxed) > resolutions_after_retention);
}

#[test]
fn namespace_admission_preserves_offset_handles_and_detached_nodes() {
    let source = InlineSource::new();
    let detached = source.storage_handle(3);
    let source = SourceDocument::new(source).unwrap();
    let view = NamespaceAxisView::new(&source).unwrap();
    assert_eq!(view.resolve(detached).unwrap().string_value(), "detached");
    let root = view.document_element().unwrap();
    let namespace = root.namespaces_in_scope().next().unwrap();
    assert_eq!(namespace.prefix(), Some("xml"));
    assert_eq!(namespace.as_node().parent(), Some(root.as_node()));
    let synthetic = namespace.handle().as_node();
    assert_ne!(synthetic, detached);
    assert_eq!(
        view.resolve(synthetic).unwrap().namespace_binding(),
        Some((Some("xml"), "http://www.w3.org/XML/1998/namespace"))
    );
    assert_eq!(
        source.resolve(synthetic),
        Err(NodeAccessError::InvalidHandle)
    );
    let second = NamespaceAxisView::new(&source).unwrap();
    assert_eq!(
        second.resolve(synthetic),
        Err(NodeAccessError::InvalidHandle)
    );
    assert_eq!(
        view.root().document_order(second.root()),
        Err(NodeAccessError::DifferentSource)
    );
    assert_eq!(
        view.resolve(source.provider().identity.handle(999).unwrap()),
        Err(NodeAccessError::InvalidHandle)
    );
    assert_eq!(
        view.resolve(source.provider().identity.handle(1004).unwrap()),
        Err(NodeAccessError::InvalidHandle)
    );
    assert_eq!(
        view.resolve(source.provider().identity.handle(1003).unwrap()),
        Err(NodeAccessError::InvalidHandle)
    );
}

#[test]
fn release_boundaries_reject_foreign_and_cloned_identities() {
    let mut doc = Document::parse(StringEventReader::from_str("<root><child/></root>")).unwrap();
    let retained = doc.document_element().unwrap().handle();
    let clone = doc.clone_deep().unwrap();
    assert_eq!(clone.resolve(retained), Err(NodeAccessError::InvalidHandle));
    doc.edit(clone.root().handle()).unwrap_err();
    let foreign = SourceDocument::new(InlineSource::new()).unwrap();
    assert_eq!(
        foreign.resolve(retained.as_node()),
        Err(NodeAccessError::InvalidHandle)
    );
    let detached = doc.create_text("detached").unwrap().into_handle();
    let view = doc.namespace_axis_view().unwrap();
    assert_eq!(
        view.resolve(detached.as_node()).unwrap().string_value(),
        "detached"
    );
    assert!(view.resolve(detached.as_node()).unwrap().parent().is_none());
}

#[test]
fn namespace_contexts_and_structural_comparisons_use_bound_nodes() {
    let doc = Document::parse(StringEventReader::from_str(
        "<root xmlns:p='urn:p'><a key='1'>value</a><a key='1'>value</a><a key='2'>value</a></root>",
    ))
    .unwrap();
    let root = doc.document_element().unwrap();
    let mut children = root.as_node().child_elements();
    let first = children.next().unwrap();
    let second = children.next().unwrap();
    let third = children.next().unwrap();
    assert_eq!(first.as_node().deep_equals(second.as_node()), Ok(true));
    assert_eq!(first.as_node().deep_equals(third.as_node()), Ok(false));
    assert_eq!(
        first
            .attributes()
            .next()
            .unwrap()
            .as_node()
            .namespace_for_prefix(Some("p")),
        Some("urn:p")
    );
    assert_eq!(
        first
            .as_node()
            .first_child()
            .unwrap()
            .namespace_for_prefix(Some("p")),
        Some("urn:p")
    );
    assert_eq!(
        first
            .as_node()
            .first_child()
            .unwrap()
            .namespace_for_prefix(Some("xml")),
        Some("http://www.w3.org/XML/1998/namespace")
    );
    assert_eq!(
        first
            .as_node()
            .first_child()
            .unwrap()
            .namespace_for_prefix(Some("missing")),
        None
    );
    let copy = doc.clone_deep().unwrap();
    assert_eq!(
        first.as_node().deep_equals(
            copy.document_element()
                .unwrap()
                .as_node()
                .first_child()
                .unwrap()
        ),
        Ok(true)
    );
}

#[test]
fn native_local_edits_preserve_capacity_order_and_namespace_output() {
    let mut doc = Document::new().unwrap();
    let mut root = doc.root_mut();
    let mut element = root.append_element("root").unwrap();
    element.set_attribute("key", "value").unwrap();
    element.append_text("old").unwrap().set_data("new").unwrap();
    element
        .append_element("child")
        .unwrap()
        .append_text("inside")
        .unwrap();
    assert_eq!(element.as_ref().as_node().string_value(), "newinside");
    element.first_child().unwrap().detach().unwrap();
    assert_eq!(element.as_ref().as_node().string_value(), "inside");
    element
        .set_text_node("replacement")
        .unwrap()
        .set_data("final")
        .unwrap();
    assert_eq!(
        element.as_ref().as_node().to_xml_string().unwrap(),
        "<root key=\"value\">final</root>"
    );
    #[cfg(feature = "std")]
    {
        let memory = bytesbuf::mem::GlobalPool::new();
        let mut writer = IoEventWriter::with_options(
            Vec::new(),
            WriterOptions::default().with_fragments(true),
            &memory,
        );
        let mut events = element.as_ref().events();
        while let Some(event) = events.next() {
            writer.push(&event.unwrap()).unwrap();
        }
        assert_eq!(
            String::from_utf8({
                writer.finish().unwrap();
                writer.into_inner().unwrap()
            })
            .unwrap(),
            "<root key=\"value\">final</root>"
        );
    }
}

#[test]
fn malformed_safe_provider_positions_cannot_wrap_into_valid_nodes() {
    let mut source = InlineSource::new();
    source.bad_link = true;
    let source = SourceDocument::new(source).unwrap();
    panic::catch_unwind(panic::AssertUnwindSafe(|| source.root().first_child())).unwrap_err();
    let mut visited = false;
    panic::catch_unwind(panic::AssertUnwindSafe(|| {
        source
            .root()
            .for_each_descendant_with_attribute_count(|_, _| visited = true);
    }))
    .unwrap_err();
    assert!(!visited);
}

#[cfg(target_pointer_width = "64")]
#[test]
fn bound_position_size_is_one_pointer_plus_compact_local_id() {
    assert_eq!(size_of::<NodeRef<'_, Document>>(), 16);
    assert_eq!(size_of::<NodeRef<'_, dyn Navigator>>(), 24);
    assert_eq!(size_of::<NodeMut<'_>>(), 16);
}

#[test]
fn typed_conversion_traits_use_checked_external_metadata() {
    let source = SourceDocument::new(InlineSource::new()).unwrap();
    let node = source.root().first_child().unwrap();
    let element = ElementRef::try_from(node).unwrap();
    let borrowed: &NodeRef<'_, dyn Navigator> = element.as_ref();
    assert_eq!(*borrowed, node);
    let erased: NodeRef<'_, dyn Navigator> = element.into();
    assert_eq!(erased, node);
    assert!(source.provider().resolutions.load(Relaxed) > 0);
    assert!(source.provider().retentions.load(Relaxed) >= 4);
}

#[test]
fn typed_conversion_traits_report_invalid_required_metadata() {
    let mut source = InlineSource::new();
    source.bad_metadata = true;
    macro_rules! check {
        ($view:ident, $kind:ident) => {{
            source.kind = NodeKind::$kind;
            let admitted = SourceDocument::new(&source).unwrap();
            let node = admitted.root().first_child().unwrap();
            assert_eq!(
                exemel::dom::$view::try_from(node).unwrap_err(),
                NodeAccessError::InvalidMetadata
            );
        }};
    }
    check!(ElementRef, Element);
    check!(AttributeRef, Attribute);
    check!(ProcessingInstructionRef, ProcessingInstruction);
    check!(NamespaceRef, Namespace);
    check!(DocumentTypeRef, DocumentType);
    assert_eq!(
        NodeAccessError::InvalidMetadata.to_string(),
        "node has missing or invalid required metadata"
    );
}
