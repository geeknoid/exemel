use super::{Navigator, NodeHandle};
use crate::dom::NodeSource;
#[cfg(all(test, feature = "readwrite-dom"))]
use crate::interner::Atom;
#[cfg(any(
    all(test, feature = "readwrite-dom"),
    feature = "readonly-dom",
    all(feature = "xinclude", feature = "readwrite-dom")
))]
use crate::name::ExpandedName;
#[cfg(all(test, feature = "readwrite-dom"))]
use crate::name::QName;
#[cfg(any(all(test, feature = "readwrite-dom"), feature = "readonly-dom"))]
use crate::node::NodeKind;
#[cfg(all(test, feature = "readwrite-dom"))]
use alloc::borrow::Cow;
#[cfg(all(test, feature = "xslt"))]
use alloc::string::String;
#[cfg(any(all(test, feature = "readwrite-dom"), feature = "xpath"))]
use core::cmp::Ordering;

pub(crate) trait LegacyNavigator: Navigator {
    #[cfg(any(
        all(test, feature = "readwrite-dom"),
        feature = "readonly-dom",
        all(feature = "xinclude", feature = "readwrite-dom"),
        feature = "xslt",
        feature = "dsig"
    ))]
    fn root_handle(&self) -> NodeHandle {
        self.storage_handle(self.storage_root())
    }

    #[cfg(any(all(test, feature = "readwrite-dom"), feature = "readonly-dom"))]
    fn doctype_info(&self, c: NodeHandle) -> Option<(&str, Option<&str>, Option<&str>)> {
        self.storage_doctype_info(self.storage_resolve(c).expect("valid retained identity"))
    }

    #[cfg(any(all(test, feature = "readwrite-dom"), feature = "readonly-dom"))]
    fn kind(&self, c: NodeHandle) -> NodeKind {
        self.storage_kind(
            self.storage_resolve(c)
                .expect("valid retained node identity"),
        )
    }

    #[cfg(all(test, any(feature = "readwrite-dom", feature = "xsd")))]
    fn cursor_parent(&self, c: NodeHandle) -> Option<NodeHandle> {
        self.storage_parent(
            self.storage_resolve(c)
                .expect("valid retained node identity"),
        )
        .map(|position| self.storage_handle(position))
    }

    #[cfg(any(all(test, feature = "readwrite-dom"), feature = "readonly-dom"))]
    fn cursor_first_child(&self, c: NodeHandle) -> Option<NodeHandle> {
        self.storage_first_child(
            self.storage_resolve(c)
                .expect("valid retained node identity"),
        )
        .map(|position| self.storage_handle(position))
    }

    #[cfg(any(all(test, feature = "readwrite-dom"), feature = "readonly-dom"))]
    fn cursor_next_sibling(&self, c: NodeHandle) -> Option<NodeHandle> {
        self.storage_next_sibling(
            self.storage_resolve(c)
                .expect("valid retained node identity"),
        )
        .map(|position| self.storage_handle(position))
    }

    #[cfg(all(
        test,
        any(
            feature = "dsig",
            feature = "xslt",
            all(feature = "readwrite-dom", feature = "readonly-dom")
        )
    ))]
    fn cursor_prev_sibling(&self, c: NodeHandle) -> Option<NodeHandle> {
        self.storage_prev_sibling(
            self.storage_resolve(c)
                .expect("valid retained node identity"),
        )
        .map(|position| self.storage_handle(position))
    }

    #[cfg(all(test, any(feature = "readwrite-dom", feature = "xsd")))]
    fn cursor_first_attribute(&self, c: NodeHandle) -> Option<NodeHandle> {
        self.storage_first_attribute(
            self.storage_resolve(c)
                .expect("valid retained node identity"),
        )
        .map(|position| self.storage_handle(position))
    }

    #[cfg(all(test, any(feature = "readwrite-dom", feature = "xsd")))]
    fn cursor_next_attribute(&self, c: NodeHandle) -> Option<NodeHandle> {
        self.storage_next_attribute(
            self.storage_resolve(c)
                .expect("valid retained node identity"),
        )
        .map(|position| self.storage_handle(position))
    }

    #[cfg(all(
        test,
        any(
            feature = "dsig",
            feature = "xslt",
            all(feature = "readwrite-dom", feature = "readonly-dom")
        )
    ))]
    fn cursor_first_namespace(&self, c: NodeHandle) -> Option<NodeHandle> {
        self.storage_first_namespace(
            self.storage_resolve(c)
                .expect("valid retained node identity"),
        )
        .map(|position| self.storage_handle(position))
    }

    #[cfg(all(
        test,
        any(
            feature = "dsig",
            feature = "xslt",
            all(feature = "readwrite-dom", feature = "readonly-dom")
        )
    ))]
    fn cursor_next_namespace(&self, c: NodeHandle) -> Option<NodeHandle> {
        self.storage_next_namespace(
            self.storage_resolve(c)
                .expect("valid retained node identity"),
        )
        .map(|position| self.storage_handle(position))
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn cursor_namespace_axis_nodes(&self, c: NodeHandle) -> Option<&[NodeHandle]> {
        self.kind(c);
        None
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn same_node(&self, a: NodeHandle, b: NodeHandle) -> bool {
        self.storage_same_node(
            self.storage_resolve(a)
                .expect("valid retained node identity"),
            self.storage_resolve(b)
                .expect("valid retained node identity"),
        )
    }

    #[cfg(any(all(test, feature = "readwrite-dom"), feature = "xpath"))]
    fn document_order(&self, a: NodeHandle, b: NodeHandle) -> Ordering {
        self.storage_document_order(
            self.storage_resolve(a)
                .expect("valid retained node identity"),
            self.storage_resolve(b)
                .expect("valid retained node identity"),
        )
    }

    #[cfg(any(
        all(test, feature = "readwrite-dom"),
        feature = "readonly-dom",
        all(feature = "xinclude", feature = "readwrite-dom")
    ))]
    fn expanded_name(&self, c: NodeHandle) -> Option<ExpandedName> {
        self.storage_expanded_name(
            self.storage_resolve(c)
                .expect("valid retained node identity"),
        )
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn qname(&self, c: NodeHandle) -> Option<QName> {
        self.storage_qname(
            self.storage_resolve(c)
                .expect("valid retained node identity"),
        )
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn string_value(&self, c: NodeHandle) -> Cow<'_, str> {
        self.storage_string_value(
            self.storage_resolve(c)
                .expect("valid retained node identity"),
        )
    }

    #[cfg(any(all(test, feature = "readwrite-dom"), feature = "readonly-dom"))]
    fn pi_target(&self, c: NodeHandle) -> Option<&str> {
        self.storage_pi_target(
            self.storage_resolve(c)
                .expect("valid retained node identity"),
        )
    }

    #[cfg(all(test, any(feature = "readwrite-dom", feature = "schematron")))]
    fn namespace_node_name(&self, c: NodeHandle) -> Option<&str> {
        self.storage_namespace_node_name(
            self.storage_resolve(c)
                .expect("valid retained node identity"),
        )
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn namespace_binding(&self, c: NodeHandle) -> Option<(Option<Atom>, Atom)> {
        self.storage_namespace_binding(
            self.storage_resolve(c)
                .expect("valid retained node identity"),
        )
    }

    #[cfg(all(test, any(feature = "xsd", feature = "xslt")))]
    fn namespace_uri(&self, n: NodeHandle) -> Option<&str> {
        self.expanded_name(n)
            .and_then(|e| e.namespace)
            .map(|ns| self.interner().resolve(ns))
    }

    #[cfg(all(
        test,
        any(
            feature = "xsd",
            feature = "xslt",
            all(feature = "schematron", feature = "readwrite-dom"),
            all(feature = "dsig", feature = "readonly-dom")
        )
    ))]
    fn local_name(&self, n: NodeHandle) -> Option<&str> {
        self.expanded_name(n)
            .map(|e| self.interner().resolve(e.local))
    }

    #[cfg(all(test, feature = "xslt"))]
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

    #[cfg(all(test, feature = "xslt"))]
    fn attribute(&self, elem: NodeHandle, local: &str) -> Option<String> {
        let mut a = self.cursor_first_attribute(elem);
        while let Some(attr) = a {
            if self
                .expanded_name(attr)
                .is_some_and(|e| e.namespace.is_none() && self.interner().resolve(e.local) == local)
            {
                return Some(self.string_value(attr).into_owned());
            }
            a = self.cursor_next_attribute(attr);
        }
        None
    }

    #[cfg(all(test, feature = "xslt"))]
    fn display_name(&self, n: NodeHandle) -> Option<String> {
        self.qname(n).map(|q| q.to_display_string(self.interner()))
    }

    #[cfg(any(all(test, feature = "readwrite-dom"), feature = "readonly-dom"))]
    fn document_element_handle(&self) -> Option<NodeHandle> {
        let mut c = self.cursor_first_child(self.root_handle());
        while let Some(n) = c {
            if self.kind(n) == NodeKind::Element {
                return Some(n);
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Dec13 f13dc252282b: The document-element search must advance through siblings.")]
            c = self.cursor_next_sibling(n);
        }
        None
    }

    #[cfg(any(all(test, feature = "readwrite-dom"), feature = "readonly-dom"))]
    fn cursor_element_by_id(&self, id: &str) -> Option<NodeHandle> {
        self.storage_element_by_id(id)
            .map(|position| self.storage_handle(position))
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn cursor_element_by_id_in(&self, context: NodeHandle, id: &str) -> Option<NodeHandle> {
        self.storage_element_by_id_in(
            self.storage_resolve(context)
                .expect("valid retained identity"),
            id,
        )
        .map(|position| self.storage_handle(position))
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn cursor_descendant_nodes(&self, c: NodeHandle) -> Option<&[NodeHandle]> {
        self.kind(c);
        None
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn cursor_descendant_elements_named(
        &self,
        c: NodeHandle,
        name: Atom,
        include_self: bool,
    ) -> Option<&[NodeHandle]> {
        self.kind(c);
        let _ = (name, include_self);
        None
    }
}

impl<T: Navigator + ?Sized> LegacyNavigator for T {}
