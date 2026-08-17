use super::inherited_default::InheritedDefault;
use crate::dom::{Navigator, NodeAccessError, NodeHandle, NodeSource, SourceNodes};
use crate::interner::{Atom, Interner};
use crate::{ExpandedName, NodeKind, QName};
use alloc::borrow::Cow;
use alloc::vec::Vec;
use core::cmp::Ordering;

/// An instance with the defaulted inheritable attributes of an [`super::inherited_defaults::InheritedDefaults`]
/// as attribute nodes, so that `XPath` sees them in the inherited set.
///
/// Instance nodes keep their positions and handles. Each added node follows the instance
/// positions, has its owner element as parent, and is not on that element's attribute axis: it is
/// reachable only through the inherited attributes of an `XPath` context.
pub(super) struct InheritedDefaultsView<'v, N: Navigator + ?Sized> {
    document: &'v N,
    identity: NodeHandle,
    base_len: usize,
    names: &'v Interner,
    entries: &'v [InheritedDefault],
}

impl<'v, N: Navigator + ?Sized> InheritedDefaultsView<'v, N> {
    pub(super) fn new(
        document: &'v N,
        identity: NodeHandle,
        base_len: usize,
        names: &'v Interner,
        entries: &'v [InheritedDefault],
    ) -> Self {
        Self {
            document,
            identity,
            base_len,
            names,
            entries,
        }
    }

    fn added(&self, node: usize) -> Option<&'v InheritedDefault> {
        if node < self.base_len {
            None
        } else {
            Some(
                self.entries
                    .get(node - self.base_len)
                    .expect("position inside the inherited-attribute view"),
            )
        }
    }

    /// An added attribute follows its owner, the owner's attributes, and its namespace nodes,
    /// and precedes the owner's children.
    fn added_order(&self, owner: usize, other: usize) -> Ordering {
        if other == owner
            || self.document.storage_parent(other) == Some(owner)
                && matches!(
                    self.document.storage_kind(other),
                    NodeKind::Attribute | NodeKind::Namespace
                )
        {
            return Ordering::Greater;
        }
        self.document.storage_document_order(owner, other)
    }
}

impl<N: Navigator + ?Sized> crate::dom::NodeStorage for InheritedDefaultsView<'_, N> {
    fn local_len(&self) -> usize {
        self.base_len + self.entries.len()
    }

    fn local_resolve(&self, handle: NodeHandle) -> Result<usize, NodeAccessError> {
        if handle.same_provenance(self.identity) {
            let position = handle.index();
            if position >= self.base_len && position < self.local_len() {
                Ok(position)
            } else {
                Err(NodeAccessError::InvalidHandle)
            }
        } else {
            let position = self.document.storage_resolve(handle)?;
            if position < self.base_len {
                Ok(position)
            } else {
                Err(NodeAccessError::InvalidHandle)
            }
        }
    }

    fn local_handle(&self, position: usize) -> NodeHandle {
        if self.added(position).is_some() {
            self.identity
                .with_index(u32::try_from(position).expect("added position fits a handle index"))
        } else {
            self.document.storage_handle(position)
        }
    }

    fn local_root(&self) -> usize {
        self.document.storage_root()
    }

    fn local_entity_origin(&self, node: usize) -> Option<&str> {
        self.added(node)
            .is_none()
            .then(|| self.document.storage_entity_origin(node))
            .flatten()
    }

    fn local_base_uri(&self) -> Option<&str> {
        self.document.base_uri()
    }

    #[cfg(feature = "dsig")]
    fn local_edit_observer(&self) -> crate::dom::EditObserver {
        self.document.storage_edit_observer()
    }

    fn local_declaration(&self) -> Option<&crate::model::Declaration> {
        self.document.declaration()
    }

    fn local_doctype_info(&self, c: usize) -> Option<(&str, Option<&str>, Option<&str>)> {
        self.added(c)
            .is_none()
            .then(|| self.document.storage_doctype_info(c))
            .flatten()
    }

    fn local_is_unparsed_entity(&self, name: &str) -> bool {
        self.document.is_unparsed_entity(name)
    }

    fn local_unparsed_entity_uri(&self, name: &str) -> Option<&str> {
        self.document.unparsed_entity_uri(name)
    }

    fn local_for_each_unparsed_entity(&self, visit: &mut dyn FnMut(&str, &str)) {
        self.document.for_each_unparsed_entity(visit);
    }

    fn local_for_each_declared_id_attribute(&self, visit: &mut dyn FnMut(ExpandedName)) {
        self.document.raw_for_each_declared_id_attribute(visit);
    }

    fn local_for_each_scoped_id_attribute(&self, visit: &mut dyn FnMut(Atom, Atom)) {
        self.document.storage_for_each_scoped_id_attribute(visit);
    }

    fn local_kind(&self, c: usize) -> NodeKind {
        if self.added(c).is_some() {
            NodeKind::Attribute
        } else {
            self.document.storage_kind(c)
        }
    }

    fn local_parent(&self, c: usize) -> Option<usize> {
        self.added(c).map_or_else(
            || self.document.storage_parent(c),
            |added| Some(added.owner),
        )
    }

    fn local_first_child(&self, c: usize) -> Option<usize> {
        self.added(c)
            .is_none()
            .then(|| self.document.storage_first_child(c))
            .flatten()
    }

    fn local_next_sibling(&self, c: usize) -> Option<usize> {
        self.added(c)
            .is_none()
            .then(|| self.document.storage_next_sibling(c))
            .flatten()
    }

    fn local_prev_sibling(&self, c: usize) -> Option<usize> {
        self.added(c)
            .is_none()
            .then(|| {
                self.document.storage_prev_sibling(
                    // #[gamma::skip(expr.increment, tag = "timeout", reason = "Reading the following slot instead repeats the sibling traversal in the campaign.")]
                    c,
                )
            })
            .flatten()
    }

    fn local_first_attribute(&self, c: usize) -> Option<usize> {
        self.added(c)
            .is_none()
            .then(|| self.document.storage_first_attribute(c))
            .flatten()
    }

    fn local_next_attribute(&self, c: usize) -> Option<usize> {
        self.added(c)
            .is_none()
            .then(|| self.document.storage_next_attribute(c))
            .flatten()
    }

    fn local_first_namespace(&self, c: usize) -> Option<usize> {
        self.added(c)
            .is_none()
            .then(|| self.document.storage_first_namespace(c))
            .flatten()
    }

    fn local_next_namespace(&self, c: usize) -> Option<usize> {
        self.added(c)
            .is_none()
            .then(|| self.document.storage_next_namespace(c))
            .flatten()
    }

    fn local_implicit_xml_namespace_node(&self) -> Option<usize> {
        self.document.storage_implicit_xml_namespace_node()
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn local_same_node(&self, a: usize, b: usize) -> bool {
        self.added(a);
        self.added(b);
        a == b
    }

    fn local_document_order(&self, a: usize, b: usize) -> Ordering {
        match (self.added(a), self.added(b)) {
            (None, None) => self.document.storage_document_order(a, b),
            (Some(a), None) => self.added_order(a.owner, b),
            (None, Some(b)) => self.added_order(b.owner, a).reverse(),
            (Some(added_a), Some(added_b)) if added_a.owner == added_b.owner => a.cmp(&b),
            (Some(a), Some(b)) => self.document.storage_document_order(a.owner, b.owner),
        }
    }

    fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
        self.added(c).map_or_else(
            || self.document.storage_expanded_name(c),
            |added| Some(added.name),
        )
    }

    fn local_qname(&self, c: usize) -> Option<QName> {
        self.added(c)
            .map_or_else(|| self.document.storage_qname(c), |added| Some(added.qname))
    }

    fn local_string_value(&self, c: usize) -> Cow<'_, str> {
        self.added(c).map_or_else(
            || NodeSource::storage_string_value(self.document, c),
            |added| Cow::Borrowed(added.value.as_str()),
        )
    }

    fn local_interner(&self) -> &Interner {
        self.names
    }

    fn local_pi_target(&self, c: usize) -> Option<&str> {
        self.added(c)
            .is_none()
            .then(|| self.document.storage_pi_target(c))
            .flatten()
    }

    fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
        self.added(c)
            .is_none()
            .then(|| self.document.storage_namespace_node_name(c))
            .flatten()
    }

    fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)> {
        self.added(c)
            .is_none()
            .then(|| self.document.storage_namespace_binding(c))
            .flatten()
    }

    fn local_namespace_uri(&self, n: usize) -> Option<&str> {
        self.added(n).map_or_else(
            || self.document.storage_namespace_uri(n),
            |added| added.namespace.as_deref(),
        )
    }

    fn local_local_name(&self, n: usize) -> Option<&str> {
        self.added(n).map_or_else(
            || self.document.storage_local_name(n),
            |added| Some(added.local.as_str()),
        )
    }

    fn local_namespaces_in_scope(&self, n: usize) -> Vec<usize> {
        if self.added(n).is_none() {
            self.document.storage_namespaces_in_scope(n)
        } else {
            Vec::new()
        }
    }

    fn local_for_each_namespace_in_scope(&self, n: usize, f: &mut dyn FnMut(usize)) {
        if self.added(n).is_none() {
            self.document.storage_for_each_namespace_in_scope(n, f);
        }
    }

    fn local_element_by_id(&self, id: &str) -> Option<usize> {
        self.document.storage_element_by_id(id)
    }

    fn local_element_by_id_in(&self, context: usize, id: &str) -> Option<usize> {
        let context = self.added(context).map_or(context, |added| added.owner);
        self.document.storage_element_by_id_in(context, id)
    }

    // #[gamma::skip(fn_value.bool_true, tag="equivalent", reason="A source without an element-name index declines local_descendant_elements_named with None; XPath then performs the identical linked fallback before any index reservation or charge. Indexed sources already return true.")]
    fn local_has_element_name_index(&self) -> bool {
        self.document.has_element_name_index()
    }

    fn local_descendant_nodes(&self, c: usize) -> Option<SourceNodes<'_>> {
        if self.added(c).is_some() {
            // #[gamma::skip(option.some_to_none, tag="equivalent", reason="An added node is an attribute and cannot have children; declining this empty descendant index makes the generic child-axis iterator return the identical empty sequence.")]
            Some(SourceNodes::from_positions(&[]))
        } else {
            self.document.storage_descendant_nodes(c)
        }
    }

    fn local_descendant_elements_named(
        &self,
        c: usize,
        name: Atom,
        include_self: bool,
    ) -> Option<SourceNodes<'_>> {
        // An added name is on no instance element.
        if self.added(c).is_some() || name.index() as usize >= self.document.interner().len() {
            Some(SourceNodes::from_positions(&[]))
        } else {
            self.document
                .storage_descendant_elements_named(c, name, include_self)
        }
    }

    fn local_sort_document_order(&self, handles: &mut [NodeHandle]) -> bool {
        // #[gamma::skip(iter.any_to_all, logical.and_remove_left, tag="equivalent", reason="When added handles reach the native sorter they are foreign to its source, so it declines and the caller performs the same full-view fallback sort. All-native input retains the same native fast path; all-added input still needs fallback.")]
        !handles
            .iter()
            .any(|handle| handle.same_provenance(self.identity))
            && self.document.storage_sort_document_order(handles)
    }
}

#[cfg(test)]
mod tests {
    use super::super::inherited_defaults::InheritedDefaults;
    use super::*;
    use crate::dom::{NodeRef, NodeStorage, ReadOnlyDocument};
    use crate::stream::adapters::StringEventReader;
    use alloc::borrow::ToOwned;
    #[cfg(feature = "readwrite-dom")]
    use alloc::format;
    use alloc::sync::Arc;
    use compact_str::CompactString;
    use core::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    #[test]
    fn zero_dec11_native_positions_are_forwarded_without_adjustment() {
        let document = ReadOnlyDocument::parse(StringEventReader::from_str(
            "<r xmlns:p='urn:a' xmlns:q='urn:b' a='A' b='B'><x/><?first a?><?second b?><y/></r>",
        ))
        .expect("document");
        let owner = document.document_element().expect("root").as_node();
        let mut defaults = InheritedDefaults::default();
        defaults
            .push(owner, None, &"added".into(), "default")
            .expect("default");
        let view = defaults.view(&document).expect("view");
        for position in 0..document.storage_len() {
            assert_eq!(
                view.local_first_child(position),
                document.storage_first_child(position),
                "first child at {position}"
            );
            assert_eq!(
                view.local_next_attribute(position),
                document.storage_next_attribute(position),
                "next attribute at {position}"
            );
            assert_eq!(
                view.local_next_namespace(position),
                document.storage_next_namespace(position),
                "next namespace at {position}"
            );
            assert_eq!(
                view.local_pi_target(position),
                document.storage_pi_target(position),
                "PI target at {position}"
            );
            assert_eq!(
                view.local_namespace_node_name(position),
                document.storage_namespace_node_name(position),
                "namespace name at {position}"
            );
        }
    }

    #[test]
    fn dec10_late_inherited_view_forwards_each_native_axis_at_its_own_position() {
        let document = ReadOnlyDocument::parse(StringEventReader::from_str(
            "<r xmlns:p='urn:a' xmlns:q='urn:b' a='A' b='B'><x/><?inspect value?><y/></r>",
        ))
        .expect("document");
        let owner = document.document_element().expect("root").as_node();
        let mut defaults = InheritedDefaults::default();
        defaults
            .push(owner, None, &"added".into(), "default")
            .expect("default");
        let view = defaults.view(&document).expect("view");
        let copied = ReadOnlyDocument::from_document(&view).expect("copy all axes");
        assert_eq!(
            copied.to_xml_string().expect("copy XML"),
            document.to_xml_string().expect("original XML")
        );
        let root = NodeRef::new(&view, owner.handle());
        let children: Vec<_> = root.children().map(NodeRef::handle).collect();
        assert_eq!(
            children,
            owner.children().map(NodeRef::handle).collect::<Vec<_>>()
        );
        let attrs: Vec<_> = root
            .attribute_nodes()
            .map(|attribute| {
                (
                    attribute.local_name(),
                    attribute.string_value().into_owned(),
                )
            })
            .collect();
        assert_eq!(attrs, [(Some("a"), "A".into()), (Some("b"), "B".into())]);
        let native_namespaces: Vec<_> = owner
            .as_element()
            .expect("element")
            .namespaces()
            .map(|binding| (binding.prefix(), binding.uri()))
            .collect();
        let namespaces: Vec<_> = root
            .as_element()
            .expect("element")
            .namespaces()
            .map(|binding| (binding.prefix(), binding.uri()))
            .collect();
        assert_eq!(namespaces, native_namespaces);
        assert!(namespaces.contains(&(Some("p"), "urn:a")));
        assert!(namespaces.contains(&(Some("q"), "urn:b")));
    }

    #[test]
    fn dec10_inherited_views_preserve_nonzero_root_axes_and_metadata_when_copied() {
        use crate::xpath::{Context, XPath};
        let provider = crate::xsd::schema_size::mutation_source(28);
        let root = provider
            .root()
            .child_elements()
            .next()
            .expect("schema")
            .as_node();
        let mut defaults = InheritedDefaults::default();
        let added = defaults
            .push(root, None, &CompactString::from("mode"), "default")
            .expect("default");
        let view = defaults.view(&provider).expect("view");
        let root = view
            .root()
            .child_elements()
            .next()
            .expect("schema")
            .as_node();
        let attributes: Vec<_> = root
            .attribute_nodes()
            .map(|attribute| {
                (
                    attribute.local_name().expect("name").to_owned(),
                    attribute.string_value().into_owned(),
                )
            })
            .collect();
        assert_eq!(
            attributes,
            [("a".into(), "v".into()), ("second".into(), "second".into())]
        );
        assert_eq!(
            root.namespace_for_prefix(Some("xs")),
            Some(crate::xsd::XSD_NS)
        );
        assert!(
            root.as_element()
                .expect("element")
                .namespaces()
                .any(|binding| binding.prefix() == Some("xs"))
        );
        let name = XPath::compile("name(namespace::xs)")
            .expect("XPath")
            .evaluate_with(root, &Context::new())
            .expect("namespace name");
        assert!(matches!(name, crate::xpath::Value::Str(name) if name == "xs"));
        let parents = XPath::compile("processing-instruction('inspect')/parent::*")
            .expect("XPath")
            .select_nodes_with(root, &Context::new())
            .expect("PI owner");
        assert_eq!(parents, [root.handle()]);
        let copied = ReadOnlyDocument::from_document(&view).expect("copy metadata");
        let ids = XPath::compile("id('v')")
            .expect("XPath")
            .select_nodes_with(copied.root().as_node(), &Context::new())
            .expect("ID lookup");
        assert_eq!(ids.len(), 1);
        assert_eq!(
            crate::dom::NodeRef::new(&copied, ids[0]).local_name(),
            Some("schema")
        );
        assert_eq!(copied.base_uri(), Some("https://source.test/schema.xml"));
        let projected = NodeRef::new(&view, added);
        assert_eq!(projected.parent().expect("owner").handle(), root.handle());
        assert!(projected.descendants().next().is_none());
    }

    #[test]
    #[cfg(feature = "readwrite-dom")]
    fn dec10_inherited_views_use_named_indexes_and_include_the_starting_element() {
        use crate::xpath::{Context, MaterializationBudget, XPath};
        let source = format!("<r>{}<wanted/><r/></r>", "<other/>".repeat(128));
        let document =
            crate::dom::Document::parse(StringEventReader::from_str(&source)).expect("document");
        let root = document.document_element().expect("root").as_node();
        let mut defaults = InheritedDefaults::default();
        defaults
            .push(root, None, &CompactString::from("mode"), "default")
            .expect("default");
        let view = defaults.view(&document).expect("view");
        let root = view.root().child_elements().next().expect("root").as_node();
        let work = Arc::new(crate::U64Cell::new(16));
        let budget = MaterializationBudget::new(usize::MAX)
            .with_operation_work_budget(work, "test XPath work");
        let context = Context::new().with_materialization_budget(&budget);
        let selected = XPath::compile("descendant::wanted")
            .expect("XPath")
            .select_nodes_with(root, &context)
            .expect("one indexed match fits the work allowance");
        assert_eq!(selected.len(), 1);
        assert_eq!(
            NodeRef::new(&view, selected[0]).local_name(),
            Some("wanted")
        );
        let selected = XPath::compile("descendant-or-self::r")
            .expect("XPath")
            .select_nodes_with(root, &Context::new())
            .expect("self-inclusive lookup");
        assert_eq!(selected.len(), 2);
        assert_eq!(selected[0], root.handle());
    }

    struct ObservedMetadata<'a> {
        document: &'a ReadOnlyDocument,
        context: AtomicUsize,
    }

    macro_rules! forward_metadata {
        ($($(#[$attribute:meta])* fn $method:ident => $storage:ident(&self $(, $argument:ident: $ty:ty)*) -> $result:ty;)*) => {
            $($(#[$attribute])* fn $method(&self $(, $argument: $ty)*) -> $result {
                self.document.$storage($($argument),*)
            })*
        };
    }

    struct LastPosition<'a> {
        document: &'a ReadOnlyDocument,
        moved: usize,
    }

    impl LastPosition<'_> {
        fn swap(&self, position: usize) -> usize {
            let last = self.document.storage_len() - 1;
            if position == last {
                self.moved
            } else if position == self.moved {
                last
            } else {
                position
            }
        }
    }

    macro_rules! remap_axes {
        ($($method:ident => $storage:ident),* $(,)?) => {
            $(fn $method(&self, position: usize) -> Option<usize> {
                self.document.$storage(self.swap(position)).map(|node| self.swap(node))
            })*
        };
    }

    impl NodeStorage for LastPosition<'_> {
        fn local_resolve(&self, handle: NodeHandle) -> Result<usize, NodeAccessError> {
            self.document
                .storage_resolve(handle)
                .map(|node| self.swap(node))
        }
        fn local_handle(&self, position: usize) -> NodeHandle {
            self.document.storage_handle(self.swap(position))
        }
        fn local_root(&self) -> usize {
            self.swap(self.document.storage_root())
        }
        fn local_kind(&self, c: usize) -> NodeKind {
            self.document.storage_kind(self.swap(c))
        }
        fn local_document_order(&self, a: usize, b: usize) -> Ordering {
            self.document
                .storage_document_order(self.swap(a), self.swap(b))
        }
        #[cfg(feature = "readwrite-dom")]
        fn local_same_node(&self, a: usize, b: usize) -> bool {
            a == b
        }
        fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
            self.document.storage_expanded_name(self.swap(c))
        }
        fn local_qname(&self, c: usize) -> Option<QName> {
            self.document.storage_qname(self.swap(c))
        }
        fn local_string_value(&self, c: usize) -> Cow<'_, str> {
            self.document.storage_string_value(self.swap(c))
        }
        fn local_pi_target(&self, c: usize) -> Option<&str> {
            self.document.storage_pi_target(self.swap(c))
        }
        fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
            self.document.storage_namespace_node_name(self.swap(c))
        }
        fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)> {
            self.document.storage_namespace_binding(self.swap(c))
        }
        forward_metadata! {
            fn local_len => storage_len(&self) -> usize;
            fn local_interner => interner(&self) -> &Interner;
        }
        remap_axes! {
            local_parent => storage_parent,
            local_first_child => storage_first_child,
            local_next_sibling => storage_next_sibling,
            local_prev_sibling => storage_prev_sibling,
            local_first_attribute => storage_first_attribute,
            local_next_attribute => storage_next_attribute,
            local_first_namespace => storage_first_namespace,
            local_next_namespace => storage_next_namespace,
        }
    }

    #[test]
    fn processing_dec11_last_native_position_keeps_its_axes() {
        let document = ReadOnlyDocument::parse(StringEventReader::from_str(
            "<r xmlns:p='urn:p' xmlns:q='urn:q' a='A' b='B'><x/><y/></r>",
        ))
        .expect("document");
        let owner = document.document_element().expect("root").as_node();
        let attribute = document
            .storage_first_attribute(owner.position())
            .expect("attribute");
        let namespace = document
            .storage_first_namespace(owner.position())
            .expect("namespace");
        let child = document
            .storage_first_child(owner.position())
            .expect("child");
        for moved in [owner.position(), attribute, namespace, child] {
            let provider = LastPosition {
                document: &document,
                moved,
            };
            let root = NodeRef::new(&provider, owner.handle());
            let mut defaults = InheritedDefaults::default();
            defaults
                .push(root, None, &"added".into(), "default")
                .expect("default");
            let view = defaults.view(&provider).expect("view");
            let last = provider.storage_len() - 1;
            assert_eq!(
                view.local_first_attribute(last),
                provider.storage_first_attribute(last)
            );
            assert_eq!(
                view.local_next_attribute(last),
                provider.storage_next_attribute(last)
            );
            assert_eq!(
                view.local_next_sibling(last),
                provider.storage_next_sibling(last)
            );
            assert_eq!(
                view.local_namespace_node_name(last),
                provider.storage_namespace_node_name(last)
            );
            assert_eq!(
                view.local_namespace_binding(last),
                provider.storage_namespace_binding(last)
            );
            if moved == owner.position() {
                assert!(view.local_first_attribute(last).is_some());
            } else if moved == attribute {
                assert!(view.local_next_attribute(last).is_some());
            } else if moved == namespace {
                assert!(view.local_namespace_node_name(last).is_some());
                assert!(view.local_namespace_binding(last).is_some());
            } else {
                assert_eq!(moved, child);
                assert!(view.local_next_sibling(last).is_some());
            }
        }
    }

    impl NodeStorage for ObservedMetadata<'_> {
        fn local_entity_origin(&self, node: usize) -> Option<&str> {
            (node
                == self
                    .document
                    .document_element()
                    .expect("root")
                    .as_node()
                    .position())
            .then_some("https://entity.test/source.xml")
        }
        fn local_element_by_id_in(&self, context: usize, id: &str) -> Option<usize> {
            self.context.store(context, AtomicOrdering::Relaxed);
            self.document.storage_element_by_id(id)
        }
        forward_metadata! {
            fn local_len => storage_len(&self) -> usize;
            #[cfg(feature = "readwrite-dom")]
            fn local_same_node => storage_same_node(&self, a: usize, b: usize) -> bool;
            fn local_resolve => storage_resolve(&self, handle: NodeHandle) -> Result<usize, NodeAccessError>;
            fn local_handle => storage_handle(&self, position: usize) -> NodeHandle;
            fn local_root => storage_root(&self) -> usize;
            fn local_kind => storage_kind(&self, node: usize) -> NodeKind;
            fn local_parent => storage_parent(&self, node: usize) -> Option<usize>;
            fn local_first_child => storage_first_child(&self, node: usize) -> Option<usize>;
            fn local_next_sibling => storage_next_sibling(&self, node: usize) -> Option<usize>;
            fn local_prev_sibling => storage_prev_sibling(&self, node: usize) -> Option<usize>;
            fn local_first_attribute => storage_first_attribute(&self, node: usize) -> Option<usize>;
            fn local_next_attribute => storage_next_attribute(&self, node: usize) -> Option<usize>;
            fn local_first_namespace => storage_first_namespace(&self, node: usize) -> Option<usize>;
            fn local_next_namespace => storage_next_namespace(&self, node: usize) -> Option<usize>;
            fn local_document_order => storage_document_order(&self, a: usize, b: usize) -> Ordering;
            fn local_expanded_name => storage_expanded_name(&self, node: usize) -> Option<ExpandedName>;
            fn local_qname => storage_qname(&self, node: usize) -> Option<QName>;
            fn local_string_value => storage_string_value(&self, node: usize) -> Cow<'_, str>;
            fn local_interner => interner(&self) -> &Interner;
            fn local_pi_target => storage_pi_target(&self, node: usize) -> Option<&str>;
            fn local_namespace_node_name => storage_namespace_node_name(&self, node: usize) -> Option<&str>;
            fn local_namespace_binding => storage_namespace_binding(&self, node: usize) -> Option<(Option<Atom>, Atom)>;
        }
    }

    #[test]
    fn campaign_inherited_views_forward_native_origins_and_keep_id_lookup_contexts() {
        let document = ReadOnlyDocument::parse(StringEventReader::from_str(
            "<r xml:base='nested/'><e xml:id='key'/></r>",
        ))
        .expect("instance");
        let provider = ObservedMetadata {
            document: &document,
            context: AtomicUsize::new(usize::MAX),
        };
        let root = provider
            .root()
            .child_elements()
            .next()
            .expect("root")
            .as_node();
        let root_position = root.position();
        assert!(root_position > 0);
        let mut defaults = InheritedDefaults::default();
        let added = defaults
            .push(root, None, &CompactString::from("mode"), "v")
            .expect("default");
        let view = defaults.view(&provider).expect("view");
        assert_eq!(
            view.local_entity_origin(root_position),
            Some("https://entity.test/source.xml")
        );
        let descendant = NodeRef::from_position(&view, root_position)
            .child_elements()
            .next()
            .expect("descendant");
        assert_eq!(
            descendant.as_node().detached_entity_origin().as_deref(),
            Some("https://entity.test/nested/")
        );
        let added = view.local_resolve(added).expect("added position");
        assert_eq!(view.local_entity_origin(added), None);
        for context in [root_position, added] {
            provider.context.store(usize::MAX, AtomicOrdering::Relaxed);
            assert!(view.local_element_by_id_in(context, "key").is_some());
            assert_eq!(
                provider.context.load(AtomicOrdering::Relaxed),
                root_position
            );
        }
    }

    #[test]
    fn campaign_inherited_attribute_order_is_total_across_adjacent_native_nodes() {
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r><a/><b/></r>"))
            .expect("instance");
        let root = doc.document_element().expect("root").as_node();
        let mut children = root.child_elements().map(crate::dom::ElementRef::as_node);
        let a = children.next().expect("a");
        let b = children.next().expect("b");
        let mut defaults = InheritedDefaults::default();
        let root_added = defaults
            .push(root, None, &CompactString::from("mode"), "r")
            .expect("root default");
        let a_added = defaults
            .push(a, None, &CompactString::from("mode"), "a")
            .expect("child default");
        let view = defaults.view(&doc).expect("view");
        let mut expected = (0..doc.storage_len()).collect::<Vec<_>>();
        expected.sort_by(|&a, &b| doc.storage_document_order(a, b));
        for (before, added) in [(a, root_added), (b, a_added)] {
            let before = doc
                .storage_resolve(before.handle())
                .expect("native position");
            let at = expected
                .iter()
                .position(|&position| position == before)
                .expect("native child");
            expected.insert(at, view.local_resolve(added).expect("added position"));
        }
        for (i, &a) in expected.iter().enumerate() {
            for (j, &b) in expected.iter().enumerate() {
                assert_eq!(
                    view.local_document_order(a, b),
                    i.cmp(&j),
                    "positions {a}, {b}"
                );
            }
        }
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one navigator fixture checks all projected axes and owner order"
    )]
    fn campaign_inherited_view_preserves_axes_and_orders_added_owners() {
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<r xmlns:p="urn:p" xmlns:q="urn:q" a="one" b="two"><?first x?><p:c xml:id="target"><d/></p:c><?last y?></r>"#,
        ))
        .expect("instance XML");
        let root = doc.document_element().expect("root").as_node();
        let child = root.child_elements().next().expect("child").as_node();
        let mut defaults = InheritedDefaults::default();
        let child_handle = defaults
            .push(child, None, &CompactString::from("mode"), "child")
            .expect("child default");
        let namespace = Arc::<str>::from("urn:p");
        let root_handle = defaults
            .push(root, Some(&namespace), &CompactString::from("mode"), "root")
            .expect("root default");
        let root_second = defaults
            .push(root, None, &CompactString::from("other"), "second")
            .expect("second root default");
        let view = defaults.view(&doc).expect("view");
        let child_added = view.local_resolve(child_handle).expect("child position");
        let root_added = view.local_resolve(root_handle).expect("root position");
        let second_added = view.local_resolve(root_second).expect("second position");
        for node in 0..doc.storage_len() {
            assert_eq!(
                view.local_next_sibling(node),
                doc.storage_next_sibling(node)
            );
            assert_eq!(
                view.local_prev_sibling(node),
                doc.storage_prev_sibling(node)
            );
            assert_eq!(
                view.local_first_attribute(node),
                doc.storage_first_attribute(node)
            );
            assert_eq!(
                view.local_next_attribute(node),
                doc.storage_next_attribute(node)
            );
            assert_eq!(view.local_pi_target(node), doc.storage_pi_target(node));
            assert_eq!(
                view.local_next_namespace(node),
                doc.storage_next_namespace(node)
            );
            assert_eq!(
                view.local_namespace_node_name(node),
                doc.storage_namespace_node_name(node)
            );
            assert_eq!(
                view.local_namespace_binding(node),
                doc.storage_namespace_binding(node)
            );
            assert_eq!(
                view.local_namespace_uri(node),
                doc.storage_namespace_uri(node)
            );
            assert_eq!(view.local_local_name(node), doc.storage_local_name(node));
            assert_eq!(
                view.local_namespaces_in_scope(node),
                doc.storage_namespaces_in_scope(node)
            );
            let mut observed = Vec::new();
            view.local_for_each_namespace_in_scope(node, &mut |ns| observed.push(ns));
            let mut expected = Vec::new();
            doc.storage_for_each_namespace_in_scope(node, &mut |ns| expected.push(ns));
            assert_eq!(observed, expected);
        }
        assert!(view.local_descendant_nodes(root.position()).is_some());
        let added_name = view.local_interner().get("mode").expect("added local name");
        assert!(
            view.local_descendant_elements_named(root.position(), added_name, true)
                .is_some()
        );
        let mut native_handles = [child.handle(), root.handle()];
        assert!(view.local_sort_document_order(&mut native_handles));
        assert_eq!(native_handles, [root.handle(), child.handle()]);
        assert_eq!(view.local_namespace_uri(root_added), Some("urn:p"));
        let qname = view.local_qname(root_added).expect("added QName");
        assert_eq!(
            qname
                .prefix
                .map(|prefix| view.local_interner().resolve(prefix)),
            Some("p"),
        );
        assert_eq!(
            view.local_document_order(root_added, second_added),
            Ordering::Less
        );
        assert_eq!(
            view.local_document_order(second_added, root_added),
            Ordering::Greater
        );
        assert_eq!(
            view.local_document_order(root_added, child_added),
            Ordering::Less
        );
        assert_eq!(
            view.local_document_order(child_added, root_added),
            Ordering::Greater
        );
        assert_eq!(
            view.local_document_order(root_added, root.position()),
            Ordering::Greater
        );
        assert_eq!(
            view.local_document_order(root_added, child.position()),
            Ordering::Less
        );
        assert_eq!(
            view.local_document_order(child.position(), root_added),
            Ordering::Greater
        );
        let attr = doc
            .storage_first_attribute(root.position())
            .expect("attribute");
        let child_attr = doc
            .storage_first_attribute(child.position())
            .expect("child attribute");
        assert_eq!(
            view.local_document_order(root_added, child_attr),
            Ordering::Less
        );
        assert_eq!(
            view.local_document_order(root_added, attr),
            Ordering::Greater
        );
        assert_eq!(view.local_document_order(attr, root_added), Ordering::Less);
        let foreign = ReadOnlyDocument::parse(StringEventReader::from_str("<foreign/>"))
            .expect("foreign XML");
        view.local_resolve(foreign.storage_handle(0))
            .expect_err("foreign document");
    }

    #[test]
    fn handles_outside_the_view_do_not_resolve() {
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r><a/></r>"))
            .expect("instance XML");
        let element = doc
            .document_element()
            .expect("document element")
            .as_node()
            .position();
        let identity = NodeHandle::fresh_owner().expect("view identity");
        // A view taken before `element` was added holds only the positions before it.
        let view = InheritedDefaultsView::new(&doc, identity, element, doc.interner(), &[]);
        assert_eq!(view.local_resolve(doc.storage_handle(0)), Ok(0));
        assert_eq!(
            view.local_resolve(doc.storage_handle(element)),
            Err(NodeAccessError::InvalidHandle)
        );
        // An added handle must lie after the instance positions and before the end of the entries.
        assert_eq!(
            view.local_resolve(identity.with_index(0)),
            Err(NodeAccessError::InvalidHandle)
        );
        let end = u32::try_from(element).expect("small position");
        assert_eq!(
            view.local_resolve(identity.with_index(end)),
            Err(NodeAccessError::InvalidHandle)
        );
    }

    #[test]
    fn instance_metadata_reads_through_the_view() {
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<?xml version="1.0"?><!DOCTYPE r [<!NOTATION bin SYSTEM "bin"><!ENTITY image SYSTEM "image.bin" NDATA bin><!ATTLIST r key ID #IMPLIED>]><r key="k" xmlns:p="urn:p"><p:c xml:id="x"/></r>"#,
        ))
        .expect("instance XML");
        let owner = doc.document_element().expect("document element").as_node();
        let mut defaults = InheritedDefaults::default();
        let handle = defaults
            .push(owner, None, &CompactString::from("mode"), "far")
            .expect("added attribute");
        let view = defaults.view(&doc).expect("view with an entry");
        let added = view.local_resolve(handle).expect("added position");
        for node in 0..added {
            assert_eq!(
                view.local_entity_origin(node),
                doc.storage_entity_origin(node)
            );
            assert_eq!(
                view.local_doctype_info(node),
                doc.storage_doctype_info(node)
            );
            assert_eq!(
                view.local_first_namespace(node),
                doc.storage_first_namespace(node)
            );
            assert_eq!(
                view.local_next_namespace(node),
                doc.storage_next_namespace(node)
            );
        }
        assert!((0..added).any(|node| view.local_doctype_info(node).is_some()));
        assert_eq!(view.local_entity_origin(added), None);
        assert_eq!(view.local_doctype_info(added), None);
        assert_eq!(view.local_first_namespace(added), None);
        assert_eq!(view.local_next_namespace(added), None);
        assert_eq!(view.local_base_uri(), doc.base_uri());
        #[cfg(feature = "dsig")]
        assert_eq!(view.local_edit_observer(), doc.storage_edit_observer());
        assert_eq!(view.local_declaration(), doc.declaration());
        assert!(view.local_declaration().is_some());
        assert!(view.local_is_unparsed_entity("image"));
        assert!(!view.local_is_unparsed_entity("missing"));
        assert_eq!(
            view.local_unparsed_entity_uri("image"),
            doc.unparsed_entity_uri("image")
        );
        assert!(view.local_unparsed_entity_uri("image").is_some());
        let mut entities = Vec::new();
        view.local_for_each_unparsed_entity(&mut |name, uri| {
            entities.push((name.to_owned(), uri.to_owned()));
        });
        let mut expected_entities = Vec::new();
        doc.for_each_unparsed_entity(&mut |name, uri| {
            expected_entities.push((name.to_owned(), uri.to_owned()));
        });
        assert_eq!(entities.len(), 1);
        assert_eq!(entities, expected_entities);
        let mut declared = Vec::new();
        view.local_for_each_declared_id_attribute(&mut |name| declared.push(name));
        let mut expected_declared = Vec::new();
        doc.raw_for_each_declared_id_attribute(&mut |name| expected_declared.push(name));
        assert_eq!(declared, expected_declared);
        let mut scoped = Vec::new();
        view.local_for_each_scoped_id_attribute(&mut |element, attribute| {
            scoped.push((element, attribute));
        });
        let mut expected_scoped = Vec::new();
        doc.storage_for_each_scoped_id_attribute(&mut |element, attribute| {
            expected_scoped.push((element, attribute));
        });
        assert_eq!(scoped, expected_scoped);
        assert_eq!(
            view.local_implicit_xml_namespace_node(),
            doc.storage_implicit_xml_namespace_node()
        );
        assert_eq!(
            view.local_element_by_id("x"),
            doc.storage_element_by_id("x")
        );
        assert!(view.local_element_by_id("x").is_some());
        assert_eq!(
            view.local_element_by_id("k"),
            doc.storage_element_by_id("k")
        );
    }

    #[test]
    fn added_attributes_have_no_namespaces_in_scope() {
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r xmlns:p='urn:p'/>"))
            .expect("instance XML");
        let owner = doc.document_element().expect("document element").as_node();
        let mut defaults = InheritedDefaults::default();
        let handle = defaults
            .push(owner, None, &CompactString::from("mode"), "far")
            .expect("added attribute");
        let view = defaults.view(&doc).expect("view with an entry");
        let added = view.local_resolve(handle).expect("added position");
        let element = owner.position();
        let count = |node: usize| {
            let mut seen = 0;
            view.local_for_each_namespace_in_scope(node, &mut |_| seen += 1);
            seen
        };
        assert_eq!(
            view.local_namespaces_in_scope(element),
            doc.storage_namespaces_in_scope(element)
        );
        assert_eq!(
            count(element),
            view.local_namespaces_in_scope(element).len()
        );
        assert!(count(element) > 0);
        assert_eq!(view.local_namespaces_in_scope(added), [0_usize; 0]);
        assert_eq!(count(added), 0);
    }
}
