//! Checked forwarding for native-backed external test and benchmark providers.
#![allow(
    unused_macros,
    unused_imports,
    dead_code,
    reason = "several targets compile this module, and not every target triggers the lint"
)]

use exemel::dom::{ElementRef, Navigator, NodeAccessError, NodeHandle, NodeRef};
use exemel::model::NodeKind;
use std::collections::HashSet;
use std::iter;

macro_rules! content_link {
    ($($method:ident;)*) => {$(
        pub(crate) fn $method<N: Navigator + ?Sized>(
            source: &N, handle: NodeHandle,
        ) -> Result<Option<NodeHandle>, NodeAccessError> {
            Ok(source.resolve(handle)?.$method().map(|node| node.handle()))
        }
    )*};
}
content_link! { parent; first_child; next_sibling; prev_sibling; }

pub(crate) fn first_attribute<N: Navigator + ?Sized>(
    source: &N,
    handle: NodeHandle,
) -> Result<Option<NodeHandle>, NodeAccessError> {
    Ok(source
        .resolve(handle)?
        .as_element()
        .and_then(ElementRef::first_attribute)
        .map(|attribute| attribute.as_node().handle()))
}

pub(crate) fn next_attribute<N: Navigator + ?Sized>(
    source: &N,
    handle: NodeHandle,
) -> Result<Option<NodeHandle>, NodeAccessError> {
    let node = source.resolve(handle)?;
    if node.kind() != NodeKind::Attribute {
        return Ok(None);
    }
    let Some(parent) = node.parent().and_then(NodeRef::as_element) else {
        return Ok(None);
    };
    let mut attributes = parent.attributes();
    while let Some(attribute) = attributes.next() {
        if attribute.as_node().handle() == handle {
            return Ok(attributes
                .next()
                .map(|attribute| attribute.as_node().handle()));
        }
    }
    Ok(None)
}

pub(crate) fn first_namespace<N: Navigator + ?Sized>(
    source: &N,
    handle: NodeHandle,
) -> Result<Option<NodeHandle>, NodeAccessError> {
    let node = source.resolve(handle)?;
    if let Some(element) = node.as_element() {
        return Ok(element
            .first_namespace()
            .map(|namespace| namespace.as_node().handle()));
    }
    if node.kind() == NodeKind::Document {
        return Ok(node.child_elements().next().and_then(|element| {
            element
                .namespaces_in_scope()
                .find(|namespace| namespace.prefix() == Some("xml"))
                .map(|namespace| namespace.as_node().handle())
        }));
    }
    Ok(None)
}

pub(crate) fn next_namespace<N: Navigator + ?Sized>(
    source: &N,
    handle: NodeHandle,
) -> Result<Option<NodeHandle>, NodeAccessError> {
    let node = source.resolve(handle)?;
    if node.kind() != NodeKind::Namespace {
        return Ok(None);
    }
    let Some(parent) = node.parent().and_then(NodeRef::as_element) else {
        return Ok(None);
    };
    let mut namespaces = parent.namespaces();
    while let Some(namespace) = namespaces.next() {
        if namespace.as_node().handle() == handle {
            return Ok(namespaces
                .next()
                .map(|namespace| namespace.as_node().handle()));
        }
    }
    Ok(None)
}

pub(crate) fn visit(source: &dyn Navigator, visitor: &mut dyn FnMut(NodeHandle)) {
    let root = source.root();
    let mut seen = HashSet::new();
    for node in iter::once(root).chain(root.descendants()) {
        if seen.insert(node.handle()) {
            visitor(node.handle());
        }
        if let Some(element) = node.as_element() {
            for attribute in element.attributes() {
                if seen.insert(attribute.as_node().handle()) {
                    visitor(attribute.as_node().handle());
                }
            }
            for namespace in element.namespaces().chain(element.namespaces_in_scope()) {
                if seen.insert(namespace.as_node().handle()) {
                    visitor(namespace.as_node().handle());
                }
            }
        }
    }
}

macro_rules! provider_values {
    ($this:ident => $source:expr; $($method:ident -> $result:ty;)*) => {$(
        fn $method(&$this, node: exemel::dom::NodeHandle)
            -> core::result::Result<$result, exemel::dom::NodeAccessError>
        {
            Ok(exemel::dom::Navigator::resolve($source, node)?.$method())
        }
    )*};
}
pub(crate) use provider_values;

macro_rules! provider_links {
    ($this:ident => $source:expr; $($method:ident;)*) => {$(
        fn $method(&$this, node: exemel::dom::NodeHandle)
            -> core::result::Result<Option<exemel::dom::NodeHandle>, exemel::dom::NodeAccessError>
        {
            node_provider::$method($source, node)
        }
    )*};
}
pub(crate) use provider_links;

macro_rules! provider_metadata {
    ($this:ident => $source:expr) => {
        fn root_handle(&$this) -> exemel::dom::NodeHandle {
            exemel::dom::Navigator::root($source).handle()
        }
        fn base_uri(&$this) -> Option<&str> {
            exemel::dom::Navigator::base_uri($source)
        }
        fn declaration(&$this) -> Option<&exemel::model::Declaration> {
            exemel::dom::Navigator::declaration($source)
        }
        fn doctype_info(&$this, node: exemel::dom::NodeHandle)
            -> core::result::Result<Option<(&str, Option<&str>, Option<&str>)>, exemel::dom::NodeAccessError>
        {
            Ok(exemel::dom::Navigator::resolve($source, node)?.doctype_info())
        }
        fn is_unparsed_entity(&$this, name: &str) -> bool {
            exemel::dom::Navigator::is_unparsed_entity($source, name)
        }
        fn unparsed_entity_uri(&$this, name: &str) -> Option<&str> {
            exemel::dom::Navigator::unparsed_entity_uri($source, name)
        }
        fn for_each_unparsed_entity(&$this, visitor: &mut dyn FnMut(&str, &str)) {
            exemel::dom::Navigator::for_each_unparsed_entity($source, visitor);
        }
        fn for_each_declared_id_attribute<'a>(&'a $this, visitor: &mut dyn FnMut(exemel::model::ExpandedName<'a>)) {
            exemel::dom::Navigator::for_each_declared_id_attribute($source, visitor);
        }
        fn same_node(&$this, a: exemel::dom::NodeHandle, b: exemel::dom::NodeHandle)
            -> core::result::Result<bool, exemel::dom::NodeAccessError>
        {
            let first = exemel::dom::Navigator::resolve($source, a)?;
            let second = exemel::dom::Navigator::resolve($source, b)?;
            Ok(first == second)
        }
        fn document_order(&$this, a: exemel::dom::NodeHandle, b: exemel::dom::NodeHandle)
            -> core::result::Result<std::cmp::Ordering, exemel::dom::NodeAccessError>
        {
            exemel::dom::Navigator::resolve($source, a)?
                .document_order(exemel::dom::Navigator::resolve($source, b)?)
        }
    };
}
pub(crate) use provider_metadata;

macro_rules! provider_reads {
    ($this:ident => $source:expr) => {
        provider_values! {
            $this => $source;
            kind -> exemel::model::NodeKind;
            expanded_name -> Option<exemel::model::ExpandedName<'_>>;
            qname -> Option<exemel::model::QName<'_>>;
            string_value -> std::borrow::Cow<'_, str>;
            pi_target -> Option<&str>;
            namespace_node_name -> Option<&str>;
            namespace_binding -> Option<(Option<&str>, &str)>;
        }
        provider_links! {
            $this => $source;
            parent;
            first_child;
            next_sibling;
            prev_sibling;
            first_attribute;
            next_attribute;
            first_namespace;
            next_namespace;
        }
    };
}
pub(crate) use provider_reads;
