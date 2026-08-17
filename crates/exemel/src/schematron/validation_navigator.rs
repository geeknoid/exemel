//! Lossless cursor-space composition for borrowed primary and owned auxiliary XML data.

use super::include::SharedNavigator;
use super::validate::{ValidationResult, ValidationSource, ValidationWorkspace};
use super::validation_document::ValidationDocument;
use crate::dom::{NodeHandle, NodeSource};
use crate::reader::secure_collections::Map as SecureMap;
use crate::xpath::MaterializationBudget;
use crate::{Atom, Declaration, ExpandedName, Interner, NodeKind, QName};
use alloc::borrow::Cow;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cmp::Ordering;

struct Tree<'a> {
    nav: ValidationDocument<'a>,
    /// Cursor of the tree's first node. Trees occupy contiguous cursor ranges in append order.
    base: usize,
    atoms: Vec<Atom>,
    /// Resolved URI recorded when an auxiliary document was loaded without its own base URI.
    base_uri: Option<String>,
}

impl Tree<'_> {
    // #[gamma::skip(fn_value.one, tag = "timeout", reason = "Aliasing every cursor to one traps traversal in repeated nodes.")]
    // #[gamma::skip(fn_value.zero, tag="timeout", reason="Dec10 b6a40cace882 aliases every cursor to the root and traps traversal.")]
    // #[gamma::skip(parameter.default_shadow, tag="timeout", reason="Dec10 be545f488a99 aliases every local cursor to the tree root.")]
    fn cursor(&self, node: usize) -> usize {
        self.base + node
    }
}

pub(super) struct ValidationNavigator<'a> {
    trees: Vec<Tree<'a>>,
    nodes: Vec<(u32, u32)>,
    scopes: BTreeMap<usize, Vec<usize>>,
    owned_roots: SecureMap<usize, NodeHandle>,
    names: Interner,
    tag: NodeHandle,
    root: NodeHandle,
    budget: MaterializationBudget,
}

fn owned_key(arc: &SharedNavigator) -> usize {
    // #[gamma::skip(expr.decrement, expr.increment, tag = "equivalent", reason = "Opaque identity key for self.owned_roots; shifting a non-null heap pointer address by +/-1 is a bijection that preserves all key equalities.")]
    Arc::as_ptr(arc).cast::<()>() as usize
}

fn resolve_cursor(
    same_source: bool,
    position: usize,
    len: usize,
) -> Result<usize, crate::dom::NodeAccessError> {
    if same_source && position < len {
        Ok(position)
    } else {
        Err(crate::dom::NodeAccessError::InvalidHandle)
    }
}

impl<'a> ValidationNavigator<'a> {
    pub(super) fn new(
        main: ValidationDocument<'a>,
        budget: &MaterializationBudget,
    ) -> ValidationResult<Self> {
        let tag = NodeHandle::fresh_owner().map_err(crate::Error::from)?;
        let mut result = Self {
            trees: Vec::new(),
            nodes: Vec::new(),
            scopes: BTreeMap::new(),
            owned_roots: SecureMap::default(),
            names: Interner::new(),
            tag,
            root: tag,
            budget: budget.clone(),
        };
        result.root = result.append(main, None)?;
        Ok(result)
    }

    fn append(
        &mut self,
        nav: ValidationDocument<'a>,
        base_uri: Option<String>,
    ) -> ValidationResult<NodeHandle> {
        let owned = if let ValidationDocument::Owned(arc) = &nav {
            let key = owned_key(arc);
            if let Some(&existing) = self.owned_roots.get(&key) {
                return Ok(existing);
            }
            Some(key)
        } else {
            None
        };
        let tree = self.trees.len();
        self.budget
            .charge(nav.interner().len().saturating_mul(size_of::<Atom>()))?;
        // Trees can have different source interners; an earlier tree's prefix is not a valid default.
        let base = self.nodes.len();
        let len = nav.storage_len();
        check_cursor_range(base, len)?;
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "self.trees grows by 1 per append; every XML source has len >= 1 so tree <= base and check_cursor_range already enforces base + len <= u32::MAX, and u32::MAX Tree entries exceeds addressable memory.")]
        let tree_index = check_tree_index(tree)?;
        let atoms = self.names.merge_atoms(nav.interner())?;
        self.budget.charge(
            len.saturating_mul(size_of::<(u32, u32)>())
                .saturating_add(size_of::<Tree<'a>>())
                .saturating_add(base_uri.as_ref().map_or(0, String::len)),
        )?;
        let mut new_scopes = Vec::new();
        for node in 0..len {
            if let Some(axis) = nav.storage_namespace_axis_nodes(node) {
                let positions: Vec<usize> = axis.map(|n| base + n).collect();
                self.budget.charge(
                    size_of::<(usize, Vec<usize>)>()
                        .saturating_add(positions.len().saturating_mul(size_of::<usize>())),
                )?;
                new_scopes.push((base + node, positions));
            }
        }
        let root = self.tag.with_index(
            u32::try_from(base + nav.storage_root()).expect("validation source capacity"),
        );
        self.scopes.extend(new_scopes);
        self.nodes.reserve_exact(len);
        self.nodes.extend(
            (0..u32::try_from(len).expect("validated source capacity"))
                .map(|node| (tree_index, node)),
        );
        self.trees.push(Tree {
            nav,
            base,
            atoms,
            base_uri,
        });
        if let Some(key) = owned {
            self.owned_roots.insert(key, root);
        }
        Ok(root)
    }

    // #[gamma::skip(parameter.default_shadow, tag="timeout", reason="Dec10 174f4cf83db4 repeatedly resolves the root instead of the current cursor.")]
    fn node(&self, cursor: usize) -> (&Tree<'a>, usize) {
        let (tree, node) = self.nodes[cursor];
        (&self.trees[tree as usize], node as usize)
    }
}

/// Checks that the cursors `base..base + len` stay addressable by a `u32` node index.
fn check_cursor_range(base: usize, len: usize) -> crate::Result<()> {
    base.checked_add(len)
        .filter(|&end| u32::try_from(end).is_ok())
        .map(drop)
        .ok_or_else(|| crate::Error::capacity_exceeded(crate::Position::START))
}

/// Checks that a tree position stays addressable by a `u32` tree index.
fn check_tree_index(tree: usize) -> crate::Result<u32> {
    u32::try_from(tree).map_err(|_overflow| crate::Error::capacity_exceeded(crate::Position::START))
}

impl ValidationWorkspace for ValidationNavigator<'_> {
    type Nav = Self;

    fn nav(&self) -> &Self {
        self
    }

    fn append_document(&mut self, doc: &ValidationSource) -> ValidationResult<NodeHandle> {
        let (document, base_uri) = match doc {
            ValidationSource::Shared(document) => (Arc::clone(document), None),
            ValidationSource::Navigator { document, base_uri } => {
                (Arc::clone(document), base_uri.clone())
            }
        };
        self.append(ValidationDocument::Owned(document), base_uri)
    }

    fn tree_base_uri(&self, handle: NodeHandle) -> Option<&str> {
        let cursor = resolve_cursor(
            handle.same_provenance(self.tag),
            handle.index(),
            self.nodes.len(),
        )
        .ok()?;
        let (tree, _) = self.node(cursor);
        tree.nav.base_uri().or(tree.base_uri.as_deref())
    }
}

impl crate::dom::NodeStorage for ValidationNavigator<'_> {
    fn local_len(&self) -> usize {
        self.nodes.len()
    }
    fn local_resolve(&self, handle: NodeHandle) -> Result<usize, crate::dom::NodeAccessError> {
        resolve_cursor(
            handle.same_provenance(self.tag),
            handle.index(),
            self.nodes.len(),
        )
    }
    fn local_handle(&self, position: usize) -> NodeHandle {
        assert!(
            position < self.nodes.len(),
            "validation position outside source"
        );
        self.tag
            .with_index(u32::try_from(position).expect("validation source capacity"))
    }

    fn local_root(&self) -> usize {
        self.root.index()
    }

    fn local_entity_origin(&self, c: usize) -> Option<&str> {
        let (tree, node) = self.node(c);
        tree.nav.storage_entity_origin(node)
    }

    fn local_base_uri(&self) -> Option<&str> {
        self.trees[0].nav.base_uri()
    }
    fn local_declaration(&self) -> Option<&Declaration> {
        self.trees[0].nav.declaration()
    }
    fn local_doctype_info(&self, c: usize) -> Option<(&str, Option<&str>, Option<&str>)> {
        let (tree, node) = self.node(c);
        tree.nav.storage_doctype_info(node)
    }
    fn local_is_unparsed_entity(&self, name: &str) -> bool {
        self.trees[0].nav.is_unparsed_entity(name)
    }
    fn local_unparsed_entity_uri(&self, name: &str) -> Option<&str> {
        self.trees[0].nav.unparsed_entity_uri(name)
    }
    fn local_for_each_unparsed_entity(&self, visit: &mut dyn FnMut(&str, &str)) {
        self.trees[0].nav.for_each_unparsed_entity(visit);
    }
    fn local_for_each_declared_id_attribute(&self, visit: &mut dyn FnMut(ExpandedName)) {
        let tree = &self.trees[0];
        tree.nav.raw_for_each_declared_id_attribute(&mut |name| {
            visit(ExpandedName::new(
                name.namespace.map(|atom| tree.atoms[atom.index() as usize]),
                tree.atoms[name.local.index() as usize],
            ));
        });
    }
    fn local_for_each_scoped_id_attribute(&self, visit: &mut dyn FnMut(Atom, Atom)) {
        let tree = &self.trees[0];
        tree.nav
            .storage_for_each_scoped_id_attribute(&mut |element, attribute| {
                visit(
                    tree.atoms[element.index() as usize],
                    tree.atoms[attribute.index() as usize],
                );
            });
    }

    fn local_kind(&self, c: usize) -> NodeKind {
        let (tree, node) = self.node(c);
        tree.nav.storage_kind(node)
    }
    fn local_parent(&self, c: usize) -> Option<usize> {
        let (tree, node) = self.node(c);
        tree.nav.storage_parent(node).map(|node| tree.cursor(node))
    }
    // #[gamma::skip(parameter.default_shadow, tag = "outofmem", reason = "Starting every child walk at cursor zero repeats traversal without bound.")]
    fn local_first_child(&self, c: usize) -> Option<usize> {
        let (tree, node) = self.node(c);
        tree.nav
            .storage_first_child(node)
            .map(|node| tree.cursor(node))
    }
    fn local_next_sibling(&self, c: usize) -> Option<usize> {
        let (tree, node) = self.node(c);
        tree.nav
            .storage_next_sibling(node)
            .map(|node| tree.cursor(node))
    }
    fn local_prev_sibling(&self, c: usize) -> Option<usize> {
        let (tree, node) = self.node(c);
        tree.nav
            .storage_prev_sibling(node)
            .map(|node| tree.cursor(node))
    }
    fn local_first_attribute(&self, c: usize) -> Option<usize> {
        let (tree, node) = self.node(c);
        tree.nav
            .storage_first_attribute(node)
            .map(|node| tree.cursor(node))
    }
    fn local_next_attribute(&self, c: usize) -> Option<usize> {
        let (tree, node) = self.node(c);
        tree.nav
            .storage_next_attribute(node)
            .map(|node| tree.cursor(node))
    }
    fn local_first_namespace(&self, c: usize) -> Option<usize> {
        let (tree, node) = self.node(c);
        tree.nav
            .storage_first_namespace(node)
            .map(|node| tree.cursor(node))
    }
    fn local_next_namespace(&self, c: usize) -> Option<usize> {
        let (tree, node) = self.node(c);
        tree.nav
            .storage_next_namespace(node)
            .map(|node| tree.cursor(node))
    }
    fn local_namespace_axis_nodes(&self, c: usize) -> Option<crate::dom::SourceNodes<'_>> {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "This discarded lookup only validates an already-admitted internal position. Public namespace references resolve their handle first; internal callers provide positions from this navigator's admitted extent or links, so the subsequent scopes lookup has identical behavior.")]
        self.node(c);
        self.scopes
            .get(&c)
            .map(|nodes| crate::dom::SourceNodes::from_positions(nodes))
    }
    fn local_implicit_xml_namespace_node_of(&self, n: usize) -> Option<usize> {
        let (tree, _) = self.node(n);
        tree.nav
            .storage_implicit_xml_namespace_node()
            .map(|node| tree.cursor(node))
    }
    #[cfg(all(test, feature = "readwrite-dom"))]
    fn local_same_node(&self, a: usize, b: usize) -> bool {
        self.node(a);
        self.node(b);
        let (at, an) = self.nodes[a];
        let (bt, bn) = self.nodes[b];
        at == bt
            && self.trees[at as usize]
                .nav
                .storage_same_node(an as usize, bn as usize)
    }
    fn local_document_order(&self, a: usize, b: usize) -> Ordering {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "The same nodes[a] access is repeated unconditionally before comparison, with no intervening state change.")]
        self.node(a);
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "The unconditional nodes[b] indexing immediately below repeats exactly this position bounds check and the immutable tree mapping cannot change between them.")]
        self.node(b);
        let (at, an) = self.nodes[a];
        let (bt, bn) = self.nodes[b];
        at.cmp(&bt).then_with(|| {
            self.trees[at as usize]
                .nav
                .storage_document_order(an as usize, bn as usize)
        })
    }
    fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
        let (tree, node) = self.node(c);
        tree.nav.storage_expanded_name(node).map(|name| {
            ExpandedName::new(
                name.namespace.map(|atom| tree.atoms[atom.index() as usize]),
                tree.atoms[name.local.index() as usize],
            )
        })
    }
    fn local_qname(&self, c: usize) -> Option<QName> {
        let (tree, node) = self.node(c);
        tree.nav.storage_qname(node).map(|name| QName {
            prefix: name.prefix.map(|atom| tree.atoms[atom.index() as usize]),
            local: tree.atoms[name.local.index() as usize],
        })
    }
    fn local_string_value(&self, c: usize) -> Cow<'_, str> {
        let (tree, node) = self.node(c);
        tree.nav.storage_string_value(node)
    }
    fn local_interner(&self) -> &Interner {
        &self.names
    }
    fn local_pi_target(&self, c: usize) -> Option<&str> {
        let (tree, node) = self.node(c);
        tree.nav.storage_pi_target(node)
    }
    fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
        let (tree, node) = self.node(c);
        tree.nav.storage_namespace_node_name(node)
    }
    fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)> {
        let (tree, node) = self.node(c);
        tree.nav
            .storage_namespace_binding(node)
            .map(|(prefix, uri)| {
                (
                    prefix.map(|atom| tree.atoms[atom.index() as usize]),
                    tree.atoms[uri.index() as usize],
                )
            })
    }
    fn local_element_by_id(&self, id: &str) -> Option<usize> {
        let tree = &self.trees[0];
        tree.nav
            .storage_element_by_id(id)
            .map(|node| tree.cursor(node))
    }
    fn local_element_by_id_in(&self, context: usize, id: &str) -> Option<usize> {
        let (tree, node) = self.node(context);
        tree.nav
            .storage_element_by_id_in(node, id)
            .map(|node| tree.cursor(node))
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    #![cfg_attr(
        feature = "xinclude",
        expect(clippy::panic, reason = "test assertions")
    )]

    use super::*;
    use crate::dom::LegacyNavigator;
    use crate::dom::{Document, ElementRef, Navigator, NodeRef, NodeStorage};
    use crate::stream::adapters::StringEventReader;
    use alloc::format;
    use alloc::string::ToString as _;

    #[test]
    fn cursor_admission_checks_exclusive_extent_and_source_before_indexing() {
        assert_eq!(resolve_cursor(true, 0, 3), Ok(0));
        assert_eq!(resolve_cursor(true, 2, 3), Ok(2));
        for (same, position, len) in [(true, 3, 3), (true, 4, 3), (false, 0, 3), (true, 0, 0)] {
            assert_eq!(
                resolve_cursor(same, position, len),
                Err(crate::dom::NodeAccessError::InvalidHandle)
            );
        }
    }

    #[test]
    fn composed_metadata_uses_the_main_document_origin_and_entity_table() {
        let reader = crate::stream::adapters::StringEventReader::from_str(
            "<!DOCTYPE r [<!NOTATION png SYSTEM 'image/png'><!ENTITY image SYSTEM 'asset.png' NDATA png>]><r/>",
        ).with_base_uri("https://main.test/source.xml");
        let main = Document::parse(reader).expect("main metadata");
        let auxiliary = Document::parse(
            crate::stream::adapters::StringEventReader::from_str("<extra/>")
                .with_base_uri("https://other.test/source.xml"),
        )
        .expect("auxiliary");
        let mut navigator = ValidationNavigator::new(
            ValidationDocument::Borrowed(&main),
            &MaterializationBudget::default(),
        )
        .expect("main");
        navigator
            .append(ValidationDocument::Borrowed(&auxiliary), None)
            .expect("auxiliary");
        assert_eq!(navigator.base_uri(), Some("https://main.test/source.xml"));
        assert!(navigator.is_unparsed_entity("image"));
        assert!(!navigator.is_unparsed_entity("missing"));
        assert_eq!(
            navigator.unparsed_entity_uri("image"),
            Some("https://main.test/asset.png")
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn composing_a_source_returns_real_identity_exhaustion_without_panicking() {
        let source = Document::new().expect("source");
        crate::dom::DocTag::with_identity_exhausted(|| {
            let error = ValidationNavigator::new(
                ValidationDocument::Borrowed(&source),
                &MaterializationBudget::default(),
            )
            .err()
            .expect("identity exhausted");
            assert_eq!(
                error.into_error().context(),
                Some("document identity capacity exceeded")
            );
        });
    }

    struct VirtualSource {
        tag: NodeHandle,
        names: Interner,
        len: usize,
        element_at_zero: bool,
    }

    impl VirtualSource {
        fn new(len: usize, element_at_zero: bool) -> Self {
            let mut names = Interner::new();
            names.intern("r");
            names.intern(crate::XML_NS_URI);
            Self {
                tag: NodeHandle::fresh_owner().expect("virtual source identity"),
                names,
                len,
                element_at_zero,
            }
        }
    }

    macro_rules! empty_virtual_links {
        ($($method:ident),+) => { $(fn $method(&self, c: usize) -> Option<usize> { assert!(c < self.len); None })+ };
    }

    impl NodeStorage for VirtualSource {
        fn local_len(&self) -> usize {
            self.len
        }
        fn local_resolve(&self, handle: NodeHandle) -> Result<usize, crate::dom::NodeAccessError> {
            if handle.same_provenance(self.tag) && handle.index() < self.len {
                Ok(handle.index())
            } else {
                Err(crate::dom::NodeAccessError::InvalidHandle)
            }
        }
        fn local_handle(&self, position: usize) -> NodeHandle {
            assert!(position < self.len);
            self.tag
                .with_index(u32::try_from(position).expect("virtual source position"))
        }
        fn local_root(&self) -> usize {
            usize::from(self.element_at_zero)
        }
        fn local_kind(&self, c: usize) -> NodeKind {
            assert!(c < self.len);
            match (self.element_at_zero, c) {
                (true, 0) => NodeKind::Element,
                (true, 2) => NodeKind::Namespace,
                _ => NodeKind::Document,
            }
        }
        fn local_parent(&self, c: usize) -> Option<usize> {
            assert!(c < self.len);
            match (self.element_at_zero, c) {
                (true, 0) => Some(1),
                (true, 2) => Some(0),
                _ => None,
            }
        }
        fn local_first_child(&self, c: usize) -> Option<usize> {
            assert!(c < self.len);
            (self.element_at_zero && c == 1).then_some(0)
        }
        fn local_first_namespace(&self, c: usize) -> Option<usize> {
            assert!(c < self.len);
            (self.element_at_zero && c == 0).then_some(2)
        }
        empty_virtual_links! { local_next_sibling, local_prev_sibling, local_first_attribute, local_next_attribute, local_next_namespace }
        fn local_same_node(&self, a: usize, b: usize) -> bool {
            assert!(a < self.len && b < self.len);
            a == b
        }
        fn local_document_order(&self, a: usize, b: usize) -> Ordering {
            assert!(a < self.len && b < self.len);
            let rank = |c| {
                if self.element_at_zero {
                    match c {
                        1 => 0,
                        0 => 1,
                        _ => c,
                    }
                } else {
                    c
                }
            };
            rank(a).cmp(&rank(b))
        }
        fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
            (self.local_kind(c) == NodeKind::Element)
                .then(|| ExpandedName::no_namespace(self.names.get("r").expect("root name")))
        }
        fn local_qname(&self, c: usize) -> Option<QName> {
            self.local_expanded_name(c)
                .map(|name| QName::local(name.local))
        }
        fn local_string_value(&self, c: usize) -> Cow<'_, str> {
            Cow::Borrowed(if self.local_kind(c) == NodeKind::Namespace {
                crate::XML_NS_URI
            } else {
                ""
            })
        }
        fn local_interner(&self) -> &Interner {
            &self.names
        }
        fn local_pi_target(&self, c: usize) -> Option<&str> {
            assert!(c < self.len);
            None
        }
        fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
            (self.local_kind(c) == NodeKind::Namespace).then_some("xml")
        }
        fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)> {
            (self.local_kind(c) == NodeKind::Namespace).then(|| {
                (
                    Some(Atom::XML),
                    self.names.get(crate::XML_NS_URI).expect("xml URI"),
                )
            })
        }
        fn local_namespace_axis_nodes(&self, c: usize) -> Option<crate::dom::SourceNodes<'_>> {
            (self.local_kind(c) == NodeKind::Element)
                .then(|| crate::dom::SourceNodes::from_positions(&[2]))
        }
    }

    #[test]
    fn virtual_source_extents_are_rejected_before_iteration_and_exact_cursor_ranges_reach_name_admission()
     {
        let primary = Document::new().expect("primary");
        let mut navigator = ValidationNavigator::new(
            ValidationDocument::Borrowed(&primary),
            &MaterializationBudget::default(),
        )
        .expect("navigator");
        let too_wide = VirtualSource::new(u32::MAX as usize, false);
        let error = navigator
            .append(ValidationDocument::Borrowed(&too_wide), None)
            .expect_err("overflow fails before iterating virtual nodes");
        assert_eq!(
            error.into_error().category(),
            crate::ErrorCategory::ResourceLimit
        );
        let mut exact = VirtualSource::new(u32::MAX as usize - navigator.nodes.len(), false);
        exact.names.intern("not-yet-admitted");
        navigator
            .names
            .set_capacity_limits(navigator.names.len(), navigator.names.stored_bytes());
        let expected = navigator
            .names
            .merge_atoms(&exact.names)
            .expect_err("name admission barrier");
        let error = navigator
            .append(ValidationDocument::Borrowed(&exact), None)
            .expect_err("exact cursor range reaches name admission");
        assert_eq!(error.into_error().to_string(), expected.to_string());
        drop(navigator);
    }

    #[test]
    fn composed_navigators_preserve_nonzero_roots_cached_zero_slot_axes_and_compact_cursor_storage()
    {
        let source = VirtualSource::new(3, true);
        let mut navigator = ValidationNavigator::new(
            ValidationDocument::Borrowed(&source),
            &MaterializationBudget::default(),
        )
        .expect("zero-slot element source");
        assert_eq!(navigator.nodes.capacity(), navigator.nodes.len());
        assert_eq!(navigator.local_root(), 1);
        assert_eq!(navigator.local_implicit_xml_namespace_node_of(0), None);
        let nested = ValidationNavigator::new(
            ValidationDocument::Borrowed(&navigator),
            &MaterializationBudget::default(),
        )
        .expect("a composed navigator remains a valid source");
        assert_eq!(nested.local_kind(nested.local_root()), NodeKind::Document);
        drop(nested);
        assert_eq!(
            navigator
                .local_namespace_axis_nodes(0)
                .expect("cached zero-slot namespace axis")
                .collect::<Vec<_>>(),
            [2]
        );
        let primary = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<primary a='1' b='2' xml:id='same'><first/><second/></primary>",
        ))
        .expect("primary");
        let mut secondary = Document::new().expect("secondary arena");
        let selected = secondary
            .append_document(&primary)
            .expect("secondary tree")
            .as_node();
        secondary.root = selected;
        secondary
            .materialize_namespace_nodes()
            .expect("materialized namespaces");
        let mut base = navigator.nodes.len();
        for nav in [&primary, &secondary] {
            let root = navigator
                .append(ValidationDocument::Borrowed(nav), None)
                .expect("append source");
            assert_eq!(root.index(), base + nav.storage_root());
            assert_eq!(navigator.nodes.capacity(), navigator.nodes.len());
            for position in 0..nav.storage_len() {
                assert_eq!(
                    navigator.local_next_attribute(base + position),
                    nav.storage_next_attribute(position).map(|node| base + node)
                );
                assert_eq!(
                    navigator
                        .local_namespace_axis_nodes(base + position)
                        .map(Iterator::collect::<Vec<_>>),
                    nav.storage_namespace_axis_nodes(position)
                        .map(|nodes| nodes.map(|node| base + node).collect::<Vec<_>>())
                );
                assert_eq!(
                    navigator.local_element_by_id_in(base + position, "same"),
                    nav.storage_element_by_id_in(position, "same")
                        .map(|node| base + node)
                );
            }
            base += nav.storage_len();
        }
        for (a, b) in [
            (0, navigator.nodes.len() - 1),
            (navigator.nodes.len() - 1, 0),
        ] {
            assert_eq!(navigator.local_document_order(a, b), a.cmp(&b));
        }
        drop(navigator);
    }

    #[test]
    fn document_metadata_and_scoped_ids_survive_composition() {
        let source = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            r#"<?xml version="1.0" standalone="yes"?>
                <!DOCTYPE r [
                    <!NOTATION png SYSTEM "image/png">
                    <!ENTITY logo SYSTEM "logo.png" NDATA png>
                    <!ATTLIST r p:key ID #IMPLIED>
                ]>
                <r xmlns:p="urn:id" p:key="source-id"/>"#,
        ))
        .expect("metadata-bearing source");
        let nav = ValidationNavigator::new(
            ValidationDocument::Borrowed(&source),
            &MaterializationBudget::default(),
        )
        .expect("validation navigator");
        assert_eq!(
            nav.local_declaration().and_then(|decl| decl.standalone),
            Some(true)
        );
        assert!(nav.local_is_unparsed_entity("logo"));
        assert_eq!(nav.local_unparsed_entity_uri("logo"), Some("logo.png"));
        let mut entities = Vec::new();
        nav.local_for_each_unparsed_entity(&mut |name, uri| {
            entities.push(format!("{name}={uri}"));
        });
        assert_eq!(entities, ["logo=logo.png"]);
        let mut scoped_ids = Vec::new();
        nav.local_for_each_scoped_id_attribute(&mut |element, attribute| {
            scoped_ids.push((
                nav.interner().resolve(element),
                nav.interner().resolve(attribute),
            ));
        });
        assert_eq!(scoped_ids, [("r", "p:key")]);
        assert_eq!(
            nav.local_element_by_id("source-id"),
            nav.local_document_element()
        );
        assert!(nav.local_element_by_id("absent").is_none());
        let copy = Document::from_document(&nav).expect("native copy");
        assert!(copy.is_unparsed_entity("logo"));
        assert_eq!(copy.unparsed_entity_uri("logo"), Some("logo.png"));
        assert_eq!(
            copy.element_by_id("source-id").map(ElementRef::local_name),
            Some("r")
        );
        assert_eq!(
            copy.to_xml_string().expect("copied XML"),
            source.to_xml_string().expect("source XML")
        );
    }

    #[test]
    fn auxiliary_sibling_and_namespace_handles_use_the_composed_owner() {
        let primary = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<primary xmlns:p='urn:primary'><first/><second/></primary>",
        ))
        .expect("primary source");
        let auxiliary = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<auxiliary xmlns:p='urn:auxiliary'><first/><second/></auxiliary>",
        ))
        .expect("auxiliary source");
        let mut nav = ValidationNavigator::new(
            ValidationDocument::Borrowed(&primary),
            &MaterializationBudget::default(),
        )
        .expect("validation navigator");
        let auxiliary_root = nav
            .append(ValidationDocument::Borrowed(&auxiliary), None)
            .expect("append auxiliary");
        for (root, uri) in [
            (nav.root(), "urn:primary"),
            (
                nav.resolve(auxiliary_root).expect("auxiliary root"),
                "urn:auxiliary",
            ),
        ] {
            let element = root.child_elements().next().expect("document element");
            let second = element.as_node().children().last().expect("second child");
            assert_eq!(
                second.prev_sibling().and_then(NodeRef::local_name),
                Some("first")
            );
            let namespace = element
                .as_node()
                .namespace_nodes()
                .find(|node| node.namespace_node_name() == Some("p"))
                .expect("declared namespace");
            assert_eq!(namespace.namespace_binding(), Some((Some("p"), uri)));
        }
        assert_eq!(
            nav.resolve(primary.root_handle().as_node())
                .expect_err("foreign document handle"),
            crate::dom::NodeAccessError::InvalidHandle
        );
        let outside = nav
            .tag
            .with_index(u32::try_from(nav.nodes.len()).expect("small fixture"));
        assert_eq!(
            nav.resolve(outside).expect_err("out-of-range handle"),
            crate::dom::NodeAccessError::InvalidHandle
        );
        assert_eq!(nav.tree_base_uri(outside), None);
        assert_eq!(nav.tree_base_uri(primary.root_handle().as_node()), None);
    }

    #[test]
    fn appending_namespace_axis_scopes_propagates_materialization_budget_errors() {
        let source = VirtualSource::new(3, true);
        let mut succeeded = false;
        for allowance in 0..1024 {
            let budget = MaterializationBudget::new(allowance);
            match ValidationNavigator::new(ValidationDocument::Borrowed(&source), &budget) {
                Ok(navigator) => {
                    assert_eq!(
                        navigator
                            .local_namespace_axis_nodes(0)
                            .expect("cached axis")
                            .collect::<Vec<_>>(),
                        [2]
                    );
                    succeeded = true;
                    break;
                }
                Err(error) => {
                    assert_eq!(
                        error.into_error().category(),
                        crate::ErrorCategory::ResourceLimit
                    );
                }
            }
        }
        assert!(succeeded, "virtual source must fit within 1024 bytes");
    }

    #[test]
    fn entity_origins_follow_primary_and_remapped_auxiliary_positions() {
        use crate::dom::{DocumentLoadOptions, LoadRequest};
        use crate::schema_loading::node_base_uri;
        use crate::stream::adapters::StringEventReader;
        use alloc::format;

        fn source(uri: &str) -> Document {
            let xml = format!(
                r#"<!DOCTYPE r [<!ENTITY part SYSTEM "{uri}">]>
                <r xml:base="https://principal.test/wrong/">&part;<outside/></r>"#
            );
            Document::parse_with_options(
                StringEventReader::from_str(&xml),
                &DocumentLoadOptions::default(),
                Some(&mut |request| match request {
                    LoadRequest::Resource(request) => {
                        assert_eq!(request.system_id(), uri);
                        request.provide("<part xml:base='sub/'/>");
                        Ok(())
                    }
                    #[cfg(feature = "xinclude")]
                    LoadRequest::Include(_) => panic!("unexpected load request"),
                }),
            )
            .expect("entity-bearing document")
        }

        let primary = source("https://entity.test/primary/part.ent");
        let auxiliary = source("https://entity.test/auxiliary/part.ent");
        let mut nav = ValidationNavigator::new(
            ValidationDocument::Borrowed(&primary),
            &MaterializationBudget::default(),
        )
        .expect("validation view");
        let auxiliary_root = nav
            .append(ValidationDocument::Borrowed(&auxiliary), None)
            .expect("append auxiliary");
        for (root, expected) in [
            (nav.root(), "https://entity.test/primary/sub/"),
            (
                nav.resolve(auxiliary_root).expect("auxiliary root"),
                "https://entity.test/auxiliary/sub/",
            ),
        ] {
            let part = root
                .descendants()
                .find(|node| node.local_name() == Some("part"))
                .expect("entity element");
            assert_eq!(node_base_uri(part, None).as_deref(), Some(expected));
            let outside = root
                .descendants()
                .find(|node| node.local_name() == Some("outside"))
                .expect("principal-origin sibling");
            assert_eq!(
                node_base_uri(outside, None).as_deref(),
                Some("https://principal.test/wrong/")
            );
        }
        let copy = Document::from_document(&nav).expect("native copy");
        let part = copy
            .root()
            .as_node()
            .descendants()
            .find(|node| node.local_name() == Some("part"))
            .expect("copied entity element");
        assert_eq!(
            node_base_uri(part, None).as_deref(),
            Some("https://entity.test/primary/sub/")
        );
    }

    #[test]
    fn declared_id_metadata_uses_the_validation_interner() {
        let mut source = Document::parse(StringEventReader::from_str(
            "<r xmlns:p='urn:id' p:key='source-id'/>",
        ))
        .expect("source");
        source
            .declare_id_attribute(Some("urn:id"), "key")
            .expect("valid ID attribute name");
        let budget = MaterializationBudget::new(1_000_000);
        let nav = ValidationNavigator::new(ValidationDocument::Borrowed(&source), &budget)
            .expect("navigator");
        let mut names = Vec::new();
        nav.raw_for_each_declared_id_attribute(&mut |name| {
            names.push((
                name.namespace.map(|atom| nav.interner().resolve(atom)),
                nav.interner().resolve(name.local),
            ));
        });
        assert_eq!(names, [(Some("urn:id"), "key")]);
        #[cfg(feature = "readonly-dom")]
        {
            let copy = crate::dom::ReadOnlyDocument::from_document(&nav).expect("copy");
            assert_eq!(
                copy.element_by_id("source-id")
                    .map(|element| element.as_node().handle()),
                copy.document_element_handle()
                    .map(crate::dom::ElementHandle::as_node)
            );
        }
    }

    #[test]
    fn translation_tables_share_the_operation_budget_and_preflight_growth() {
        let primary = Document::parse(StringEventReader::from_str("<primary/>")).expect("primary");
        let auxiliary = Document::parse(StringEventReader::from_str(
            "<aux xmlns:p='urn:aux'><p:item/></aux>",
        ))
        .expect("auxiliary");
        let append_bytes = |doc: &Document| {
            let scopes: usize = (0..doc.storage_len())
                .filter_map(|n| doc.storage_namespace_axis_nodes(n))
                .map(|axis| size_of::<(usize, Vec<usize>)>() + axis.count() * size_of::<usize>())
                .sum();
            doc.interner().len() * size_of::<Atom>()
                + doc.storage_len() * size_of::<(u32, u32)>()
                + size_of::<Tree<'_>>()
                + scopes
        };
        let budget = MaterializationBudget::new(append_bytes(&primary) + append_bytes(&auxiliary));
        let mut nav = ValidationNavigator::new(ValidationDocument::Borrowed(&primary), &budget)
            .expect("primary translation table");
        nav.append(ValidationDocument::Borrowed(&auxiliary), None)
            .expect("first auxiliary translation table");
        let before = (nav.trees.len(), nav.nodes.len(), nav.names.len());
        nav.append(ValidationDocument::Borrowed(&auxiliary), None)
            .expect_err("a subsequent table must consume the same allowance");
        assert_eq!((nav.trees.len(), nav.nodes.len(), nav.names.len()), before);
    }

    #[test]
    fn name_capacity_failure_preserves_existing_translation_tables() {
        let primary = Document::parse(StringEventReader::from_str("<primary/>")).expect("primary");
        let auxiliary =
            Document::parse(StringEventReader::from_str("<auxiliary/>")).expect("auxiliary");
        let budget = MaterializationBudget::new(1_000_000);
        let mut nav = ValidationNavigator::new(ValidationDocument::Borrowed(&primary), &budget)
            .expect("navigator");
        nav.names
            .set_capacity_limits(nav.names.len(), nav.names.stored_bytes());
        let before = (
            nav.trees.len(),
            nav.nodes.len(),
            nav.names.len(),
            nav.scopes.len(),
        );
        let error = nav
            .append(ValidationDocument::Borrowed(&auxiliary), None)
            .expect_err("new names exceed capacity")
            .into_error();
        assert_eq!(
            error.category(),
            crate::Error::capacity_exceeded(crate::Position::START).category()
        );
        assert_eq!(
            (
                nav.trees.len(),
                nav.nodes.len(),
                nav.names.len(),
                nav.scopes.len()
            ),
            before
        );
        assert_eq!(
            nav.local_name(nav.document_element_handle().expect("root")),
            Some("primary")
        );
        nav.append(ValidationDocument::Borrowed(&primary), None)
            .expect("existing names still fit");
    }

    #[test]
    fn append_deduplicates_owned_navigators_and_charges_scope_storage() {
        let primary = Document::parse(StringEventReader::from_str("<primary/>")).expect("primary");
        let mut auxiliary = Document::parse(StringEventReader::from_str(
            "<aux xmlns:p='urn:aux'><p:item/></aux>",
        ))
        .expect("auxiliary");
        auxiliary
            .materialize_namespace_nodes()
            .expect("materialized namespaces");
        let shared: crate::schematron::include::SharedNavigator = Arc::new(auxiliary);
        let source = super::ValidationSource::Navigator {
            document: Arc::clone(&shared),
            base_uri: Some(String::from("https://example.test/aux.xml")),
        };

        let budget = MaterializationBudget::new(1_000_000);
        let mut nav = ValidationNavigator::new(ValidationDocument::Borrowed(&primary), &budget)
            .expect("navigator");
        let first = nav.append_document(&source).expect("first append");
        let after_first = (
            nav.trees.len(),
            nav.nodes.len(),
            nav.scopes.len(),
            nav.names.len(),
        );
        assert_eq!(
            nav.tree_base_uri(first),
            Some("https://example.test/aux.xml")
        );
        let second = nav.append_document(&source).expect("deduplicated append");
        assert_eq!(second, first);
        assert_eq!(
            (
                nav.trees.len(),
                nav.nodes.len(),
                nav.scopes.len(),
                nav.names.len(),
            ),
            after_first
        );
    }
}

#[cfg(test)]
mod cursor_range_tests {
    use super::{check_cursor_range, check_tree_index};

    #[test]
    fn cursor_ranges_stop_at_the_u32_index_limit() {
        let last = u32::MAX as usize;
        check_cursor_range(0, last).expect("the range ends at the last u32 index");
        check_cursor_range(last, 0).expect("an empty range at the last u32 index");
        for (base, len) in [(1, last), (last, 1), (usize::MAX, 1)] {
            let error = check_cursor_range(base, len).expect_err("range ends past u32");
            assert!(error.is_capacity_exceeded(), "{base} + {len}: {error}");
        }
        assert_eq!(
            check_tree_index(last).expect("last u32 tree index fits"),
            u32::MAX
        );
        if let Some(overflow) = last.checked_add(1) {
            let error = check_tree_index(overflow).expect_err("tree index past u32 fails");
            assert!(error.is_capacity_exceeded(), "{overflow}: {error}");
        }
    }
}
