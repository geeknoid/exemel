#![expect(clippy::unwrap_used, reason = "test assertions")]
use crate::legacy_dom::node_provider::{self, provider_links, provider_reads, provider_values};
use std::collections::BTreeSet;
use std::panic;
use std::sync::Arc;
use std::sync::Barrier;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use crate::tiny_document::{Row, TinyDocument};
use exemel::dom::NodeRef;
use exemel::dom::ReadOnlyDocument;
#[cfg(feature = "xinclude")]
use exemel::dom::XIncludeOptions;
use exemel::dom::{
    Document, DocumentIdentity, Navigator, NavigatorExt, NodeAccessError, NodeHandle, NodeProvider,
    SourceDocument,
};
use exemel::model::{ExpandedName, NodeKind, QName};
use exemel::stream::adapters::{EventReader, StringEventReader};
#[cfg(feature = "xpath")]
use exemel::xpath;
#[cfg(feature = "xpath")]
use exemel::xpath::Value;
use std::borrow::Cow;
use std::cmp;
use std::ptr;
const XML: &str = "<r><item id='a'>42</item></r>";

#[test]
fn mutable_copy_skips_missing_optional_doctype_and_namespace_details() {
    let mut provider = TinyDocument::parse_provider("<r xmlns:p='urn:p'><p:child/></r>");
    provider.append(Row::new(NodeKind::DocumentType, Some(0)));
    provider.append(Row::new(NodeKind::Comment, Some(0)));
    provider.append(Row::new(NodeKind::Namespace, Some(1)));
    let source = SourceDocument::new(provider).unwrap();
    let doctype = source
        .root()
        .children()
        .find(|node| node.kind() == NodeKind::DocumentType)
        .unwrap();
    let error = doctype.to_xml_string().unwrap_err();
    assert!(error.is_malformed_tag());
    assert_eq!(
        error.context(),
        Some("navigator has a doctype node without doctype details")
    );
    for via_trait in [false, true] {
        let mut events = source.root().as_document().unwrap().events();
        loop {
            let event = if via_trait {
                events.next_event()
            } else {
                events.next()
            };
            if let Err(error) = event.expect("missing doctype error") {
                assert!(error.is_malformed_tag());
                break;
            }
        }
        assert!(events.next_event().is_none());
        assert!(events.next().is_none());
    }
    let copy = Document::from_document(&source).unwrap();
    assert_eq!(
        copy.to_xml_string().unwrap(),
        "<r xmlns:p=\"urn:p\"><p:child></p:child></r><!---->"
    );
    let child = copy
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap();
    assert_eq!(child.namespace_uri(), Some("urn:p"));
    assert_eq!(child.local_name(), "child");
    assert!(matches!(
        copy.resolve(source.root().handle()),
        Err(NodeAccessError::InvalidHandle)
    ));
}

#[test]
fn callback_traversal_visits_siblings_in_order_and_stays_inside_the_selected_subtree() {
    let source =
        TinyDocument::parse("<r>head<a id='not a child'/><b>inside<c/>after</b><d/>tail</r>");
    let root = source.document_element().unwrap().as_node();
    let mut visited = Vec::new();
    root.for_each_descendant(|node| {
        visited.push(
            node.local_name()
                .map_or_else(|| node.string_value().into_owned(), str::to_owned),
        );
    });
    assert_eq!(
        visited,
        ["head", "a", "b", "inside", "c", "after", "d", "tail"]
    );
    visited.clear();
    root.child_elements()
        .nth(1)
        .unwrap()
        .as_node()
        .for_each_descendant(|node| {
            visited.push(
                node.local_name()
                    .map_or_else(|| node.string_value().into_owned(), str::to_owned),
            );
        });
    assert_eq!(visited, ["inside", "c", "after"]);
    visited.clear();
    root.child_elements()
        .next()
        .unwrap()
        .as_node()
        .for_each_descendant(|node| visited.push(node.string_value().into_owned()));
    assert_eq!(visited, Vec::<String>::new());
}

struct DefaultProvider(Document);

struct AxisProbe {
    document: Document,
    leaf_axes: Arc<AtomicUsize>,
    omit_root_namespace: bool,
}

impl AxisProbe {
    fn count_leaf_axis(&self, node: NodeHandle) -> Result<(), NodeAccessError> {
        if matches!(
            self.document.resolve(node)?.kind(),
            NodeKind::Text
                | NodeKind::Comment
                | NodeKind::ProcessingInstruction
                | NodeKind::DocumentType
                | NodeKind::Attribute
        ) {
            self.leaf_axes.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }
}

impl NodeProvider for AxisProbe {
    fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
        node_provider::visit(&self.document, visitor);
    }
    fn root_handle(&self) -> NodeHandle {
        self.document.root().handle().into()
    }
    fn first_attribute(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        self.count_leaf_axis(node)?;
        node_provider::first_attribute(&self.document, node)
    }
    fn first_namespace(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        self.count_leaf_axis(node)?;
        if self.omit_root_namespace && node == self.document.root().handle().into() {
            Ok(None)
        } else {
            node_provider::first_namespace(&self.document, node)
        }
    }
    provider_values! {
        self => &self.document;
        kind -> NodeKind;
        expanded_name -> Option<ExpandedName<'_>>;
        qname -> Option<QName<'_>>;
        string_value -> Cow<'_, str>;
        pi_target -> Option<&str>;
        namespace_node_name -> Option<&str>;
        namespace_binding -> Option<(Option<&str>, &str)>;
    }
    provider_links! {
        self => &self.document;
        parent; first_child; next_sibling; prev_sibling;
        next_attribute; next_namespace;
    }
}

#[test]
fn element_only_queries_do_not_read_leaf_namespace_or_attribute_axes() {
    let calls = Arc::new(AtomicUsize::new(0));
    let probe = AxisProbe {
        document: Document::parse(StringEventReader::from_str(
            "<r xmlns:p='urn:p'>leaf<!--comment--><?target data?><a/></r>",
        ))
        .unwrap(),
        leaf_axes: Arc::clone(&calls),
        omit_root_namespace: false,
    };
    assert_eq!(NodeProvider::element_by_id(&probe, "missing"), Ok(None));
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    let source = SourceDocument::new(probe).unwrap();
    calls.store(0, Ordering::Relaxed);
    let text = source
        .document_element()
        .unwrap()
        .as_node()
        .first_child()
        .unwrap();
    assert_eq!(text.namespace_for_prefix(Some("p")), Some("urn:p"));
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    #[cfg(feature = "readonly-dom")]
    {
        for node in source.root().descendants() {
            source.provider().first_attribute(node.handle()).unwrap();
            source.provider().first_namespace(node.handle()).unwrap();
        }
        let metadata_calls = calls.swap(0, Ordering::Relaxed);
        assert!(metadata_calls > 0);
        let copy = ReadOnlyDocument::from_document(&source).unwrap();
        assert_eq!(
            calls.load(Ordering::Relaxed).checked_sub(metadata_calls),
            Some(0),
            "copying must add no leaf-axis reads beyond the required capacity-counting pass",
        );
        assert_eq!(
            copy.document_element().unwrap().as_node().string_value(),
            "leaf"
        );
    }
}

#[cfg(feature = "readonly-dom")]
#[test]
fn read_only_copy_does_not_confuse_slot_one_with_an_implicit_namespace() {
    let source = SourceDocument::new(AxisProbe {
        document: Document::parse(StringEventReader::from_str("<r><a/></r>")).unwrap(),
        leaf_axes: Arc::new(AtomicUsize::new(0)),
        omit_root_namespace: true,
    })
    .unwrap();
    let copy = ReadOnlyDocument::from_document(&source).unwrap();
    let root = copy.document_element().unwrap().as_node();
    let child = root.first_child().unwrap();
    assert_eq!(root.local_name(), Some("r"));
    assert_eq!(root.document_order(child).unwrap(), cmp::Ordering::Less);
    assert_eq!(child.document_order(root).unwrap(), cmp::Ordering::Greater);
}

struct FailingIdProvider {
    document: Document,
    operation: &'static str,
    node: NodeHandle,
}

impl FailingIdProvider {
    fn check(&self, operation: &str, node: NodeHandle) -> Result<(), NodeAccessError> {
        if operation == self.operation && node == self.node {
            Err(NodeAccessError::CapacityExceeded {
                resource: "provider",
            })
        } else {
            Ok(())
        }
    }
}

impl NodeProvider for FailingIdProvider {
    fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
        node_provider::visit(&self.document, visitor);
    }

    fn root_handle(&self) -> NodeHandle {
        self.document.root().handle().into()
    }

    fn kind(&self, node: NodeHandle) -> Result<NodeKind, NodeAccessError> {
        self.check("kind", node)?;
        Ok(self.document.resolve(node)?.kind())
    }

    fn parent(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        self.check("parent", node)?;
        node_provider::parent(&self.document, node)
    }

    fn first_attribute(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        self.check("first_attribute", node)?;
        node_provider::first_attribute(&self.document, node)
    }

    fn expanded_name(&self, node: NodeHandle) -> Result<Option<ExpandedName<'_>>, NodeAccessError> {
        self.check("expanded_name", node)?;
        Ok(self.document.resolve(node)?.expanded_name())
    }

    fn qname(&self, node: NodeHandle) -> Result<Option<QName<'_>>, NodeAccessError> {
        self.check("qname", node)?;
        Ok(self.document.resolve(node)?.qname())
    }

    fn string_value(&self, node: NodeHandle) -> Result<Cow<'_, str>, NodeAccessError> {
        self.check("string_value", node)?;
        Ok(self.document.resolve(node)?.string_value())
    }

    fn first_child(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        self.check("first_child", node)?;
        node_provider::first_child(&self.document, node)
    }

    fn next_sibling(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        self.check("next_sibling", node)?;
        node_provider::next_sibling(&self.document, node)
    }

    fn next_attribute(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        self.check("next_attribute", node)?;
        node_provider::next_attribute(&self.document, node)
    }

    provider_values! {
        self => &self.document;
        pi_target -> Option<&str>;
        namespace_node_name -> Option<&str>;
        namespace_binding -> Option<(Option<&str>, &str)>;
    }
    provider_links! {
        self => &self.document;
        prev_sibling;
        first_namespace;
        next_namespace;
    }
}

#[test]
fn source_admission_propagates_a_lexical_name_provider_failure() {
    let document = Document::parse(StringEventReader::from_str("<r/>")).expect("document");
    let node = document
        .document_element()
        .expect("root")
        .handle()
        .as_node();
    let error = SourceDocument::new(FailingIdProvider {
        document,
        operation: "qname",
        node,
    })
    .map(|_source| ())
    .expect_err("the provider rejected a required name read");
    assert_eq!(
        error,
        NodeAccessError::CapacityExceeded {
            resource: "provider"
        }
    );
}

#[test]
fn default_id_search_propagates_provider_failures_without_panicking() {
    for operation in [
        "parent",
        "kind",
        "first_attribute",
        "expanded_name",
        "qname",
        "string_value",
        "first_child",
        "next_sibling",
        "next_attribute",
    ] {
        let document = Document::parse(StringEventReader::from_str(
            "<r><a id='different' other='needle'/></r>",
        ))
        .unwrap();
        let element = document
            .document_element()
            .unwrap()
            .as_node()
            .first_child()
            .unwrap();
        let node = if matches!(
            operation,
            "expanded_name" | "qname" | "string_value" | "next_attribute"
        ) {
            element
                .as_element()
                .unwrap()
                .first_attribute()
                .unwrap()
                .as_node()
                .handle()
        } else if operation == "parent" {
            document.root().handle().into()
        } else {
            element.handle()
        };
        let provider = FailingIdProvider {
            document,
            operation,
            node,
        };
        assert_eq!(
            NodeProvider::element_by_id(&provider, "needle"),
            Err(NodeAccessError::CapacityExceeded {
                resource: "provider"
            }),
            "{operation}",
        );
    }
    let provider = DefaultProvider(
        Document::parse(StringEventReader::from_str("<r other='needle'/>")).unwrap(),
    );
    assert_eq!(NodeProvider::element_by_id(&provider, "needle"), Ok(None));
}

#[test]
fn attribute_lookup_skips_provider_nodes_with_wrong_kinds_or_missing_names() {
    for defect in 0..3 {
        let mut provider = TinyDocument::parse_provider("<r broken='value'/>");
        let attribute = provider
            .rows
            .iter_mut()
            .find(|row| row.kind == NodeKind::Attribute)
            .unwrap();
        match defect {
            0 => attribute.kind = NodeKind::Text,
            1 => attribute.name = None,
            _ => attribute.expanded = None,
        }
        let source = SourceDocument::new(provider).unwrap();
        assert_eq!(source.document_element().unwrap().attribute("broken"), None);
    }
}

impl NodeProvider for DefaultProvider {
    fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
        node_provider::visit(&self.0, visitor);
    }

    fn root_handle(&self) -> NodeHandle {
        self.0.root().as_node().handle()
    }

    fn unparsed_entity_uri(&self, name: &str) -> Option<&str> {
        self.0.unparsed_entity_uri(name)
    }

    provider_reads! { self => &self.0 }
}

#[test]
fn unparsed_entity_membership_uses_the_providers_uri_without_a_separate_override() {
    let source = SourceDocument::new(DefaultProvider(
        Document::parse(StringEventReader::from_str(
            "<!DOCTYPE r [<!NOTATION image SYSTEM 'image'><!ENTITY logo SYSTEM 'logo.png' NDATA image>]><r/>",
        )).unwrap(),
    )).unwrap();
    assert!(source.is_unparsed_entity("logo"));
    assert_eq!(source.unparsed_entity_uri("logo"), Some("logo.png"));
    assert!(!source.is_unparsed_entity("missing"));
}

#[test]
fn mutable_copy_clears_owned_attribute_values_before_a_shorter_following_start_tag() {
    let mut provider = TinyDocument::parse_provider("<r><a x='one' y='two'/><b z='three'/></r>");
    provider.owned_leaf_text = true;
    let source = SourceDocument::new(provider).unwrap();
    let copy = Document::from_document(&source).unwrap();
    assert_eq!(
        copy.to_xml_string().unwrap(),
        "<r><a x=\"one\" y=\"two\"></a><b z=\"three\"></b></r>"
    );
}

#[test]
fn copying_a_provider_with_an_absent_pi_target_does_not_invent_one() {
    let mut provider = TinyDocument::parse_provider("<r><?target data?></r>");
    provider
        .rows
        .iter_mut()
        .find(|row| row.kind == NodeKind::ProcessingInstruction)
        .unwrap()
        .target = None;
    let source = SourceDocument::new(provider).unwrap();
    let copy = Document::from_document(&source).unwrap();
    let instruction = copy
        .root()
        .as_node()
        .descendants()
        .find(|node| node.kind() == NodeKind::ProcessingInstruction)
        .unwrap();
    assert_eq!(instruction.pi_target(), Some(""));
    assert_eq!(instruction.string_value(), "data");
}

#[repr(C, align(4096))]
struct OverlappingProvider {
    inner: SourceDocument<DefaultProvider>,
    document: Document,
}

impl NodeProvider for OverlappingProvider {
    fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
        node_provider::visit(&self.document, visitor);
    }
    fn root_handle(&self) -> NodeHandle {
        self.document.root_handle().as_node()
    }
    provider_reads! { self => &self.document }
}

#[test]
fn overlapping_source_addresses_do_not_make_distinct_retained_roots_interchangeable() {
    let source = SourceDocument::new(OverlappingProvider {
        inner: SourceDocument::new(DefaultProvider(Document::new().unwrap())).unwrap(),
        document: Document::new().unwrap(),
    })
    .unwrap();
    let outer: &dyn Navigator = &source;
    let inner: &dyn Navigator = &source.provider().inner;
    assert!(
        ptr::addr_eq(outer, inner),
        "aligned nested-provider fixture must share its first field's address"
    );
    assert_ne!(outer.root().handle(), inner.root().handle());
    assert_eq!(
        outer.root().document_order(inner.root()),
        Err(NodeAccessError::DifferentSource)
    );
    assert_eq!(
        inner.root().document_order(outer.root()),
        Err(NodeAccessError::DifferentSource)
    );
}

#[test]
fn provider_defaults_check_both_identities_and_search_sibling_subtrees() {
    let provider = DefaultProvider(
        Document::parse(StringEventReader::from_str(
            "<r><a><leaf id='first'/></a><b ignored='x' id='second'/></r>",
        ))
        .unwrap(),
    );
    let root = provider.root_handle();
    let element = provider.first_child(root).unwrap().unwrap();
    let native_root = provider.0.document_element().unwrap();
    let first = native_root
        .as_node()
        .child_elements()
        .next()
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap()
        .as_node()
        .handle();
    let second = native_root
        .as_node()
        .child_elements()
        .nth(1)
        .unwrap()
        .as_node()
        .handle();
    let borrowed = &provider;
    assert_eq!(NodeProvider::same_node(&borrowed, root, root), Ok(true));
    assert_eq!(NodeProvider::same_node(&borrowed, root, element), Ok(false));
    assert_eq!(
        NodeProvider::document_order(&borrowed, root, element),
        Ok(cmp::Ordering::Less)
    );
    assert_eq!(
        NodeProvider::document_order(&borrowed, element, root),
        Ok(cmp::Ordering::Greater)
    );
    assert_eq!(
        NodeProvider::element_by_id(&borrowed, "second"),
        Ok(Some(second))
    );
    assert_eq!(
        NodeProvider::element_by_id_in(&borrowed, second, "first"),
        Ok(Some(first))
    );
    assert_eq!(provider.element_by_id("first"), Ok(Some(first)));
    assert_eq!(provider.element_by_id("absent"), Ok(None));
    let foreign = DocumentIdentity::new().unwrap().handle(0).unwrap();
    for (a, b) in [(foreign, root), (root, foreign)] {
        assert_eq!(
            NodeProvider::same_node(&borrowed, a, b),
            Err(NodeAccessError::InvalidHandle)
        );
        assert_eq!(
            NodeProvider::document_order(&borrowed, a, b),
            Err(NodeAccessError::InvalidHandle)
        );
    }
}

#[test]
fn provider_references_forward_metadata_without_losing_values_or_visitors() {
    let mut provider =
        TinyDocument::parse_provider("<?xml version='1.0' standalone='yes'?><r code='key'/>");
    provider.base_uri = Some("https://custom.test/forwarded.xml".into());
    provider
        .declared_ids
        .push(ExpandedName::local("code").into());
    let borrowed = &provider;
    assert_eq!(
        NodeProvider::base_uri(&borrowed),
        Some("https://custom.test/forwarded.xml")
    );
    assert_eq!(NodeProvider::declaration(&borrowed), provider.declaration());
    assert!(NodeProvider::declaration(&borrowed).is_some());
    assert_eq!(
        NodeProvider::unparsed_entity_uri(&borrowed, "missing"),
        None
    );
    assert!(!NodeProvider::is_unparsed_entity(&borrowed, "missing"));
    let mut entities = Vec::new();
    NodeProvider::for_each_unparsed_entity(&borrowed, &mut |name, uri| {
        entities.push((name.to_owned(), uri.to_owned()));
    });
    assert_eq!(entities, Vec::<(String, String)>::new());
    let mut ids = Vec::new();
    NodeProvider::for_each_declared_id_attribute(&borrowed, &mut |name| {
        ids.push(name);
    });
    assert_eq!(ids, [ExpandedName::local("code")]);
    assert_eq!(
        NodeProvider::doctype_info(&borrowed, provider.root_handle()),
        Ok(None)
    );
    assert_eq!(
        NodeProvider::element_by_id(&borrowed, "key"),
        Ok(Some(provider.handle(1)))
    );
}

#[test]
fn custom_provider_origins_survive_owned_and_borrowed_sources() {
    for origin in [None, Some("https://custom.test/main.xml")] {
        let mut provider = TinyDocument::parse_provider(XML);
        provider.base_uri = origin.map(String::from);
        let check = |source: &dyn Navigator| {
            assert_eq!(source.base_uri(), origin);
            assert_eq!(Document::from_document(source).unwrap().base_uri(), origin);
            #[cfg(feature = "readonly-dom")]
            assert_eq!(
                ReadOnlyDocument::from_document(source).unwrap().base_uri(),
                origin
            );
        };
        check(&SourceDocument::new(&provider).unwrap());
        check(&SourceDocument::new(provider).unwrap());
    }
}

#[test]
fn leaf_text_preserves_custom_provider_ownership() {
    let mut provider =
        TinyDocument::parse_provider("<r a='attribute'>text<!--comment--><?pi data?></r>");
    provider.owned_leaf_text = true;
    let source = SourceDocument::new(provider).unwrap();
    let root = source.document_element().unwrap();
    assert!(root.as_node().node_text().is_none());
    assert!(source.root().node_text().is_none());
    let attribute = root
        .attributes()
        .next()
        .unwrap()
        .as_node()
        .node_text()
        .unwrap();
    assert!(matches!(attribute, Cow::Owned(_)));
    assert_eq!(attribute, "attribute");
    let values: Vec<_> = root
        .as_node()
        .children()
        .map(|node| node.node_text().unwrap())
        .collect();
    assert!(values.iter().all(|value| matches!(value, Cow::Owned(_))));
    assert_eq!(values, ["text", "comment", "data"]);
}

#[test]
fn mutable_copy_keeps_owned_and_borrowed_attribute_values_in_place() {
    let xml = "<r xmlns:p='urn:p' a='first' p:b='second'><c d='third' e=''/></r>";
    let expected = Document::parse(StringEventReader::from_str(xml))
        .unwrap()
        .to_xml_string()
        .unwrap();
    for owned in [false, true] {
        let mut provider = TinyDocument::parse_provider(xml);
        provider.owned_leaf_text = owned;
        let source = SourceDocument::new(provider).unwrap();
        let copy = Document::from_document(&source).unwrap();
        assert_eq!(copy.to_xml_string().unwrap(), expected);
    }
}

#[test]
fn direct_text_joins_several_runs_without_descendant_markup_or_empty_values() {
    for owned in [false, true] {
        let mut provider = TinyDocument::parse_provider(
            "<r>first<![CDATA[]]><!--gap--><![CDATA[second]]><part>nested</part>third</r>",
        );
        provider.owned_leaf_text = owned;
        let source = SourceDocument::new(provider).unwrap();
        let root = source.document_element().unwrap();
        let direct = root.direct_text();
        assert_eq!(direct, "firstsecondthird");
        assert!(matches!(direct, Cow::Owned(_)));
        assert_eq!(root.as_node().string_value(), "firstsecondnestedthird");

        let mut provider = TinyDocument::parse_provider("<r>empty<part/>remaining</r>");
        provider.owned_leaf_text = owned;
        provider
            .rows
            .iter_mut()
            .find(|row| row.kind == NodeKind::Text)
            .unwrap()
            .value
            .clear();
        let source = SourceDocument::new(provider).unwrap();
        assert_eq!(
            source.document_element().unwrap().direct_text(),
            "remaining"
        );
    }
}

#[cfg(feature = "xpath")]
#[test]
fn xpath_materializes_owned_provider_values_in_document_order() {
    let mut provider =
        TinyDocument::parse_provider("<r a='attribute'>first<part/>middle<part>last</part></r>");
    provider.owned_leaf_text = true;
    let source = SourceDocument::new(provider).unwrap();
    for (expression, expected) in [
        ("string(/r)", "firstmiddlelast"),
        ("string(/r/@a)", "attribute"),
        ("string(/r/text())", "first"),
        ("string(/r/part[1])", ""),
    ] {
        assert_eq!(
            xpath::evaluate(&source, expression).unwrap(),
            Value::Str(expected.into())
        );
    }
}

#[test]
fn structural_equality_compares_custom_providers_by_resolved_names() {
    let xml = "<r xmlns:p='urn:p' a='1'><p:item>text</p:item><!--note--><?pi data?></r>";
    let source = TinyDocument::parse(xml);
    let mut native = Document::new().unwrap();
    for index in 0..32 {
        native.create_element(format!("unused{index}")).unwrap();
    }
    native
        .append_events(StringEventReader::from_str(xml))
        .unwrap();
    let source_name = source.document_element().unwrap().expanded_name();
    let native_name = native.document_element().unwrap().expanded_name();
    assert_eq!(source_name, native_name);
    assert_ne!(source_name.local.as_ptr(), native_name.local.as_ptr());
    assert!(source.root().deep_equals(native.root().as_node()).unwrap());
    assert!(native.root().as_node().deep_equals(source.root()).unwrap());
    #[cfg(feature = "readonly-dom")]
    {
        let packed = ReadOnlyDocument::from_document(&native).unwrap();
        assert!(source.root().deep_equals(packed.root().as_node()).unwrap());
    };
    let different = TinyDocument::parse(
        "<r xmlns:p='urn:p' a='2'><p:item>text</p:item><!--note--><?pi data?></r>",
    );
    assert!(!source.root().deep_equals(different.root()).unwrap());
}

#[cfg(feature = "xinclude")]
#[test]
fn inclusion_borrows_a_custom_source_document() {
    let source = TinyDocument::parse("<part>retained</part>");
    let mut target = Document::parse(StringEventReader::from_str(
        "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='part'/></r>",
    ))
    .unwrap();
    let mut session = target.xinclude_session(&XIncludeOptions::default());
    session.next().unwrap().unwrap().provide(&source).unwrap();
    session.finish().unwrap();
    assert_eq!(
        source.document_element().unwrap().as_node().string_value(),
        "retained"
    );
    assert_eq!(
        target.document_element().unwrap().as_node().string_value(),
        "retained"
    );
}

#[test]
fn structural_equality_rejects_missing_names_and_compares_external_name_text() {
    let expected = TinyDocument::parse("<r/>");
    let mut missing = TinyDocument::parse_provider("<r/>");
    missing.rows[1].expanded = None;
    let missing = SourceDocument::new(missing).unwrap();
    assert_eq!(
        expected.root().deep_equals(missing.root()),
        Err(NodeAccessError::InvalidMetadata)
    );
    let mut invalid = TinyDocument::parse_provider("<r/>");
    invalid.rows[1].name = Some(QName::local("outside").into());
    invalid.rows[1].expanded = Some(ExpandedName::local("outside").into());
    let invalid = SourceDocument::new(invalid).unwrap();
    assert_eq!(expected.root().deep_equals(invalid.root()), Ok(false));
    let mut invalid_id = TinyDocument::parse_provider("<r code='key'/>");
    invalid_id
        .declared_ids
        .push(ExpandedName::local("outside").into());
    let invalid_id = SourceDocument::new(invalid_id).unwrap();
    assert_eq!(
        Document::from_document(&invalid_id)
            .unwrap()
            .element_by_id("key"),
        None
    );
}

#[test]
fn declared_ids_survive_custom_provider_copies() {
    let mut provider = TinyDocument::parse_provider("<r><item code='key'/></r>");
    let name = provider
        .rows
        .iter()
        .find(|row| row.kind == NodeKind::Attribute)
        .unwrap()
        .expanded
        .clone()
        .unwrap();
    provider.declared_ids.push(name);
    let source = SourceDocument::new(provider).unwrap();
    let copy = Document::from_document(&source).unwrap();
    assert_eq!(copy.element_by_id("key").unwrap().local_name(), "item");
    #[cfg(feature = "readonly-dom")]
    {
        let packed = ReadOnlyDocument::from_document(&source).unwrap();
        let copy = Document::from_document(&packed).unwrap();
        assert_eq!(copy.element_by_id("key").unwrap().local_name(), "item");
    }
}

#[test]
fn external_admission_rejects_duplicates_missing_roots_and_foreign_identities() {
    let mut source = TinyDocument::parse_provider(XML);
    let root = source.root_handle();
    source.enumeration = Some(vec![root, root, source.handle(1)]);
    assert_eq!(
        SourceDocument::new(source).unwrap_err(),
        NodeAccessError::InvalidHandle
    );

    let mut source = TinyDocument::parse_provider(XML);
    source.enumeration = Some(vec![source.handle(1)]);
    assert_eq!(
        SourceDocument::new(source).unwrap_err(),
        NodeAccessError::InvalidHandle
    );

    let mut source = TinyDocument::parse_provider(XML);
    source.enumeration = Some(vec![Document::new().unwrap().root().as_node().handle()]);
    assert_eq!(
        SourceDocument::new(source).unwrap_err(),
        NodeAccessError::InvalidHandle
    );

    let mut source = TinyDocument::parse_provider(XML);
    source.enumeration = Some(Vec::new());
    assert_eq!(
        SourceDocument::new(source).unwrap_err(),
        NodeAccessError::InvalidHandle
    );
}

#[test]
fn checked_provider_rejects_foreign_handles_on_every_node_operation() {
    let source = TinyDocument::parse_provider(XML);
    let provider: &(dyn NodeProvider + Sync) = &source;
    let foreign = Document::new().unwrap().root().as_node().handle();
    macro_rules! rejected {
        ($($method:ident;)*) => {$(
            assert_eq!(provider.$method(foreign).unwrap_err(), NodeAccessError::InvalidHandle);
        )*};
    }
    rejected! {
        kind; parent; first_child; next_sibling; prev_sibling;
        first_attribute; next_attribute; first_namespace; next_namespace;
        expanded_name; qname; string_value; pi_target; namespace_node_name;
        namespace_binding; doctype_info;
    }
    for (first, second) in [
        (foreign, provider.root_handle()),
        (provider.root_handle(), foreign),
    ] {
        assert_eq!(
            provider.same_node(first, second),
            Err(NodeAccessError::InvalidHandle)
        );
        assert_eq!(
            provider.document_order(first, second),
            Err(NodeAccessError::InvalidHandle)
        );
    }
    assert_eq!(
        provider.element_by_id_in(foreign, "a"),
        Err(NodeAccessError::InvalidHandle)
    );
    let borrowed = SourceDocument::new(provider).unwrap();
    assert_eq!(borrowed.root().string_value(), "42");
    assert_eq!(
        borrowed.resolve(foreign),
        Err(NodeAccessError::InvalidHandle)
    );
    let second = SourceDocument::new(provider).unwrap();
    assert_eq!(borrowed.root().handle(), second.root().handle());
    assert_eq!(
        borrowed.root().document_order(second.root()),
        Err(NodeAccessError::DifferentSource)
    );
}

#[test]
fn links_to_unenumerated_valid_identities_fail_explicitly() {
    let mut source = TinyDocument::parse_provider(XML);
    source.enumeration = Some(vec![source.root_handle()]);
    let source = SourceDocument::new(source).unwrap();
    panic::catch_unwind(panic::AssertUnwindSafe(|| source.root().first_child())).unwrap_err();
}

#[test]
fn typed_boundaries_reject_missing_custom_source_metadata() {
    let mut source = TinyDocument::parse_provider("<r xmlns:p='urn:p' a=''><?target?></r>");
    let attribute = source
        .rows
        .iter()
        .position(|row| row.kind == NodeKind::Attribute)
        .unwrap();
    let namespace = source
        .rows
        .iter()
        .position(|row| row.kind == NodeKind::Namespace)
        .unwrap();
    let pi = source
        .rows
        .iter()
        .position(|row| row.kind == NodeKind::ProcessingInstruction)
        .unwrap();
    source.rows[attribute].name = None;
    source.rows[namespace].binding = None;
    source.rows[pi].target = None;
    let source = SourceDocument::new(source).unwrap();
    let element = source.document_element().unwrap();
    assert!(element.first_attribute().is_none());
    assert!(element.first_namespace().is_none());
    assert!(
        element
            .as_node()
            .first_child()
            .unwrap()
            .as_processing_instruction()
            .is_none()
    );
    let mut source = source.into_provider();
    source.rows[1].expanded = None;
    let source = SourceDocument::new(source).unwrap();
    assert!(source.document_element().is_none());
    assert!(source.root().first_child().unwrap().as_element().is_none());

    let mut source = TinyDocument::parse_provider("<r/>");
    source.rows[1].name = None;
    let source = SourceDocument::new(source).unwrap();
    assert!(source.document_element().is_none());

    let mut source = TinyDocument::parse_provider("<r xmlns:p='urn:p' a=''/>");
    source.rows[1].name = Some(QName::local("a").into());
    let source = SourceDocument::new(source).unwrap();
    assert!(source.document_element().is_none());
    let mut source = source.into_provider();
    source.rows[1].name = Some(QName::local("outside-source").into());
    source.rows[1].expanded = Some(ExpandedName::local("outside-source").into());
    let source = SourceDocument::new(source).unwrap();
    assert_eq!(
        source.document_element().unwrap().local_name(),
        "outside-source"
    );
    let mut source = source.into_provider();
    source.rows[1].name = Some(QName::local("r").into());
    source.rows[1].expanded = Some(ExpandedName::local("r").into());
    let namespace = source
        .rows
        .iter_mut()
        .find(|row| row.kind == NodeKind::Namespace)
        .unwrap();
    namespace.binding = None;
    let source = SourceDocument::new(source).unwrap();
    assert!(
        source
            .document_element()
            .unwrap()
            .first_namespace()
            .is_none()
    );
}

#[derive(exemel_derive::FromXmlElement)]
struct Item {
    #[xml(attribute)]
    id: String,
    #[xml(text)]
    value: u32,
}

#[test]
fn generated_mapping_reads_independent_elements() {
    use exemel::serialization::FromXmlElement as _;
    let tiny = TinyDocument::parse(XML);
    let source: &dyn Navigator = &tiny;
    let item = source
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap();
    let value = Item::from_xml_element(item).unwrap();
    assert_eq!(value.id, "a");
    assert_eq!(value.value, 42);
}

#[test]
fn identities_stay_distinct_across_threads() {
    let barrier = Arc::new(Barrier::new(8));
    #[expect(
        clippy::needless_collect,
        reason = "start every worker before joining any worker"
    )]
    let workers: Vec<_> = (0..8)
        .map(|_| {
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                barrier.wait();
                (0..1_000)
                    .map(|_| DocumentIdentity::new().unwrap().handle(0).unwrap())
                    .collect::<Vec<_>>()
            })
        })
        .collect();
    let handles: BTreeSet<_> = workers
        .into_iter()
        .flat_map(|worker| worker.join().unwrap())
        .collect();
    assert_eq!(handles.len(), 8_000);
    assert!(!handles.contains(&Document::new().unwrap().root_handle().as_node()));
}

#[cfg(target_pointer_width = "64")]
#[test]
fn retained_handles_and_views_have_explicit_size_budgets() {
    assert_eq!(size_of::<NodeHandle>(), 16);
    assert_eq!(size_of::<Option<NodeHandle>>(), 16);
    assert_eq!(size_of::<NodeRef<'_, SourceDocument<TinyDocument>>>(), 16);
    assert_eq!(size_of::<NodeRef<'_, dyn Navigator>>(), 24);
}

#[test]
fn ordinary_navigation_returns_source_bound_views_for_custom_and_dynamic_sources() {
    fn check<N: Navigator + ?Sized>(source: &N) {
        let document: NodeRef<'_, N> = source.node(source.root().handle()).unwrap();
        let root = document.first_child().unwrap();
        assert!(ptr::eq(root.document(), source));
        let item = root.child_elements().next().unwrap();
        assert_eq!(item.local_name(), "item");
        let attribute = item.attributes().next().unwrap();
        assert_eq!(attribute.local_name(), "id");
        assert_eq!(attribute.value(), "a");
        assert!(ptr::eq(attribute.as_node().document(), source));
        let retained = item.handle();
        assert_eq!(
            source.node(retained.as_node()).unwrap().string_value(),
            "42"
        );
        assert_eq!(
            document
                .in_document_order([item.as_node(), document, item.as_node()])
                .unwrap(),
            [document, item.as_node()]
        );
        let mut visited = Vec::new();
        document.for_each_descendant_with_attribute_count(|node, count| {
            assert!(ptr::eq(node.document(), source));
            visited.push((node.kind(), count));
        });
        assert_eq!(
            visited,
            [
                (NodeKind::Element, 0),
                (NodeKind::Element, 1),
                (NodeKind::Text, 0)
            ]
        );
        assert_eq!(item.as_node().ancestors().count(), 2);
        assert_eq!(root.children().next().unwrap(), item.as_node());
    }
    let tiny = TinyDocument::parse(XML);
    check(&tiny);
    check(&tiny as &dyn Navigator);
    let other = TinyDocument::parse(XML);
    assert_eq!(
        tiny.root().document_order(other.root()),
        Err(NodeAccessError::DifferentSource)
    );
    let source: &dyn Navigator = &tiny;
    assert_eq!(
        source.resolve(other.root().handle()),
        Err(NodeAccessError::InvalidHandle)
    );
}

#[test]
fn independent_storage_composes_with_views_serialization_and_copying() {
    let tiny = TinyDocument::parse(XML);
    let source: &dyn Navigator = &tiny;
    let root = source.document_element().unwrap();
    let item = root.as_node().child_elements().next().unwrap();
    assert_eq!(item.local_name(), "item");
    assert_eq!(item.attribute("id").as_deref(), Some("a"));
    assert_eq!(item.as_node().value_as::<u32>().unwrap(), 42);
    assert_eq!(
        source
            .root()
            .in_document_order([item.as_node(), source.root()])
            .unwrap(),
        [source.root(), item.as_node()]
    );
    assert_eq!(
        source.root().to_xml_string().unwrap(),
        "<r><item id=\"a\">42</item></r>"
    );
    let copy = Document::from_document(source).unwrap();
    assert_eq!(
        copy.to_xml_string().unwrap(),
        "<r><item id=\"a\">42</item></r>"
    );
    assert_eq!(
        copy.resolve(source.root().handle()),
        Err(NodeAccessError::InvalidHandle)
    );
    #[cfg(feature = "readonly-dom")]
    {
        let compact = ReadOnlyDocument::from_document(source).unwrap();
        assert_eq!(
            compact.to_xml_string().unwrap(),
            copy.to_xml_string().unwrap()
        );
    }
}

#[cfg(feature = "readonly-dom")]
#[test]
fn compact_copy_accepts_custom_handles_and_preserves_declared_ids() {
    use exemel::dom::ReadOnlyDocument;

    let mut tiny = TinyDocument::parse_provider(
        "<?xml version='1.0'?><r xmlns:p='urn:p'><p:item key='a'>42</p:item><!--keep--><?pi data?></r>",
    );
    tiny.handle_offset = 500_000;
    tiny.declared_ids.push(ExpandedName::local("key").into());
    let tiny = SourceDocument::new(tiny).unwrap();
    let source: &dyn Navigator = &tiny;
    let compact = ReadOnlyDocument::from_document(source).unwrap();
    assert_eq!(
        compact.to_xml_string().unwrap(),
        "<?xml version=\"1.0\"?><r xmlns:p=\"urn:p\"><p:item key=\"a\">42</p:item><!--keep--><?pi data?></r>"
    );
    assert_eq!(compact.declaration(), tiny.declaration());
    assert_eq!(
        compact.resolve(source.root().handle()),
        Err(NodeAccessError::InvalidHandle)
    );
    let item = compact.element_by_id("a").unwrap();
    assert_eq!(item.local_name(), "item");
    assert_eq!(item.namespace_uri(), Some("urn:p"));
    assert_eq!(item.as_node().string_value(), "42");
    let xml = item
        .namespaces_in_scope()
        .find(|ns| ns.prefix() == Some("xml"))
        .unwrap()
        .as_node();
    assert_eq!(xml.kind(), NodeKind::Namespace);
    assert_eq!(
        xml.namespace_binding(),
        Some((Some("xml"), "http://www.w3.org/XML/1998/namespace"))
    );
    let again = ReadOnlyDocument::from_document(&compact as &dyn Navigator).unwrap();
    assert!(
        again
            .element_by_id("a")
            .map(|element| element.as_node().handle())
            .is_some()
    );
    assert_eq!(
        again.resolve(item.handle()),
        Err(NodeAccessError::InvalidHandle)
    );
    assert_eq!(
        again.to_xml_string().unwrap(),
        compact.to_xml_string().unwrap()
    );
}

#[cfg(feature = "readonly-dom")]
#[test]
fn compact_copy_keeps_a_nested_document_node_and_its_children() {
    let mut tiny = TinyDocument::parse_provider("<r/>");
    let nested = tiny.append(Row::new(NodeKind::Document, Some(1)));
    let mut text = Row::new(NodeKind::Text, Some(nested));
    text.value = "inside".into();
    tiny.append(text);
    let tiny = SourceDocument::new(tiny).unwrap();
    let compact = ReadOnlyDocument::from_document(&tiny).unwrap();
    let element = compact.document_element().unwrap().as_node();
    let copied = element.children().next().unwrap();
    assert_eq!(copied.kind(), NodeKind::Document);
    assert_eq!(copied.parent().map(NodeRef::handle), Some(element.handle()));
    let child = copied.children().next().unwrap();
    assert_eq!(child.kind(), NodeKind::Text);
    assert_eq!(child.string_value(), "inside");
}

#[cfg(feature = "readonly-dom")]
#[test]
fn compact_copy_reports_missing_navigator_details() {
    use exemel::dom::ReadOnlyDocument;

    for (kind, missing) in [
        (NodeKind::Element, "qualified name"),
        (NodeKind::Attribute, "qualified name"),
        (NodeKind::Namespace, "binding"),
        (NodeKind::ProcessingInstruction, "target"),
        (NodeKind::DocumentType, "doctype"),
    ] {
        let mut tiny = TinyDocument::parse_provider("<r/>");
        tiny.append(Row::new(kind, Some(1)));
        let tiny = SourceDocument::new(tiny).unwrap();
        let error = ReadOnlyDocument::from_document(&tiny).unwrap_err();
        assert!(error.to_string().contains(missing), "{error}");
    }
    let mut tiny = TinyDocument::parse_provider("<r/>");
    tiny.rows[1].expanded = None;
    let tiny = SourceDocument::new(tiny).unwrap();
    assert!(
        ReadOnlyDocument::from_document(&tiny)
            .unwrap_err()
            .to_string()
            .contains("expanded name")
    );
    let mut tiny = tiny.into_provider();
    tiny.rows[0].kind = NodeKind::Element;
    let tiny = SourceDocument::new(tiny).unwrap();
    assert!(
        ReadOnlyDocument::from_document(&tiny)
            .unwrap_err()
            .to_string()
            .contains("root must be a document")
    );
}

#[test]
fn identity_checks_ownership_bounds_and_retained_handles() {
    let first = DocumentIdentity::new().unwrap();
    let second = DocumentIdentity::new().unwrap();
    let handle = first.handle(7).unwrap();
    assert_ne!(handle, second.handle(7).unwrap());
    assert_eq!(first.resolve(handle, 8), Ok(7));
    assert_eq!(
        first.resolve(handle, 7),
        Err(NodeAccessError::InvalidHandle)
    );
    assert_eq!(
        second.resolve(handle, 8),
        Err(NodeAccessError::InvalidHandle)
    );
    assert_eq!(first.handle(u32::MAX), Err(NodeAccessError::InvalidHandle));
    assert_eq!(
        first.resolve(first.handle(u32::MAX - 1).unwrap(), u32::MAX as usize),
        Ok((u32::MAX - 1) as usize)
    );
    let moved = first;
    assert_eq!(moved.resolve(handle, 8), Ok(7));
    let tiny = TinyDocument::parse(XML);
    let foreign = TinyDocument::parse(XML).root().handle();
    assert_eq!(tiny.resolve(foreign), Err(NodeAccessError::InvalidHandle));
}

#[test]
fn copies_and_events_skip_provider_children_with_owned_node_kinds() {
    for kind in [NodeKind::Attribute, NodeKind::Namespace] {
        // The fixture gives attribute and namespace rows no siblings, so the child ends the chain.
        let mut provider = TinyDocument::parse_provider("<r>a<c/>b</r>");
        let child = &mut provider.rows[3];
        assert_eq!(child.kind, NodeKind::Element);
        child.kind = kind;
        let source = SourceDocument::new(provider).unwrap();
        assert_eq!(
            source.root().to_xml_string().unwrap(),
            "<r>a</r>",
            "{kind:?}"
        );
        let copy = Document::from_document(&source).unwrap();
        assert_eq!(copy.to_xml_string().unwrap(), "<r>a</r>", "{kind:?}");
    }
}
