//! Known-kind factories do not expose edits intended for other node kinds.
//!
//! ```compile_fail
//! use exemel::dom::Document;
//! let mut doc = Document::new().unwrap();
//! doc.create_text("value").unwrap().set_attribute("a", "b");
//! ```
//!
//! ```compile_fail
//! use exemel::dom::Document;
//! let mut doc = Document::new().unwrap();
//! doc.root_mut().set_value("not a document value");
//! ```
//!
//! ```compile_fail
//! use exemel::dom::Document;
//! let mut doc = Document::new().unwrap();
//! doc.create_comment("comment").unwrap().append_element("child");
//! ```

use core::fmt;

use crate::NodeKind;

use crate::stream::adapters::EventReader;

use super::mutable_navigation::mutable_navigation;
use super::{
    CDataHandle, CDataRef, CommentHandle, CommentRef, DocumentHandle, DocumentRef,
    DocumentTypeHandle, DocumentTypeRef, ElementMut, NamespaceHandle, NamespaceRef,
    NodeAccessError, NodeHandle, NodeMut, ProcessingInstructionHandle, ProcessingInstructionRef,
    TextHandle, TextRef,
};

macro_rules! mutable_conversions {
    ($name:ident, $view:ident, $conversion:ident, $borrow:ident) => {
        impl<'a> From<$name<'a>> for NodeMut<'a> {
            fn from(node: $name<'a>) -> Self {
                node.into_node()
            }
        }

        impl<'a> TryFrom<NodeMut<'a>> for $name<'a> {
            type Error = NodeAccessError;

            fn try_from(node: NodeMut<'a>) -> Result<Self, Self::Error> {
                node.$conversion()
            }
        }

        impl<'a> From<$name<'a>> for $view<'a, super::Document> {
            fn from(node: $name<'a>) -> Self {
                node.into_ref()
            }
        }

        impl<'a> $name<'a> {
            /// Returns a shorter-lived view of the same node, with the same kind.
            pub fn reborrow(&mut self) -> $name<'_> {
                $name::new(self.node.reborrow())
            }

            /// Converts this view into a read-only reference with the same lifetime.
            #[must_use]
            pub fn into_ref(self) -> $view<'a, super::Document> {
                self.node
                    .into_ref()
                    .$borrow()
                    .expect("stored node retains its kind")
            }
        }
    };
}

pub(super) use mutable_conversions;

macro_rules! typed_node_mut {
    ($name:ident, $view:ident, $kind:ident, $conversion:ident, $borrow:ident, $borrow_mut:ident,
     $handle:ty, $retain:path, $description:literal) => {
        #[doc = $description]
        pub struct $name<'a> {
            node: NodeMut<'a>,
        }

        impl fmt::Debug for $name<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_tuple(stringify!($name))
                    .field(&self.as_ref())
                    .finish()
            }
        }

        impl<'a> $name<'a> {
            mutable_navigation! {
                parent, into_parent;
                first_child, into_first_child;
                last_child, into_last_child;
                next_sibling, into_next_sibling;
                prev_sibling, into_prev_sibling;
            }

            pub(super) fn new(node: NodeMut<'a>) -> Self {
                Self { node }
            }

            /// Returns a read-only reference to this node.
            #[must_use]
            pub fn as_ref(&self) -> $view<'_, super::Document> {
                self.node
                    .as_ref()
                    .$borrow()
                    .expect("stored node retains its kind")
            }

            /// Returns the handle of this node and keeps this view.
            #[must_use]
            pub fn handle(&self) -> $handle {
                $retain(self.node.handle())
            }

            /// Ends this view and returns the handle of its node.
            #[must_use]
            pub fn into_handle(self) -> $handle {
                self.handle()
            }

            /// Converts this view into a [`NodeMut`] that works with every node kind.
            #[must_use]
            pub fn into_node(self) -> NodeMut<'a> {
                self.node
            }

            /// Returns a shorter-lived [`NodeMut`] view of this node.
            pub fn as_node_mut(&mut self) -> NodeMut<'_> {
                self.node.reborrow()
            }
        }

        impl<'a> NodeMut<'a> {
            #[doc = concat!("Converts this view into a [`", stringify!($name), "`].")]
            ///
            /// # Errors
            ///
            /// Returns [`NodeAccessError::WrongKind`] if the node has another kind.
            pub fn $conversion(self) -> Result<$name<'a>, NodeAccessError> {
                let actual = self.kind();
                if actual != NodeKind::$kind {
                    return Err(NodeAccessError::WrongKind {
                        expected: NodeKind::$kind,
                        actual,
                    });
                }
                Ok($name::new(self))
            }

            #[doc = concat!("Returns a temporary [`", stringify!($name), "`] view of this node.")]
            ///
            /// The returned view borrows this view. This view becomes usable again when the
            /// returned view ends.
            ///
            /// # Errors
            ///
            /// Returns [`NodeAccessError::WrongKind`] if the node has another kind. This view
            /// stays usable.
            pub fn $borrow_mut(&mut self) -> Result<$name<'_>, NodeAccessError> {
                self.reborrow().$conversion()
            }
        }

        mutable_conversions!($name, $view, $conversion, $borrow);
    };
}

typed_node_mut!(
    DocumentMut,
    DocumentRef,
    Document,
    into_document,
    as_document,
    as_document_mut,
    DocumentHandle,
    DocumentHandle::new,
    r##"An exclusive view of the document node of an editable [`Document`].

The document node is the root of the tree. It holds the document element, and the comments and
processing instructions outside the document element. Get a view from
[`Document::root_mut`](crate::dom::Document::root_mut). A `DocumentMut` has the child-building
methods of [`NodeMut`], and it dereferences to `NodeMut` for read methods.

# Examples

```
use exemel::dom::Document;

let mut doc = Document::new()?;
let note = doc.create_comment("generated")?.into_handle();
let mut root = doc.root_mut();
root.append_child(note)?;
root.append_element("config")?.set_attribute("version", "2")?;
assert_eq!(doc.to_xml_string()?, r#"<!--generated--><config version="2"></config>"#);
# Ok::<(), Box<dyn std::error::Error>>(())
```

[`Document`]: crate::dom::Document"##
);
typed_node_mut!(
    NamespaceMut,
    NamespaceRef,
    Namespace,
    into_namespace,
    as_namespace,
    as_namespace_mut,
    NamespaceHandle,
    NamespaceHandle::new,
    r##"An exclusive view of one namespace node in an editable [`Document`].

A namespace node is a namespace declaration on an element, such as `xmlns:p="urn:p"`. It
belongs to the element, but it is not a child of the element. Get a view from
[`NodeMut::into_namespace`]. For edits such as [`NodeMut::detach`], convert the view with
[`as_node_mut`](Self::as_node_mut) or [`into_node`](Self::into_node).

# Examples

Remove an unused namespace declaration:

```
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;

let mut doc = Document::parse(StringEventReader::from_str(r#"<r xmlns:old="urn:old"/>"#))?;
let r = doc.document_element().ok_or("missing r")?;
let declaration = r.namespaces().next().ok_or("missing declaration")?.handle();

let mut namespace = doc.edit(declaration)?.into_namespace()?;
assert_eq!(namespace.as_ref().uri(), "urn:old");
namespace.as_node_mut().detach()?;
assert_eq!(doc.to_xml_string()?, "<r></r>");
# Ok::<(), Box<dyn std::error::Error>>(())
```

[`Document`]: crate::dom::Document"##
);
typed_node_mut!(
    DocumentTypeMut,
    DocumentTypeRef,
    DocumentType,
    into_document_type,
    as_document_type,
    as_document_type_mut,
    DocumentTypeHandle,
    DocumentTypeHandle::new,
    r#""An exclusive view of the document type node in an editable [`Document`].

The document type node stands for the `<!DOCTYPE ...>` declaration. It is a child of the
document node. Get a view from [`NodeMut::into_document_type`]. For edits such as
[`NodeMut::detach`], convert the view with [`as_node_mut`](Self::as_node_mut) or
[`into_node`](Self::into_node).

# Examples

Remove the document type declaration:

```
use exemel::dom::Document;
use exemel::model::NodeKind;
use exemel::stream::adapters::StringEventReader;

let mut doc = Document::parse(StringEventReader::from_str("<!DOCTYPE note><note/>"))?;
let doctype = doc
    .root()
    .as_node().children()
    .find(|node| node.kind() == NodeKind::DocumentType)
    .ok_or("missing doctype")?
    .handle();

doc.edit(doctype)?.into_document_type()?.as_node_mut().detach()?;
assert_eq!(doc.to_xml_string()?, "<note></note>");
# Ok::<(), Box<dyn std::error::Error>>(())
```

[`Document`]: crate::dom::Document"#
);
typed_node_mut!(
    TextMut,
    TextRef,
    Text,
    into_text,
    as_text,
    as_text_mut,
    TextHandle,
    TextHandle::new,
    r#""An exclusive view of one text node in an editable [`Document`].

Get a view from [`Document::create_text`](crate::dom::Document::create_text),
[`ElementMut::set_text_node`], [`NodeMut::append_text`], or [`NodeMut::into_text`]. Change
the text with [`set_data`](Self::set_data) or [`set_value`](Self::set_value). The node keeps
its identity.

# Examples

```
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;

let mut doc = Document::parse(StringEventReader::from_str("<p>Helo</p>"))?;
let p = doc.document_element().ok_or("missing p")?.handle();

let first = doc.edit(p)?.into_first_child().map_err(|_| "missing text")?;
let mut text = first.into_text()?;
text.set_data("Hello")?;
assert_eq!(doc.to_xml_string()?, "<p>Hello</p>");
# Ok::<(), Box<dyn std::error::Error>>(())
```

[`Document`]: crate::dom::Document"#
);
typed_node_mut!(
    CDataMut,
    CDataRef,
    CData,
    into_cdata,
    as_cdata,
    as_cdata_mut,
    CDataHandle,
    CDataHandle::new,
    r#""An exclusive view of one CDATA section in an editable [`Document`].

A CDATA section is text that the writer does not escape. It is written as
`<![CDATA[...]]>`. Get a view from
[`Document::create_cdata`](crate::dom::Document::create_cdata) or [`NodeMut::into_cdata`].

# Examples

```
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;

let mut doc = Document::parse(StringEventReader::from_str("<code/>"))?;
let code = doc.document_element().ok_or("missing code")?.handle();

let cdata = doc.create_cdata("a < b")?.into_handle();
doc.edit_element(code)?.append_child(cdata)?;
assert_eq!(doc.to_xml_string()?, "<code><![CDATA[a < b]]></code>");
# Ok::<(), Box<dyn std::error::Error>>(())
```

[`Document`]: crate::dom::Document"#
);
typed_node_mut!(
    CommentMut,
    CommentRef,
    Comment,
    into_comment,
    as_comment,
    as_comment_mut,
    CommentHandle,
    CommentHandle::new,
    r#""An exclusive view of one comment in an editable [`Document`].

Get a view from [`Document::create_comment`](crate::dom::Document::create_comment) or
[`NodeMut::into_comment`]. Change the text with [`set_data`](Self::set_data).

# Examples

```
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;

let mut doc = Document::parse(StringEventReader::from_str("<r><!--draft--></r>"))?;
let r = doc.document_element().ok_or("missing r")?.handle();

let first = doc.edit(r)?.into_first_child().map_err(|_| "missing comment")?;
first.into_comment()?.set_data("final")?;
assert_eq!(doc.to_xml_string()?, "<r><!--final--></r>");
# Ok::<(), Box<dyn std::error::Error>>(())
```

[`Document`]: crate::dom::Document"#
);
typed_node_mut!(
    ProcessingInstructionMut,
    ProcessingInstructionRef,
    ProcessingInstruction,
    into_processing_instruction,
    as_processing_instruction,
    as_processing_instruction_mut,
    ProcessingInstructionHandle,
    ProcessingInstructionHandle::new,
    r##"An exclusive view of one processing instruction in an editable [`Document`].

A processing instruction is a note for an application, such as
`<?xml-stylesheet href="a.css"?>`. It has a target (`xml-stylesheet`) and data. Get a view
from [`Document::create_pi`](crate::dom::Document::create_pi) or
[`NodeMut::into_processing_instruction`]. [`set_data`](Self::set_data) replaces the data and
keeps the target.

# Examples

```
use exemel::dom::Document;

let mut doc = Document::new()?;
let mut pi = doc.create_pi("xml-stylesheet", r#"href="a.css""#)?;
pi.set_data(r#"href="b.css""#)?;
let pi = pi.into_handle();

let mut root = doc.root_mut();
root.append_child(pi)?;
root.append_element("page")?;
assert_eq!(doc.to_xml_string()?, r#"<?xml-stylesheet href="b.css"?><page></page>"#);
# Ok::<(), Box<dyn std::error::Error>>(())
```

[`Document`]: crate::dom::Document"##
);

macro_rules! character_edits {
    ($($name:ident),+ $(,)?) => {
        $(impl $name<'_> {
            /// Replaces the character data of this node.
            ///
            /// For a processing instruction, the method replaces the data and keeps the target.
            /// The node keeps its identity.
            ///
            /// # Errors
            ///
            /// Returns [`NodeAccessError::CapacityExceeded`] if the text storage is full. The
            /// data does not change.
            pub fn set_data(&mut self, data: impl AsRef<str>) -> Result<(), NodeAccessError> {
                self.node.set_value(data.as_ref())
            }

            /// Replaces the character data of this node with the [`Display`](fmt::Display) text
            /// of `value`.
            ///
            /// # Errors
            ///
            /// Returns [`NodeAccessError::CapacityExceeded`] if the text storage is full. The
            /// data does not change.
            pub fn set_value(&mut self, value: impl fmt::Display) -> Result<(), NodeAccessError> {
                self.node.set_value(value)
            }

            /// Removes this node from its parent and keeps it in the document as a detached node.
            ///
            /// The handle of the node stays valid. If the node is already detached, it stays
            /// detached.
            ///
            /// # Errors
            ///
            /// The method does not fail for this node kind. It returns a `Result` like
            /// [`NodeMut::detach`].
            pub fn detach(&mut self) -> Result<(), NodeAccessError> {
                self.node.detach()
            }
        })+
    };
}

character_edits!(TextMut, CDataMut, CommentMut, ProcessingInstructionMut);

impl DocumentMut<'_> {
    /// Calls `visit` with a view of each child of the document node, in document order.
    ///
    /// The method follows the snapshot rules of [`NodeMut::for_each_child`].
    pub fn for_each_child(&mut self, visit: impl FnMut(NodeMut<'_>)) {
        self.node.for_each_child(visit);
    }

    /// Calls `visit` with a view of each node in the tree, in document order.
    ///
    /// The method follows the snapshot rules of [`NodeMut::for_each_descendant`].
    pub fn for_each_descendant(&mut self, visit: impl FnMut(NodeMut<'_>)) {
        self.node.for_each_descendant(visit);
    }

    /// Visits each child of the document node, stopping at the first error.
    ///
    /// Calls `visit` with a mutable view of each child.
    ///
    /// # Errors
    ///
    /// Returns the first error from `visit`. The edits of the earlier callbacks stay in the
    /// tree.
    pub fn try_for_each_child<E>(
        &mut self,
        visit: impl FnMut(NodeMut<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        self.node.try_for_each_child(visit)
    }

    /// Calls `visit` with a view of each node in the tree, and stops at the first error.
    ///
    /// See [`NodeMut::try_for_each_descendant`] for an example.
    ///
    /// # Errors
    ///
    /// Returns the first error from `visit`. The edits of the earlier callbacks stay in the
    /// tree.
    pub fn try_for_each_descendant<E>(
        &mut self,
        visit: impl FnMut(NodeMut<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        self.node.try_for_each_descendant(visit)
    }

    /// Moves an existing node to the end of the children of the document node.
    ///
    /// The method follows the rules of [`NodeMut::append_child`].
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidHandle`] for a handle from another document, and
    /// [`NodeAccessError::NotContentNode`] for a document, an attribute, or a namespace node.
    /// The tree does not change.
    pub fn append_child(&mut self, child: impl Into<NodeHandle>) -> Result<(), NodeAccessError> {
        self.node.append_child(child)
    }

    /// Moves an existing node to the start of the children of the document node.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`append_child`](Self::append_child). The tree does not
    /// change.
    pub fn prepend_child(&mut self, child: impl Into<NodeHandle>) -> Result<(), NodeAccessError> {
        self.node.prepend_child(child)
    }

    /// Appends a new unqualified element to the document node.
    ///
    /// Creates an element without a namespace and appends it as the last child.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::CapacityExceeded`] if the node or name storage is full. The
    /// tree does not change.
    pub fn append_element(
        &mut self,
        local: impl AsRef<str>,
    ) -> Result<ElementMut<'_>, NodeAccessError> {
        self.node.append_element(local)
    }

    /// Creates an element, configures it with a closure, and returns this view.
    ///
    /// See [`NodeMut::append_element_with`] for an example.
    ///
    /// # Errors
    ///
    /// Returns a capacity error or the error from the closure. If the closure fails, the new
    /// element and the edits before the failure stay in the tree.
    pub fn append_element_with(
        &mut self,
        local: impl AsRef<str>,
        configure: impl for<'node, 'doc> FnOnce(
            &'node mut ElementMut<'doc>,
        )
            -> Result<&'node mut ElementMut<'doc>, NodeAccessError>,
    ) -> Result<&mut Self, NodeAccessError> {
        self.append_element_ns_with(None, None, local, configure)
    }

    /// Creates an element with a namespace, configures it with a closure, and returns this view.
    ///
    /// # Errors
    ///
    /// Returns a capacity error or the error from the closure. If the closure fails, the new
    /// element and the edits before the failure stay in the tree.
    pub fn append_element_ns_with(
        &mut self,
        uri: Option<&str>,
        prefix: Option<&str>,
        local: impl AsRef<str>,
        configure: impl for<'node, 'doc> FnOnce(
            &'node mut ElementMut<'doc>,
        )
            -> Result<&'node mut ElementMut<'doc>, NodeAccessError>,
    ) -> Result<&mut Self, NodeAccessError> {
        self.node
            .append_element_ns_with(uri, prefix, local, configure)?;
        Ok(self)
    }

    /// Appends a new namespaced element to the document node.
    ///
    /// Creates an element with a namespace and appends it as the last child,
    /// following the rules of [`NodeMut::append_element_ns`].
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::CapacityExceeded`] if the node or name storage is full. The
    /// tree does not change.
    pub fn append_element_ns(
        &mut self,
        uri: Option<&str>,
        prefix: Option<&str>,
        local: impl AsRef<str>,
    ) -> Result<ElementMut<'_>, NodeAccessError> {
        self.node.append_element_ns(uri, prefix, local)
    }

    /// Reads events from `events`, appends their content to the document node, and returns
    /// this view.
    ///
    /// The method follows the rules of [`NodeMut::append_events`]. It does not copy the XML
    /// declaration, the DTD ID declarations, or the unparsed-entity metadata of the source.
    /// Namespace declarations in the source add to the bindings in scope.
    ///
    /// # Errors
    ///
    /// Returns an error if the source fails, if the events do not form a document or one
    /// element, or if the document is full. The nodes that the method inserted before the
    /// error stay in the tree.
    pub fn append_events<'input>(
        &mut self,
        events: impl EventReader<'input>,
    ) -> crate::Result<&mut Self> {
        self.node.append_events(events)?;
        Ok(self)
    }

    /// Creates a text node and appends it as the last child of the document node.
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::CapacityExceeded`] if the node or text storage is full. The
    /// tree does not change.
    pub fn append_text(&mut self, text: impl AsRef<str>) -> Result<TextMut<'_>, NodeAccessError> {
        self.node.append_text(text)
    }
}
