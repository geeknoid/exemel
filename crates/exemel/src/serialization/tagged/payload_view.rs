//! A DOM view for delegated payload readers. Only the discriminator on this root is hidden.

use crate::dom::{
    ElementRef, Navigator, NodeAccessError, NodeHandle, NodeRef, NodeSource as _, NodeStorage,
    SourceNodes,
};
use crate::serialization::{Context, Error, FromXmlElement};
use crate::{Atom, ExpandedName, Interner, NodeKind, QName};
use alloc::{borrow::Cow, string::String, vec::Vec};
use core::cmp::Ordering;

pub fn read_unnamed<T: FromXmlElement>(
    elem: ElementRef<'_, impl Navigator + ?Sized>,
    tag: &str,
    context: &mut Context,
) -> Result<T, Error> {
    let root = elem.as_node();
    let source = root.document().as_navigator();
    let excluded = source
        .storage_find_attribute(root.position(), None, tag)
        .ok_or_else(|| Error::MissingField(String::from(tag)))?;
    let view = PayloadView { source, excluded };
    let payload = NodeRef::from_position(&view, root.position())
        .as_element()
        .ok_or_else(|| Error::mapping("expected tagged element"))?;
    T::from_xml_element_with_context(payload, context)
}

struct PayloadView<'a> {
    source: &'a dyn Navigator,
    excluded: usize,
}

impl PayloadView<'_> {
    fn visible_attribute(&self, node: Option<usize>) -> Option<usize> {
        if node == Some(self.excluded) {
            self.source.storage_next_attribute(self.excluded)
        } else {
            node
        }
    }

    fn visible_id(&self, element: usize, id: &str) -> bool {
        if self.local_parent(self.excluded) != Some(element)
            || self.source.storage_string_value(self.excluded) != id
        {
            return true;
        }
        // An ID index returns the owner, not the attribute. Accept a hit on the tag's
        // value only if a visible ID attribute independently identifies the owner.
        NodeRef::from_position(self, element)
            .attribute_nodes()
            .any(|attr| {
                if attr.string_value() != id {
                    return false;
                }
                let Some(name) = self.local_expanded_name(attr.position()) else {
                    return false;
                };
                let names = self.local_interner();
                let mut declared =
                    name.namespace == Some(Atom::XML_NS_URI) && names.resolve(name.local) == "id";
                self.local_for_each_declared_id_attribute(&mut |global| declared |= global == name);
                #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
                self.local_for_each_scoped_id_attribute(&mut |owner, key| {
                    declared |= self.local_display_name(element).as_deref()
                        == Some(names.resolve(owner))
                        && self.local_display_name(attr.position()).as_deref()
                            == Some(names.resolve(key));
                });
                declared
            })
    }
}

impl NodeStorage for PayloadView<'_> {
    fn local_len(&self) -> usize {
        self.source.storage_len()
    }
    fn local_resolve(&self, handle: NodeHandle) -> Result<usize, NodeAccessError> {
        let position = self.source.storage_resolve(handle)?;
        if position == self.excluded {
            return Err(NodeAccessError::InvalidHandle);
        }
        Ok(position)
    }
    fn local_handle(&self, position: usize) -> NodeHandle {
        self.source.storage_handle(position)
    }
    fn local_root(&self) -> usize {
        self.source.storage_root()
    }
    fn local_entity_origin(&self, node: usize) -> Option<&str> {
        self.source.storage_entity_origin(node)
    }
    fn local_base_uri(&self) -> Option<&str> {
        self.source.base_uri()
    }
    #[cfg(feature = "dsig")]
    fn local_edit_observer(&self) -> crate::dom::EditObserver {
        self.source.storage_edit_observer()
    }
    fn local_declaration(&self) -> Option<&crate::model::Declaration> {
        self.source.declaration()
    }
    fn local_doctype_info(&self, c: usize) -> Option<(&str, Option<&str>, Option<&str>)> {
        self.source.storage_doctype_info(c)
    }
    fn local_is_unparsed_entity(&self, name: &str) -> bool {
        self.source.is_unparsed_entity(name)
    }
    fn local_unparsed_entity_uri(&self, name: &str) -> Option<&str> {
        self.source.unparsed_entity_uri(name)
    }
    fn local_for_each_unparsed_entity(&self, visit: &mut dyn FnMut(&str, &str)) {
        self.source.for_each_unparsed_entity(visit);
    }
    fn local_for_each_declared_id_attribute(&self, visit: &mut dyn FnMut(ExpandedName)) {
        self.source.raw_for_each_declared_id_attribute(visit);
    }
    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    fn local_for_each_scoped_id_attribute(&self, visit: &mut dyn FnMut(Atom, Atom)) {
        self.source.storage_for_each_scoped_id_attribute(visit);
    }
    fn local_element_by_id(&self, id: &str) -> Option<usize> {
        self.source
            .storage_element_by_id(id)
            .filter(|&node| self.visible_id(node, id))
    }
    fn local_element_by_id_in(&self, context: usize, id: &str) -> Option<usize> {
        self.source
            .storage_element_by_id_in(context, id)
            .filter(|&node| self.visible_id(node, id))
    }
    fn local_kind(&self, c: usize) -> NodeKind {
        self.source.storage_kind(c)
    }
    fn local_parent(&self, c: usize) -> Option<usize> {
        self.source.storage_parent(c)
    }
    fn local_first_child(&self, c: usize) -> Option<usize> {
        self.source.storage_first_child(c)
    }
    fn local_next_sibling(&self, c: usize) -> Option<usize> {
        self.source.storage_next_sibling(c)
    }
    fn local_prev_sibling(&self, c: usize) -> Option<usize> {
        self.source.storage_prev_sibling(c)
    }
    fn local_first_attribute(&self, c: usize) -> Option<usize> {
        self.visible_attribute(self.source.storage_first_attribute(c))
    }
    fn local_next_attribute(&self, c: usize) -> Option<usize> {
        self.visible_attribute(self.source.storage_next_attribute(c))
    }
    fn local_first_namespace(&self, c: usize) -> Option<usize> {
        self.source.storage_first_namespace(c)
    }
    fn local_next_namespace(&self, c: usize) -> Option<usize> {
        self.source.storage_next_namespace(c)
    }
    #[cfg(any(
        all(test, feature = "readwrite-dom"),
        feature = "dsig",
        feature = "xsd",
        feature = "xslt",
        feature = "schematron"
    ))]
    fn local_namespace_axis_nodes(&self, c: usize) -> Option<SourceNodes<'_>> {
        self.source.storage_namespace_axis_nodes(c)
    }
    fn local_namespaces_in_scope(&self, n: usize) -> Vec<usize> {
        self.source.storage_namespaces_in_scope(n)
    }
    fn local_for_each_namespace_in_scope(&self, n: usize, f: &mut dyn FnMut(usize)) {
        self.source.storage_for_each_namespace_in_scope(n, f);
    }
    fn local_resolve_prefix(&self, elem: usize, prefix: Option<&str>) -> Option<&str> {
        self.source.storage_resolve_prefix(elem, prefix)
    }
    fn local_has_element_name_index(&self) -> bool {
        self.source.has_element_name_index()
    }
    fn local_descendant_nodes(&self, c: usize) -> Option<SourceNodes<'_>> {
        self.source.storage_descendant_nodes(c)
    }
    #[cfg(feature = "xpath")]
    fn local_descendant_elements_named(
        &self,
        c: usize,
        name: Atom,
        include_self: bool,
    ) -> Option<SourceNodes<'_>> {
        self.source
            .storage_descendant_elements_named(c, name, include_self)
    }
    #[cfg(all(test, feature = "readwrite-dom"))]
    fn local_same_node(&self, a: usize, b: usize) -> bool {
        self.source.storage_same_node(a, b)
    }
    fn local_document_order(&self, a: usize, b: usize) -> Ordering {
        self.source.storage_document_order(a, b)
    }
    fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
        self.source.storage_expanded_name(c)
    }
    fn local_qname(&self, c: usize) -> Option<QName> {
        self.source.storage_qname(c)
    }
    fn local_string_value(&self, c: usize) -> Cow<'_, str> {
        self.source.storage_string_value(c)
    }
    fn local_interner(&self) -> &Interner {
        self.source.interner()
    }
    fn local_pi_target(&self, c: usize) -> Option<&str> {
        self.source.storage_pi_target(c)
    }
    fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
        self.source.storage_namespace_node_name(c)
    }
    fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)> {
        self.source.storage_namespace_binding(c)
    }
}
