//! A read-only [`Navigator`] view restricted to one root node and its descendants.
//!
//! Used to evaluate `XPointer` expressions without exposing ancestors, siblings, host IDs, host
//! namespace bindings, or host metadata outside the holder subtree.

use alloc::borrow::Cow;
use alloc::vec::Vec;
use core::cmp::Ordering;

use super::id_attribute::{IdAttribute, IdMatcher};
use super::node_read::NodeRead as _;
use super::{Navigator, NodeAccessError, NodeHandle, NodeStorage, SourceNodes};
use crate::interner::{Atom, Interner};
use crate::name::{ExpandedName, QName};
use crate::node::NodeKind;

pub(crate) struct SubtreeNavigator<'a, N: Navigator + ?Sized> {
    inner: &'a N,
    root: usize,
    implicit_xml_ns: Option<usize>,
}

impl<'a, N: Navigator + ?Sized> SubtreeNavigator<'a, N> {
    pub(crate) fn new(inner: &'a N, holder: NodeHandle) -> Result<Self, NodeAccessError> {
        let root = inner.storage_resolve(holder)?;
        Ok(Self {
            inner,
            root,
            implicit_xml_ns: inner.storage_implicit_xml_namespace_node(),
        })
    }

    fn is_implicit_xml(&self, pos: usize) -> bool {
        self.implicit_xml_ns == Some(pos)
    }

    fn contains(&self, pos: usize) -> bool {
        let mut current = Some(pos);
        while let Some(node) = current {
            if node == self.root {
                return true;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
            current = self.inner.storage_parent(node);
        }
        false
    }

    fn is_declared_id(&self, attr: usize, ids: &IdMatcher, names: &Interner) -> bool {
        let Some(name) = self.inner.storage_expanded_name(attr) else {
            return false;
        };
        (name.namespace == Some(Atom::XML_NS_URI) && names.resolve(name.local) == "id")
            || ids.declares_global(name)
            || ids.matches_scoped(self, attr)
    }

    // #[gamma::skip(fn_value.bool_true, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
    fn element_has_declared_id(&self, element: usize, id: &str, ids: &IdMatcher) -> bool {
        let names = self.inner.interner();
        let mut attr = self.inner.storage_first_attribute(element);
        while let Some(a) = attr {
            // #[gamma::skip(relational.eq_to_ne, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
            if self.is_declared_id(a, ids, names) && self.inner.storage_string_value(a) == id {
                return true;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
            attr = self.inner.storage_next_attribute(a);
        }
        false
    }

    fn find_id_in_subtree(&self, id: &str, outside_hit: usize) -> Option<usize> {
        let mut declarations = Vec::new();
        self.inner.raw_for_each_declared_id_attribute(&mut |name| {
            declarations.push(IdAttribute::Global(name));
        });
        #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
        self.inner
            .storage_for_each_scoped_id_attribute(&mut |element, attribute| {
                declarations.push(IdAttribute::Scoped { element, attribute });
            });
        let names = self.inner.interner();
        let ids = IdMatcher::new(&declarations, names);
        // Custom navigators using NodeStorage's default search match any attribute named `id`.
        let lenient = !self.element_has_declared_id(outside_hit, id, &ids);
        let mut pending = Vec::new();
        let mut current = Some(self.root);
        let mut at_root = true;
        while let Some(cursor) = current {
            if self.inner.storage_kind(cursor) == NodeKind::Element {
                let mut attr = self.inner.storage_first_attribute(cursor);
                while let Some(a) = attr {
                    let is_id = self.is_declared_id(a, &ids, names)
                        || (lenient
                            && self
                                .inner
                                .storage_qname(a)
                                .is_some_and(|q| names.resolve(q.local) == "id"));
                    if is_id && self.inner.storage_string_value(a) == id {
                        return Some(cursor);
                    }
                    // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                    attr = self.inner.storage_next_attribute(a);
                }
            }
            if !at_root && let Some(sibling) = self.inner.storage_next_sibling(cursor) {
                pending.push(sibling);
            }
            // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "Default::default() for bool is false, identical to assigning false.")]
            at_root = false;
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
            current = self
                .inner
                .storage_first_child(cursor)
                .or_else(|| pending.pop());
        }
        None
    }

    fn scoped_element_by_id(&self, id: &str) -> Option<usize> {
        let found = self.inner.storage_element_by_id_in(self.root, id)?;
        if self.contains(found) {
            Some(found)
        } else {
            self.find_id_in_subtree(id, found)
        }
    }
}

impl<N: Navigator + ?Sized> NodeStorage for SubtreeNavigator<'_, N> {
    fn local_len(&self) -> usize {
        self.inner.storage_len()
    }

    fn local_resolve(&self, handle: NodeHandle) -> Result<usize, NodeAccessError> {
        let pos = self.inner.storage_resolve(handle)?;
        if self.contains(pos) || self.is_implicit_xml(pos) {
            Ok(pos)
        } else {
            Err(NodeAccessError::InvalidHandle)
        }
    }

    fn local_handle(&self, position: usize) -> NodeHandle {
        self.inner.storage_handle(position)
    }

    fn local_root(&self) -> usize {
        self.root
    }

    fn local_entity_origin(&self, node: usize) -> Option<&str> {
        self.inner.storage_entity_origin(node)
    }

    // #[gamma::skip(fn_value.none, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
    fn local_doctype_info(&self, c: usize) -> Option<(&str, Option<&str>, Option<&str>)> {
        self.inner.storage_doctype_info(c)
    }

    fn local_for_each_declared_id_attribute(&self, visit: &mut dyn FnMut(ExpandedName)) {
        self.inner.raw_for_each_declared_id_attribute(visit);
    }

    fn local_for_each_scoped_id_attribute(&self, visit: &mut dyn FnMut(Atom, Atom)) {
        #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
        self.inner.storage_for_each_scoped_id_attribute(visit);
        #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
        let _ = visit;
    }

    fn local_kind(&self, c: usize) -> NodeKind {
        self.inner.storage_kind(c)
    }

    fn local_parent(&self, c: usize) -> Option<usize> {
        if c == self.root || self.is_implicit_xml(c) {
            None
        } else {
            self.inner.storage_parent(c)
        }
    }

    fn local_first_child(&self, c: usize) -> Option<usize> {
        if self.is_implicit_xml(c) {
            None
        } else {
            self.inner.storage_first_child(c)
        }
    }

    fn local_next_sibling(&self, c: usize) -> Option<usize> {
        if c == self.root || self.is_implicit_xml(c) {
            None
        } else {
            self.inner.storage_next_sibling(c)
        }
    }

    fn local_prev_sibling(&self, c: usize) -> Option<usize> {
        if c == self.root || self.is_implicit_xml(c) {
            None
        } else {
            self.inner.storage_prev_sibling(c)
        }
    }

    fn local_first_attribute(&self, c: usize) -> Option<usize> {
        if self.is_implicit_xml(c) {
            None
        } else {
            self.inner.storage_first_attribute(c)
        }
    }

    fn local_next_attribute(&self, c: usize) -> Option<usize> {
        if self.is_implicit_xml(c) {
            None
        } else {
            self.inner.storage_next_attribute(c)
        }
    }

    fn local_first_namespace(&self, c: usize) -> Option<usize> {
        if self.is_implicit_xml(c) {
            None
        } else {
            self.inner.storage_first_namespace(c)
        }
    }

    fn local_next_namespace(&self, c: usize) -> Option<usize> {
        if self.is_implicit_xml(c) {
            None
        } else {
            self.inner.storage_next_namespace(c)
        }
    }

    fn local_implicit_xml_namespace_node(&self) -> Option<usize> {
        self.implicit_xml_ns
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn local_same_node(&self, a: usize, b: usize) -> bool {
        self.inner.storage_same_node(a, b)
    }

    fn local_document_order(&self, a: usize, b: usize) -> Ordering {
        self.inner.storage_document_order(a, b)
    }

    fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
        self.inner.storage_expanded_name(c)
    }

    fn local_qname(&self, c: usize) -> Option<QName> {
        self.inner.storage_qname(c)
    }

    fn local_string_value(&self, c: usize) -> Cow<'_, str> {
        self.inner.storage_string_value(c)
    }

    fn local_interner(&self) -> &Interner {
        self.inner.interner()
    }

    // #[gamma::skip(fn_value.bool_true, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
    fn local_has_stable_string_values(&self) -> bool {
        self.inner.storage_has_stable_string_values()
    }

    fn local_has_checked_names(&self) -> bool {
        self.inner.storage_has_checked_names()
    }

    fn local_pi_target(&self, c: usize) -> Option<&str> {
        self.inner.storage_pi_target(c)
    }

    fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
        self.inner.storage_namespace_node_name(c)
    }

    fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)> {
        self.inner.storage_namespace_binding(c)
    }

    fn local_element_by_id(&self, id: &str) -> Option<usize> {
        self.scoped_element_by_id(id)
    }

    fn local_element_by_id_in(&self, _context: usize, id: &str) -> Option<usize> {
        self.scoped_element_by_id(id)
    }

    fn local_descendant_nodes(&self, c: usize) -> Option<SourceNodes<'_>> {
        if self.is_implicit_xml(c) {
            None
        } else {
            // #[gamma::skip(expr.increment, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
            self.inner.storage_descendant_nodes(c)
        }
    }

    fn local_has_element_name_index(&self) -> bool {
        self.inner.has_element_name_index()
    }

    fn local_descendant_elements_named(
        &self,
        c: usize,
        name: Atom,
        include_self: bool,
    ) -> Option<SourceNodes<'_>> {
        if self.is_implicit_xml(c) {
            None
        } else {
            self.inner
                .storage_descendant_elements_named(c, name, include_self)
        }
    }

    fn local_sort_document_order(&self, handles: &mut [NodeHandle]) -> bool {
        self.inner.storage_sort_document_order(handles)
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    use super::SubtreeNavigator;
    use crate::dom::{Document, NodeAccessError, NodeHandle, NodeStorage, SourceNodes};
    use crate::interner::{Atom, Interner};
    use crate::name::{ExpandedName, QName};
    use crate::node::NodeKind;
    use crate::stream::adapters::StringEventReader;
    use alloc::borrow::Cow;
    use alloc::vec::Vec;
    use core::cmp::Ordering;

    struct CustomIdStorage<'a> {
        doc: &'a Document,
        global_ids: Vec<ExpandedName>,
        missing_expanded: Option<usize>,
        force_outside_hit: Option<usize>,
    }

    impl NodeStorage for CustomIdStorage<'_> {
        fn local_len(&self) -> usize {
            self.doc.local_len()
        }

        fn local_resolve(&self, handle: NodeHandle) -> Result<usize, NodeAccessError> {
            self.doc.local_resolve(handle)
        }

        fn local_handle(&self, position: usize) -> NodeHandle {
            self.doc.local_handle(position)
        }

        fn local_same_node(&self, a: usize, b: usize) -> bool {
            self.doc.local_same_node(a, b)
        }

        fn local_root(&self) -> usize {
            self.doc.local_root()
        }

        fn local_for_each_declared_id_attribute(&self, visit: &mut dyn FnMut(ExpandedName)) {
            for &name in &self.global_ids {
                visit(name);
            }
        }

        fn local_for_each_scoped_id_attribute(&self, visit: &mut dyn FnMut(Atom, Atom)) {
            self.doc.local_for_each_scoped_id_attribute(visit);
        }

        fn local_kind(&self, c: usize) -> NodeKind {
            self.doc.local_kind(c)
        }

        fn local_parent(&self, c: usize) -> Option<usize> {
            self.doc.local_parent(c)
        }

        fn local_first_child(&self, c: usize) -> Option<usize> {
            self.doc.local_first_child(c)
        }

        fn local_next_sibling(&self, c: usize) -> Option<usize> {
            self.doc.local_next_sibling(c)
        }

        fn local_prev_sibling(&self, c: usize) -> Option<usize> {
            self.doc.local_prev_sibling(c)
        }

        fn local_first_attribute(&self, c: usize) -> Option<usize> {
            self.doc.local_first_attribute(c)
        }

        fn local_next_attribute(&self, c: usize) -> Option<usize> {
            self.doc.local_next_attribute(c)
        }

        fn local_first_namespace(&self, c: usize) -> Option<usize> {
            self.doc.local_first_namespace(c)
        }

        fn local_next_namespace(&self, c: usize) -> Option<usize> {
            self.doc.local_next_namespace(c)
        }

        fn local_implicit_xml_namespace_node(&self) -> Option<usize> {
            self.doc.local_implicit_xml_namespace_node()
        }

        fn local_document_order(&self, a: usize, b: usize) -> Ordering {
            self.doc.local_document_order(a, b)
        }

        fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
            if self.missing_expanded == Some(c) {
                None
            } else {
                self.doc.local_expanded_name(c)
            }
        }

        fn local_qname(&self, c: usize) -> Option<QName> {
            self.doc.local_qname(c)
        }

        fn local_string_value(&self, c: usize) -> Cow<'_, str> {
            self.doc.local_string_value(c)
        }

        fn local_interner(&self) -> &Interner {
            self.doc.local_interner()
        }

        fn local_pi_target(&self, c: usize) -> Option<&str> {
            self.doc.local_pi_target(c)
        }

        fn local_entity_origin(&self, c: usize) -> Option<&str> {
            self.doc.local_entity_origin(c)
        }

        fn local_doctype_info(&self, c: usize) -> Option<(&str, Option<&str>, Option<&str>)> {
            self.doc.local_doctype_info(c)
        }

        fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
            self.doc.local_namespace_node_name(c)
        }

        fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)> {
            self.doc.local_namespace_binding(c)
        }

        fn local_element_by_id_in(&self, context: usize, id: &str) -> Option<usize> {
            self.force_outside_hit
                .or_else(|| self.doc.local_element_by_id_in(context, id))
        }

        fn local_descendant_nodes(&self, c: usize) -> Option<SourceNodes<'_>> {
            self.doc.local_descendant_nodes(c)
        }

        #[cfg(feature = "xpath")]
        fn local_descendant_elements_named(
            &self,
            c: usize,
            name: Atom,
            include_self: bool,
        ) -> Option<SourceNodes<'_>> {
            self.doc
                .local_descendant_elements_named(c, name, include_self)
        }
    }

    #[test]
    fn subtree_navigator_isolates_ids_with_global_scoped_and_lenient_fallbacks() {
        let doc = Document::parse(StringEventReader::from_str(
            "<!DOCTYPE r [<!ATTLIST item code ID #IMPLIED>]>\
             <r>\
               <outside gid='g1' id='len1'/>\
               <outside_scoped><item code='s1'/></outside_scoped>\
               <holder>\
                 <first><leaf/></first>\
                 <second ignored='x' gid='g1' id='len1'/>\
                 <item code='s1'/>\
                 <only_inside xml:id='in1'/>\
               </holder>\
             </r>",
        ))
        .expect("fixture parses");
        let root = doc.document_element().expect("root").as_node();
        let mut children = root.child_elements();
        let outside = children.next().expect("outside").as_node();
        let outside_scoped = children.next().expect("outside_scoped").as_node();
        let outside_item = outside_scoped.first_child().expect("outside item");
        let holder = children.next().expect("holder").as_node();
        let mut holder_children = holder.child_elements();
        let _first = holder_children.next().expect("first");
        let second = holder_children.next().expect("second").as_node();
        let inside_item = holder_children.next().expect("inside item").as_node();
        let only_inside = holder_children.next().expect("only_inside").as_node();

        let gid_atom = doc.interner().get("gid").expect("gid atom");
        let ignored_attr = doc
            .local_first_attribute(second.position())
            .expect("ignored attr");

        // Declared global ID with outside hit + attribute missing expanded name.
        let global_source = CustomIdStorage {
            doc: &doc,
            global_ids: Vec::from([ExpandedName::no_namespace(gid_atom)]),
            missing_expanded: Some(ignored_attr),
            force_outside_hit: Some(outside.position()),
        };
        let nav = SubtreeNavigator::new(&global_source, holder.handle()).expect("subtree");
        assert_eq!(nav.local_element_by_id("g1"), Some(second.position()));
        assert_eq!(nav.local_element_by_id("x"), None);
        assert_eq!(nav.local_element_by_id("missing"), None);

        // Lenient fallback when outside hit has no declared ID matching the queried value.
        let lenient_source = CustomIdStorage {
            doc: &doc,
            global_ids: Vec::new(),
            missing_expanded: None,
            force_outside_hit: Some(outside.position()),
        };
        let nav = SubtreeNavigator::new(&lenient_source, holder.handle()).expect("subtree");
        assert_eq!(nav.local_element_by_id("len1"), Some(second.position()));

        // DTD scoped ID with outside hit resolves to the in-subtree match; in-subtree xml:id
        // resolves directly through `contains(found)`.
        let scoped_source = CustomIdStorage {
            doc: &doc,
            global_ids: Vec::new(),
            missing_expanded: None,
            force_outside_hit: Some(outside_item.position()),
        };
        let nav = SubtreeNavigator::new(&scoped_source, holder.handle()).expect("subtree");
        assert_eq!(nav.local_element_by_id("s1"), Some(inside_item.position()));

        let direct = SubtreeNavigator::new(&doc, holder.handle()).expect("direct subtree");
        assert_eq!(
            direct.local_element_by_id("in1"),
            Some(only_inside.position())
        );
        assert_eq!(
            direct.local_resolve(outside.handle()),
            Err(NodeAccessError::InvalidHandle)
        );
    }

    #[test]
    fn subtree_navigator_forwards_metadata_axes_and_guards_implicit_xml_node() {
        let mut doc = Document::parse(StringEventReader::from_str(
            "<!DOCTYPE r PUBLIC 'pub' 'sys'>\
             <r>\
               <holder xmlns:a='urn:a' xmlns:b='urn:b' k='v'>\
                 <first/><second/><?target data?>\
               </holder>\
             </r>",
        ))
        .expect("fixture parses");
        let root_pos = doc.local_root();
        let doctype_pos = doc.local_first_child(root_pos).expect("doctype");
        let doc_elem = doc.document_element().expect("root").as_node();
        let holder = doc_elem.first_child().expect("holder");
        let holder_handle = holder.handle();
        let holder_pos = holder.position();
        let first_pos = holder.first_child().expect("first").position();
        let second_pos = doc.local_next_sibling(first_pos).expect("second");
        let pi_pos = doc.local_next_sibling(second_pos).expect("pi");
        doc.entity_origins
            .insert(pi_pos, "https://example.test/ent.xml");

        let gid_atom = doc.interner().get("k").expect("k atom");
        let wrapper = CustomIdStorage {
            doc: &doc,
            global_ids: Vec::from([ExpandedName::no_namespace(gid_atom)]),
            missing_expanded: None,
            force_outside_hit: None,
        };
        let nav = SubtreeNavigator::new(&wrapper, holder_handle).expect("subtree");

        assert_eq!(nav.local_root(), holder_pos);
        assert_eq!(
            nav.local_entity_origin(pi_pos),
            doc.local_entity_origin(pi_pos)
        );
        assert_eq!(
            nav.local_doctype_info(doctype_pos),
            doc.local_doctype_info(doctype_pos)
        );
        let mut declared = Vec::new();
        nav.local_for_each_declared_id_attribute(&mut |name| declared.push(name));
        assert_eq!(declared, [ExpandedName::no_namespace(gid_atom)]);

        let mut scoped = Vec::new();
        let direct = SubtreeNavigator::new(&doc, holder_handle).expect("direct");
        direct.local_for_each_scoped_id_attribute(&mut |el, attr| scoped.push((el, attr)));
        assert_eq!(scoped, []);

        assert_eq!(
            direct.local_entity_origin(pi_pos),
            Some("https://example.test/ent.xml")
        );
        assert_eq!(
            direct.local_doctype_info(doctype_pos),
            Some(("r", Some("pub"), Some("sys")))
        );
        assert_eq!(direct.local_prev_sibling(holder_pos), None);
        assert_eq!(direct.local_prev_sibling(second_pos), Some(first_pos));
        assert_eq!(direct.local_next_sibling(holder_pos), None);
        assert_eq!(
            direct.local_document_order(first_pos, second_pos),
            Ordering::Less
        );
        assert_eq!(
            direct.local_has_stable_string_values(),
            doc.local_has_stable_string_values()
        );
        assert_eq!(direct.local_pi_target(pi_pos), Some("target"));

        let first_ns = direct.local_first_namespace(holder_pos).expect("first ns");
        let second_ns = direct.local_next_namespace(first_ns).expect("second ns");
        assert_eq!(direct.local_namespace_node_name(first_ns), Some("a"));
        assert_eq!(direct.local_namespace_node_name(second_ns), Some("b"));
        assert_eq!(direct.local_next_namespace(second_ns), None);

        let xml_ns = direct
            .local_implicit_xml_namespace_node()
            .expect("implicit xml namespace");
        assert_eq!(direct.local_parent(xml_ns), None);
        assert_eq!(direct.local_first_child(xml_ns), None);
        assert_eq!(direct.local_next_sibling(xml_ns), None);
        assert_eq!(direct.local_prev_sibling(xml_ns), None);
        assert_eq!(direct.local_first_attribute(xml_ns), None);
        assert_eq!(direct.local_next_attribute(xml_ns), None);
        assert_eq!(direct.local_first_namespace(xml_ns), None);
        assert_eq!(direct.local_next_namespace(xml_ns), None);
        assert!(direct.local_descendant_nodes(xml_ns).is_none());
        #[cfg(feature = "xpath")]
        assert!(
            direct
                .local_descendant_elements_named(xml_ns, gid_atom, false)
                .is_none()
        );
        assert_eq!(direct.local_namespace_node_name(xml_ns), Some("xml"));
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "covers subtree ID matching, implicit xml guards, and forwarding"
    )]
    fn subtree_navigator_covers_id_matching_implicit_xml_guards_and_forwarding() {
        // Extended mock storage allowing custom implicit_xml_ns, checked_names, name index,
        // non-element first_attribute, and custom element_by_id_in hit.
        struct RichStorage<'a> {
            doc: &'a Document,
            global_ids: Vec<ExpandedName>,
            implicit_xml: Option<usize>,
            checked_names: bool,
            has_name_index: bool,
            force_hit: Option<usize>,
            non_elem_attr: Option<(usize, usize)>,
        }
        impl NodeStorage for RichStorage<'_> {
            fn local_len(&self) -> usize {
                self.doc.local_len()
            }
            fn local_resolve(&self, handle: NodeHandle) -> Result<usize, NodeAccessError> {
                self.doc.local_resolve(handle)
            }
            fn local_handle(&self, position: usize) -> NodeHandle {
                self.doc.local_handle(position)
            }
            fn local_same_node(&self, a: usize, b: usize) -> bool {
                self.doc.local_same_node(a, b)
            }
            fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
                self.doc.local_namespace_node_name(c)
            }
            fn local_root(&self) -> usize {
                self.doc.local_root()
            }
            fn local_for_each_declared_id_attribute(&self, visit: &mut dyn FnMut(ExpandedName)) {
                for &name in &self.global_ids {
                    visit(name);
                }
            }
            fn local_for_each_scoped_id_attribute(&self, visit: &mut dyn FnMut(Atom, Atom)) {
                self.doc.local_for_each_scoped_id_attribute(visit);
            }
            fn local_kind(&self, c: usize) -> NodeKind {
                self.doc.local_kind(c)
            }
            fn local_parent(&self, c: usize) -> Option<usize> {
                self.doc.local_parent(c)
            }
            fn local_first_child(&self, c: usize) -> Option<usize> {
                self.doc.local_first_child(c)
            }
            fn local_next_sibling(&self, c: usize) -> Option<usize> {
                self.doc.local_next_sibling(c)
            }
            fn local_prev_sibling(&self, c: usize) -> Option<usize> {
                self.doc.local_prev_sibling(c)
            }
            fn local_first_attribute(&self, c: usize) -> Option<usize> {
                if let Some((target, attr)) = self.non_elem_attr
                    && c == target
                {
                    return Some(attr);
                }
                self.doc.local_first_attribute(c)
            }
            fn local_next_attribute(&self, c: usize) -> Option<usize> {
                self.doc.local_next_attribute(c)
            }
            fn local_first_namespace(&self, c: usize) -> Option<usize> {
                self.doc.local_first_namespace(c)
            }
            fn local_next_namespace(&self, c: usize) -> Option<usize> {
                self.doc.local_next_namespace(c)
            }
            fn local_implicit_xml_namespace_node(&self) -> Option<usize> {
                self.implicit_xml
            }
            fn local_document_order(&self, a: usize, b: usize) -> Ordering {
                self.doc.local_document_order(a, b)
            }
            fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
                self.doc.local_expanded_name(c)
            }
            fn local_qname(&self, c: usize) -> Option<QName> {
                self.doc.local_qname(c)
            }
            fn local_string_value(&self, c: usize) -> Cow<'_, str> {
                self.doc.local_string_value(c)
            }
            fn local_interner(&self) -> &Interner {
                self.doc.local_interner()
            }
            fn local_has_checked_names(&self) -> bool {
                self.checked_names
            }
            fn local_pi_target(&self, c: usize) -> Option<&str> {
                self.doc.local_pi_target(c)
            }
            fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)> {
                self.doc.local_namespace_binding(c)
            }
            fn local_element_by_id_in(&self, context: usize, id: &str) -> Option<usize> {
                self.force_hit
                    .or_else(|| self.doc.local_element_by_id_in(context, id))
            }
            fn local_descendant_nodes(&self, c: usize) -> Option<SourceNodes<'_>> {
                self.doc.local_descendant_nodes(c)
            }
            fn local_has_element_name_index(&self) -> bool {
                self.has_name_index
            }
            #[cfg(feature = "xpath")]
            fn local_descendant_elements_named(
                &self,
                c: usize,
                name: Atom,
                include_self: bool,
            ) -> Option<SourceNodes<'_>> {
                self.doc
                    .local_descendant_elements_named(c, name, include_self)
            }
            fn local_sort_document_order(&self, handles: &mut [NodeHandle]) -> bool {
                self.doc.local_sort_document_order(handles)
            }
        }

        // Fixture with siblings around holder, multiple attributes/namespaces, DTD scoped ID,
        // xml:id, xml:lang, p:id, text node, and following sibling with id='after'.
        let doc = Document::parse(StringEventReader::from_str(
            "<!DOCTYPE r [<!ATTLIST item code ID #IMPLIED>]>\
             <r xmlns:p='urn:p'>\
               <before xml:id='x1' xml:lang='en' p:id='x1' gid='g1'/>\
               <holder xmlns:a='urn:a' xmlns:b='urn:b' k1='v1' k2='v2'>\
                 text\
                 <first xmlns:c='urn:c' xmlns:d='urn:d' a1='1' a2='2'><child/></first>\
                 <second xml:lang='x1' p:id='x1' other='len1' id='x1'/>\
                 <third xml:id='x1'/>\
                 <fourth id='len1'/>\
                 <plain/>\
               </holder>\
               <after xml:id='after' id='after'/>\
             </r>",
        ))
        .expect("parse");
        let other_doc = Document::parse(StringEventReader::from_str("<z/>")).expect("other doc");
        let root = doc.document_element().expect("root").as_node();
        let mut top = root.child_elements();
        let before = top.next().expect("before").as_node();
        let holder = top.next().expect("holder").as_node();
        let _after = top.next().expect("after").as_node();
        let text_node = holder.first_child().expect("text node");
        let mut hkids = holder.child_elements();
        let first = hkids.next().expect("first").as_node();
        let second = hkids.next().expect("second").as_node();
        let third = hkids.next().expect("third").as_node();
        let fourth = hkids.next().expect("fourth").as_node();
        let plain = hkids.next().expect("plain").as_node();

        // L25 + L136: foreign handle returns Err(InvalidHandle) instead of panicking.
        let foreign = other_doc.root().as_node().handle();
        assert_eq!(
            SubtreeNavigator::new(&doc, foreign).err(),
            Some(NodeAccessError::InvalidHandle)
        );
        let direct = SubtreeNavigator::new(&doc, holder.handle()).expect("direct nav");
        assert_eq!(direct.local_len(), doc.local_len());
        assert_eq!(
            direct.local_resolve(foreign),
            Err(NodeAccessError::InvalidHandle)
        );

        // L165-166: local_for_each_scoped_id_attribute forwards DTD declarations.
        let mut scoped = Vec::new();
        direct.local_for_each_scoped_id_attribute(&mut |el, attr| scoped.push((el, attr)));
        assert_eq!(scoped.len(), 1);

        // L49-L65, L73-L100: outside hit has xml:id='x1' -> lenient=false; inside holder,
        // `second` has xml:lang='x1', p:id='x1', id='x1' (none are declared IDs!), only `third`
        // has xml:id='x1' -> MUST return `third`, never `second`!
        let xml_id_src = RichStorage {
            doc: &doc,
            global_ids: Vec::new(),
            implicit_xml: doc.local_implicit_xml_namespace_node(),
            checked_names: true,
            has_name_index: true,
            force_hit: Some(before.position()),
            non_elem_attr: None,
        };
        let nav_x1 = SubtreeNavigator::new(&xml_id_src, holder.handle()).expect("nav_x1");
        assert_eq!(nav_x1.local_element_by_id("x1"), Some(third.position()));
        assert_eq!(
            nav_x1.local_element_by_id_in(holder.position(), "x1"),
            Some(third.position())
        );
        // L89: at_root=true prevents visiting following sibling <after xml:id='after'/>.
        assert_eq!(nav_x1.local_element_by_id("after"), None);

        // L95 + L100: outside hit has NO declared ID matching 'len1' -> lenient=true;
        // `second` has other='len1' and id='x1' (neither matches!), `fourth` has id='len1' -> MUST return `fourth`.
        assert_eq!(nav_x1.local_element_by_id("len1"), Some(fourth.position()));

        // L91: non-Element (`text_node`) reporting a fake matching attribute must NOT match!
        let fourth_id_attr = doc
            .local_first_attribute(fourth.position())
            .expect("fourth id attr");
        let non_elem_src = RichStorage {
            doc: &doc,
            global_ids: Vec::new(),
            implicit_xml: None,
            checked_names: false,
            has_name_index: false,
            force_hit: Some(before.position()),
            non_elem_attr: Some((text_node.position(), fourth_id_attr)),
        };
        let nav_non_elem = SubtreeNavigator::new(&non_elem_src, holder.handle()).expect("non elem");
        assert_eq!(
            nav_non_elem.local_element_by_id("len1"),
            Some(fourth.position())
        );
        // L274-275 & L307-308: checked_names & has_element_name_index forward both true and false.
        assert!(nav_x1.local_has_checked_names());
        assert!(!nav_non_elem.local_has_checked_names());
        assert!(nav_x1.local_has_element_name_index());
        assert!(!nav_non_elem.local_has_element_name_index());

        // L122: scoped_element_by_id returns `found` directly when inside subtree even if it has no ID attr.
        let in_subtree_hit = RichStorage {
            doc: &doc,
            global_ids: Vec::new(),
            implicit_xml: None,
            checked_names: true,
            has_name_index: true,
            force_hit: Some(plain.position()),
            non_elem_attr: None,
        };
        let nav_plain = SubtreeNavigator::new(&in_subtree_hit, holder.handle()).expect("plain");
        assert_eq!(
            nav_plain.local_element_by_id("anything"),
            Some(plain.position())
        );

        // L185-L233, L298-L299, L316-L317: make `first` (which has parent, child, prev/next sibling,
        // attrs, namespaces, descendants) ALSO the implicit_xml_override, and verify every guard returns None
        // on `first` AND Some(...) on `holder` / `first`'s attr1 / `holder`'s ns1 (and None on holder's prev/next/parent)!
        let first_attr1 = doc
            .local_first_attribute(first.position())
            .expect("first attr1");
        let first_attr2 = doc.local_next_attribute(first_attr1).expect("first attr2");
        let holder_ns1 = doc
            .local_first_namespace(holder.position())
            .expect("holder ns1");
        let holder_ns2 = doc.local_next_namespace(holder_ns1).expect("holder ns2");
        let first_ns1 = doc
            .local_first_namespace(first.position())
            .expect("first ns1");
        let first_ns2 = doc.local_next_namespace(first_ns1).expect("first ns2");
        let guarded_src = RichStorage {
            doc: &doc,
            global_ids: Vec::new(),
            implicit_xml: Some(first.position()),
            checked_names: true,
            has_name_index: true,
            force_hit: None,
            non_elem_attr: None,
        };
        let nav_guard = SubtreeNavigator::new(&guarded_src, holder.handle()).expect("nav guard");
        assert_eq!(nav_guard.local_parent(first.position()), None);
        assert_eq!(nav_guard.local_first_child(first.position()), None);
        assert_eq!(nav_guard.local_next_sibling(first.position()), None);
        assert_eq!(nav_guard.local_prev_sibling(first.position()), None);
        assert_eq!(nav_guard.local_first_attribute(first.position()), None);
        assert_eq!(nav_guard.local_next_attribute(first.position()), None);
        assert_eq!(nav_guard.local_first_namespace(first.position()), None);
        assert_eq!(nav_guard.local_next_namespace(first.position()), None);
        assert!(nav_guard.local_descendant_nodes(first.position()).is_none());
        let first_name = doc.interner().get("first").expect("first interned");
        #[cfg(feature = "xpath")]
        assert!(
            nav_guard
                .local_descendant_elements_named(first.position(), first_name, true)
                .is_none()
        );

        // Also guard `first_attr1` (has next_attribute = Some(first_attr2)) and `first_ns1` (has next_namespace = Some(first_ns2)).
        let attr_guard_src = RichStorage {
            doc: &doc,
            global_ids: Vec::new(),
            implicit_xml: Some(first_attr1),
            checked_names: true,
            has_name_index: true,
            force_hit: None,
            non_elem_attr: None,
        };
        let nav_attr_guard =
            SubtreeNavigator::new(&attr_guard_src, holder.handle()).expect("attr guard");
        assert_eq!(nav_attr_guard.local_next_attribute(first_attr1), None);
        assert_eq!(direct.local_next_attribute(first_attr1), Some(first_attr2));
        assert_eq!(direct.local_next_attribute(first_attr2), None);

        let ns_guard_src = RichStorage {
            doc: &doc,
            global_ids: Vec::new(),
            implicit_xml: Some(first_ns1),
            checked_names: true,
            has_name_index: true,
            force_hit: None,
            non_elem_attr: None,
        };
        let nav_ns_guard = SubtreeNavigator::new(&ns_guard_src, holder.handle()).expect("ns guard");
        assert_eq!(nav_ns_guard.local_next_namespace(first_ns1), None);
        assert_eq!(direct.local_next_namespace(first_ns1), Some(first_ns2));

        // Holder itself has parent (<r>), prev_sibling (<before>), next_sibling (<after>) in doc,
        // all masked to None in SubtreeNavigator; non-root siblings and attributes/namespaces forward exactly.
        assert_eq!(direct.local_parent(holder.position()), None);
        assert_eq!(direct.local_prev_sibling(holder.position()), None);
        assert_eq!(direct.local_next_sibling(holder.position()), None);
        assert_eq!(
            direct.local_parent(first.position()),
            Some(holder.position())
        );
        assert_eq!(
            direct.local_next_sibling(first.position()),
            Some(second.position())
        );
        assert_eq!(
            direct.local_prev_sibling(second.position()),
            Some(first.position())
        );
        assert_eq!(
            direct.local_first_attribute(first.position()),
            Some(first_attr1)
        );
        assert_eq!(
            direct.local_first_namespace(holder.position()),
            Some(holder_ns1)
        );
        assert_eq!(direct.local_next_namespace(holder_ns1), Some(holder_ns2));

        // L249-250: document_order with Less, Equal, Greater on non-zero adjacent positions.
        assert_eq!(
            direct.local_document_order(first.position(), second.position()),
            Ordering::Less
        );
        assert_eq!(
            direct.local_document_order(second.position(), first.position()),
            Ordering::Greater
        );
        assert_eq!(
            direct.local_document_order(second.position(), second.position()),
            Ordering::Equal
        );

        // L286-287: local_namespace_binding distinguishes adjacent namespace nodes.
        let b1 = direct.local_namespace_binding(holder_ns1);
        let b2 = direct.local_namespace_binding(holder_ns2);
        assert!(b1.is_some());
        assert!(b2.is_some());
        assert_ne!(b1, b2);
        assert_eq!(b1, doc.local_namespace_binding(holder_ns1));
        assert_eq!(b2, doc.local_namespace_binding(holder_ns2));

        // L298-299 & L316-317: local_descendant_nodes and local_descendant_elements_named (include_self true vs false).
        assert!(direct.local_descendant_nodes(holder.position()).is_some());
        #[cfg(feature = "xpath")]
        assert_eq!(
            direct
                .local_descendant_elements_named(first.position(), first_name, true)
                .expect("with_self")
                .collect::<Vec<_>>(),
            [first.position()]
        );
        #[cfg(feature = "xpath")]
        assert_eq!(
            direct
                .local_descendant_elements_named(first.position(), first_name, false)
                .expect("without_self")
                .count(),
            0
        );

        // L325-326: local_sort_document_order returns true for native handles and false for foreign.
        let mut pair = [second.handle(), first.handle()];
        assert!(direct.local_sort_document_order(&mut pair));
        assert_eq!(pair, [first.handle(), second.handle()]);
        let mut bad = [first.handle(), foreign];
        assert!(!direct.local_sort_document_order(&mut bad));
    }
}
