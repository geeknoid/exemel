//! Test-only retained-identity harness; the public consumer API remains reference-first.
#![expect(
    dead_code,
    clippy::expect_used,
    reason = "retained identity regression adapter"
)]
use exemel::dom::{ElementRef, NamespaceRef, Navigator, NavigatorExt, NodeHandle, NodeRef};
use std::fmt;
use std::iter;

use exemel::stream::WriterOptions;
use exemel::{model::ExpandedName, model::NodeKind, model::QName};
use std::borrow::Cow;
use std::cmp::Ordering;
use std::iter::FusedIterator;
#[path = "node_provider.rs"]
pub(crate) mod node_provider;
macro_rules! read_value {
    ($($method:ident -> $result:ty;)*) => {$(
        fn $method(&self, handle: NodeHandle) -> $result {
            self.resolve(handle).expect("valid retained identity").$method()
        }
    )*};
}
pub(crate) trait LegacyNavigator: Navigator {
    fn root_handle(&self) -> NodeHandle {
        self.root().handle()
    }
    read_value! {
        doctype_info -> Option<(&str, Option<&str>, Option<&str>)>;
        kind -> NodeKind;
        expanded_name -> Option<ExpandedName<'_>>;
        qname -> Option<QName<'_>>;
        string_value -> Cow<'_, str>;
        pi_target -> Option<&str>;
        namespace_node_name -> Option<&str>;
        namespace_binding -> Option<(Option<&str>, &str)>;
    }

    fn cursor_parent(&self, c: NodeHandle) -> Option<NodeHandle> {
        node_provider::parent(self, c).expect("valid retained identity")
    }

    fn cursor_first_child(&self, c: NodeHandle) -> Option<NodeHandle> {
        node_provider::first_child(self, c).expect("valid retained identity")
    }

    fn cursor_next_sibling(&self, c: NodeHandle) -> Option<NodeHandle> {
        node_provider::next_sibling(self, c).expect("valid retained identity")
    }

    fn cursor_prev_sibling(&self, c: NodeHandle) -> Option<NodeHandle> {
        node_provider::prev_sibling(self, c).expect("valid retained identity")
    }

    fn cursor_first_attribute(&self, c: NodeHandle) -> Option<NodeHandle> {
        node_provider::first_attribute(self, c).expect("valid retained identity")
    }

    fn attribute_count(&self, c: NodeHandle) -> usize {
        self.resolve(c)
            .expect("valid retained identity")
            .as_element()
            .map_or(0, ElementRef::attribute_count)
    }

    fn cursor_next_attribute(&self, c: NodeHandle) -> Option<NodeHandle> {
        node_provider::next_attribute(self, c).expect("valid retained identity")
    }

    fn cursor_first_namespace(&self, c: NodeHandle) -> Option<NodeHandle> {
        node_provider::first_namespace(self, c).expect("valid retained identity")
    }

    fn cursor_next_namespace(&self, c: NodeHandle) -> Option<NodeHandle> {
        node_provider::next_namespace(self, c).expect("valid retained identity")
    }

    fn cursor_namespace_axis_nodes(&self, c: NodeHandle) -> Option<Vec<NodeHandle>> {
        let node = self.resolve(c).expect("valid identity");
        let element = node.as_element()?;
        let nodes: Vec<_> = element
            .namespaces_in_scope()
            .map(NamespaceRef::as_node)
            .collect();
        (!nodes.is_empty() && nodes.iter().all(|ns| ns.parent() == Some(node)))
            .then(|| nodes.into_iter().map(NodeRef::handle).collect())
    }

    fn same_node(&self, a: NodeHandle, b: NodeHandle) -> bool {
        self.resolve(a).expect("valid identity") == self.resolve(b).expect("valid identity")
    }

    fn document_order(&self, a: NodeHandle, b: NodeHandle) -> Ordering {
        self.resolve(a)
            .expect("valid identity")
            .document_order(self.resolve(b).expect("valid identity"))
            .expect("same source")
    }

    fn namespace_uri(&self, n: NodeHandle) -> Option<&str> {
        self.expanded_name(n).and_then(|e| e.namespace)
    }

    fn local_name(&self, n: NodeHandle) -> Option<&str> {
        self.expanded_name(n).map(|e| e.local)
    }

    fn expanded_name_of_kind(&self, n: NodeHandle, kind: NodeKind) -> Option<ExpandedName<'_>> {
        (self.kind(n) == kind)
            .then(|| self.expanded_name(n))
            .flatten()
    }

    fn node_text(&self, n: NodeHandle) -> Option<String> {
        match self.kind(n) {
            NodeKind::Text
            | NodeKind::CData
            | NodeKind::Comment
            | NodeKind::ProcessingInstruction
            | NodeKind::Attribute => Some(self.string_value(n).into_owned()),
            _ => None,
        }
    }

    fn direct_text(&self, n: NodeHandle) -> Cow<'_, str> {
        let mut output = Cow::Borrowed("");
        let mut child = self.cursor_first_child(n);
        while let Some(node) = child {
            if matches!(self.kind(node), NodeKind::Text | NodeKind::CData) {
                let value = self.string_value(node);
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
            child = self.cursor_next_sibling(node);
        }
        output
    }

    fn attribute(&self, elem: NodeHandle, local: &str) -> Option<String> {
        let mut a = self.cursor_first_attribute(elem);
        while let Some(attr) = a {
            if self
                .expanded_name(attr)
                .is_some_and(|e| e.namespace.is_none() && e.local == local)
            {
                return Some(self.string_value(attr).into_owned());
            }
            a = self.cursor_next_attribute(attr);
        }
        None
    }

    fn display_name(&self, n: NodeHandle) -> Option<String> {
        self.qname(n).map(|q| q.to_string())
    }

    fn cursor_namespaces_in_scope(&self, n: NodeHandle) -> Vec<NodeHandle> {
        self.resolve(n)
            .expect("valid identity")
            .as_element()
            .map_or_else(Vec::new, |element| {
                element
                    .namespaces_in_scope()
                    .map(|ns| ns.as_node().handle())
                    .collect()
            })
    }

    fn cursor_implicit_xml_namespace_node(&self) -> Option<NodeHandle> {
        self.root().child_elements().next().and_then(|element| {
            element
                .namespaces_in_scope()
                .find(|ns| ns.prefix() == Some("xml"))
                .map(|ns| ns.as_node().handle())
        })
    }

    #[rustfmt::skip]
    fn resolve_prefix(&self, elem: NodeHandle, prefix: Option<&str>) -> Option<&str> {
        let target = prefix;
        let mut cur = Some(elem);
        while let Some(n) = cur {
            if self.kind(n) == NodeKind::Element {
                let mut ns = self.cursor_first_namespace(n);
                while let Some(nsnode) = ns {
                    if let Some((p, uri)) = self.namespace_binding(nsnode) {
                        let matches = match prefix {
                            None => p.is_none(),
                            Some(_) => p == target && target.is_some(),
                        };
                        if matches { return Some(uri); } }
                    ns = self.cursor_next_namespace(nsnode);
                }
            }
            cur = self.cursor_parent(n);
        }
        if prefix == Some("xml") {
            return Some("http://www.w3.org/XML/1998/namespace");
        }
        None
    }

    fn document_element_handle(&self) -> Option<NodeHandle> {
        let mut c = self.cursor_first_child(self.root_handle());
        while let Some(n) = c {
            if self.kind(n) == NodeKind::Element {
                return Some(n);
            }
            c = self.cursor_next_sibling(n);
        }
        None
    }

    fn cursor_for_each_descendant(&self, n: NodeHandle, f: &mut dyn FnMut(NodeHandle)) {
        for node in self.resolve(n).expect("valid identity").descendants() {
            f(node.handle());
        }
    }

    fn cursor_for_each_descendant_with_attribute_count(
        &self,
        n: NodeHandle,
        f: &mut dyn FnMut(NodeHandle, usize),
    ) {
        self.resolve(n)
            .expect("valid identity")
            .for_each_descendant_with_attribute_count(|node, count| f(node.handle(), count));
    }

    fn cursor_to_bytes(&self, n: NodeHandle, options: &WriterOptions) -> exemel::Result<Vec<u8>> {
        NavigatorExt::node(self, n)
            .expect("valid identity")
            .to_bytes_with_options(options)
    }

    fn cursor_for_each_namespace_in_scope(&self, n: NodeHandle, f: &mut dyn FnMut(NodeHandle)) {
        if let Some(element) = self.resolve(n).expect("valid identity").as_element() {
            element.for_each_namespace_in_scope(|ns| f(ns.as_node().handle()));
        }
    }

    fn cursor_element_by_id(&self, id: &str) -> Option<NodeHandle> {
        self.element_by_id(id)
            .map(|element| element.as_node().handle())
    }

    fn cursor_element_by_id_in(&self, context: NodeHandle, id: &str) -> Option<NodeHandle> {
        self.resolve(context)
            .expect("valid identity")
            .element_by_id(id)
            .map(|element| element.as_node().handle())
    }

    fn cursor_descendant_nodes(&self, c: NodeHandle) -> Option<Vec<NodeHandle>> {
        Some(
            self.resolve(c)
                .expect("valid identity")
                .descendants()
                .map(NodeRef::handle)
                .collect(),
        )
    }

    fn cursor_descendant_elements_named(
        &self,
        c: NodeHandle,
        name: &str,
        include_self: bool,
    ) -> Option<Vec<NodeHandle>> {
        let node = self.resolve(c).expect("valid identity");
        self.has_element_name_index().then(|| {
            iter::once(node)
                .filter(|_| include_self)
                .chain(node.descendants())
                .filter(|node| {
                    node.is_element()
                        && node
                            .expanded_name()
                            .is_some_and(|expanded| expanded.local == name)
                })
                .map(NodeRef::handle)
                .collect()
        })
    }
}

impl<T: Navigator + ?Sized> LegacyNavigator for T {}

#[derive(Clone)]
pub(crate) struct Named<I>(&'static str, I);
impl<I> fmt::Debug for Named<I> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}
impl<I: Iterator> Iterator for Named<I> {
    type Item = I::Item;
    fn next(&mut self) -> Option<Self::Item> {
        self.1.next()
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.1.size_hint()
    }
}
impl<I: FusedIterator> FusedIterator for Named<I> {}
pub(crate) trait LegacyNavigatorExt: LegacyNavigator {
    fn child_elements(&self, n: NodeHandle) -> impl Iterator<Item = ElementRef<'_, Self>> {
        NavigatorExt::node(self, n)
            .expect("valid identity")
            .child_elements()
    }

    fn descendant_elements_named(
        &self,
        context: NodeHandle,
        name: &str,
        include_self: bool,
    ) -> Option<impl ExactSizeIterator<Item = ElementRef<'_, Self>> + DoubleEndedIterator + '_>
    {
        self.cursor_descendant_elements_named(context, name, include_self)
            .map(|nodes| {
                nodes.into_iter().map(|handle| {
                    NavigatorExt::node(self, handle)
                        .expect("valid indexed identity")
                        .as_element()
                        .expect("indexed element")
                })
            })
    }

    fn cursor_children(
        &self,
        n: NodeHandle,
    ) -> impl FusedIterator<Item = NodeHandle> + fmt::Debug + '_ {
        Named(
            "Children",
            iter::successors(self.cursor_first_child(n), |&node| {
                self.cursor_next_sibling(node)
            }),
        )
    }
    fn cursor_attributes(
        &self,
        n: NodeHandle,
    ) -> impl FusedIterator<Item = NodeHandle> + fmt::Debug + '_ {
        Named(
            "Attributes",
            iter::successors(self.cursor_first_attribute(n), |&node| {
                self.cursor_next_attribute(node)
            }),
        )
    }
    fn cursor_namespaces(
        &self,
        n: NodeHandle,
    ) -> impl FusedIterator<Item = NodeHandle> + fmt::Debug + '_ {
        Named(
            "Namespaces",
            iter::successors(self.cursor_first_namespace(n), |&node| {
                self.cursor_next_namespace(node)
            }),
        )
    }
    fn cursor_ancestors(
        &self,
        n: NodeHandle,
    ) -> impl FusedIterator<Item = NodeHandle> + fmt::Debug + '_ {
        Named(
            "Ancestors",
            iter::successors(self.cursor_parent(n), |&node| self.cursor_parent(node)),
        )
    }
    fn cursor_descendants(
        &self,
        n: NodeHandle,
    ) -> impl FusedIterator<Item = NodeHandle> + fmt::Debug + '_ {
        Named(
            "Descendants",
            NavigatorExt::node(self, n)
                .expect("valid identity")
                .descendants()
                .map(NodeRef::handle),
        )
    }
    fn cursor_child_elements(&self, n: NodeHandle) -> impl Iterator<Item = NodeHandle> + '_ {
        self.cursor_children(n)
            .filter(|&n| self.kind(n) == NodeKind::Element)
    }
    fn cursor_in_document_order(
        &self,
        nodes: impl IntoIterator<Item = NodeHandle>,
    ) -> Vec<NodeHandle> {
        let mut nodes: Vec<_> = nodes.into_iter().collect();
        for &node in &nodes {
            self.resolve(node).expect("valid retained identity");
        }
        nodes.sort_by(|&a, &b| self.document_order(a, b));
        nodes.dedup();
        nodes
    }
}
impl<T: LegacyNavigator + ?Sized> LegacyNavigatorExt for T {}
