use super::CompositeNavigator;
#[cfg(test)]
use crate::dom::NavigatorExt;
use crate::dom::{Document, Navigator, NodeHandle, NodeSource};
use crate::dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::{Atom, Declaration, ExpandedName, Interner, NodeKind, QName, Result};
use alloc::borrow::Cow;
use alloc::boxed::Box;
#[cfg(test)]
use alloc::string::String;
#[cfg(test)]
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::result;

pub(crate) trait FoldedNavigator: Navigator + Send {
    fn has_native_names(&self) -> bool;
    fn append_document(&mut self, document: &Document) -> Result<NodeHandle>;
    fn append_fragment_with_limit(
        &mut self,
        ops: &[crate::xslt::result::RtfOp],
        limit: usize,
    ) -> Result<NodeHandle>;
}

impl<S: Navigator + ?Sized> FoldedNavigator for CompositeNavigator<'_, S> {
    fn has_native_names(&self) -> bool {
        CompositeNavigator::has_native_names(self)
    }

    fn append_document(&mut self, document: &Document) -> Result<NodeHandle> {
        CompositeNavigator::append_document(self, document)
    }

    fn append_fragment_with_limit(
        &mut self,
        ops: &[crate::xslt::result::RtfOp],
        limit: usize,
    ) -> Result<NodeHandle> {
        CompositeNavigator::append_fragment_with_limit(self, ops, limit)
    }
}

#[expect(
    clippy::large_enum_variant,
    reason = "the common owned path keeps Document inline; boxing it would add an allocation to every transform"
)]
pub(crate) enum Workspace<'a> {
    Owned(Document),
    Borrowed(Box<dyn FoldedNavigator + 'a>),
}

impl From<Document> for Workspace<'_> {
    fn from(doc: Document) -> Self {
        Self::Owned(doc)
    }
}

impl Workspace<'_> {
    pub(super) fn has_native_names(&self) -> bool {
        match self {
            Self::Owned(_) => true,
            Self::Borrowed(nav) => nav.has_native_names(),
        }
    }

    fn nav(&self) -> &dyn Navigator {
        match self {
            Self::Owned(doc) => doc,
            Self::Borrowed(nav) => nav.as_ref(),
        }
    }

    pub(super) fn append_document(&mut self, other: &Document) -> Result<NodeHandle> {
        match self {
            Self::Borrowed(nav) => nav.append_document(other),
            Self::Owned(doc) => Ok(doc
                .append_document(other)
                .map(crate::dom::DocumentHandle::as_node)?),
        }
    }

    pub(super) fn append_fragment(
        &mut self,
        ops: &[crate::xslt::result::RtfOp],
    ) -> Result<NodeHandle> {
        self.append_fragment_with_limit(
            ops,
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "fragment_document compares this limit only to ops.len(). RtfOp is nonzero-sized, so an addressable slice has fewer than usize::MAX-1 operations. MAX and MAX-1 admit exactly the same slices with identical errors, replay, and charged work.")]
            usize::MAX,
        )
    }

    fn append_fragment_with_limit(
        &mut self,
        ops: &[crate::xslt::result::RtfOp],
        limit: usize,
    ) -> Result<NodeHandle> {
        let doc = match self {
            Self::Borrowed(nav) => return nav.append_fragment_with_limit(ops, limit),
            Self::Owned(doc) => doc,
        };
        let fragment = crate::xslt::rtf_replay::fragment_document(Document::new()?, ops, limit)?;
        let root = doc
            .append_document(&fragment)
            .map(crate::dom::DocumentHandle::as_node)?;
        let host = crate::dom::NodeRef::new(&*doc, root)
            .first_child()
            .map(crate::dom::NodeRef::handle)
            .expect("the copied fragment root holds the host element appended above");
        doc.detach(host);
        Ok(host)
    }

    #[cfg(test)]
    fn owned_mut(&mut self) -> &mut Document {
        match self {
            Self::Owned(doc) => doc,
            Self::Borrowed(_) => unreachable!(
                "borrowed workspace append paths must dispatch to the auxiliary navigator"
            ),
        }
    }

    pub(in crate::xslt) fn node_ordinal(&self, node: NodeHandle) -> usize {
        self.storage_resolve(node).expect("retained workspace node")
    }

    pub(in crate::xslt) fn in_document_order(
        &self,
        nodes: impl IntoIterator<Item = NodeHandle>,
    ) -> Vec<NodeHandle> {
        LegacyNavigatorExt::cursor_in_document_order(self, nodes)
    }

    pub(super) fn root_handle(&self) -> NodeHandle {
        LegacyNavigator::root_handle(self)
    }
    #[cfg(test)]
    pub(super) fn kind(&self, node: NodeHandle) -> NodeKind {
        LegacyNavigator::kind(self, node)
    }
    #[cfg(test)]
    pub(in crate::xslt) fn string_value(&self, node: NodeHandle) -> String {
        LegacyNavigator::string_value(self, node).into_owned()
    }

    pub(super) fn revision(&self) -> u64 {
        match self {
            Self::Owned(doc) => doc.revision(),
            Self::Borrowed(_) => 0,
        }
    }

    #[cfg(test)]
    pub(super) fn node_text(&self, node: NodeHandle) -> Option<Cow<'_, str>> {
        match self {
            Self::Owned(doc) => doc.node_text(node).map(Cow::Borrowed),
            Self::Borrowed(nav) => nav.node_text(node).map(Cow::Owned),
        }
    }

    #[cfg(test)]
    pub(super) fn attribute(&self, node: NodeHandle, name: &str) -> Option<Cow<'_, str>> {
        match self {
            Self::Owned(doc) => doc.attribute(node, name).map(Cow::Borrowed),
            Self::Borrowed(nav) => nav.attribute(node, name).map(Cow::Owned),
        }
    }

    #[cfg(test)]
    pub(super) fn root_of(&self, node: NodeHandle) -> NodeHandle {
        let mut root = node;
        while let Some(parent) = self.cursor_parent(root) {
            root = parent;
        }
        root
    }
}

impl<'a> crate::dom::NodeRef<'a, Workspace<'_>> {
    pub(in crate::xslt) fn workspace_text(self) -> Option<Cow<'a, str>> {
        matches!(
            self.kind(),
            NodeKind::Text
                | NodeKind::CData
                | NodeKind::Comment
                | NodeKind::ProcessingInstruction
                | NodeKind::Attribute
        )
        .then(|| self.string_value())
    }
}

impl crate::dom::NodeStorage for Workspace<'_> {
    fn local_len(&self) -> usize {
        self.nav().storage_len()
    }
    fn local_resolve(
        &self,
        handle: NodeHandle,
    ) -> result::Result<usize, crate::dom::NodeAccessError> {
        self.nav().storage_resolve(handle)
    }
    fn local_handle(&self, position: usize) -> NodeHandle {
        self.nav().storage_handle(position)
    }

    fn local_root(&self) -> usize {
        self.nav().storage_root()
    }
    fn local_entity_origin(&self, node: usize) -> Option<&str> {
        self.nav().storage_entity_origin(node)
    }
    fn local_base_uri(&self) -> Option<&str> {
        self.nav().base_uri()
    }
    fn local_declaration(&self) -> Option<&Declaration> {
        self.nav().declaration()
    }
    fn local_doctype_info(&self, c: usize) -> Option<(&str, Option<&str>, Option<&str>)> {
        self.nav().storage_doctype_info(c)
    }
    fn local_is_unparsed_entity(&self, name: &str) -> bool {
        self.nav().is_unparsed_entity(name)
    }
    fn local_unparsed_entity_uri(&self, name: &str) -> Option<&str> {
        self.nav().unparsed_entity_uri(name)
    }
    fn local_for_each_unparsed_entity(&self, visit: &mut dyn FnMut(&str, &str)) {
        self.nav().for_each_unparsed_entity(visit);
    }
    fn local_for_each_declared_id_attribute(&self, visit: &mut dyn FnMut(ExpandedName)) {
        self.nav().raw_for_each_declared_id_attribute(visit);
    }
    fn local_for_each_scoped_id_attribute(&self, visit: &mut dyn FnMut(Atom, Atom)) {
        self.nav().storage_for_each_scoped_id_attribute(visit);
    }
    fn local_kind(&self, c: usize) -> NodeKind {
        self.nav().storage_kind(c)
    }
    fn local_parent(&self, c: usize) -> Option<usize> {
        self.nav().storage_parent(c)
    }
    fn local_first_child(&self, c: usize) -> Option<usize> {
        self.nav().storage_first_child(c)
    }
    fn local_next_sibling(&self, c: usize) -> Option<usize> {
        self.nav().storage_next_sibling(c)
    }
    fn local_prev_sibling(&self, c: usize) -> Option<usize> {
        self.nav().storage_prev_sibling(c)
    }
    fn local_first_attribute(&self, c: usize) -> Option<usize> {
        self.nav().storage_first_attribute(c)
    }
    fn local_next_attribute(&self, c: usize) -> Option<usize> {
        self.nav().storage_next_attribute(c)
    }
    fn local_first_namespace(&self, c: usize) -> Option<usize> {
        self.nav().storage_first_namespace(c)
    }
    fn local_next_namespace(&self, c: usize) -> Option<usize> {
        self.nav().storage_next_namespace(c)
    }
    fn local_namespace_axis_nodes(&self, c: usize) -> Option<crate::dom::SourceNodes<'_>> {
        self.nav().storage_namespace_axis_nodes(c)
    }
    #[cfg(test)]
    fn local_same_node(&self, a: usize, b: usize) -> bool {
        self.nav().storage_same_node(a, b)
    }
    fn local_document_order(&self, a: usize, b: usize) -> Ordering {
        self.nav().storage_document_order(a, b)
    }
    fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
        self.nav().storage_expanded_name(c)
    }
    fn local_qname(&self, c: usize) -> Option<QName> {
        self.nav().storage_qname(c)
    }
    fn local_string_value(&self, c: usize) -> Cow<'_, str> {
        self.nav().storage_string_value(c)
    }
    fn local_interner(&self) -> &Interner {
        self.nav().interner()
    }
    fn local_pi_target(&self, c: usize) -> Option<&str> {
        self.nav().storage_pi_target(c)
    }
    fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
        self.nav().storage_namespace_node_name(c)
    }
    fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)> {
        self.nav().storage_namespace_binding(c)
    }
    fn local_element_by_id(&self, id: &str) -> Option<usize> {
        self.nav().storage_element_by_id(id)
    }
    fn local_element_by_id_in(&self, context: usize, id: &str) -> Option<usize> {
        self.nav().storage_element_by_id_in(context, id)
    }
    fn local_has_element_name_index(&self) -> bool {
        self.nav().has_element_name_index()
    }
    #[cfg(any(test, feature = "xpath"))]
    fn local_descendant_elements_named(
        &self,
        c: usize,
        name: Atom,
        include_self: bool,
    ) -> Option<crate::dom::SourceNodes<'_>> {
        self.nav()
            .storage_descendant_elements_named(c, name, include_self)
    }
    #[cfg(any(test, feature = "xpath"))]
    fn local_sort_document_order(&self, handles: &mut [NodeHandle]) -> bool {
        self.nav().storage_sort_document_order(handles)
    }

    fn local_validate_handles(
        &self,
        handles: &[NodeHandle],
    ) -> result::Result<(), crate::dom::NodeAccessError> {
        self.nav().storage_validate_handles(handles)
    }

    // #[gamma::skip(fn_value.none, tag = "equivalent", reason = "A missing validation stamp disables only successful-source memoization. lookup_validated then repeats the same unmetered, callback-free Value::validate_source before returning the same binding and propagates the same invalid-handle errors.")]
    fn local_validation_stamp(&self) -> Option<NodeHandle> {
        self.nav().storage_validation_stamp()
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;
    use crate::dom::NodeRef;
    use crate::stream::adapters::StringEventReader;
    use crate::xslt::result::RtfOp;
    use alloc::format;
    use alloc::string::ToString;
    use alloc::vec;

    #[test]
    fn bounded_fragment_operations_propagate_through_owned_and_borrowed_workspaces() {
        let source = Document::new().unwrap();
        for owned in [false, true] {
            let mut workspace = if owned {
                Workspace::Owned(Document::new().unwrap())
            } else {
                Workspace::Borrowed(Box::new(CompositeNavigator::new(&source, false).unwrap()))
            };
            let before = workspace.as_navigator().storage_len();
            let ops = [RtfOp::Text("payload".into())];
            let error = workspace.append_fragment_with_limit(&ops, 0).unwrap_err();
            assert_eq!(error.context(), Some("XSLT fragment operation limit"));
            assert_eq!(workspace.as_navigator().storage_len(), before);
            let root = workspace.append_fragment_with_limit(&ops, 1).unwrap();
            assert_eq!(NodeRef::new(&workspace, root).string_value(), "payload");
        }
    }

    #[test]
    fn dec10_owned_and_borrowed_fragment_replay_preserve_text_and_propagate_capacity_errors() {
        let source = Document::new().unwrap();
        for owned in [false, true] {
            let mut workspace = if owned {
                Workspace::Owned(Document::new().unwrap())
            } else {
                Workspace::Borrowed(Box::new(CompositeNavigator::new(&source, false).unwrap()))
            };
            let root = workspace
                .append_fragment(&[
                    RtfOp::Start {
                        name: "value".into(),
                        attrs: Vec::new(),
                    },
                    RtfOp::Text("one".into()),
                    RtfOp::RawText("two".into()),
                    RtfOp::End,
                ])
                .unwrap();
            assert_eq!(
                crate::dom::NodeRef::new(&workspace, root).string_value(),
                "onetwo"
            );
            if let Workspace::Owned(doc) = &mut workspace {
                doc.limit_campaign_nodes(doc.arena_len());
                let error = workspace
                    .append_fragment(&[RtfOp::Text("full".into())])
                    .unwrap_err();
                assert_eq!(
                    error.category(),
                    crate::Error::capacity_exceeded(crate::Position::START).category()
                );
            }
        }
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "valid forest navigation fixtures")]
    fn dec10_late_forwarded_declaration_chains_and_primary_order_are_observable() {
        use crate::xslt::doc_transformer::NavigatorSource;
        let source = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<!DOCTYPE r SYSTEM 'urn:r'><r xmlns:p='urn:p' xmlns:q='urn:q'><a/><b/></r>",
        ))
        .unwrap();
        let borrowed = NavigatorSource(&source);
        let composite = CompositeNavigator::new(&source, false).unwrap();
        let workspace =
            Workspace::Borrowed(Box::new(CompositeNavigator::new(&source, false).unwrap()));
        let root = source.document_element().unwrap().as_node();
        let declarations = |nav: &dyn Navigator| {
            let mut cursor = nav.storage_first_namespace(root.position());
            let mut bindings = Vec::new();
            for _ in 0..source.storage_len() {
                let Some(position) = cursor else { break };
                let (prefix, uri) = nav.storage_namespace_binding(position).unwrap();
                bindings.push((
                    prefix.map(|atom| nav.interner().resolve(atom).to_string()),
                    nav.interner().resolve(uri).to_string(),
                ));
                cursor = nav.storage_next_namespace(position);
            }
            assert!(cursor.is_none(), "declaration chain did not terminate");
            bindings
        };
        let expected = declarations(&source);
        assert_eq!(expected.len(), 2);
        let children: Vec<_> = root.children().map(NodeRef::position).collect();
        for nav in [
            &borrowed as &dyn Navigator,
            &composite as &dyn Navigator,
            &workspace as &dyn Navigator,
        ] {
            assert_eq!(declarations(nav), expected);
            assert_eq!(
                nav.storage_doctype_info(source.storage_root()),
                source.storage_doctype_info(source.storage_root())
            );
            for &position in &children {
                assert_eq!(
                    nav.storage_document_order(position, position),
                    Ordering::Equal
                );
            }
        }
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "valid forest navigation fixtures")]
    fn dec10_forwarding_views_preserve_nonzero_roots_namespaces_and_id_domains() {
        use crate::dom::NamespaceAxisView;
        use crate::xslt::doc_transformer::NavigatorSource;
        let parse = |text| {
            Document::parse(crate::stream::adapters::StringEventReader::from_str(text)).unwrap()
        };
        let mut document = parse("<!DOCTYPE primary SYSTEM 'urn:doctype'><primary xml:id='same'/>");
        let second = parse(
            "<secondary xmlns:p='urn:p' xmlns:q='urn:q' xml:id='same'>\
             <item xml:id='inside'/></secondary>",
        );
        let second_root = document.append_document(&second).unwrap().as_node();
        document.root = second_root;
        let source = NamespaceAxisView::new(&document).unwrap();
        let borrowed = NavigatorSource(&source);
        let composite = CompositeNavigator::new(&source, false).unwrap();
        let workspace =
            Workspace::Borrowed(Box::new(CompositeNavigator::new(&source, false).unwrap()));
        for nav in [
            &borrowed as &dyn Navigator,
            &composite as &dyn Navigator,
            &workspace as &dyn Navigator,
        ] {
            assert_eq!(
                crate::xpath::XPath::compile("name(/*)")
                    .unwrap()
                    .evaluate(nav.root())
                    .unwrap(),
                crate::xpath::Value::Str("secondary".into())
            );
            assert!(!nav.is_unparsed_entity("not-declared"));
            for position in 0..source.storage_len() {
                assert_eq!(
                    nav.storage_doctype_info(position),
                    source.storage_doctype_info(position)
                );
                for id in ["same", "inside", "missing"] {
                    assert_eq!(
                        nav.storage_element_by_id_in(position, id),
                        source.storage_element_by_id_in(position, id)
                    );
                }
                assert_eq!(
                    nav.storage_document_order(0, second_root.index()),
                    Ordering::Less
                );
            }
            let element = source.document_element().unwrap().as_node().position();
            let expected: Vec<_> = source
                .storage_namespace_axis_nodes(element)
                .unwrap()
                .collect();
            let actual: Vec<_> = nav.storage_namespace_axis_nodes(element).unwrap().collect();
            assert_eq!(actual, expected);
            assert!(expected.len() >= 3);
            for position in expected {
                assert_eq!(
                    nav.storage_next_namespace(position),
                    source.storage_next_namespace(position)
                );
            }
            let foreign = parse("<foreign/>").root_handle().as_node();
            assert!(nav.storage_validate_handles(&[foreign]).is_err());
        }
        let owned = Workspace::Owned(Document::from_document(&source).unwrap());
        for position in 0..owned.storage_len() {
            let handle = owned.storage_handle(position);
            assert_eq!(owned.storage_resolve(handle).unwrap(), position);
        }
        let root = owned.document_element().unwrap().as_node().handle();
        let child = owned
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .handle();
        let mut unordered = [child, root];
        assert!(owned.storage_sort_document_order(&mut unordered));
        assert_eq!(unordered, [root, child]);
    }

    #[cfg(feature = "xinclude")]
    #[test]
    #[expect(clippy::panic, reason = "unexpected parser items fail the fixture")]
    fn workspace_copies_preserve_document_metadata_and_scoped_ids() {
        use crate::dom::{ByteParser, DocumentOptions, ParserItem, XIncludeOptions};

        let xml = r#"<?xml version="1.0"?><!DOCTYPE r [
            <!ATTLIST item id ID #IMPLIED>
            <!NOTATION image SYSTEM "urn:image">
            <!ENTITY logo SYSTEM "urn:logo" NDATA image>
        ]><r loose="global"><item id="one">text<?target data?></item></r>"#;
        let options = DocumentOptions::default().with_xinclude(XIncludeOptions::new());
        let mut parser = ByteParser::with_options(&options).unwrap();
        assert!(parser.push(xml).unwrap().next_item().is_none());
        let mut completion = parser.finish().unwrap();
        completion
            .set_base_uri("https://example.test/source.xml")
            .unwrap();
        let mut source = match completion.next_item().unwrap().unwrap() {
            ParserItem::Complete(document) => document,
            item => panic!("expected a completed metadata fixture, got {item:?}"),
        };
        source.declare_id_attribute(None, "loose").unwrap();
        let expected = source.to_xml_string().unwrap();
        let owned = Document::from_document(&source).unwrap();
        for workspace in [
            Workspace::Owned(owned),
            Workspace::Borrowed(Box::new(CompositeNavigator::new(&source, false).unwrap())),
        ] {
            assert_eq!(
                workspace.base_uri(),
                Some("https://example.test/source.xml")
            );
            let item = workspace.element_by_id("one").unwrap().as_node().handle();
            let pi = workspace
                .cursor_children(item)
                .find(|&node| workspace.kind(node) == NodeKind::ProcessingInstruction)
                .unwrap();
            assert_eq!(
                workspace.node(pi).unwrap().workspace_text().as_deref(),
                Some("data")
            );
            assert_eq!(workspace.node(item).unwrap().workspace_text(), None);
            let copy = Document::from_document(&workspace).unwrap();
            assert_eq!(copy.to_xml_string().unwrap(), expected);
            assert_eq!(copy.declaration(), source.declaration());
            assert_eq!(copy.base_uri(), Some("https://example.test/source.xml"));
            assert_eq!(copy.unparsed_entity_uri("logo"), Some("urn:logo"));
            for (id, name) in [("one", "item"), ("global", "r")] {
                assert_eq!(
                    copy.element_by_id(id).unwrap().as_node().local_name(),
                    Some(name)
                );
            }
        }
    }

    #[test]
    fn owned_workspace_keeps_original_nodes_while_appending_detached_fragments() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r id='one'>original</r>",
        ))
        .unwrap();
        let mut workspace = Workspace::from(document);
        let original = workspace.root_handle();
        let root = workspace.cursor_first_child(original).unwrap();
        let text = workspace.cursor_first_child(root).unwrap();
        assert_eq!(workspace.node_text(text).as_deref(), Some("original"));
        assert_eq!(workspace.attribute(root, "id").as_deref(), Some("one"));
        let revision = workspace.revision();

        let fragment = workspace
            .append_fragment(&[
                RtfOp::Start {
                    name: "frag".into(),
                    attrs: Vec::new(),
                },
                RtfOp::Text("fragment".into()),
                RtfOp::End,
            ])
            .unwrap();
        assert_eq!(workspace.cursor_parent(fragment), None);
        assert_eq!(workspace.string_value(fragment), "fragment");
        assert_eq!(workspace.string_value(original), "original");
        assert!(workspace.revision() > revision);
        let child = workspace.cursor_first_child(fragment).unwrap();
        assert_eq!(workspace.kind(child), NodeKind::Element);
        assert_eq!(workspace.node(child).unwrap().local_name(), Some("frag"));

        let other = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<secondary>other</secondary>",
        ))
        .unwrap();
        let appended = workspace.append_document(&other).unwrap();
        assert_eq!(workspace.string_value(appended), "other");
        assert_eq!(workspace.root_of(appended), appended);
        assert_eq!(workspace.root_of(text), original);
        assert_eq!(workspace.string_value(original), "original");

        let before = workspace.storage_len();
        let names = workspace.owned_mut().interner.len();
        workspace
            .owned_mut()
            .interner
            .set_capacity_limits(names, usize::MAX);
        let error = workspace
            .append_fragment(&[RtfOp::Start {
                name: "new-name-exceeds-capacity".into(),
                attrs: Vec::new(),
            }])
            .expect_err("exhausted workspace name capacity");
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert_eq!(workspace.storage_len(), before);
        assert_eq!(workspace.string_value(original), "original");
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "checks every forwarded navigation axis against the same fixture"
    )]
    fn shared_workspace_forwards_navigation_and_detaches_on_append() {
        let source = Arc::new(
            Document::parse(StringEventReader::from_str(
                r#"<?xml version="1.0"?><!DOCTYPE r [
                    <!ATTLIST item id ID #IMPLIED>
                    <!NOTATION image SYSTEM "urn:image">
                    <!ENTITY logo SYSTEM "urn:logo" NDATA image>
                ]><r xmlns:p="urn:p"><item id="one">text</item><?target data?></r>"#,
            ))
            .unwrap(),
        );
        let mut workspace = Workspace::Borrowed(Box::new(
            CompositeNavigator::new(source.as_ref(), false).unwrap(),
        ));
        let doc = workspace.root_handle();
        let doctype = workspace.cursor_first_child(doc).unwrap();
        let root = workspace.cursor_next_sibling(doctype).unwrap();
        let item = workspace.cursor_first_child(root).unwrap();
        let attr = workspace.cursor_first_attribute(item).unwrap();
        let text = workspace.cursor_first_child(item).unwrap();
        let pi = workspace.cursor_next_sibling(item).unwrap();
        let namespace = workspace.cursor_first_namespace(root).unwrap();

        assert_eq!(workspace.declaration(), source.declaration());
        assert_eq!(
            workspace.doctype_info(doctype),
            source.doctype_info(doctype)
        );
        assert!(workspace.is_unparsed_entity("logo"));
        assert_eq!(workspace.unparsed_entity_uri("logo"), Some("urn:logo"));
        let mut entities = Vec::new();
        workspace.for_each_unparsed_entity(&mut |name, uri| {
            entities.push((name.to_string(), uri.to_string()));
        });
        assert_eq!(entities, [("logo".to_string(), "urn:logo".to_string())]);
        assert_eq!(workspace.cursor_parent(item), Some(root));
        assert_eq!(workspace.cursor_prev_sibling(pi), Some(item));
        assert_eq!(workspace.cursor_next_attribute(attr), None);
        assert_eq!(
            workspace.cursor_next_namespace(namespace),
            source.cursor_next_namespace(namespace)
        );
        assert_eq!(
            workspace.cursor_namespace_axis_nodes(root),
            source.cursor_namespace_axis_nodes(root)
        );
        assert!(workspace.same_node(item, item));
        assert_eq!(workspace.document_order(item, pi), Ordering::Less);
        assert_eq!(workspace.expanded_name(item), source.expanded_name(item));
        assert_eq!(workspace.qname(item), source.qname(item));
        assert_eq!(workspace.string_value(item), "text");
        assert_eq!(workspace.pi_target(pi), Some("target"));
        assert_eq!(
            workspace.namespace_node_name(namespace),
            source.namespace_node_name(namespace)
        );
        assert_eq!(
            workspace.namespace_binding(namespace),
            source.namespace_binding(namespace)
        );
        assert_eq!(
            workspace
                .interner()
                .resolve(workspace.expanded_name(item).unwrap().local),
            "item"
        );
        assert_eq!(
            workspace
                .element_by_id("one")
                .map(|element| element.as_node().handle()),
            Some(item)
        );
        assert_eq!(
            workspace
                .node(root)
                .expect("source node")
                .element_by_id("one")
                .map(|element| element.as_node().handle()),
            Some(item)
        );
        assert_eq!(
            workspace.has_element_name_index(),
            source.has_element_name_index()
        );
        let name = workspace.expanded_name(item).unwrap().local;
        assert_eq!(
            workspace
                .storage_descendant_elements_named(
                    workspace.storage_resolve(item).unwrap(),
                    name,
                    true,
                )
                .map(Iterator::collect::<Vec<_>>),
            Some(vec![workspace.storage_resolve(item).unwrap()]),
        );
        assert_eq!(
            workspace
                .storage_descendant_elements_named(
                    workspace.storage_resolve(root).unwrap(),
                    name,
                    false
                )
                .map(Iterator::collect::<Vec<_>>),
            source
                .storage_descendant_elements_named(
                    source.storage_resolve(root).unwrap(),
                    name,
                    false
                )
                .map(Iterator::collect::<Vec<_>>)
        );
        assert_eq!(workspace.node_text(text).as_deref(), Some("text"));
        assert_eq!(workspace.attribute(item, "id").as_deref(), Some("one"));
        assert_eq!(workspace.revision(), source.revision());

        let fragment = workspace
            .append_fragment(&[
                RtfOp::Start {
                    name: "frag".into(),
                    attrs: Vec::new(),
                },
                RtfOp::Text("fragment".into()),
                RtfOp::End,
            ])
            .unwrap();
        assert_eq!(workspace.string_value(fragment), "fragment");
        assert!(!workspace.has_element_name_index());
        assert_eq!(
            source
                .cursor_children(source.root_handle().as_node())
                .count(),
            2
        );
        assert!(matches!(workspace, Workspace::Borrowed(_)));
        let secondary =
            Document::parse(StringEventReader::from_str("<secondary>other</secondary>")).unwrap();
        let appended = workspace.append_document(&secondary).unwrap();
        assert_eq!(workspace.string_value(appended), "other");
        assert_eq!(workspace.string_value(item), "text");
        assert!(!workspace.has_element_name_index());
        for (root, name) in [(doc, "item"), (appended, "secondary")] {
            assert_eq!(
                crate::xpath::XPath::compile(format!("count(descendant::{name})"))
                    .unwrap()
                    .evaluate(crate::dom::NodeRef::new(&workspace, root))
                    .unwrap(),
                crate::xpath::Value::Num(1.0)
            );
        }
    }

    #[test]
    fn borrowed_workspace_appends_fragments_without_modifying_source() {
        let source =
            Document::parse(StringEventReader::from_str("<r><item>original</item></r>")).unwrap();
        let combined = CompositeNavigator::new(&source, false).unwrap();
        let mut workspace = Workspace::Borrowed(Box::new(combined));
        let root = workspace.root_handle();
        let item = workspace
            .node(
                workspace
                    .node(root)
                    .expect("source node")
                    .child_elements()
                    .next()
                    .unwrap()
                    .as_node()
                    .handle(),
            )
            .expect("source node")
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .handle();
        assert_eq!(workspace.string_value(item), "original");
        assert_eq!(workspace.revision(), 0);
        assert_eq!(workspace.node_text(item), None);
        let fragment = workspace
            .append_fragment(&[RtfOp::Text("folded".into())])
            .unwrap();
        assert_eq!(workspace.string_value(fragment), "folded");
        assert_eq!(workspace.string_value(item), "original");
        assert_eq!(
            source.string_value(source.root_handle().as_node()),
            "original"
        );
    }

    #[test]
    fn workspace_and_folded_navigator_report_native_name_support() {
        use crate::xslt::stylesheet_document::capacity_tests::ProbeNavigator;

        let owned = Workspace::Owned(Document::new().unwrap());
        assert!(owned.has_native_names());

        let native_doc = Document::new().unwrap();
        let native_nav = CompositeNavigator::new(&native_doc, false).unwrap();
        assert!(FoldedNavigator::has_native_names(&native_nav));
        let borrowed_native = Workspace::Borrowed(Box::new(native_nav));
        assert!(borrowed_native.has_native_names());

        let probe = ProbeNavigator {
            document: Document::new().unwrap(),
            storage_len: None,
            element_first: false,
            stop_before_names: false,
        };
        let non_native_nav = CompositeNavigator::new(&probe, false).unwrap();
        assert!(!FoldedNavigator::has_native_names(&non_native_nav));
        let borrowed_non_native = Workspace::Borrowed(Box::new(non_native_nav));
        assert!(!borrowed_non_native.has_native_names());
    }
}
