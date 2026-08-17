use super::{NodeAccessError, NodeHandle};
use crate::public_names::{ExpandedName, QName};
use crate::{Declaration, NodeKind};
use alloc::borrow::Cow;
use alloc::vec::Vec;
use core::cmp::Ordering;

/// A trait for your own XML tree, so that the navigation API of this module can read it.
///
/// Implement `NodeProvider` for a tree that this crate did not build. Then wrap the tree in a
/// [`SourceDocument`](super::SourceDocument). The wrapper gives your tree the same navigation API
/// as a parsed document. `Document` and `ReadOnlyDocument` do not need this trait.
///
/// Each node of your tree needs a [`NodeHandle`]. Make the handles with a
/// [`DocumentIdentity`](super::DocumentIdentity). One identity makes the handles for one tree. A
/// provider can use more than one identity for separate trees. Because `&P` also implements
/// `NodeProvider`, a `SourceDocument` can own the provider or borrow it.
///
/// # Rules for implementations
///
/// - Every method that takes a handle must return [`NodeAccessError::InvalidHandle`] for a handle
///   from another source. It must also return this error for a node that `visit_nodes` does not
///   report.
/// - The handles, the links between nodes, the names, and the document metadata must not change
///   while a `SourceDocument` borrows or owns the provider. Interior mutability must not break this
///   rule.
/// - Names and text borrow the provider.
///
/// If a provider breaks these rules after [`SourceDocument::new`](super::SourceDocument::new)
/// returns, navigation panics.
///
/// # Examples
///
/// This provider stores the document `<greeting>hello</greeting>`:
///
/// ```
/// use std::borrow::Cow;
///
/// use exemel::dom::{
///     DocumentIdentity, NavigatorExt, NodeAccessError, NodeHandle, NodeProvider, SourceDocument,
/// };
/// use exemel::model::{ExpandedName, NodeKind, QName};
///
/// /// The result of a method that returns a link to another node.
/// type Link = Result<Option<NodeHandle>, NodeAccessError>;
///
/// /// Stores `<greeting>hello</greeting>` as three nodes: the document node (index 0),
/// /// the element (index 1), and the text (index 2).
/// struct Greeting {
///     identity: DocumentIdentity,
///     root: NodeHandle,
/// }
///
/// impl Greeting {
///     fn new() -> Result<Self, NodeAccessError> {
///         let identity = DocumentIdentity::new()?;
///         let root = identity.handle(0)?;
///         Ok(Self { identity, root })
///     }
///
///     /// Checks that `node` is one of the three nodes and returns its index.
///     fn index(&self, node: NodeHandle) -> Result<usize, NodeAccessError> {
///         self.identity.resolve(node, 3)
///     }
///
///     fn link(&self, index: u32) -> Link {
///         self.identity.handle(index).map(Some)
///     }
/// }
///
/// impl NodeProvider for Greeting {
///     fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
///         for index in 0..3 {
///             if let Ok(node) = self.identity.handle(index) {
///                 visitor(node);
///             }
///         }
///     }
///
///     fn root_handle(&self) -> NodeHandle {
///         self.root
///     }
///
///     fn kind(&self, node: NodeHandle) -> Result<NodeKind, NodeAccessError> {
///         Ok([NodeKind::Document, NodeKind::Element, NodeKind::Text][self.index(node)?])
///     }
///
///     fn parent(&self, node: NodeHandle) -> Link {
///         match self.index(node)? {
///             0 => Ok(None),
///             1 => self.link(0),
///             _ => self.link(1),
///         }
///     }
///
///     fn first_child(&self, node: NodeHandle) -> Link {
///         match self.index(node)? {
///             0 => self.link(1),
///             1 => self.link(2),
///             _ => Ok(None),
///         }
///     }
///
///     // This tree has no siblings, attributes, or namespace nodes.
///     fn next_sibling(&self, node: NodeHandle) -> Link {
///         self.index(node).map(|_| None)
///     }
///     fn prev_sibling(&self, node: NodeHandle) -> Link {
///         self.index(node).map(|_| None)
///     }
///     fn first_attribute(&self, node: NodeHandle) -> Link {
///         self.index(node).map(|_| None)
///     }
///     fn next_attribute(&self, node: NodeHandle) -> Link {
///         self.index(node).map(|_| None)
///     }
///     fn first_namespace(&self, node: NodeHandle) -> Link {
///         self.index(node).map(|_| None)
///     }
///     fn next_namespace(&self, node: NodeHandle) -> Link {
///         self.index(node).map(|_| None)
///     }
///
///     fn expanded_name(
///         &self,
///         node: NodeHandle,
///     ) -> Result<Option<ExpandedName<'_>>, NodeAccessError> {
///         Ok((self.index(node)? == 1).then(|| ExpandedName::local("greeting")))
///     }
///
///     fn qname(&self, node: NodeHandle) -> Result<Option<QName<'_>>, NodeAccessError> {
///         Ok((self.index(node)? == 1).then(|| QName::local("greeting")))
///     }
///
///     // All three nodes contain the same text.
///     fn string_value(&self, node: NodeHandle) -> Result<Cow<'_, str>, NodeAccessError> {
///         self.index(node).map(|_| Cow::Borrowed("hello"))
///     }
///
///     fn pi_target(&self, node: NodeHandle) -> Result<Option<&str>, NodeAccessError> {
///         self.index(node).map(|_| None)
///     }
///
///     fn namespace_node_name(&self, node: NodeHandle) -> Result<Option<&str>, NodeAccessError> {
///         self.index(node).map(|_| None)
///     }
///
///     fn namespace_binding(
///         &self,
///         node: NodeHandle,
///     ) -> Result<Option<(Option<&str>, &str)>, NodeAccessError> {
///         self.index(node).map(|_| None)
///     }
/// }
///
/// let doc = SourceDocument::new(Greeting::new()?)?;
/// let greeting = doc.document_element().ok_or("missing greeting")?;
/// assert_eq!(greeting.local_name(), "greeting");
/// assert_eq!(greeting.as_node().string_value(), "hello");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub trait NodeProvider {
    /// Calls `visitor` once for each node of the provider.
    ///
    /// Report every node, including detached nodes, namespace nodes, and the nodes of other trees
    /// in the provider.
    fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle));

    /// Returns the handle of the root node of the main tree.
    ///
    /// `visit_nodes` must report this handle.
    fn root_handle(&self) -> NodeHandle;

    /// Returns the kind of a node.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another source, or if
    /// `visit_nodes` does not report it.
    fn kind(&self, node: NodeHandle) -> Result<NodeKind, NodeAccessError>;

    /// Returns the parent of a node, or `None` for a root node.
    ///
    /// The parent of an attribute or a namespace node is its element.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another source, or if
    /// `visit_nodes` does not report it.
    fn parent(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError>;

    /// Returns the first child of a node, or `None` if the node has no children.
    ///
    /// Attributes and namespace nodes are not children.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another source, or if
    /// `visit_nodes` does not report it.
    fn first_child(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError>;

    /// Returns the next sibling of a node, or `None` if the node is the last child.
    ///
    /// Attributes and namespace nodes have no siblings. Return `None` for them.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another source, or if
    /// `visit_nodes` does not report it.
    fn next_sibling(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError>;

    /// Returns the previous sibling of a node, or `None` if the node is the first child.
    ///
    /// Attributes and namespace nodes have no siblings. Return `None` for them.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another source, or if
    /// `visit_nodes` does not report it.
    fn prev_sibling(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError>;

    /// Returns the first attribute of an element, or `None` if the node has no attributes.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another source, or if
    /// `visit_nodes` does not report it.
    fn first_attribute(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError>;

    /// Returns the attribute after an attribute, or `None` if no attribute follows.
    ///
    /// Return `None` for nodes that are not attributes.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another source, or if
    /// `visit_nodes` does not report it.
    fn next_attribute(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError>;

    /// Returns the first namespace node that an element declares, or `None` if it declares none.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another source, or if
    /// `visit_nodes` does not report it.
    fn first_namespace(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError>;

    /// Returns the namespace node after a namespace node, or `None` if no namespace node follows.
    ///
    /// Return `None` for nodes that are not namespace nodes.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another source, or if
    /// `visit_nodes` does not report it.
    fn next_namespace(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError>;

    /// Returns the namespace URI and the local name of an element or an attribute.
    ///
    /// Return `None` for other kinds of nodes.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another source, or if
    /// `visit_nodes` does not report it.
    fn expanded_name(&self, node: NodeHandle) -> Result<Option<ExpandedName<'_>>, NodeAccessError>;

    /// Returns the prefix and the local name of an element or an attribute.
    ///
    /// Return `None` for other kinds of nodes.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another source, or if
    /// `visit_nodes` does not report it.
    fn qname(&self, node: NodeHandle) -> Result<Option<QName<'_>>, NodeAccessError>;

    /// Returns the `XPath` string value of a node.
    ///
    /// For a document node or an element, this is the text of all text descendants in document
    /// order. For other nodes, it is the value of the node.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another source, or if
    /// `visit_nodes` does not report it.
    fn string_value(&self, node: NodeHandle) -> Result<Cow<'_, str>, NodeAccessError>;

    /// Returns the target of a processing instruction.
    ///
    /// Return `None` for other kinds of nodes.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another source, or if
    /// `visit_nodes` does not report it.
    fn pi_target(&self, node: NodeHandle) -> Result<Option<&str>, NodeAccessError>;

    /// Returns the prefix of a namespace node.
    ///
    /// For the default namespace, the method can return `None`.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another source, or if
    /// `visit_nodes` does not report it.
    fn namespace_node_name(&self, node: NodeHandle) -> Result<Option<&str>, NodeAccessError>;

    /// Returns the prefix and the namespace URI of a namespace node.
    ///
    /// Return `None` for other kinds of nodes.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another source, or if
    /// `visit_nodes` does not report it.
    fn namespace_binding(
        &self,
        node: NodeHandle,
    ) -> Result<Option<(Option<&str>, &str)>, NodeAccessError>;

    /// Returns `true` if `a` and `b` identify the same node.
    ///
    /// The default implementation checks both handles and then compares them.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if one of the handles belongs to another source,
    /// or if `visit_nodes` does not report it.
    fn same_node(&self, a: NodeHandle, b: NodeHandle) -> Result<bool, NodeAccessError> {
        self.kind(a)?;
        self.kind(b)?;
        Ok(a == b)
    }

    /// Compares the positions of `a` and `b` in document order.
    ///
    /// The default implementation checks both handles and then compares the handles. Override this
    /// method if the order of the handles is not the document order. For example, a provider that
    /// joins trees with different identities must override it.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if one of the handles belongs to another source,
    /// or if `visit_nodes` does not report it.
    fn document_order(&self, a: NodeHandle, b: NodeHandle) -> Result<Ordering, NodeAccessError> {
        self.kind(a)?;
        self.kind(b)?;
        Ok(a.cmp(&b))
    }

    /// Returns the URI of the source of the main document, or `None` if the URI is not known.
    ///
    /// The value does not include `xml:base` attributes or the origins of external entities. The
    /// default implementation returns `None`.
    fn base_uri(&self) -> Option<&str> {
        None
    }

    /// Returns the XML declaration of the document, or `None` if it has none.
    ///
    /// The default implementation returns `None`.
    fn declaration(&self) -> Option<&Declaration> {
        None
    }

    /// Returns the name, the public identifier, and the system identifier of a document type node.
    ///
    /// The default implementation checks the handle and returns `None`. A provider with document
    /// type nodes must override this method. Otherwise the writers and the copies lose these
    /// details.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if the handle belongs to another source, or if
    /// `visit_nodes` does not report it.
    #[expect(
        clippy::type_complexity,
        reason = "matches the DOM's borrowed doctype metadata tuple"
    )]
    fn doctype_info(
        &self,
        node: NodeHandle,
    ) -> Result<Option<(&str, Option<&str>, Option<&str>)>, NodeAccessError> {
        self.kind(node)?;
        Ok(None)
    }

    /// Returns `true` if the DTD declares an unparsed entity with this name.
    ///
    /// The default implementation calls [`Self::unparsed_entity_uri`].
    fn is_unparsed_entity(&self, name: &str) -> bool {
        self.unparsed_entity_uri(name).is_some()
    }

    /// Returns the system identifier of an unparsed entity, or `None` if the DTD does not declare
    /// it.
    ///
    /// The default implementation returns `None`.
    fn unparsed_entity_uri(&self, _name: &str) -> Option<&str> {
        None
    }

    /// Calls `visitor` with the name and the system identifier of each unparsed entity.
    ///
    /// Copies of the document use this method. A provider with unparsed entities must implement it
    /// together with [`Self::unparsed_entity_uri`]. The default implementation does nothing.
    fn for_each_unparsed_entity(&self, _visitor: &mut dyn FnMut(&str, &str)) {}

    /// Calls `visitor` with the name of each attribute that the document declares as an ID.
    ///
    /// Copies of the document use this method. The `xml:id` attribute is always an ID and needs no
    /// declaration. The default implementation does nothing.
    fn for_each_declared_id_attribute<'a>(&'a self, _visitor: &mut dyn FnMut(ExpandedName<'a>)) {}

    /// Returns the first element in the main tree with an ID attribute that has the value `id`.
    ///
    /// The default implementation searches the tree that holds [`Self::root_handle`]. It looks for
    /// an attribute with the local name `id`, such as `id` or `xml:id`, or with a declared ID name.
    /// Override this method to use your own index.
    ///
    /// # Errors
    ///
    /// Returns the errors of the provider methods that the search calls.
    fn element_by_id(&self, id: &str) -> Result<Option<NodeHandle>, NodeAccessError> {
        self.element_by_id_in(self.root_handle(), id)
    }

    /// Returns the first element with an ID attribute that has the value `id`, in the tree that
    /// holds `context`.
    ///
    /// The default implementation follows the same rules as [`Self::element_by_id`].
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] if `context` belongs to another source. Returns
    /// the errors of the provider methods that the search calls. Returns
    /// [`NodeAccessError::CapacityExceeded`] if the search cannot get memory.
    fn element_by_id_in(
        &self,
        context: NodeHandle,
        id: &str,
    ) -> Result<Option<NodeHandle>, NodeAccessError> {
        self.kind(context)?;
        let mut root = context;
        while let Some(parent) = self.parent(root)? {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Deleting root advancement makes the ancestor search repeat the same parent indefinitely.")]
            root = parent;
        }
        let mut pending = Vec::new();
        let mut current = Some(root);
        while let Some(node) = current {
            if self.kind(node)? == NodeKind::Element {
                let mut attribute = self.first_attribute(node)?;
                while let Some(attr) = attribute {
                    let name = self.expanded_name(attr)?;
                    let mut declared = false;
                    self.for_each_declared_id_attribute(&mut |id_name| {
                        declared |= name == Some(id_name);
                    });
                    if (declared || self.qname(attr)?.is_some_and(|name| name.local == "id"))
                        && self.string_value(attr)? == id
                    {
                        return Ok(Some(node));
                    }
                    // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The attribute walk must advance to terminate.")]
                    attribute = self.next_attribute(attr)?;
                }
            }
            if node != root
                && let Some(sibling) = self.next_sibling(node)?
            {
                NodeAccessError::reserved(pending.try_reserve(1), "external source ID traversal")?;
                pending.push(sibling);
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The descendant walk must advance to terminate.")]
            current = self.first_child(node)?.or_else(|| pending.pop());
        }
        Ok(None)
    }
}

macro_rules! forward_checked {
    ($($name:ident -> $result:ty;)*) => {$(
        fn $name(&self, node: NodeHandle) -> Result<$result, NodeAccessError> {
            (**self).$name(node)
        }
    )*};
}

impl<P: NodeProvider + ?Sized> NodeProvider for &P {
    fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
        (**self).visit_nodes(visitor);
    }
    fn root_handle(&self) -> NodeHandle {
        (**self).root_handle()
    }
    forward_checked! {
        kind -> NodeKind;
        parent -> Option<NodeHandle>;
        first_child -> Option<NodeHandle>;
        next_sibling -> Option<NodeHandle>;
        prev_sibling -> Option<NodeHandle>;
        first_attribute -> Option<NodeHandle>;
        next_attribute -> Option<NodeHandle>;
        first_namespace -> Option<NodeHandle>;
        next_namespace -> Option<NodeHandle>;
        expanded_name -> Option<ExpandedName<'_>>;
        qname -> Option<QName<'_>>;
        string_value -> Cow<'_, str>;
        pi_target -> Option<&str>;
        namespace_node_name -> Option<&str>;
        namespace_binding -> Option<(Option<&str>, &str)>;
        doctype_info -> Option<(&str, Option<&str>, Option<&str>)>;
    }
    fn same_node(&self, a: NodeHandle, b: NodeHandle) -> Result<bool, NodeAccessError> {
        (**self).same_node(a, b)
    }
    fn document_order(&self, a: NodeHandle, b: NodeHandle) -> Result<Ordering, NodeAccessError> {
        (**self).document_order(a, b)
    }
    fn base_uri(&self) -> Option<&str> {
        (**self).base_uri()
    }
    fn declaration(&self) -> Option<&Declaration> {
        (**self).declaration()
    }
    fn is_unparsed_entity(&self, name: &str) -> bool {
        (**self).is_unparsed_entity(name)
    }
    fn unparsed_entity_uri(&self, name: &str) -> Option<&str> {
        (**self).unparsed_entity_uri(name)
    }
    fn for_each_unparsed_entity(&self, visitor: &mut dyn FnMut(&str, &str)) {
        (**self).for_each_unparsed_entity(visitor);
    }
    fn for_each_declared_id_attribute<'a>(&'a self, visitor: &mut dyn FnMut(ExpandedName<'a>)) {
        (**self).for_each_declared_id_attribute(visitor);
    }
    fn element_by_id(&self, id: &str) -> Result<Option<NodeHandle>, NodeAccessError> {
        (**self).element_by_id(id)
    }
    fn element_by_id_in(
        &self,
        context: NodeHandle,
        id: &str,
    ) -> Result<Option<NodeHandle>, NodeAccessError> {
        (**self).element_by_id_in(context, id)
    }
}
