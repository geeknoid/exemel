//! Test-only copied-tree workspace with a borrowed source and shared `XPath` cursors.
//! Auxiliary trees can grow.

use crate::dom::{Document, Navigator, NodeHandle, NodeSource};
use crate::interner::{Atom, Interner};
use crate::name::{ExpandedName, QName};
use crate::{Declaration, NodeKind};
use alloc::borrow::Cow;
use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;

/// Source cursors keep their original indices.
/// Auxiliary cursor indices exceed every source cursor index.
/// Never pass a translated cursor into either underlying store.
pub(super) struct CombinedNavigator<'a, N: Navigator + ?Sized> {
    source: &'a N,
    workspace: Document,
    offset: u32,
    names: Interner,
    workspace_atoms: Vec<Atom>,
    workspace_scopes: BTreeMap<usize, Vec<usize>>,
}

impl<'a, N: Navigator + ?Sized> CombinedNavigator<'a, N> {
    pub(super) fn new(source: &'a N) -> crate::Result<Self> {
        let offset = u32::try_from(source.storage_len())
            .ok()
            .filter(|&offset| offset < u32::MAX)
            .ok_or_else(|| crate::Error::capacity_exceeded(crate::Position::START))?;
        let names = source.interner().clone();
        let workspace = Document::new()?;
        let mut combined = Self {
            source,
            workspace,
            offset,
            names,
            workspace_atoms: Vec::new(),
            workspace_scopes: BTreeMap::new(),
        };
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The new workspace contains only Interner's five builtin names, already present in the cloned source interner. Extending their translations inserts no names and cannot fail a capacity check.")]
        combined.refresh_names()?;
        Ok(combined)
    }

    fn translated(&self, node: NodeHandle) -> NodeHandle {
        let index = self.offset + u32::try_from(node.index()).expect("workspace index fits u32");
        self.workspace.root_handle().as_node().with_index(index)
    }

    fn original_position(&self, node: usize) -> usize {
        node - self.offset as usize
    }
    fn is_workspace_position(&self, node: usize) -> bool {
        node >= self.offset as usize
    }
    fn mapped_position(&self, node: usize) -> usize {
        node + self.offset as usize
    }
    fn name_atom(&self, atom: Atom) -> Atom {
        self.workspace_atoms[atom.index() as usize]
    }

    fn refresh_names(&mut self) -> crate::Result<()> {
        // Both interners only grow; previous source indices and translations stay valid.
        self.names
            .extend_atom_translations(self.workspace.interner(), &mut self.workspace_atoms)
    }

    pub(super) fn append_document(&mut self, document: &Document) -> crate::Result<NodeHandle> {
        let last =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Each nonzero-sized Document node Vec has at least its root and implicit namespace, and its allocated byte size is at most isize::MAX. Two such node counts sum below usize::MAX, and subtracting one cannot underflow. Thus this checked arithmetic cannot return Err.")]
            self
            .workspace
            .arena_len()
            .checked_add(document.arena_len())
            .and_then(|len| len.checked_sub(1))
            .ok_or_else(|| crate::Error::capacity_exceeded(crate::Position::START))?;
        if (self.offset as usize)
            .checked_add(last)
            .is_none_or(|i| i >= u32::MAX as usize)
        {
            return Err(crate::Error::capacity_exceeded(crate::Position::START));
        }
        self.names.check_merge_capacity(document.interner())?;
        let root = self
            .workspace
            .append_document(document)
            .map(crate::dom::DocumentHandle::as_node)?;
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "check_merge_capacity above preflights every name from the appended document before any mutation. append_document only adds those names to workspace; names and its limits do not change between preflight and this extension. All newly translated names have therefore already passed the same capacity check.")]
        self.refresh_names()?;
        let mut nodes = vec![self.workspace.storage_resolve(root)?];
        while let Some(node) = nodes.pop() {
            if let Some(axis) = self.workspace.storage_namespace_axis_nodes(node) {
                let translated = axis.map(|n| n + self.offset as usize).collect();
                self.workspace_scopes
                    .insert(node + self.offset as usize, translated);
            }
            for mut next in
                // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "The three disjoint axes only push nodes onto a traversal stack. Each element's complete namespace axis is inserted under its own unique translated key in a BTreeMap. Permuting this traversal changes no key, value, error, charge, or returned cursor.")]
                [
                    self.workspace.storage_first_child(node),
                    self.workspace.storage_first_attribute(node),
                    self.workspace.storage_first_namespace(node),
                ]
            {
                while let Some(current) = next {
                    nodes.push(current);
                    // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Recorded Dec12 OutOfMemory target 9dba4eab2bf2: deleting this sole axis advance pushes the same node into the pending Vec indefinitely.")]
                    next =
                    // #[gamma::skip(match_arm.never_matches, tag = "equivalent", reason = "Attribute and namespace nodes have neither children nor namespace axes. Disabling either typed arm ends its chain via next_sibling(None), omitting only leaf nodes whose processing never inserts a workspace_scopes entry. The wildcard arm is not a never_matches candidate.")]
                    match self.workspace.storage_kind(current) {
                        NodeKind::Attribute => self.workspace.storage_next_attribute(current),
                        NodeKind::Namespace => self.workspace.storage_next_namespace(current),
                        _ => self.workspace.storage_next_sibling(current),
                    };
                }
            }
        }
        Ok(self.translated(root))
    }
}

#[expect(
    clippy::renamed_function_params,
    reason = "node describes cursor arguments more clearly than the trait's c"
)]
impl<N: Navigator + ?Sized> crate::dom::NodeStorage for CombinedNavigator<'_, N> {
    fn local_len(&self) -> usize {
        self.offset as usize + self.workspace.storage_len()
    }
    fn local_resolve(&self, handle: NodeHandle) -> Result<usize, crate::dom::NodeAccessError> {
        if handle.same_provenance(self.workspace.storage_handle(self.workspace.storage_root())) {
            let position = handle.index();
            if position >= self.offset as usize && position < self.storage_len() {
                Ok(position)
            } else {
                Err(crate::dom::NodeAccessError::InvalidHandle)
            }
        } else {
            self.source.storage_resolve(handle)
        }
    }
    fn local_handle(&self, position: usize) -> NodeHandle {
        assert!(
            position < self.storage_len(),
            "combined position outside source"
        );
        if position < self.offset as usize {
            self.source.storage_handle(position)
        } else {
            self.translated(
                self.workspace
                    .storage_handle(self.original_position(position)),
            )
        }
    }

    fn local_root(&self) -> usize {
        self.source.storage_root()
    }

    fn local_base_uri(&self) -> Option<&str> {
        self.source.base_uri()
    }
    fn local_declaration(&self) -> Option<&Declaration> {
        self.source.declaration()
    }
    fn local_doctype_info(&self, node: usize) -> Option<(&str, Option<&str>, Option<&str>)> {
        if self.is_workspace_position(node) {
            self.workspace
                .storage_doctype_info(self.original_position(node))
        } else {
            self.source.storage_doctype_info(node)
        }
    }
    fn local_is_unparsed_entity(&self, name: &str) -> bool {
        self.source.is_unparsed_entity(name)
    }
    fn local_unparsed_entity_uri(&self, name: &str) -> Option<&str> {
        self.source.unparsed_entity_uri(name)
    }
    fn local_kind(&self, node: usize) -> NodeKind {
        if self.is_workspace_position(node) {
            self.workspace.storage_kind(self.original_position(node))
        } else {
            self.source.storage_kind(node)
        }
    }
    fn local_parent(&self, node: usize) -> Option<usize> {
        if self.is_workspace_position(node) {
            self.workspace
                .storage_parent(self.original_position(node))
                .map(|position| self.mapped_position(position))
        } else {
            self.source.storage_parent(node)
        }
    }
    fn local_first_child(&self, node: usize) -> Option<usize> {
        if self.is_workspace_position(node) {
            self.workspace
                .storage_first_child(self.original_position(node))
                .map(|position| self.mapped_position(position))
        } else {
            self.source.storage_first_child(node)
        }
    }
    fn local_next_sibling(&self, node: usize) -> Option<usize> {
        if self.is_workspace_position(node) {
            self.workspace
                .storage_next_sibling(self.original_position(node))
                .map(|position| self.mapped_position(position))
        } else {
            self.source.storage_next_sibling(node)
        }
    }
    fn local_prev_sibling(&self, node: usize) -> Option<usize> {
        if self.is_workspace_position(node) {
            self.workspace
                .storage_prev_sibling(self.original_position(node))
                .map(|position| self.mapped_position(position))
        } else {
            self.source.storage_prev_sibling(node)
        }
    }
    fn local_first_attribute(&self, node: usize) -> Option<usize> {
        if self.is_workspace_position(node) {
            self.workspace
                .storage_first_attribute(self.original_position(node))
                .map(|position| self.mapped_position(position))
        } else {
            self.source.storage_first_attribute(node)
        }
    }
    fn local_next_attribute(&self, node: usize) -> Option<usize> {
        if self.is_workspace_position(node) {
            self.workspace
                .storage_next_attribute(self.original_position(node))
                .map(|position| self.mapped_position(position))
        } else {
            self.source.storage_next_attribute(node)
        }
    }
    fn local_first_namespace(&self, node: usize) -> Option<usize> {
        if self.is_workspace_position(node) {
            self.workspace
                .storage_first_namespace(self.original_position(node))
                .map(|position| self.mapped_position(position))
        } else {
            self.source.storage_first_namespace(node)
        }
    }
    fn local_next_namespace(&self, node: usize) -> Option<usize> {
        if self.is_workspace_position(node) {
            self.workspace
                .storage_next_namespace(self.original_position(node))
                .map(|position| self.mapped_position(position))
        } else {
            self.source.storage_next_namespace(node)
        }
    }
    fn local_namespace_axis_nodes(&self, node: usize) -> Option<crate::dom::SourceNodes<'_>> {
        if self.is_workspace_position(node) {
            self.workspace_scopes
                .get(&node)
                .map(|nodes| crate::dom::SourceNodes::from_positions(nodes))
        } else {
            self.source.storage_namespace_axis_nodes(node)
        }
    }
    #[cfg(test)]
    fn local_same_node(&self, a: usize, b: usize) -> bool {
        if self.is_workspace_position(a) || self.is_workspace_position(b) {
            a == b
        } else {
            self.source.storage_same_node(a, b)
        }
    }
    fn local_document_order(&self, a: usize, b: usize) -> Ordering {
        match (self.is_workspace_position(a), self.is_workspace_position(b)) {
            (false, false) => self.source.storage_document_order(a, b),
            (true, true) => self
                .workspace
                .storage_document_order(self.original_position(a), self.original_position(b)),
            (false, true) => Ordering::Less,
            (true, false) => Ordering::Greater,
        }
    }
    fn local_expanded_name(&self, node: usize) -> Option<ExpandedName> {
        if self.is_workspace_position(node) {
            self.workspace
                .storage_expanded_name(self.original_position(node))
                .map(|name| {
                    ExpandedName::new(
                        name.namespace.map(|a| self.name_atom(a)),
                        self.name_atom(name.local),
                    )
                })
        } else {
            self.source.storage_expanded_name(node)
        }
    }
    fn local_qname(&self, node: usize) -> Option<QName> {
        if self.is_workspace_position(node) {
            self.workspace
                .storage_qname(self.original_position(node))
                .map(|name| QName {
                    prefix: name.prefix.map(|a| self.name_atom(a)),
                    local: self.name_atom(name.local),
                })
        } else {
            self.source.storage_qname(node)
        }
    }
    fn local_string_value(&self, node: usize) -> Cow<'_, str> {
        if self.is_workspace_position(node) {
            self.workspace
                .storage_string_value(self.original_position(node))
        } else {
            self.source.storage_string_value(node)
        }
    }
    fn local_interner(&self) -> &Interner {
        &self.names
    }
    fn local_pi_target(&self, node: usize) -> Option<&str> {
        if self.is_workspace_position(node) {
            self.workspace
                .storage_pi_target(self.original_position(node))
        } else {
            self.source.storage_pi_target(node)
        }
    }
    fn local_namespace_node_name(&self, node: usize) -> Option<&str> {
        if self.is_workspace_position(node) {
            self.workspace
                .storage_namespace_node_name(self.original_position(node))
        } else {
            self.source.storage_namespace_node_name(node)
        }
    }
    fn local_namespace_binding(&self, node: usize) -> Option<(Option<Atom>, Atom)> {
        if self.is_workspace_position(node) {
            self.workspace
                .storage_namespace_binding(self.original_position(node))
                .map(|(prefix, uri)| (prefix.map(|a| self.name_atom(a)), self.name_atom(uri)))
        } else {
            self.source.storage_namespace_binding(node)
        }
    }
    fn local_element_by_id(&self, id: &str) -> Option<usize> {
        self.source.storage_element_by_id(id)
    }
    fn local_element_by_id_in(&self, context: usize, id: &str) -> Option<usize> {
        if self.is_workspace_position(context) {
            self.workspace
                .storage_element_by_id_in(self.original_position(context), id)
                .map(|n| n + self.offset as usize)
        } else {
            self.source.storage_element_by_id_in(context, id)
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]
    use super::*;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;

    #[test]
    fn repeated_appends_preserve_translation_prefixes_names_ids_and_order() {
        let source = Document::parse(StringEventReader::from_str(
            "<source xmlns:p='urn:primary'><p:item xml:id='same'/></source>",
        ))
        .unwrap();
        let primary = source.storage_element_by_id("same").unwrap();
        let mut combined = CombinedNavigator::new(&source).unwrap();
        let primary_name = combined.storage_expanded_name(primary).unwrap();
        let mut previous = Vec::new();
        for index in 0..32 {
            let document = Document::parse(StringEventReader::from_str(
                &(format!(
                    "<aux xmlns:p='urn:{index}'><p:item xml:id='same' p:a='v'/><tail/></aux>"
                )),
            ))
            .unwrap();
            let prefix = combined.workspace_atoms.clone();
            let root = combined.append_document(&document).unwrap();
            let root = combined.storage_resolve(root).unwrap();
            assert_eq!(&combined.workspace_atoms[..prefix.len()], prefix);
            let item = combined.storage_element_by_id_in(root, "same").unwrap();
            let name = combined.storage_expanded_name(item).unwrap();
            assert_eq!(combined.storage_local_name(item), Some("item"));
            assert_eq!(
                combined.storage_namespace_uri(item),
                Some(format!("urn:{index}").as_str())
            );
            assert_eq!(combined.storage_expanded_name(primary), Some(primary_name));
            assert_eq!(combined.storage_namespace_uri(primary), Some("urn:primary"));
            for &(old_root, old_item, old_name) in &previous {
                assert_eq!(
                    combined.storage_element_by_id_in(old_root, "same"),
                    Some(old_item)
                );
                assert_eq!(combined.storage_expanded_name(old_item), Some(old_name));
                assert_eq!(
                    combined.storage_document_order(old_item, item),
                    Ordering::Less
                );
                assert!(!combined.storage_same_node(old_item, item));
            }
            previous.push((root, item, name));
        }
    }

    #[test]
    fn appended_documents_keep_their_cursor_axes_and_names() {
        let source = Document::parse(StringEventReader::from_str(
            r#"<source><item xml:id="original"/></source>"#,
        ))
        .unwrap();
        let auxiliary = Document::parse(StringEventReader::from_str(r#"<aux xmlns:p="urn:parts" first="one" second="two"><p:item xml:id="aux-id">text</p:item><tail/><?status ok?></aux>"#))
        .unwrap();
        let mut combined = CombinedNavigator::new(&source).unwrap();
        let copied_doc = combined.append_document(&auxiliary).unwrap();
        let copied_doc = combined.storage_resolve(copied_doc).unwrap();
        let copied_root = combined.storage_first_child(copied_doc).unwrap();
        let first_child = combined.storage_first_child(copied_root).unwrap();
        let second_child = combined.storage_next_sibling(first_child).unwrap();
        assert_eq!(combined.storage_root(), source.storage_root());
        assert_eq!(combined.storage_kind(copied_root), NodeKind::Element);
        assert_eq!(combined.storage_local_name(copied_root), Some("aux"));
        assert_eq!(combined.storage_parent(copied_root), Some(copied_doc));
        assert_eq!(combined.storage_parent(first_child), Some(copied_root));
        assert_eq!(
            combined.storage_prev_sibling(second_child),
            Some(first_child)
        );
        let instruction = combined.storage_next_sibling(second_child).unwrap();
        assert_eq!(combined.storage_pi_target(instruction), Some("status"));
        assert_eq!(
            combined.storage_namespace_uri(first_child),
            Some("urn:parts")
        );
        assert_eq!(combined.storage_string_value(first_child), "text");
        assert_eq!(
            combined
                .storage_first_child(first_child)
                .map(|n| combined.storage_kind(n)),
            Some(NodeKind::Text)
        );

        let first_attribute = combined.storage_first_attribute(copied_root).unwrap();
        let second_attribute = combined.storage_next_attribute(first_attribute).unwrap();
        assert_eq!(combined.storage_local_name(first_attribute), Some("first"));
        assert_eq!(
            combined.storage_local_name(second_attribute),
            Some("second")
        );
        assert_eq!(combined.storage_parent(first_attribute), Some(copied_root));
        assert_eq!(combined.storage_string_value(second_attribute), "two");

        let namespace = combined.storage_first_namespace(copied_root).unwrap();
        assert_eq!(combined.storage_parent(namespace), Some(copied_root));
        assert_eq!(combined.storage_namespace_node_name(namespace), Some("p"));
        assert!(combined.storage_namespace_binding(namespace).is_some());
        assert!(combined.storage_namespace_axis_nodes(copied_root).is_none());

        assert!(combined.storage_same_node(first_child, first_child));
        assert!(!combined.storage_same_node(first_child, source.storage_root()));
        assert_eq!(
            combined.storage_document_order(source.storage_root(), copied_root),
            Ordering::Less
        );
        assert_eq!(
            combined.storage_document_order(copied_root, source.storage_root()),
            Ordering::Greater
        );
        assert_eq!(
            combined.storage_document_order(first_child, second_child),
            Ordering::Less
        );
        assert!(combined.storage_qname(first_child).is_some());
        assert!(combined.storage_expanded_name(first_child).is_some());
        assert_eq!(
            combined.storage_element_by_id("original"),
            source.storage_element_by_id("original")
        );
        assert_eq!(
            combined.storage_element_by_id_in(copied_doc, "aux-id"),
            Some(first_child)
        );
    }

    #[test]
    fn source_metadata_and_materialized_namespace_axes_are_preserved() {
        use crate::dom::{DocumentLoadOptions, LoadRequest};

        let source = Document::parse(StringEventReader::from_str(r#"<?xml version="1.0"?><!DOCTYPE source [<!NOTATION bin SYSTEM "bin"><!ENTITY image SYSTEM "image.bin" NDATA bin>]><source xmlns:p="urn:source"><p:item xml:id="original"/></source>"#))
        .unwrap();
        let source_view = source.namespace_axis_view().unwrap();
        let auxiliary = Document::parse_with_options(
            StringEventReader::from_str(
                r#"<!DOCTYPE aux SYSTEM "aux.dtd"><aux xmlns:q="urn:aux"><q:item xml:id="other"/></aux>"#,
            ),
            &DocumentLoadOptions::default(),
            Some(&mut |request| match request {
                LoadRequest::Resource(request) => {
                    request.unavailable();
                    Ok(())
                }
                #[cfg(feature = "xinclude")]
                LoadRequest::Include(_) => Err(crate::Error::invalid_state(crate::Position::START)),
            }),
        )
        .unwrap();
        let mut combined = CombinedNavigator::new(&source_view).unwrap();
        let copied_doc = combined.append_document(&auxiliary).unwrap();
        let copied_doc = combined.storage_resolve(copied_doc).unwrap();

        assert_eq!(combined.declaration(), source_view.declaration());
        assert_eq!(
            combined.is_unparsed_entity("image"),
            source_view.is_unparsed_entity("image")
        );
        assert_eq!(
            combined.unparsed_entity_uri("image"),
            source_view.unparsed_entity_uri("image")
        );
        let source_doctype =
            crate::dom::NodeRef::from_position(&source_view, source_view.storage_root())
                .children()
                .map(crate::dom::NodeRef::position)
                .find(|&node| source_view.storage_kind(node) == NodeKind::DocumentType)
                .unwrap();
        let copied_doctype = crate::dom::NodeRef::from_position(&combined, copied_doc)
            .children()
            .map(crate::dom::NodeRef::position)
            .find(|&node| combined.storage_kind(node) == NodeKind::DocumentType)
            .unwrap();
        assert_eq!(
            combined.storage_doctype_info(source_doctype),
            source_view.storage_doctype_info(source_doctype)
        );
        assert_eq!(
            combined.storage_doctype_info(copied_doctype),
            auxiliary.storage_doctype_info(
                crate::dom::NodeRef::from_position(&auxiliary, auxiliary.storage_root())
                    .children()
                    .map(crate::dom::NodeRef::position)
                    .find(|&node| auxiliary.storage_kind(node) == NodeKind::DocumentType)
                    .unwrap()
            )
        );

        let root = source
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let root = combined.storage_resolve(root).unwrap();
        let mut axis = combined.storage_namespace_axis_nodes(root).unwrap();
        assert!(axis.any(|node| combined.storage_namespace_node_name(node) == Some("p")));
        assert_eq!(
            combined.storage_first_child(root),
            source_view.storage_first_child(root)
        );
        assert_eq!(combined.storage_kind(root), source_view.storage_kind(root));
        assert_eq!(
            combined.storage_expanded_name(root),
            source_view.storage_expanded_name(root)
        );
        assert_eq!(
            combined.storage_qname(root),
            source_view.storage_qname(root)
        );
        assert_eq!(
            combined.storage_string_value(root),
            source_view.storage_string_value(root)
        );
        assert_eq!(
            combined.storage_element_by_id_in(root, "original"),
            source_view.storage_element_by_id_in(root, "original")
        );
        assert!(combined.storage_same_node(root, root));
        assert_eq!(
            combined.storage_document_order(root, source_view.storage_first_child(root).unwrap()),
            Ordering::Less
        );
        assert!(combined.storage_first_child(copied_doc).is_some());
        assert_eq!(combined.storage_parent(copied_doc), None);
    }
}

#[cfg(test)]
mod coverage_tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::*;
    use crate::dom::{LegacyNavigator, NavigatorExt};
    use crate::stream::adapters::StringEventReader;
    use alloc::borrow::ToOwned;
    use std::sync::Mutex;

    struct SourceExtent<'a> {
        document: &'a Document,
        extent: usize,
        root: usize,
        namespace_query: Mutex<Option<usize>>,
    }

    macro_rules! forward_source {
        ($($method:ident($($arg:ident: $ty:ty),*) -> $result:ty;)*) => {$(
            fn $method(&self, $($arg: $ty),*) -> $result {
                self.document.$method($($arg),*)
            }
        )*};
    }

    impl crate::dom::NodeStorage for SourceExtent<'_> {
        fn local_len(&self) -> usize {
            self.extent
        }
        fn local_root(&self) -> usize {
            self.root
        }
        fn local_namespace_axis_nodes(&self, c: usize) -> Option<crate::dom::SourceNodes<'_>> {
            *self.namespace_query.lock().unwrap() = Some(c);
            self.document.storage_namespace_axis_nodes(c)
        }
        forward_source! {
            local_resolve(handle: NodeHandle) -> Result<usize, crate::dom::NodeAccessError>;
            local_handle(position: usize) -> NodeHandle;
            local_kind(c: usize) -> NodeKind;
            local_parent(c: usize) -> Option<usize>;
            local_first_child(c: usize) -> Option<usize>;
            local_next_sibling(c: usize) -> Option<usize>;
            local_prev_sibling(c: usize) -> Option<usize>;
            local_first_attribute(c: usize) -> Option<usize>;
            local_next_attribute(c: usize) -> Option<usize>;
            local_first_namespace(c: usize) -> Option<usize>;
            local_next_namespace(c: usize) -> Option<usize>;
            local_same_node(a: usize, b: usize) -> bool;
            local_document_order(a: usize, b: usize) -> Ordering;
            local_expanded_name(c: usize) -> Option<ExpandedName>;
            local_qname(c: usize) -> Option<QName>;
            local_interner() -> &Interner;
            local_string_value(c: usize) -> Cow<'_, str>;
            local_pi_target(c: usize) -> Option<&str>;
            local_namespace_node_name(c: usize) -> Option<&str>;
            local_namespace_binding(c: usize) -> Option<(Option<Atom>, Atom)>;
        }
    }

    #[test]
    fn dec12_source_extent_and_nonzero_root_are_not_assumed() {
        let mut document = Document::new().unwrap();
        let other = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let root = document.append_document(&other).unwrap().as_node();
        let source = SourceExtent {
            document: &document,
            extent: document.storage_len(),
            root: document.storage_resolve(root).unwrap(),
            namespace_query: Mutex::new(None),
        };
        assert_ne!(source.root, 0);
        let combined = CombinedNavigator::new(&source).unwrap();
        assert_eq!(combined.storage_root(), source.root);
        assert_eq!(combined.root_handle(), root);
        let impossible = SourceExtent {
            extent: u32::MAX as usize,
            namespace_query: Mutex::new(None),
            ..source
        };
        assert!(
            CombinedNavigator::new(&impossible)
                .err()
                .unwrap()
                .is_capacity_exceeded()
        );
        #[cfg(feature = "std")]
        crate::dom::DocTag::with_identity_exhausted(|| {
            assert!(
                CombinedNavigator::new(&source)
                    .err()
                    .unwrap()
                    .is_capacity_exceeded()
            );
        });
    }

    #[test]
    fn namespace_axis_at_the_last_source_position_still_delegates_to_the_source() {
        let document = Document::parse(StringEventReader::from_str("<source/>")).unwrap();
        let source = SourceExtent {
            document: &document,
            extent: document.storage_len(),
            root: document.storage_root(),
            namespace_query: Mutex::new(None),
        };
        let combined = CombinedNavigator::new(&source).unwrap();
        let last = source.extent - 1;
        let expected = document
            .storage_namespace_axis_nodes(last)
            .map(Iterator::collect::<Vec<_>>);
        assert_eq!(
            combined
                .storage_namespace_axis_nodes(last)
                .map(Iterator::collect::<Vec<_>>),
            expected
        );
        assert_eq!(*source.namespace_query.lock().unwrap(), Some(last));
        *source.namespace_query.lock().unwrap() = None;
        assert!(
            combined
                .storage_namespace_axis_nodes(source.extent)
                .is_none()
        );
        assert_eq!(*source.namespace_query.lock().unwrap(), None);
    }

    #[test]
    fn dec12_append_capacity_checks_the_last_cursor_and_name_merge() {
        let source = Document::new().unwrap();
        let auxiliary = Document::parse(StringEventReader::from_str("<novel/>")).unwrap();
        for spare in [0, 1] {
            let mut combined = CombinedNavigator::new(&source).unwrap();
            let last = combined.workspace.arena_len() + auxiliary.arena_len() - 1;
            combined.offset = u32::MAX - u32::try_from(last).unwrap() - spare;
            let before = combined.workspace.arena_len();
            let result = combined.append_document(&auxiliary);
            if spare == 0 {
                assert!(result.unwrap_err().is_capacity_exceeded());
                assert_eq!(combined.workspace.arena_len(), before);
            } else {
                result.unwrap();
                assert_eq!(
                    combined.workspace.arena_len(),
                    before + auxiliary.arena_len()
                );
            }
        }
        let mut combined = CombinedNavigator::new(&source).unwrap();
        combined
            .names
            .set_capacity_limits(combined.names.len(), usize::MAX);
        let before = combined.workspace.arena_len();
        assert!(
            combined
                .append_document(&auxiliary)
                .unwrap_err()
                .is_capacity_exceeded()
        );
        assert_eq!(combined.workspace.arena_len(), before);
        let mut combined = CombinedNavigator::new(&source).unwrap();
        let before = combined.workspace.arena_len();
        combined.workspace.limit_campaign_nodes(before);
        assert!(
            combined
                .append_document(&auxiliary)
                .unwrap_err()
                .is_capacity_exceeded()
        );
        assert_eq!(combined.workspace.arena_len(), before);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "paired cursor observations cover all storage operations over both backing domains"
    )]
    fn dec12_every_cursor_preserves_source_and_copied_storage_observations() {
        use crate::dom::{DocumentLoadOptions, LoadRequest};

        let parse = |xml| {
            Document::parse_with_options(
                StringEventReader::from_str(xml),
                &DocumentLoadOptions::default().with_base_uri("https://example.test/source.xml"),
                Some(&mut |request| match request {
                    LoadRequest::Resource(request) => {
                        request.unavailable();
                        Ok(())
                    }
                    #[cfg(feature = "xinclude")]
                    LoadRequest::Include(_) => unreachable!(),
                }),
            )
            .unwrap()
        };
        let mut source = parse(
            "<!DOCTYPE s SYSTEM 's.dtd'><s xmlns:p='urn:s' xmlns:q='urn:q' a='A' b='B'>\
             <?before source?><p:i xml:id='same'>one</p:i><tail/>after</s>",
        );
        let other = parse("<other><i xml:id='other'/></other>");
        source.append_document(&other).unwrap();
        let mut auxiliary = parse(
            "<!DOCTYPE a SYSTEM 'a.dtd'><a xmlns:z='urn:z' xmlns:w='urn:w' c='C' d='D'>\
             <?after copied?><z:j xml:id='same'>two</z:j><end/>last</a>",
        );
        auxiliary.materialize_namespace_nodes().unwrap();
        let mut combined = CombinedNavigator::new(&source).unwrap();
        let first = combined.append_document(&auxiliary).unwrap();
        let copied = combined.storage_resolve(first).unwrap();
        let auxiliary_root = auxiliary.storage_root();
        let shift = copied - auxiliary_root;
        combined.append_document(&other).unwrap();
        assert_eq!(
            combined.storage_len(),
            source.storage_len() + combined.workspace.storage_len()
        );
        assert_eq!(combined.base_uri(), Some("https://example.test/source.xml"));
        assert!(!combined.is_unparsed_entity("absent"));

        for (original, shift, store) in [
            (0..source.storage_len(), 0, &source),
            (0..auxiliary.storage_len(), shift, &auxiliary),
        ] {
            for position in original {
                let node = position + shift;
                let map = |p: Option<usize>| p.map(|p| p + shift);
                assert_eq!(combined.storage_kind(node), store.storage_kind(position));
                assert_eq!(
                    combined.storage_parent(node),
                    map(store.storage_parent(position))
                );
                assert_eq!(
                    combined.storage_first_child(node),
                    map(store.storage_first_child(position))
                );
                assert_eq!(
                    combined.storage_next_sibling(node),
                    map(store.storage_next_sibling(position))
                );
                assert_eq!(
                    combined.storage_prev_sibling(node),
                    map(store.storage_prev_sibling(position))
                );
                assert_eq!(
                    combined.storage_first_attribute(node),
                    map(store.storage_first_attribute(position))
                );
                assert_eq!(
                    combined.storage_next_attribute(node),
                    map(store.storage_next_attribute(position))
                );
                assert_eq!(
                    combined.storage_first_namespace(node),
                    map(store.storage_first_namespace(position))
                );
                assert_eq!(
                    combined.storage_next_namespace(node),
                    map(store.storage_next_namespace(position))
                );
                assert_eq!(
                    combined.storage_local_name(node),
                    store.storage_local_name(position)
                );
                assert_eq!(
                    combined
                        .storage_qname(node)
                        .and_then(|q| q.prefix)
                        .map(|p| combined.interner().resolve(p)),
                    store
                        .storage_qname(position)
                        .and_then(|q| q.prefix)
                        .map(|p| store.interner().resolve(p))
                );
                assert_eq!(
                    combined
                        .storage_qname(node)
                        .map(|q| combined.interner().resolve(q.local)),
                    store
                        .storage_qname(position)
                        .map(|q| store.interner().resolve(q.local))
                );
                assert_eq!(
                    combined.storage_namespace_uri(node),
                    store.storage_namespace_uri(position)
                );
                assert_eq!(
                    combined.storage_string_value(node),
                    store.storage_string_value(position)
                );
                assert_eq!(
                    combined.storage_pi_target(node),
                    store.storage_pi_target(position)
                );
                assert_eq!(
                    combined.storage_doctype_info(node),
                    store.storage_doctype_info(position)
                );
                assert_eq!(
                    combined.storage_namespace_node_name(node),
                    store.storage_namespace_node_name(position)
                );
                let binding = |nav: &dyn Navigator, p| {
                    nav.storage_namespace_binding(p).map(|(prefix, uri)| {
                        (
                            prefix.map(|a| nav.interner().resolve(a).to_owned()),
                            nav.interner().resolve(uri).to_owned(),
                        )
                    })
                };
                assert_eq!(binding(&combined, node), binding(store, position));
                let axis = |nav: &dyn Navigator, p| {
                    nav.storage_namespace_axis_nodes(p)
                        .map(Iterator::collect::<Vec<_>>)
                };
                assert_eq!(
                    axis(&combined, node),
                    axis(store, position).map(|a| a.into_iter().map(|p| p + shift).collect())
                );
                for id in ["same", "other", "absent"] {
                    assert_eq!(
                        combined.storage_element_by_id_in(node, id),
                        map(store.storage_element_by_id_in(position, id))
                    );
                }
                assert_eq!(
                    combined
                        .storage_resolve(combined.storage_handle(node))
                        .unwrap(),
                    node
                );
                for b in 0..store.storage_len() {
                    // Copying can reposition the synthetic document-level XML namespace.
                    let expected = if shift == 0 {
                        store.storage_document_order(position, b)
                    } else {
                        combined.workspace.storage_document_order(
                            combined.original_position(node),
                            combined.original_position(b + shift),
                        )
                    };
                    assert_eq!(
                        combined.storage_document_order(node, b + shift),
                        expected,
                        "position={position}, b={b}, shift={shift}"
                    );
                }
            }
        }
        // The empty workspace root lies exactly on the translation boundary.
        let boundary = combined.offset as usize;
        let handle = combined.storage_handle(boundary);
        assert_eq!(combined.storage_resolve(handle).unwrap(), boundary);
        assert_eq!(combined.storage_kind(boundary), NodeKind::Document);
        for invalid in [
            boundary - 1,
            combined.storage_len(),
            combined.storage_len() + 1,
        ] {
            let forged = handle.with_index(u32::try_from(invalid).unwrap());
            assert_eq!(
                combined.storage_resolve(forged),
                Err(crate::dom::NodeAccessError::InvalidHandle)
            );
        }
    }

    #[test]
    fn source_and_auxiliary_namespace_axes_keep_their_owners() {
        let source = Document::parse(StringEventReader::from_str(
            "<source xmlns:p='urn:p' xmlns:q='urn:q'><?status original?></source>",
        ))
        .unwrap();
        let source_root = source
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let source_pi = source.cursor_first_child(source_root).unwrap();
        let mut auxiliary = Document::parse(StringEventReader::from_str(
            "<aux xmlns:a='urn:a'><a:item/></aux>",
        ))
        .unwrap();
        auxiliary.materialize_namespace_nodes().unwrap();
        let mut combined = CombinedNavigator::new(&source).unwrap();
        let aux_doc = combined.append_document(&auxiliary).unwrap();
        let aux_root = combined.cursor_first_child(aux_doc).unwrap();

        let source_ns = combined.cursor_first_namespace(source_root).unwrap();
        assert_eq!(combined.namespace_node_name(source_ns), Some("p"));
        assert_eq!(
            combined.namespace_binding(source_ns),
            source.namespace_binding(source_ns)
        );
        assert_eq!(
            combined.cursor_next_namespace(source_ns),
            source.cursor_next_namespace(source_ns)
        );
        assert_eq!(combined.pi_target(source_pi), Some("status"));

        let aux_element = combined.node(aux_root).unwrap().as_element().unwrap();
        let axis: Vec<_> = combined
            .storage_namespace_axis_nodes(aux_element.as_node().position())
            .unwrap()
            .collect();
        assert_eq!(
            axis.len(),
            auxiliary
                .document_element()
                .unwrap()
                .namespaces_in_scope()
                .count()
        );
        for namespace in axis {
            assert_eq!(
                combined.storage_parent(namespace),
                Some(aux_element.as_node().position())
            );
        }
        let aux_ns = combined.cursor_first_namespace(aux_root).unwrap();
        let original_aux_ns = auxiliary
            .cursor_first_namespace(
                auxiliary
                    .document_element_handle()
                    .map(crate::dom::ElementHandle::as_node)
                    .unwrap(),
            )
            .unwrap();
        assert_eq!(
            combined.cursor_next_namespace(aux_ns).is_some(),
            auxiliary.cursor_next_namespace(original_aux_ns).is_some()
        );
        assert!(
            aux_element
                .namespaces_in_scope()
                .any(|namespace| namespace.prefix() == Some("a"))
        );
        for namespace in aux_element.namespaces_in_scope() {
            let (prefix, uri) = namespace.raw_binding();
            assert_eq!(
                prefix.map(|p| combined.interner().resolve(p)),
                namespace.prefix()
            );
            assert_ne!(combined.interner().resolve(uri), "");
            assert_eq!(namespace.as_node().parent(), Some(aux_element.as_node()));
        }
    }

    #[test]
    fn auxiliary_cursor_limit_is_checked_before_appending() {
        let source = Document::parse(StringEventReader::from_str("<source/>")).unwrap();
        let auxiliary = Document::parse(StringEventReader::from_str("<aux/>")).unwrap();
        let mut combined = CombinedNavigator::new(&source).unwrap();
        let aux_doc = combined.append_document(&auxiliary).unwrap();
        let aux_root = combined.cursor_first_child(aux_doc).unwrap();
        assert!(
            combined
                .storage_namespace_axis_nodes(combined.storage_resolve(aux_root).unwrap())
                .is_none()
        );
        combined.offset = u32::MAX - 1;
        assert!(
            combined
                .append_document(&auxiliary)
                .unwrap_err()
                .is_capacity_exceeded()
        );
    }
}
