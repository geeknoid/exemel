use super::namespace_scope::{ScopePrefix, SeenPrefixes};
use super::node_index::NodeIndex;
use super::{NodeAccessError, NodeHandle, SourceNodes};
use crate::interner::{Atom, Interner};
use crate::model::Declaration;
use crate::name::{ExpandedName, QName};
use crate::node::NodeKind;
use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;

/// Visit the in-scope namespace nodes of `n` without collecting them.
pub(super) fn for_each_namespace_in_scope<N: NodeStorage>(
    nav: &N,
    n: usize,
    f: &mut dyn FnMut(usize),
) {
    if let Some(nodes) = nav.local_namespace_axis_nodes(n) {
        for nsnode in nodes {
            f(nsnode);
        }
        return;
    }
    for_each_namespace_in_scope_by(nav, n, f, Some("xml"), |nsnode| {
        Some(nav.local_namespace_node_name(nsnode).unwrap_or(""))
    });
}

/// Whether two namespace prefixes are equal. Prefixes are short, so comparing the bytes inline is
/// cheaper than a `memcmp` call.
fn same_prefix(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).all(|(x, y)| x == y)
}

/// Walk the namespace declarations of `n` and its ancestors, reporting the nearest node per prefix.
///
/// `prefix_key` must map two namespace nodes to the same key exactly when their prefixes are
/// equal, and `xml_key` must be the key of the `xml` prefix.
pub(super) fn for_each_namespace_in_scope_by<N: NodeStorage, Prefix: ScopePrefix>(
    nav: &N,
    n: usize,
    f: &mut dyn FnMut(usize),
    xml_key: Option<Prefix>,
    mut prefix_key: impl FnMut(usize) -> Option<Prefix>,
) {
    let mut seen = SeenPrefixes::new();
    let mut cur = Some(n);
    while let Some(node) = cur {
        if nav.local_kind(node) == NodeKind::Element {
            let mut ns = nav.local_first_namespace(node);
            while let Some(nsnode) = ns {
                if seen.insert(prefix_key(nsnode)) {
                    f(nsnode);
                }
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The namespace walk must advance to terminate.")]
                ns = nav.local_next_namespace(nsnode);
            }
        }
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The ancestor walk must advance to terminate.")]
        cur = nav.local_parent(node);
    }
    if !seen.contains(xml_key)
        && let Some(nsnode) = nav.local_implicit_xml_namespace_node_of(n)
    {
        f(nsnode);
    }
}

/// Depth-first search from `node` for the first element carrying an attribute whose local name is
/// `id` and whose value equals `id_value`, using the engine's lenient `id()` convention (any
/// attribute with local name `id` is treated as ID-typed). Shared by the default
/// [`NodeStorage::local_element_by_id`] and [`NodeStorage::local_element_by_id_in`] implementations.
///
/// The traversal keeps its own pending-sibling stack rather than recursing, so
/// deeply nested trees cannot exhaust the native stack.
fn search_by_id<N: NodeStorage>(nav: &N, node: usize, id_value: &str) -> Option<usize> {
    let mut pending = Vec::new();
    let mut current = Some(node);
    // The search covers `node` and its descendants only, never `node`'s own siblings.
    let mut at_root = true;
    while let Some(cursor) = current {
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "This sealed default helper has no production caller: Document, ReadOnlyDocument, SourceDocument and NamespaceAxisView override both ID lookup methods.")]
        nav.local_kind(cursor) == NodeKind::Element {
            let mut attr = nav.local_first_attribute(cursor);
            while let Some(a) = attr {
                if nav
                    .local_qname(a)
                    .is_some_and(|q| nav.local_interner().resolve(q.local) == "id")
                    && nav.local_string_value(a) == id_value
                {
                    return Some(cursor);
                }
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The attribute walk must advance to terminate.")]
                attr = nav.local_next_attribute(a);
            }
        }
        // Visit children before pending siblings to preserve document order.
        if !at_root && let Some(sibling) = nav.local_next_sibling(cursor) {
            pending.push(sibling);
        }
        at_root =
            // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The typed boolean default is exactly the existing false value.")]
            false;
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The descendant walk must advance to terminate.")]
        current = nav.local_first_child(cursor).or_else(|| pending.pop());
    }
    None
}

/// Storage interface for independently implemented XML sources.
///
/// Positions are local to this source, stable for its lifetime, and less than
/// `local_len()` and `u32::MAX`. The extent includes detached nodes and every
/// admitted backing domain. Adapters must translate positions, names, and order.
/// Only `local_resolve` admits retained identities; it must reject foreign or
/// out-of-domain handles in release builds. `local_handle` performs the inverse
/// mapping, preserving the identity of each underlying domain.
///
/// Consumers use [`super::Navigator`] and [`super::NodeRef`], not this interface.
/// Invalid positions can cause a panic, but safe misuse cannot cause undefined behavior.
pub(crate) trait NodeStorage: Sized {
    /// Full source-local position extent, including detached nodes.
    fn local_len(&self) -> usize;
    /// Exact reachable row and child-axis counts when native storage can prove them.
    fn local_copy_capacity(&self) -> Option<(usize, usize)> {
        None
    }
    /// Resolve a retained identity, checking ownership and source-domain admission.
    ///
    /// # Errors
    /// Returns `InvalidHandle` for foreign, cloned, or unadmitted identities.
    fn local_resolve(&self, handle: NodeHandle) -> Result<usize, NodeAccessError>;
    /// Retain a local position's identity in its original backing domain.
    fn local_handle(&self, position: usize) -> NodeHandle;

    /// Use a native serializer when the source provides one.
    ///
    /// `None` selects the generic event reader. Native implementations must use
    /// the same namespace and writer rules as that reader.
    fn local_to_bytes(
        &self,
        _position: usize,
        _options: &crate::stream::WriterOptions,
    ) -> Option<crate::Result<Vec<u8>>> {
        None
    }

    /// The document (root container) cursor.
    fn local_root(&self) -> usize;

    fn local_entity_origin(&self, _node: usize) -> Option<&str> {
        None
    }

    fn local_base_uri(&self) -> Option<&str> {
        None
    }

    /// Observe later edits to this source. Sources that exemel cannot edit never expire.
    #[cfg(feature = "dsig")]
    fn local_edit_observer(&self) -> crate::dom::EditObserver {
        crate::dom::EditObserver::default()
    }

    /// An identity that no other source reports, under which a handle that resolves once keeps
    /// resolving: the source never drops an admitted handle while it reports this stamp. A caller
    /// can then skip checking handles again after they passed once. Default `None`: no promise.
    #[cfg(any(feature = "xslt", feature = "xsd"))]
    fn local_validation_stamp(&self) -> Option<NodeHandle> {
        None
    }

    /// The native store behind this source, so callers can monomorphize over it.
    #[cfg(feature = "schematron")]
    fn local_native_store(&self) -> Option<super::NativeStore<'_>> {
        None
    }

    /// The XML declaration retained for this document, if any.
    fn local_declaration(&self) -> Option<&Declaration> {
        None
    }

    /// The name, public identifier, and system identifier of a doctype node.
    ///
    /// A source exposing a [`NodeKind::DocumentType`] node must supply its details
    /// for that node to be serialized as XML.
    // #[gamma::skip(fn_value.none, tag = "equivalent", reason = "This default never supplies doctype metadata. Its only other operation reads kind at a valid source-local position, as required by NodeStorage's position contract; that value is discarded. Public retained handles are admitted through local_resolve before this helper.")]
    // #[gamma::skip(stmt.delete_call, parameter.default_shadow, tag="equivalent", reason="This default declines doctype metadata. All callers supply admitted local positions; reading their kind is discarded, and position zero is present in every admitted store.")]
    fn local_doctype_info(&self, c: usize) -> Option<(&str, Option<&str>, Option<&str>)> {
        self.local_kind(c);
        None
    }

    /// Whether the DTD declares `name` as an unparsed (`NDATA`) general entity.
    ///
    /// These names form the value space of `xs:ENTITY`/`xs:ENTITIES`.
    /// Sources without a DTD entity table return `false`, which is the default.
    fn local_is_unparsed_entity(&self, _name: &str) -> bool {
        false
    }

    /// The system identifier of the DTD's unparsed (`NDATA`) general entity `name`, if declared.
    ///
    /// XSLT `unparsed-entity-uri()` (§12.4) uses this value.
    /// Sources without a DTD entity table return `None`, which is the default.
    fn local_unparsed_entity_uri(&self, _name: &str) -> Option<&str> {
        None
    }

    /// Visit declared unparsed entities as `(name, system_id)` pairs.
    ///
    /// If your source has an unparsed-entity table, implement this alongside [`Self::local_unparsed_entity_uri`] to preserve the table when copying documents.
    fn local_for_each_unparsed_entity(&self, _visit: &mut dyn FnMut(&str, &str)) {}

    /// Visit declared ID attribute names, using atoms from this navigator's interner.
    ///
    /// Copies use these declarations to preserve ID lookup. The implicit `xml:id`
    /// attribute does not need a declaration. Sources without declarations emit nothing.
    fn local_for_each_declared_id_attribute(&self, _visit: &mut dyn FnMut(ExpandedName)) {}

    #[cfg_attr(
        not(any(feature = "readwrite-dom", feature = "readonly-dom")),
        expect(dead_code, reason = "used when a store copies ID declarations")
    )]
    fn local_for_each_scoped_id_attribute(&self, _visit: &mut dyn FnMut(crate::Atom, crate::Atom)) {
    }

    /// The kind of the node, rejecting a cursor outside this navigator's domain.
    fn local_kind(&self, c: usize) -> NodeKind;

    /// The parent node, or `None` for the root.
    /// For an attribute or namespace node, this returns its owning element.
    fn local_parent(&self, c: usize) -> Option<usize>;

    /// The first child in document order.
    fn local_first_child(&self, c: usize) -> Option<usize>;

    /// The next sibling in document order.
    ///
    /// Must return `None` for attribute and namespace nodes.
    /// Their element owns them, but they are not its children and have no siblings.
    /// Their `following-sibling` axis is empty (`XPath` 1.0 §2.2).
    /// Use [`NodeStorage::local_next_attribute`] and [`NodeStorage::local_next_namespace`] to visit those nodes.
    fn local_next_sibling(&self, c: usize) -> Option<usize>;

    /// The previous sibling in document order.
    ///
    /// Must be `None` for an attribute or namespace node, for the reason given on
    /// [`NodeStorage::local_next_sibling`].
    fn local_prev_sibling(&self, c: usize) -> Option<usize>;

    /// The first attribute node of an element.
    fn local_first_attribute(&self, c: usize) -> Option<usize>;

    /// The number of attributes attached to this cursor.
    fn local_attribute_count(&self, c: usize) -> usize {
        let mut count = 0;
        let mut current = self.local_first_attribute(c);
        while let Some(local_attribute) = current {
            count += 1;
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The attribute walk must advance to terminate.")]
            current = self.local_next_attribute(local_attribute);
        }
        count
    }

    /// The next attribute node (siblings of an attribute).
    ///
    /// Must return `None` unless the cursor identifies an attribute node.
    /// If your store shares links between children, attributes, and namespaces, test the node kind before following a link.
    /// Otherwise, this can return a node from the wrong list.
    fn local_next_attribute(&self, c: usize) -> Option<usize>;

    /// The first attribute of `c` with a valid name matching `namespace` and `local`.
    ///
    /// This visits attributes in stored order and skips the same nodes that attribute iteration skips.
    fn local_find_attribute(
        &self,
        c: usize,
        namespace: Option<&str>,
        local: &str,
    ) -> Option<usize> {
        let names = self.local_interner();
        let mut current = self.local_first_attribute(c);
        while let Some(position) = current {
            assert!(
                position < self.local_len() && position < u32::MAX as usize,
                "invalid source position"
            );
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The attribute walk must advance to terminate.")]
            current = self.local_next_attribute(position);
            if self.local_kind(position) != NodeKind::Attribute {
                continue;
            }
            let (Some(lexical), Some(expanded)) = (
                self.local_qname(position),
                self.local_expanded_name(position),
            ) else {
                continue;
            };
            if super::node_name::names_are_valid(lexical, expanded, names.len())
                && names.resolve(expanded.local) == local
                && expanded.namespace.map(|atom| names.resolve(atom)) == namespace
            {
                return Some(position);
            }
        }
        None
    }

    /// The first in-scope namespace node of an element.
    fn local_first_namespace(&self, c: usize) -> Option<usize>;

    /// The next namespace node.
    ///
    /// Must be `None` for any cursor that is not itself a namespace node, for the reason given on
    /// [`NodeStorage::local_next_attribute`].
    fn local_next_namespace(&self, c: usize) -> Option<usize>;

    /// The stored `XPath` namespace-axis nodes in scope for element `c`.
    ///
    /// The set contains every binding in scope, including the implicit `xml` binding.
    /// Each node has `c` as its parent.
    /// The default returns `None`, so the caller instead visits declared namespace nodes along the ancestor chain.
    ///
    /// Like [`local_descendant_elements_named`](Self::local_descendant_elements_named), this borrows stored results instead of copying them.
    /// Canonicalization requests the set once per element.
    // #[gamma::skip(fn_value.none, tag = "equivalent", reason = "This default always declines a namespace index. Its discarded kind read adds no result or state change for the valid local positions required by NodeStorage; NodeRef/retained-handle admission already checks positions.")]
    // #[gamma::skip(stmt.delete_call, parameter.default_shadow, tag="equivalent", reason="The default always returns None for admitted positions; the discarded kind read of the admitted cursor or present row zero cannot change the result.")]
    fn local_namespace_axis_nodes(&self, c: usize) -> Option<SourceNodes<'_>> {
        self.local_kind(c);
        None
    }

    /// Whether two cursors denote the same node.
    #[cfg(all(test, feature = "readwrite-dom"))]
    fn local_same_node(&self, a: usize, b: usize) -> bool;

    /// Total document-order comparison.
    fn local_document_order(&self, a: usize, b: usize) -> Ordering;

    /// The expanded name of an element/attribute node (`None` for other kinds).
    fn local_expanded_name(&self, c: usize) -> Option<ExpandedName>;

    /// The lexical name of an element/attribute node (`None` for other kinds).
    fn local_qname(&self, c: usize) -> Option<QName>;

    /// The `XPath` string-value of the node.
    fn local_string_value(&self, c: usize) -> Cow<'_, str>;

    /// The interner that stores this source's names.
    ///
    /// Use it to resolve [`Atom`]s from [`NodeStorage::local_expanded_name`]/[`NodeStorage::local_qname`] into strings.
    /// It also lets name tests use atoms from the same table.
    fn local_interner(&self) -> &Interner;

    fn local_has_stable_string_values(&self) -> bool {
        false
    }

    /// Whether the store interned and checked every element and attribute name when it built
    /// the tree, so name metadata needs no per-node validation.
    fn local_has_checked_names(&self) -> bool {
        false
    }

    /// The target of a processing-instruction node (`None` for any other kind).
    fn local_pi_target(&self, c: usize) -> Option<&str>;

    /// The name of a namespace node: the bound prefix, or `None` for the default-namespace
    /// declaration or any non-namespace node.
    fn local_namespace_node_name(&self, c: usize) -> Option<&str>;

    /// The `(prefix, uri)` binding of a namespace node (`prefix` is `None` for the default
    /// namespace), or `None` for any other kind. The [`Atom`]s belong to this source's
    /// [`local_interner`](NodeStorage::local_interner).
    fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)>;

    /// The namespace URI of an element or attribute.
    fn local_namespace_uri(&self, n: usize) -> Option<&str> {
        self.local_expanded_name(n)
            .and_then(|e| e.namespace)
            .map(|ns| self.local_interner().resolve(ns))
    }

    /// The local name of an element or attribute.
    fn local_local_name(&self, n: usize) -> Option<&str> {
        self.local_expanded_name(n)
            .map(|e| self.local_interner().resolve(e.local))
    }

    /// The expanded name of `n` only if its node kind matches `local_kind`.
    fn local_expanded_name_of_kind(&self, n: usize, local_kind: NodeKind) -> Option<ExpandedName> {
        (self.local_kind(n) == local_kind)
            .then(|| self.local_expanded_name(n))
            .flatten()
    }

    /// Direct text and CDATA children, borrowing a single nonempty run when possible.
    fn local_direct_text(&self, n: usize) -> Cow<'_, str> {
        let mut output = Cow::Borrowed("");
        let mut child = self.local_first_child(n);
        while let Some(node) = child {
            if matches!(self.local_kind(node), NodeKind::Text | NodeKind::CData) {
                let value = self.local_string_value(node);
                if !value.is_empty() {
                    if output.is_empty() {
                        output = value;
                    } else {
                        match &mut output {
                            Cow::Borrowed(first) => {
                                let mut joined = String::with_capacity(first.len() + value.len());
                                joined.push_str(first);
                                joined.push_str(&value);
                                output = Cow::Owned(joined);
                            }
                            Cow::Owned(joined) => joined.push_str(&value),
                        }
                    }
                }
            }
            // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Without advancing, accumulated child output grows without bound.")]
            child = self.local_next_sibling(node);
        }
        output
    }

    /// The `prefix:local` display name of an element or attribute.
    fn local_display_name(&self, n: usize) -> Option<String> {
        self.local_qname(n)
            .map(|q| q.to_display_string(self.local_interner()))
    }

    /// The namespace nodes in scope for element `n`, nearest binding per prefix winning.
    ///
    /// Includes the implicit `xml` binding, which is not part of the declared namespace chain.
    fn local_namespaces_in_scope(&self, n: usize) -> Vec<usize> {
        let mut out = Vec::new();
        for_each_namespace_in_scope(self, n, &mut |ns| out.push(ns));
        out
    }

    /// The implicit `xml` namespace node of the tree that contains node `n`, if present.
    fn local_implicit_xml_namespace_node_of(&self, _n: usize) -> Option<usize> {
        self.local_implicit_xml_namespace_node()
    }

    /// The document-wide namespace node for the implicit `xml` binding, if present.
    fn local_implicit_xml_namespace_node(&self) -> Option<usize> {
        let mut ns = self.local_first_namespace(self.local_root());
        while let Some(nsnode) = ns {
            if self.local_namespace_node_name(nsnode) == Some("xml") {
                return Some(nsnode);
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The namespace walk must advance to terminate.")]
            ns = self.local_next_namespace(nsnode);
        }
        None
    }

    /// Resolve `prefix` (or `None` for the default namespace) to the nearest namespace URI in
    /// the scope of `elem`, honoring the implicit `xml` prefix.
    fn local_resolve_prefix(&self, elem: usize, prefix: Option<&str>) -> Option<&str> {
        let interner = self.local_interner();
        let mut cur = Some(elem);
        while let Some(n) = cur {
            if self.local_kind(n) == NodeKind::Element {
                let mut ns = self.local_first_namespace(n);
                while let Some(nsnode) = ns {
                    // Interning is one-to-one, so comparing the bound prefix text matches the same
                    // bindings as comparing atoms, without a name-table lookup for `prefix`.
                    if let Some((p, uri)) = self.local_namespace_binding(nsnode)
                        && match (p, prefix) {
                            (None, None) => true,
                            (Some(p), Some(prefix)) => same_prefix(interner.resolve(p), prefix),
                            _ => false,
                        }
                    {
                        // An XML 1.1 `xmlns:p=""` undeclares `p`; it is not a binding to "".
                        let uri = interner.resolve(uri);
                        return (prefix.is_none() || !uri.is_empty()).then_some(uri);
                    }
                    // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The namespace walk must advance to terminate.")]
                    ns = self.local_next_namespace(nsnode);
                }
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The ancestor walk must advance to terminate.")]
            cur = self.local_parent(n);
        }
        if prefix == Some("xml") {
            return Some(crate::XML_NS_URI);
        }
        None
    }

    /// The document element, if any.
    fn local_document_element(&self) -> Option<usize> {
        let mut c = self.local_first_child(self.local_root());
        while let Some(n) = c {
            if self.local_kind(n) == NodeKind::Element {
                return Some(n);
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The sibling walk must advance to terminate.")]
            c = self.local_next_sibling(n);
        }
        None
    }

    /// Visit every descendant of `n` in document order.
    fn local_for_each_descendant(&self, n: usize, f: &mut dyn FnMut(usize)) {
        let Some(mut cur) = self.local_first_child(n) else {
            return;
        };
        loop {
            f(cur);
            if let Some(child) = self.local_first_child(cur) {
                // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Without advancing, descendant traversal grows without bound.")]
                cur = child;
                continue;
            }

            loop {
                if let Some(sib) = self.local_next_sibling(cur) {
                    // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Without advancing, descendant traversal grows without bound.")]
                    cur = sib;
                    break;
                }
                match self.local_parent(cur) {
                    Some(p) if p != n => cur = p,
                    _ => return,
                }
            }
        }
    }

    /// Visit child-axis descendants with their attached attribute counts.
    ///
    /// Every supplied index must identify an admitted node in this source.
    fn local_for_each_descendant_with_attribute_count(
        &self,
        n: usize,
        f: &mut dyn FnMut(NodeIndex, usize),
    ) {
        self.local_for_each_descendant(n, &mut |node| {
            assert!(
                node < self.local_len() && node < u32::MAX as usize,
                "invalid source position"
            );
            f(
                NodeIndex::new(u32::try_from(node).expect("valid local position")),
                self.local_attribute_count(node),
            );
        });
    }

    /// Visit the in-scope namespace nodes of `n` without collecting them.
    ///
    /// On a materialized document, this borrows the stored scope instead of copying it.
    fn local_for_each_namespace_in_scope(&self, n: usize, f: &mut dyn FnMut(usize)) {
        for_each_namespace_in_scope(self, n, f);
    }

    /// The element carrying an ID-typed attribute equal to `id`, if any.
    ///
    /// The default searches the tree and treats any attribute with local name `id` as an ID.
    /// This is the engine's lenient `id()` convention.
    /// A source with an index overrides the default.
    fn local_element_by_id(&self, id: &str) -> Option<usize> {
        search_by_id(self, self.local_root(), id)
    }

    /// The element with an ID-typed attribute equal to `id` in the tree containing `context`, not the source's primary root.
    ///
    /// `XPath` 1.0 §4.1 limits `id()` to the context node's document.
    /// Several documents can share one arena, such as an XSLT source and secondary `document()` trees.
    /// Searching only the primary root misses IDs in secondary trees.
    /// The default finds the tree root above `context` and searches that subtree.
    /// A source with an index overrides this to use the correct document's index.
    fn local_element_by_id_in(&self, context: usize, id: &str) -> Option<usize> {
        let mut root = context;
        while let Some(p) = self.local_parent(
            // #[gamma::skip(expr.increment, tag = "timeout", reason = "Reading an adjacent node can trap the ancestor walk in a cycle.")]
            root,
        ) {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The ancestor walk must advance to terminate.")]
            root = p;
        }
        search_by_id(self, root, id)
    }

    /// Whether this source maintains an element-name index enabling
    /// [`NodeStorage::local_descendant_elements_named`]. Default `false` (no index).
    fn local_has_element_name_index(&self) -> bool {
        false
    }

    /// Borrow every child-axis descendant of `c` in document order, excluding `c`,
    /// attributes, and namespace nodes.
    ///
    /// Sources with an intact traversal index can return its slice without allocation.
    /// The default validates `c` and returns `None`, selecting linked traversal instead.
    // #[gamma::skip(fn_value.none, tag = "equivalent", reason = "This default always declines a descendant index, and its discarded kind read only observes the already-valid position supplied by NodeDescendants/NodeRef or the admitted legacy handle.")]
    // #[gamma::skip(stmt.delete_call, parameter.default_shadow, tag="equivalent", reason="The default always returns None for admitted positions; the discarded kind read of the admitted cursor or present row zero cannot change the result.")]
    fn local_descendant_nodes(&self, c: usize) -> Option<SourceNodes<'_>> {
        self.local_kind(c);
        None
    }

    /// The precomputed descendant elements of `c` whose local name interns to `name`
    /// (`include_self` includes `c` itself), or `None` when this source has no such index.
    #[cfg(feature = "xpath")]
    // #[gamma::skip(fn_value.none, parameter.default_shadow, tag = "equivalent", reason = "Dec13 8ab36dc9a5e7, e9798949a6c3, fc0fe8ccff25: This default always declines the index for already admitted positions; its discarded kind read and unused name/include_self arguments cannot change that result.")]
    fn local_descendant_elements_named(
        &self,
        c: usize,
        name: Atom,
        include_self: bool,
    ) -> Option<SourceNodes<'_>> {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Dec13 5022a4a32cfc: This default always declines the index for already admitted positions; its discarded kind read and unused name/include_self arguments cannot change that result.")]
        self.local_kind(c);
        let _ = (name, include_self);
        None
    }

    /// Sort `handles` into document order as one batch, or return `false` without reordering them
    /// so that the caller compares pairs instead. Default `false` (no batch order key).
    #[cfg(any(all(test, feature = "readwrite-dom"), feature = "xpath"))]
    // #[gamma::skip(fn_value.bool_false, tag = "equivalent", reason = "Dec13 7dd545d238b6: The default batch sorter already returns false without modifying its input.")]
    fn local_sort_document_order(&self, handles: &mut [NodeHandle]) -> bool {
        let _ = handles;
        false
    }

    /// Check that every handle resolves, failing with the first error [`Self::local_resolve`]
    /// reports. A forwarding source passes the whole batch through in one call.
    #[cfg(any(all(test, feature = "readwrite-dom"), feature = "xpath"))]
    fn local_validate_handles(&self, handles: &[NodeHandle]) -> Result<(), NodeAccessError> {
        handles
            .iter()
            .try_for_each(|&handle| self.local_resolve(handle).map(drop))
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]
    #![expect(
        clippy::assertions_on_result_states,
        reason = "panic probes only require checked access to reject foreign handles"
    )]

    use super::*;
    use crate::dom::{LegacyNavigator, LegacyNavigatorExt, Navigator, NodeSource};
    use crate::model::EventKind;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;
    use alloc::string::ToString;
    use core::iter;
    #[cfg(all(feature = "schematron", feature = "readonly-dom"))]
    use core::ptr;
    use {crate::dom::Document, crate::dom::NodeRef};

    #[cfg(all(feature = "schematron", feature = "readonly-dom"))]
    #[test]
    fn erased_navigators_preserve_native_backend_identity() {
        use crate::dom::node_read::NodeRead as _;
        use crate::dom::{NativeStore, ReadOnlyDocument};
        use crate::stream::adapters::StringEventReader;

        let mutable = Document::parse(StringEventReader::from_str("<r><item/></r>")).unwrap();
        let readonly =
            ReadOnlyDocument::parse(StringEventReader::from_str("<r><item/></r>")).unwrap();
        let sources: [&dyn Navigator; 2] = [&mutable, &readonly];
        for (index, source) in sources.into_iter().enumerate() {
            match source
                .storage_native_store()
                .expect("type erasure preserves the native backend")
            {
                NativeStore::Document(document) => {
                    assert_eq!(index, 0);
                    assert!(ptr::eq(document, &raw const mutable));
                }
                NativeStore::ReadOnly(document) => {
                    assert_eq!(index, 1);
                    assert!(ptr::eq(document, &raw const readonly));
                }
            }
        }
    }

    /// Forwards the required storage methods to `doc`, reporting `len` nodes, naming nodes
    /// through `names`, and borrowing the document's descendant index only when `indexed` is set.
    struct DefaultNavigator<'a> {
        doc: &'a Document,
        len: usize,
        names: &'a Interner,
        indexed: bool,
        kind_override: Option<(usize, NodeKind)>,
        missing_name: Option<usize>,
        unnamed_default_namespace: bool,
    }

    impl<'a> DefaultNavigator<'a> {
        fn new(doc: &'a Document) -> Self {
            Self {
                doc,
                len: doc.storage_len(),
                names: doc.interner(),
                indexed: false,
                kind_override: None,
                missing_name: None,
                unnamed_default_namespace: false,
            }
        }
    }

    #[test]
    fn default_namespace_walk_keeps_unprefixed_bindings_distinct_from_real_prefixes() {
        for explicit_xml in ["", " xmlns:xml='http://www.w3.org/XML/1998/namespace'"] {
            let xml = format!(
                "<r xmlns='urn:outer' xmlns:xyzzy='urn:prefixed'{explicit_xml}><c xmlns='urn:inner'/></r>"
            );
            let document =
                Document::parse(crate::stream::adapters::StringEventReader::from_str(&xml))
                    .unwrap();
            let nav = DefaultNavigator {
                unnamed_default_namespace: true,
                ..DefaultNavigator::new(&document)
            };
            let child = document
                .document_element()
                .unwrap()
                .as_node()
                .children()
                .next()
                .unwrap();
            let namespaces = nav.local_namespaces_in_scope(child.position());
            let bindings: Vec<_> = namespaces
                .into_iter()
                .map(|position| {
                    let (prefix, uri) = nav.local_namespace_binding(position).unwrap();
                    (
                        prefix.map(|prefix| nav.local_interner().resolve(prefix)),
                        nav.local_interner().resolve(uri),
                    )
                })
                .collect();
            assert_eq!(bindings.len(), 3, "{bindings:?}");
            assert!(bindings.contains(&(None, "urn:inner")));
            assert!(bindings.contains(&(Some("xyzzy"), "urn:prefixed")));
            assert!(bindings.contains(&(Some("xml"), "http://www.w3.org/XML/1998/namespace")));
        }
    }

    #[test]
    fn default_namespace_walk_accepts_the_document_container_position() {
        let document = Document::new().unwrap();
        let nav = DefaultNavigator::new(&document);
        let namespaces = nav.local_namespaces_in_scope(nav.local_root());
        assert_eq!(namespaces.len(), 1);
        let binding = document
            .resolve(document.storage_handle(namespaces[0]))
            .unwrap()
            .as_namespace()
            .unwrap();
        assert_eq!(binding.prefix(), Some("xml"));
        assert_eq!(binding.uri(), crate::XML_NS_URI);
    }

    #[test]
    fn an_empty_cdata_sibling_does_not_force_owned_direct_text() {
        let mut document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r>single run</r>",
        ))
        .unwrap();
        let root = document.document_element().unwrap().handle().as_node();
        let empty = document.create_cdata_handle("").unwrap();
        document.append_child(root, empty);
        let nav = DefaultNavigator::new(&document);
        assert!(matches!(
            nav.local_direct_text(root.index()),
            Cow::Borrowed("single run")
        ));
    }

    #[test]
    fn default_descendant_attribute_visits_do_not_restart_at_the_document_root() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><before a='1'/><chosen><inside a='1' b='2'/></chosen><after/></r>",
        ))
        .unwrap();
        let chosen = document
            .document_element()
            .unwrap()
            .as_node()
            .children()
            .nth(1)
            .unwrap();
        let expected = chosen.children().next().unwrap().handle();
        let nav = DefaultNavigator::new(&document);
        let mut visited = Vec::new();
        nav.local_for_each_descendant_with_attribute_count(
            chosen.position(),
            &mut |node, count| visited.push((node.get() as usize, count)),
        );
        assert_eq!(visited, [(expected.index(), 2)]);
    }

    #[test]
    fn indexed_descendant_debug_state_has_no_unused_linked_cursor() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a/><b/></r>",
        ))
        .unwrap();
        let descendants = document.document_element().unwrap().as_node().descendants();
        let state = format!("{descendants:?}");
        assert!(state.contains("NodeDescendants {"), "{state}");
        assert!(state.contains("next: None"), "{state}");
        assert!(state.contains("indexed_remaining: Some(2)"), "{state}");
    }

    #[test]
    fn default_attribute_lookup_skips_invalid_kinds_and_missing_names() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r ignored='skip' wanted='value'/>",
        ))
        .unwrap();
        let root = document.document_element().unwrap().as_node();
        let ignored = document.storage_first_attribute(root.position()).unwrap();
        let wanted = document.storage_next_attribute(ignored).unwrap();
        for missing_name in [false, true] {
            let source = DefaultNavigator {
                kind_override: (!missing_name).then_some((ignored, NodeKind::Text)),
                missing_name: missing_name.then_some(ignored),
                ..DefaultNavigator::new(&document)
            };
            assert_eq!(
                source.local_find_attribute(root.position(), None, "wanted"),
                Some(wanted),
            );
            assert_eq!(source.local_string_value(wanted), "value");
        }
    }

    #[test]
    fn default_id_search_explores_pending_branches_but_not_root_siblings() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><scope><a other='needle'><leaf/></a><b id='needle'/></scope>\
                 <outside id='outside-only'/></r>",
        ))
        .unwrap();
        let root = document.document_element().unwrap().as_node();
        let scope = root.first_child().unwrap();
        let first = scope.first_child().unwrap();
        let target = first.next_sibling().unwrap();
        let source = DefaultNavigator::new(&document);
        assert_eq!(
            search_by_id(&source, scope.position(), "needle"),
            Some(target.position()),
        );
        assert_eq!(
            search_by_id(&source, scope.position(), "outside-only"),
            None
        );
    }

    #[test]
    fn context_id_search_uses_the_appended_tree_instead_of_the_main_tree() {
        let mut document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<main><a id='same'/></main>",
        ))
        .unwrap();
        let other = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<other><child id='same'/></other>",
        ))
        .unwrap();
        let appended = document.append_document(&other).unwrap();
        let context = document
            .resolve_document(appended)
            .unwrap()
            .as_node()
            .descendants()
            .find(|node| node.local_name() == Some("child"))
            .unwrap()
            .handle();
        let main = document
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .handle();
        let source = DefaultNavigator::new(&document);
        assert_eq!(source.cursor_element_by_id("same"), Some(main));
        assert_eq!(
            source.cursor_element_by_id_in(context, "same"),
            Some(context)
        );
    }

    #[test]
    fn default_fast_paths_reject_foreign_handles_and_validate_singleton_sorts() {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let doc = Document::new().unwrap();
        let nav = DefaultNavigator::new(&doc);
        let foreign = Document::new().unwrap().root_handle().as_node();
        assert!(catch_unwind(AssertUnwindSafe(|| nav.doctype_info(foreign))).is_err());
        assert!(
            catch_unwind(AssertUnwindSafe(|| nav.cursor_namespace_axis_nodes(foreign))).is_err()
        );
        assert!(
            catch_unwind(AssertUnwindSafe(|| nav.cursor_descendant_elements_named(
                foreign,
                Atom::EMPTY,
                false
            )))
            .is_err()
        );
        assert!(catch_unwind(AssertUnwindSafe(|| nav.cursor_descendant_nodes(foreign))).is_err());
        assert!(
            catch_unwind(AssertUnwindSafe(|| nav.cursor_in_document_order([foreign]))).is_err()
        );
        assert_eq!(
            nav.cursor_in_document_order([nav.root_handle()]),
            [nav.root_handle()]
        );
        assert_eq!(nav.cursor_in_document_order([]), []);
    }

    #[test]
    fn indexed_descendants_reach_node_views_and_fall_back_after_mutation() {
        let mut doc = Document::parse(StringEventReader::from_str(
            "<r a='v' xmlns:p='urn:p'><selected><leaf/>text</selected><outside/></r>",
        ))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let selected = doc.cursor_first_child(root).unwrap();
        let expected = doc.cursor_descendants(selected).collect::<Vec<_>>();
        assert_eq!(
            doc.storage_descendant_nodes(selected.index())
                .unwrap()
                .map(|position| doc.storage_handle(position))
                .collect::<Vec<_>>(),
            expected
        );
        let node = doc.resolve(selected).unwrap();
        let mut indexed = node.descendants();
        assert_eq!(indexed.size_hint(), (2, Some(2)));
        assert_eq!(indexed.next().unwrap().handle(), expected[0]);
        assert_eq!(indexed.size_hint(), (1, Some(1)));
        assert_eq!(indexed.next().unwrap().handle(), expected[1]);
        assert_eq!(indexed.size_hint(), (0, Some(0)));
        assert_eq!(indexed.next(), None);
        assert_eq!(indexed.next(), None);
        assert_eq!(indexed.count(), 0);
        let nav = DefaultNavigator::new(&doc);
        assert_eq!(nav.cursor_descendants(selected).size_hint(), (0, None));
        assert_eq!(
            nav.cursor_descendants(selected).collect::<Vec<_>>(),
            expected
        );

        let appended = doc.create_element_handle("appended").unwrap();
        doc.append_child(selected, appended);
        assert!(doc.storage_descendant_nodes(selected.index()).is_none());
        let node = doc.resolve(selected).unwrap();
        let linked = node.descendants();
        assert_eq!(linked.size_hint(), (0, None));
        assert_eq!(
            linked.map(NodeRef::handle).collect::<Vec<_>>(),
            [expected[0], expected[1], appended]
        );
    }

    #[cfg(feature = "readonly-dom")]
    #[test]
    fn indexed_read_only_descendants_use_fresh_conversion_handles() {
        use crate::dom::ReadOnlyDocument;
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let source = Document::parse(StringEventReader::from_str(
            "<r a='v' xmlns:p='urn:p'><selected><p:leaf/>text</selected><outside/></r>",
        ))
        .unwrap();
        let compact = ReadOnlyDocument::from_document(&source).unwrap();
        let root = compact
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let selected = compact.cursor_first_child(root).unwrap();
        let node = compact.resolve(selected).unwrap();
        let descendants = node.descendants();
        assert_eq!(descendants.size_hint(), (2, Some(2)));
        let nodes = descendants.map(NodeRef::handle).collect::<Vec<_>>();
        assert_eq!(
            compact
                .storage_descendant_nodes(selected.index())
                .unwrap()
                .map(|position| compact.storage_handle(position))
                .collect::<Vec<_>>(),
            nodes
        );
        assert!(
            nodes
                .iter()
                .all(|&node| compact.contains_handle(node) && !source.contains_handle(node))
        );
        let attr = compact.cursor_first_attribute(root).unwrap();
        assert_eq!(
            compact
                .storage_descendant_nodes(attr.index())
                .unwrap()
                .len(),
            0
        );
        assert!(
            catch_unwind(AssertUnwindSafe(
                || compact.cursor_descendant_nodes(source.root_handle().as_node())
            ))
            .is_err()
        );
    }

    #[test]
    fn mutable_bulk_visits_match_linked_walks_before_and_after_edits() {
        fn linked(node: NodeRef<'_, Document>, output: &mut Vec<(NodeHandle, usize)>) {
            for child in node.children() {
                let count = child
                    .as_element()
                    .map_or(0, |element| element.attributes().count());
                output.push((child.handle(), count));
                linked(child, output);
            }
        }

        fn check(document: &Document) {
            let root = document.root().as_node();
            for node in iter::once(root).chain(root.descendants()) {
                let mut expected = Vec::new();
                linked(node, &mut expected);
                let mut actual = Vec::new();
                node.for_each_descendant_with_attribute_count(|child, count| {
                    actual.push((child.handle(), count));
                });
                assert_eq!(actual, expected, "subtree: {node:?}");
                for leaf in node.attribute_nodes().chain(node.namespace_nodes()) {
                    let mut visited = Vec::new();
                    leaf.for_each_descendant_with_attribute_count(|child, count| {
                        visited.push((child.handle(), count));
                    });
                    assert_eq!(visited, []);
                }
            }
        }

        let mut empty = Document::new().unwrap();
        empty.finalize_parse(false);
        check(&empty);

        let mut document = Document::parse(StringEventReader::from_str(
            "<?before data?><r a='1' b='2' xmlns:p='urn:p'>top\
         <a><b x='1'/><c>text<![CDATA[tail]]><!--note--><?inner x?></c></a>\
         <p:after p:k='v'><last/></p:after></r><?after end?>",
        ))
        .unwrap();
        check(&document);

        let root = document.document_element_handle().unwrap().as_node();
        let inserted = document.create_element_handle("inserted").unwrap();
        document.prepend_child(root, inserted);
        document.set_attribute(inserted, "new", "value").unwrap();
        check(&document);
        document.detach(inserted);
        check(&document);
    }

    #[cfg(feature = "readonly-dom")]
    #[test]
    fn read_only_bulk_visits_match_linked_walks_for_every_subtree() {
        use crate::dom::ReadOnlyDocument;

        fn linked(node: NodeRef<'_, ReadOnlyDocument>, output: &mut Vec<(NodeHandle, usize)>) {
            for child in node.children() {
                let count = child
                    .as_element()
                    .map_or(0, |element| element.attributes().count());
                output.push((child.handle(), count));
                linked(child, output);
            }
        }

        let xml = "<?before data?><r a='1' b='2' xmlns:p='urn:p'>top\
        <a><b x='1'/><c>text<![CDATA[tail]]><!--note--><?inner x?></c></a>\
        <p:after p:k='v'><last/></p:after></r><?after end?>";
        let source = Document::parse(StringEventReader::from_str(xml)).unwrap();
        for copied in [false, true] {
            let compact = if copied {
                ReadOnlyDocument::from_document(&source).unwrap()
            } else {
                ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap()
            };
            let root = compact.root().as_node();
            let mut descendants = Vec::new();
            linked(root, &mut descendants);
            let nodes = iter::once(root).chain(
                descendants
                    .iter()
                    .map(|&(handle, _)| compact.resolve(handle).unwrap()),
            );
            for node in nodes {
                let mut expected = Vec::new();
                linked(node, &mut expected);
                let mut actual = Vec::new();
                node.for_each_descendant_with_attribute_count(|child, count| {
                    actual.push((child.handle(), count));
                });
                assert_eq!(actual, expected, "subtree: {node:?}, copied: {copied}");
                let mut plain = Vec::new();
                node.for_each_descendant(|child| plain.push(child.handle()));
                assert_eq!(
                    plain,
                    expected
                        .iter()
                        .map(|&(handle, _)| handle)
                        .collect::<Vec<_>>()
                );
                for leaf in node.attribute_nodes().chain(node.namespace_nodes()) {
                    let mut visited = Vec::new();
                    leaf.for_each_descendant_with_attribute_count(|child, count| {
                        visited.push((child.handle(), count));
                    });
                    assert_eq!(visited, []);
                }
            }
        }
    }

    #[cfg(feature = "readonly-dom")]
    #[test]
    fn checked_name_stores_match_the_validating_accessors_over_the_corpus() {
        use crate::dom::ReadOnlyDocument;
        use crate::dom::node_name::validate_name;
        use exemel::stream::adapters::StringEventReader;

        fn check<S: Navigator>(store: &S, xml: &str) {
            assert!(store.storage_has_checked_names());
            let root = NodeRef::from_position(store, store.storage_root());
            for node in iter::once(root).chain(root.descendants()) {
                for node in iter::once(node).chain(node.attribute_nodes()) {
                    let named = validate_name(node).is_some();
                    let kind = node.kind();
                    assert_eq!(
                        node.as_element().is_some(),
                        kind == NodeKind::Element && named,
                        "{xml}"
                    );
                    assert_eq!(
                        node.as_attribute().is_some(),
                        kind == NodeKind::Attribute && named,
                        "{xml}"
                    );
                }
                if let Some(element) = node.as_element() {
                    let linked = node
                        .attribute_nodes()
                        .filter(|attribute| {
                            attribute.kind() == NodeKind::Attribute
                                && validate_name(*attribute).is_some()
                        })
                        .count();
                    let attributes = element.attributes();
                    assert_eq!(attributes.size_hint(), (linked, Some(linked)), "{xml}");
                    assert_eq!(attributes.fold(0, |count, _| count + 1), linked, "{xml}");
                    assert_eq!(element.attributes().count(), linked, "{xml}");
                    assert_eq!(element.attribute_count(), linked, "{xml}");
                }
            }
        }

        let mut documents: Vec<String> = exemel_test_corpus::general_documents()
            .unwrap()
            .into_iter()
            .map(|(_, xml)| xml)
            .collect();
        documents.extend(
            (0u32..192).map(|seed| exemel_test_corpus::generate::xml_document(&seed.to_le_bytes())),
        );
        let mut checked = 0;
        for xml in &documents {
            let Ok(mut document) = Document::parse(StringEventReader::from_str(xml)) else {
                continue;
            };
            check(&document, xml);
            check(&ReadOnlyDocument::from_document(&document).unwrap(), xml);
            if let Ok(read_only) = ReadOnlyDocument::parse(StringEventReader::from_str(xml)) {
                check(&read_only, xml);
            }
            let edit = document.document_element().map(|element| {
                let first = element.attributes().next();
                (
                    element.as_node().handle(),
                    first.map(|attribute| attribute.local_name().to_string()),
                )
            });
            if let Some((element, first)) = edit {
                document.set_attribute(element, "added", "value").unwrap();
                if let Some(local) = first {
                    document.remove_attribute(element, local);
                }
                check(&document, xml);
            }
            checked += 1;
        }
        assert!(checked > 100, "only {checked} corpus documents parsed");
    }

    impl crate::dom::NodeStorage for DefaultNavigator<'_> {
        fn local_len(&self) -> usize {
            self.len
        }
        fn local_resolve(&self, handle: NodeHandle) -> Result<usize, crate::dom::NodeAccessError> {
            self.doc.storage_resolve(handle)
        }
        fn local_handle(&self, position: usize) -> NodeHandle {
            self.doc.storage_handle(position)
        }
        fn local_root(&self) -> usize {
            self.doc.storage_root()
        }

        fn local_kind(&self, c: usize) -> NodeKind {
            if let Some((position, kind)) = self.kind_override
                && position == c
            {
                return kind;
            }
            self.doc.storage_kind(c)
        }

        fn local_parent(&self, c: usize) -> Option<usize> {
            self.doc.storage_parent(c)
        }

        fn local_first_child(&self, c: usize) -> Option<usize> {
            self.doc.storage_first_child(c)
        }

        fn local_next_sibling(&self, c: usize) -> Option<usize> {
            self.doc.storage_next_sibling(c)
        }

        fn local_prev_sibling(&self, c: usize) -> Option<usize> {
            self.doc.storage_prev_sibling(c)
        }

        fn local_first_attribute(&self, c: usize) -> Option<usize> {
            self.doc.storage_first_attribute(c)
        }

        fn local_next_attribute(&self, c: usize) -> Option<usize> {
            self.doc.storage_next_attribute(c)
        }

        fn local_first_namespace(&self, c: usize) -> Option<usize> {
            self.doc.storage_first_namespace(c)
        }

        fn local_next_namespace(&self, c: usize) -> Option<usize> {
            self.doc.storage_next_namespace(c)
        }

        #[cfg(all(test, feature = "readwrite-dom"))]
        fn local_same_node(&self, a: usize, b: usize) -> bool {
            self.doc.storage_same_node(a, b)
        }

        fn local_document_order(&self, a: usize, b: usize) -> Ordering {
            self.doc.storage_document_order(a, b)
        }

        fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
            if self.missing_name == Some(c) {
                return None;
            }
            self.doc.storage_expanded_name(c)
        }

        fn local_qname(&self, c: usize) -> Option<QName> {
            if self.missing_name == Some(c) {
                return None;
            }
            self.doc.storage_qname(c)
        }

        fn local_string_value(&self, c: usize) -> Cow<'_, str> {
            NodeSource::storage_string_value(self.doc, c)
        }

        fn local_interner(&self) -> &Interner {
            self.names
        }

        fn local_pi_target(&self, c: usize) -> Option<&str> {
            self.doc.storage_pi_target(c)
        }

        fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
            if self.unnamed_default_namespace
                && self
                    .doc
                    .storage_namespace_binding(c)
                    .is_some_and(|(prefix, _)| prefix.is_none())
            {
                return None;
            }
            self.doc.storage_namespace_node_name(c)
        }

        fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)> {
            self.doc.storage_namespace_binding(c)
        }

        fn local_descendant_nodes(&self, c: usize) -> Option<SourceNodes<'_>> {
            self.indexed
                .then(|| self.doc.storage_descendant_nodes(c))
                .flatten()
        }
    }

    #[test]
    fn names_outside_the_navigator_interner_fail_typed_views_and_deep_equality() {
        let doc =
            Document::parse(StringEventReader::from_str(r#"<p:r xmlns:p="urn:p"/>"#)).unwrap();
        let names = Interner::new();
        let nav = DefaultNavigator {
            names: &names,
            ..DefaultNavigator::new(&doc)
        };
        let root = doc.document_element_handle().unwrap().as_node();
        let prefixed = doc
            .cursor_namespaces(root)
            .find(|&namespace| doc.namespace_node_name(namespace) == Some("p"))
            .unwrap();
        assert!(doc.resolve(prefixed).unwrap().as_namespace().is_some());
        assert!(nav.resolve(prefixed).unwrap().as_namespace().is_none());
        assert_eq!(
            nav.resolve(root)
                .unwrap()
                .deep_equals(doc.resolve(root).unwrap()),
            Err(NodeAccessError::InvalidMetadata)
        );
        assert_eq!(
            nav.resolve(prefixed)
                .unwrap()
                .deep_equals(doc.resolve(prefixed).unwrap()),
            Err(NodeAccessError::InvalidMetadata)
        );
    }

    #[test]
    fn handles_past_the_reported_source_length_are_invalid() {
        let mut doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let detached = doc.create_element_handle("detached").unwrap();
        assert_eq!(detached.index(), doc.storage_len() - 1);
        let nav = DefaultNavigator {
            len: detached.index(),
            ..DefaultNavigator::new(&doc)
        };
        assert!(matches!(
            nav.resolve(detached),
            Err(NodeAccessError::InvalidHandle)
        ));
        let view = crate::dom::NamespaceAxisView::new(&nav).unwrap();
        assert!(matches!(
            view.resolve(detached),
            Err(NodeAccessError::InvalidHandle)
        ));
        let root = doc.document_element_handle().unwrap().as_node();
        assert_eq!(view.resolve(root).unwrap().handle(), root);
    }

    #[test]
    fn a_descendant_index_from_an_unchecked_source_yields_every_descendant() {
        let doc = Document::parse(StringEventReader::from_str("<r><a>text</a><b/></r>")).unwrap();
        let nav = DefaultNavigator {
            indexed: true,
            ..DefaultNavigator::new(&doc)
        };
        let root = doc.document_element_handle().unwrap().as_node();
        let expected = doc.cursor_descendants(root).collect::<Vec<_>>();
        let descendants = nav.resolve(root).unwrap().descendants();
        assert_eq!(descendants.size_hint(), (3, Some(3)));
        assert_eq!(
            descendants.map(NodeRef::handle).collect::<Vec<_>>(),
            expected
        );
        let folded = nav
            .resolve(root)
            .unwrap()
            .descendants()
            .fold(Vec::new(), |mut out, node| {
                out.push(node.handle());
                out
            });
        assert_eq!(folded, expected);
    }

    #[test]
    fn default_id_search_is_preorder_and_stays_within_context_tree() {
        let doc = Document::parse(StringEventReader::from_str("<root><outside id='target'/><scope><first other='x' id='target'/><second id='target'/></scope></root>"))
    .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let outside = doc.cursor_first_child(root).unwrap();
        let scope = doc.cursor_next_sibling(outside).unwrap();
        let first = doc.cursor_first_child(scope).unwrap();

        assert_eq!(
            search_by_id(&doc, root.index(), "target"),
            Some(outside.index())
        );
        assert_eq!(
            search_by_id(&doc, scope.index(), "target"),
            Some(first.index())
        );
        assert_eq!(
            search_by_id(&doc, first.index(), "target"),
            Some(first.index())
        );
        assert_eq!(search_by_id(&doc, scope.index(), "missing"), None);
        assert_eq!(search_by_id(&doc, outside.index(), "missing"), None);
    }

    #[test]
    fn custom_navigator_defaults_search_ids_in_the_context_tree() {
        let doc = Document::parse(StringEventReader::from_str(
        "<root><outside id='match'/><scope><first id='match'/><second id='match'/></scope></root>",
    ))
    .unwrap();
        let nav = DefaultNavigator::new(&doc);
        let root = nav.document_element_handle().unwrap();
        let outside = nav.cursor_first_child(root).unwrap();
        let scope = nav.cursor_next_sibling(outside).unwrap();
        let first = nav.cursor_first_child(scope).unwrap();
        assert_eq!(nav.cursor_element_by_id("match"), Some(outside));
        assert_eq!(nav.cursor_element_by_id_in(first, "match"), Some(outside));
        assert_eq!(
            search_by_id(&nav, scope.index(), "match"),
            Some(first.index())
        );
        assert_eq!(nav.cursor_element_by_id_in(first, "absent"), None);
        assert!(!nav.has_element_name_index());
        assert!(
            nav.cursor_descendant_elements_named(scope, nav.qname(first).unwrap().local, true)
                .is_none()
        );
        #[cfg(feature = "xpath")]
        assert!(
            nav.storage_descendant_elements_named(
                scope.index(),
                nav.qname(first).unwrap().local,
                true
            )
            .is_none()
        );
    }

    #[cfg(feature = "readonly-dom")]
    #[test]
    fn custom_navigator_cursor_iterators_describe_their_position() {
        use crate::dom::node_descendants::NodeDescendants;
        use alloc::format;

        let doc = Document::parse(StringEventReader::from_str(
            "<r xmlns:p='urn:p' a='1'><c/></r>",
        ))
        .unwrap();
        let nav = DefaultNavigator::new(&doc);
        let root = nav.document_element_handle().unwrap();
        let attribute = nav.cursor_first_attribute(root);
        let namespace = nav.cursor_first_namespace(root);
        let child = nav.cursor_first_child(root);
        assert!(attribute.is_some() && namespace.is_some() && child.is_some());
        assert_eq!(
            format!("{:?}", nav.cursor_attributes(root)),
            format!("Attributes {{ cur: {attribute:?}, .. }}")
        );
        assert_eq!(
            format!("{:?}", nav.cursor_children(root)),
            format!("Children {{ cur: {child:?}, .. }}")
        );
        assert_eq!(
            format!("{:?}", nav.cursor_namespaces(root)),
            format!("Namespaces {{ cur: {namespace:?}, .. }}")
        );
        // Compare with the stored iterator type, not the opaque return of `NodeRef::descendants`.
        assert_eq!(
            format!("{:?}", nav.cursor_descendants(root)),
            format!(
                "Descendants {{ nodes: {:?}, .. }}",
                NodeDescendants::new(NodeRef::new(&nav, root))
            )
        );
    }

    #[test]
    fn navigator_without_dtd_metadata_returns_diagnostic_instead_of_serializing_bad_doctype() {
        let doc = Document::parse(StringEventReader::from_str(
            "<?xml version='1.0'?><!DOCTYPE r><r/>",
        ))
        .unwrap();
        let nav = DefaultNavigator::new(&doc);
        let doctype = nav.cursor_first_child(nav.root_handle()).unwrap();
        assert_eq!(nav.kind(doctype), NodeKind::DocumentType);
        assert!(nav.declaration().is_none());
        assert!(nav.doctype_info(doctype).is_none());
        assert!(!nav.is_unparsed_entity("figure"));
        assert!(nav.unparsed_entity_uri("figure").is_none());
        let mut visited = 0;
        nav.for_each_unparsed_entity(&mut |_, _| visited += 1);
        nav.raw_for_each_declared_id_attribute(&mut |_| visited += 1);
        assert_eq!(visited, 0);

        let mut events = nav.root().as_document().unwrap().events();
        assert!(matches!(
            events.next().unwrap().unwrap().kind(),
            EventKind::StartDocument { declaration: None }
        ));
        let error = events.next().unwrap().unwrap_err();
        assert!(
            error
                .to_string()
                .contains("doctype node without doctype details")
        );
        assert!(matches!(
            events.next().unwrap().unwrap().kind(),
            EventKind::StartElement { .. }
        ));
    }
}
