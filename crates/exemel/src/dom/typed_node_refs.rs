//! Typed references: shared references with the methods for one kind of node.
//!
//! A conversion returns `None` if the node is of another kind, or if it lacks required data.
//! Methods for one kind are not available on another kind:
//!
//! ```compile_fail,E0308
//! use exemel::dom::TextRef;
//! fn wrong(text: TextRef<'_>) -> exemel::model::QName<'_> { text.qname() }
//! ```
//!
//! ```compile_fail,E0599
//! use exemel::dom::ElementRef;
//! fn wrong(element: ElementRef<'_>) { element.target(); }
//! ```
//!
//! ```compile_fail,E0599
//! use exemel::dom::ProcessingInstructionRef;
//! fn wrong(instruction: ProcessingInstructionRef<'_>) { instruction.binding(); }
//! ```

use super::DefaultNavigator;
use crate::dom::NodeSource;
use alloc::borrow::Cow;
use core::borrow::Borrow;
use core::fmt;
use core::hash::{Hash, Hasher};

use crate::{Atom, NodeKind};

use super::{
    CDataHandle, CommentHandle, DocumentHandle, DocumentTypeHandle, Events, NamespaceHandle,
    Navigator, NodeAccessError, NodeRef, ProcessingInstructionHandle, TextHandle,
};

macro_rules! reference_conversions {
    ($name:ident, $conversion:ident, $kind:ident) => {
        impl<'a, S: ?Sized> From<$name<'a, S>> for NodeRef<'a, S> {
            fn from(node: $name<'a, S>) -> Self {
                node.node
            }
        }

        impl<'a, S: ?Sized> AsRef<NodeRef<'a, S>> for $name<'a, S> {
            fn as_ref(&self) -> &NodeRef<'a, S> {
                &self.node
            }
        }

        impl<'a, S: ?Sized> Borrow<NodeRef<'a, S>> for $name<'a, S> {
            fn borrow(&self) -> &NodeRef<'a, S> {
                &self.node
            }
        }

        impl<'a, S: Navigator + ?Sized> TryFrom<NodeRef<'a, S>> for $name<'a, S> {
            type Error = NodeAccessError;

            fn try_from(node: NodeRef<'a, S>) -> Result<Self, Self::Error> {
                let actual = node.kind();
                if actual != NodeKind::$kind {
                    return Err(NodeAccessError::WrongKind {
                        expected: NodeKind::$kind,
                        actual,
                    });
                }
                node.$conversion().ok_or(NodeAccessError::InvalidMetadata)
            }
        }
    };
}

pub(super) use reference_conversions;

macro_rules! typed_node_ref {
    ($name:ident, $handle:ident, $kind:ident, $conversion:ident, $description:literal $(, $field:ident: $field_type:ty = $read:expr)*) => {
        #[doc = $description]
        pub struct $name<'a, S: ?Sized = DefaultNavigator<'a>> {
            node: NodeRef<'a, S>,
            $($field: $field_type,)*
        }

        impl<S: ?Sized> Copy for $name<'_, S> {}

        impl<S: ?Sized> Clone for $name<'_, S> {
            fn clone(&self) -> Self {
                *self
            }
        }

        impl<S: Navigator + ?Sized> PartialEq for $name<'_, S> {
            fn eq(&self, other: &Self) -> bool {
                self.node == other.node
            }
        }

        impl<S: Navigator + ?Sized> Eq for $name<'_, S> {}

        impl<S: Navigator + ?Sized> Hash for $name<'_, S> {
            fn hash<H: Hasher>(&self, state: &mut H) {
                self.node.hash(state);
            }
        }

        impl<S: Navigator + ?Sized> fmt::Debug for $name<'_, S> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_tuple(stringify!($name)).field(&self.node).finish()
            }
        }

        impl<'a, S: Navigator + ?Sized> $name<'a, S> {
            #[doc = concat!("Returns the [`", stringify!($handle), "`] of this node.")]
            ///
            /// The handle borrows nothing. Keep it to find the node again after the reference ends.
            #[must_use]
            pub fn handle(self) -> $handle {
                $handle::new(self.node.handle())
            }

            /// Returns this node as a [`NodeRef`].
            #[must_use]
            pub fn as_node(self) -> NodeRef<'a, S> {
                self.node
            }
        }

        impl<'a, S: Navigator + ?Sized> NodeRef<'a, S> {
            #[doc = concat!(
                "Returns this node as a [`", stringify!($name),
                "`], or `None` if it is another kind of node."
            )]
            ///
            /// A custom [`NodeProvider`](super::NodeProvider) can also cause `None` if it lacks
            /// data that the typed reference needs.
            #[must_use]
            pub fn $conversion(self) -> Option<$name<'a, S>> {
                if self.kind() != NodeKind::$kind {
                    return None;
                }

                $(let $field = ($read)(self)?;)*
                Some($name { node: self, $($field,)* })
            }
        }

        reference_conversions!($name, $conversion, $kind);
    };
}

typed_node_ref!(
    DocumentRef,
    DocumentHandle,
    Document,
    as_document,
    r#"A shared reference to the document node of a document.

The document node is the top of the tree. Its children are the top element and the comments,
processing instructions, and document type outside that element. Get it from the `root` method
of a document. It dereferences to [`NodeRef`].

# Examples

```
# #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
# fn main() -> Result<(), Box<dyn std::error::Error>> {
# #[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
# #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
# use exemel::dom::ReadOnlyDocument as Document;
use exemel::stream::adapters::StringEventReader;

let doc = Document::parse(StringEventReader::from_str("<!--intro--><root>text</root>"))?;
let root = doc.root();
assert_eq!(root.as_node().children().count(), 2);
assert_eq!(root.as_node().string_value(), "text");
assert_eq!(doc.resolve_document(root.handle())?, root);
# Ok(())
# }
# #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
# fn main() {}
```"#
);
typed_node_ref!(
    TextRef,
    TextHandle,
    Text,
    as_text,
    r#"A shared reference to a text node.

A text node holds character data from the document, with references already replaced. It
dereferences to [`NodeRef`]. Get one with [`NodeRef::as_text`].

# Examples

```
# #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
# fn main() -> Result<(), Box<dyn std::error::Error>> {
# #[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
# #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
# use exemel::dom::ReadOnlyDocument as Document;
use exemel::stream::adapters::StringEventReader;

let doc = Document::parse(StringEventReader::from_str("<p>fish &amp; chips</p>"))?;
let p = doc.document_element().ok_or("missing p")?;
let text = p.as_node().first_child().and_then(|node| node.as_text()).ok_or("missing text")?;
assert_eq!(text.data(), "fish & chips");
# Ok(())
# }
# #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
# fn main() {}
```"#
);
typed_node_ref!(
    CDataRef,
    CDataHandle,
    CData,
    as_cdata,
    r#"A shared reference to a CDATA section.

A CDATA section holds text that the parser does not read as markup. The reference holds the text
without the `<![CDATA[` and `]]>` markers. It dereferences to [`NodeRef`]. Get one with
[`NodeRef::as_cdata`].

# Examples

```
# #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
# fn main() -> Result<(), Box<dyn std::error::Error>> {
# #[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
# #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
# use exemel::dom::ReadOnlyDocument as Document;
use exemel::stream::adapters::StringEventReader;

let doc = Document::parse(StringEventReader::from_str("<code><![CDATA[a < b]]></code>"))?;
let code = doc.document_element().ok_or("missing code")?;
let cdata = code.as_node().first_child().and_then(|node| node.as_cdata()).ok_or("missing CDATA")?;
assert_eq!(cdata.data(), "a < b");
# Ok(())
# }
# #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
# fn main() {}
```"#
);
typed_node_ref!(
    CommentRef,
    CommentHandle,
    Comment,
    as_comment,
    r#"A shared reference to a comment.

The reference holds the text without the `<!--` and `-->` markers. It dereferences to
[`NodeRef`]. Get one with [`NodeRef::as_comment`].

# Examples

```
# #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
# fn main() -> Result<(), Box<dyn std::error::Error>> {
# #[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
# #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
# use exemel::dom::ReadOnlyDocument as Document;
use exemel::stream::adapters::StringEventReader;

let doc = Document::parse(StringEventReader::from_str("<root><!-- note --></root>"))?;
let root = doc.document_element().ok_or("missing root")?;
let comment = root.as_node().first_child().and_then(|node| node.as_comment()).ok_or("no comment")?;
assert_eq!(comment.data(), " note ");
# Ok(())
# }
# #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
# fn main() {}
```"#
);
typed_node_ref!(
    ProcessingInstructionRef,
    ProcessingInstructionHandle,
    ProcessingInstruction,
    as_processing_instruction,
    r#"A shared reference to a processing instruction.

A processing instruction, such as `<?render fast?>`, has a target (`render`) and data (`fast`).
It dereferences to [`NodeRef`]. Get one with [`NodeRef::as_processing_instruction`].

# Examples

```
# #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
# fn main() -> Result<(), Box<dyn std::error::Error>> {
# #[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
# #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
# use exemel::dom::ReadOnlyDocument as Document;
use exemel::stream::adapters::StringEventReader;

let doc = Document::parse(StringEventReader::from_str("<root><?render fast?></root>"))?;
let root = doc.document_element().ok_or("missing root")?;
let pi = root
    .as_node().first_child()
    .and_then(|node| node.as_processing_instruction())
    .ok_or("missing processing instruction")?;
assert_eq!(pi.target(), "render");
assert_eq!(pi.data(), "fast");
# Ok(())
# }
# #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
# fn main() {}
```"#,
    target: &'a str = |node: NodeRef<'a, S>| node.pi_target()
);
typed_node_ref!(
    NamespaceRef,
    NamespaceHandle,
    Namespace,
    as_namespace,
    r##"A shared reference to a namespace node.

A namespace node binds one prefix to a namespace URI. An `xmlns:prefix="uri"` attribute makes
one, and an `xmlns="uri"` attribute makes one for the default namespace. It dereferences to
[`NodeRef`]. Get one from [`ElementRef::namespaces`](super::ElementRef::namespaces),
[`ElementRef::namespaces_in_scope`](super::ElementRef::namespaces_in_scope), or
[`NodeRef::as_namespace`].

# Examples

```
# #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
# fn main() -> Result<(), Box<dyn std::error::Error>> {
# #[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
# #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
# use exemel::dom::ReadOnlyDocument as Document;
use exemel::stream::adapters::StringEventReader;

let doc = Document::parse(StringEventReader::from_str(
    r#"<root xmlns="urn:default" xmlns:a="urn:a"/>"#,
))?;
let root = doc.document_element().ok_or("missing root")?;
let mut bindings: Vec<(Option<&str>, &str)> = root.namespaces().map(|ns| ns.binding()).collect();
bindings.sort_unstable();
assert_eq!(bindings, [(None, "urn:default"), (Some("a"), "urn:a")]);
# Ok(())
# }
# #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
# fn main() {}
```"##,
    binding: (Option<Atom>, Atom) = checked_namespace_binding
);
typed_node_ref!(
    DocumentTypeRef,
    DocumentTypeHandle,
    DocumentType,
    as_document_type,
    r##"A shared reference to the document type declaration of a document.

The declaration is the `<!DOCTYPE ...>` part before the top element. The reference gives its
name and its public and system identifiers. It dereferences to [`NodeRef`]. Get one with
[`NodeRef::as_document_type`].

# Examples

```
# #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
# fn main() -> Result<(), Box<dyn std::error::Error>> {
# #[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
# #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
# use exemel::dom::ReadOnlyDocument as Document;
use exemel::stream::adapters::StringEventReader;

let xml = r#"<!DOCTYPE note [<!ENTITY who "World">]><note>Hello, &who;!</note>"#;
let doc = Document::parse(StringEventReader::from_str(xml))?;
let doctype = doc
    .root()
    .as_node().children()
    .find_map(|node| node.as_document_type())
    .ok_or("missing DOCTYPE")?;
assert_eq!(doctype.declaration(), ("note", None, None));
# Ok(())
# }
# #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
# fn main() {}
```"##,
    declaration: (&'a str, Option<&'a str>, Option<&'a str>) =
        |node: NodeRef<'a, S>| node.doctype_info()
);

impl<'a, S: Navigator + ?Sized> DocumentRef<'a, S> {
    /// Returns a reader of the XML events for the whole document.
    ///
    /// The events start with `StartDocument` and end with `EndDocument`. Event text borrows the
    /// document. See [`Events`] for the details.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::model::EventKind;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<root>hi</root>"))?;
    /// let mut events = doc.root().events();
    /// let mut kinds = Vec::new();
    /// while let Some(event) = events.next() {
    ///     kinds.push(match event?.kind() {
    ///         EventKind::StartDocument { .. } => "start document",
    ///         EventKind::StartElement { .. } => "start element",
    ///         EventKind::Text(_) => "text",
    ///         EventKind::EndElement { .. } => "end element",
    ///         EventKind::EndDocument => "end document",
    ///         _ => "other",
    ///     });
    /// }
    /// assert_eq!(
    ///     kinds,
    ///     ["start document", "start element", "text", "end element", "end document"],
    /// );
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    pub fn events(self) -> Events<'a, S> {
        Events::new(self.node)
    }
}

fn checked_namespace_binding<S: Navigator + ?Sized>(
    node: NodeRef<'_, S>,
) -> Option<(Option<Atom>, Atom)> {
    let source = node.document();
    let binding = node.raw_namespace_binding()?;
    let len = source.interner().len();
    if binding.1.index() as usize >= len
        || binding
            .0
            .is_some_and(|prefix| prefix.index() as usize >= len)
    {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The typed Option default is the existing None literal.")]
            None;
    }
    Some(binding)
}

impl<'a, S: Navigator + ?Sized> ProcessingInstructionRef<'a, S> {
    /// Returns the target of the processing instruction, the name after `<?`.
    #[must_use]
    pub fn target(self) -> &'a str {
        self.target
    }
}

impl<'a, S: Navigator + ?Sized> NamespaceRef<'a, S> {
    /// Returns the prefix that this node binds, or `None` for the default namespace.
    #[must_use]
    pub fn prefix(self) -> Option<&'a str> {
        let doc = self.node.document();
        self.binding.0.map(|prefix| doc.interner().resolve(prefix))
    }

    /// Returns the prefix and the namespace URI of this binding.
    ///
    /// The prefix is `None` for the default namespace.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str(r#"<root xmlns:a="urn:a"/>"#))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let namespace = root.first_namespace().ok_or("missing namespace")?;
    /// assert_eq!(namespace.binding(), (Some("a"), "urn:a"));
    /// assert_eq!(namespace.name(), "a");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn binding(self) -> (Option<&'a str>, &'a str) {
        (self.prefix(), self.uri())
    }

    #[cfg(any(feature = "c14n", feature = "schematron"))]
    pub(crate) fn raw_binding(self) -> (Option<Atom>, Atom) {
        self.binding
    }

    /// Returns the prefix that this node binds, or `""` for the default namespace.
    ///
    /// This is the name of the namespace node in `XPath`.
    #[must_use]
    pub fn name(self) -> &'a str {
        self.prefix().unwrap_or("")
    }

    /// Returns the namespace URI of this binding.
    #[must_use]
    pub fn uri(self) -> &'a str {
        let doc = self.node.document();
        doc.interner().resolve(self.binding.1)
    }
}

impl<'a, S: Navigator + ?Sized> DocumentTypeRef<'a, S> {
    /// Returns the name, the public identifier, and the system identifier of the document type.
    ///
    /// The identifiers are `None` if the declaration does not have them.
    #[must_use]
    pub fn declaration(self) -> (&'a str, Option<&'a str>, Option<&'a str>) {
        self.declaration
    }
}

macro_rules! character_data {
    ($($name:ident),+ $(,)?) => {
        $(impl<'a, S: Navigator + ?Sized> $name<'a, S> {
            /// Returns the text content of this node.
            ///
            /// `Document` and `ReadOnlyDocument` return borrowed text. A custom
            /// [`NodeProvider`](super::NodeProvider) can return owned text.
            #[must_use]
            pub fn data(self) -> Cow<'a, str> {
                self.node.string_value()
            }
        })+
    };
}

character_data!(TextRef, CDataRef, CommentRef, ProcessingInstructionRef);

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    use super::*;
    use crate::dom::Document;
    use crate::dom::node_data::NodeData;
    use alloc::format;

    #[test]
    fn namespace_binding_rejects_an_invalid_prefix_or_uri_at_the_interner_boundary() {
        let mut document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:p='urn:p'/>",
        ))
        .expect("document");
        let namespace = document
            .document_element()
            .expect("element")
            .first_namespace()
            .expect("namespace")
            .as_node()
            .handle();
        let position = namespace.index();
        let (prefix, uri) = document
            .storage_namespace_binding(position)
            .expect("namespace");
        let mut foreign = crate::Interner::new();
        while foreign.len() < document.interner.len() {
            foreign.intern(format!("foreign-{}", foreign.len()));
        }
        let invalid = foreign.intern("outside-document");
        assert_eq!(invalid.index() as usize, document.interner.len());
        for (prefix, uri) in [(prefix, invalid), (Some(invalid), uri)] {
            document.nodes[position].data = NodeData::Namespace { prefix, uri };
            assert_eq!(
                checked_namespace_binding(NodeRef::new(&document, namespace)),
                None
            );
        }
    }
}

impl<'a, S: Navigator + ?Sized> DocumentRef<'a, S> {
    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(super) fn new(node: NodeRef<'a, S>) -> Self {
        Self { node }
    }

    /// Returns the text and CDATA children of the document node, joined.
    ///
    /// The result does not include text inside the top element, so it is usually empty. Use
    /// [`NodeRef::string_value`] to get all the text of the document.
    #[must_use]
    pub fn direct_text(self) -> Cow<'a, str> {
        self.node.direct_character_data()
    }
}
