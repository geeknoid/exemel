//! The shared vocabulary of XML: names, text, events, and reader metadata.
//!
//! The rest of the crate uses these types. Readers produce [`XmlEvent`] values, writers consume
//! them, and the document models convert their nodes to and from them. Most types borrow their
//! strings, so they are cheap to copy and do not allocate.
//!
//! # Names
//!
//! Use the public name types instead of the internal name storage types.
//!
//! ```compile_fail,E0432
//! use exemel::model::Atom;
//! ```
//!
//! ```compile_fail,E0432
//! use exemel::model::Interner;
//! ```
//!
//! XML has two views of a name. A [`QName`] (qualified name) is the name as the document writes
//! it: an optional prefix, a colon, and a local name, such as `b:title`. An [`ExpandedName`] is
//! the name that a program compares: a namespace URI and a local name. A prefix is only a short
//! alias for a namespace URI. Two documents can therefore write the same expanded name with
//! different prefixes.
//!
//! An [`XmlName`] holds the local name, the namespace URI, and the prefix together. Readers put
//! one in each element and attribute event. If the prefix does not matter, call
//! [`XmlName::matches`] or compare [`ExpandedName`] values.
//!
//! ```
//! use exemel::model::{ExpandedName, QName, XmlName};
//!
//! let name = XmlName { local: "title", namespace: Some("urn:books"), prefix: Some("b") };
//! assert_eq!(name.qname(), QName::prefixed("b", "title"));
//! assert_eq!(name.expanded_name(), ExpandedName::new(Some("urn:books"), "title"));
//!
//! // Display shows the written name. An expanded name uses `{namespace}local`.
//! assert_eq!(name.to_string(), "b:title");
//! assert_eq!(name.expanded_name().to_string(), "{urn:books}title");
//!
//! // A match ignores the prefix.
//! assert!(name.matches(Some("urn:books"), "title"));
//! ```
//!
//! The name types do not check their text. The function [`is_valid_name`] tells whether a
//! string is a legal XML name. A writer in [`crate::stream`] rejects an event with an illegal
//! name.
//!
//! ```
//! use exemel::model::is_valid_name;
//!
//! assert!(is_valid_name("b:title"));
//! assert!(!is_valid_name("2nd-title"));
//! assert!(!is_valid_name(""));
//! ```
//!
//! # Text
//!
//! [`XmlText`] is text that either borrows the input or owns a copy. A reader borrows text when
//! it can pass the input through unchanged. Decoding, entity expansion, and normalization can
//! produce owned text instead. Two values with the same characters are equal, whichever form they
//! use. [`DoctypeInfo`] stores its strings as `XmlText`.
//!
//! ```
//! use exemel::model::XmlText;
//!
//! let borrowed = XmlText::from("Dune");
//! let owned = XmlText::from(String::from("Dune"));
//! assert!(matches!(borrowed, XmlText::Borrowed(_)));
//! assert!(matches!(owned, XmlText::Owned(_)));
//! assert_eq!(borrowed, owned);
//!
//! // `XmlText` dereferences to `str`.
//! assert!(owned.starts_with("Du"));
//! ```
//!
//! # Events
//!
//! An event is one item of an XML stream, such as a start tag, an end tag, or a run of text.
//! [`XmlEvent`] holds one event, and [`XmlEvent::kind`] returns an [`EventKind`] to match on.
//! A reader produces [`EventKind::StartDocument`] first and [`EventKind::EndDocument`] last.
//! Each [`EventKind::StartElement`] has a matching [`EventKind::EndElement`], even for an empty
//! tag such as `<br/>`.
//!
//! ```
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::model::EventKind;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let mut reader = StringEventReader::from_str("<book>Dune<br/></book>");
//! let mut trace = Vec::new();
//! while let Some(event) = reader.next_event() {
//!     match event?.kind() {
//!         EventKind::StartElement { name, empty, .. } => trace.push(format!("<{name}> {empty}")),
//!         EventKind::EndElement { name } => trace.push(format!("</{name}>")),
//!         EventKind::Text(text) => trace.push(text.to_string()),
//!         _ => {}
//!     }
//! }
//! assert_eq!(trace, ["<book> false", "Dune", "<br> true", "</br>", "</book>"]);
//! # Ok(())
//! # }
//! ```
//!
//! You can also build events, for example to send them to a writer. The constructors borrow
//! their names and text and do not copy them.
//!
//! ```
//! use exemel::model::{EventKind, XmlEvent, XmlName};
//!
//! let start = XmlEvent::start_element(XmlName::new("title"));
//! let text = XmlEvent::text("Dune");
//! let end = XmlEvent::end_element(XmlName::new("title"));
//! let comment = XmlEvent::new(EventKind::Comment("generated"));
//!
//! assert!(matches!(start.kind(), EventKind::StartElement { empty: false, .. }));
//! assert_eq!(text.kind(), EventKind::Text("Dune"));
//! assert_eq!(end.kind(), EventKind::EndElement { name: XmlName::new("title") });
//! assert_eq!(comment.kind(), EventKind::Comment("generated"));
//! ```
//!
//! # Attributes and namespace declarations
//!
//! A start tag carries two lazy lists. [`Attributes`] holds [`Attribute`] values, and
//! [`Namespaces`] holds [`NamespaceBinding`] values, one for each `xmlns` declaration. A lazy
//! list builds each item only when you ask for it, so a reader event does not copy its
//! attributes. [`Attributes::get`] finds a value by namespace URI and local name, in that order.
//!
//! ```
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::model::EventKind;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let xml = r#"<b:book xmlns:b="urn:books" b:id="7" lang="en"/>"#;
//! let mut reader = StringEventReader::from_str(xml);
//! let _ = reader.next_event().ok_or("missing start document")??;
//! let event = reader.next_event().ok_or("missing start tag")??;
//! let EventKind::StartElement { name, attributes, namespaces, .. } = event.kind() else {
//!     return Err("expected a start tag".into());
//! };
//! assert_eq!(name.namespace, Some("urn:books"));
//! assert_eq!(attributes.len(), 2);
//! assert_eq!(attributes.get(Some("urn:books"), "id"), Some("7"));
//! assert_eq!(attributes.get(None, "lang"), Some("en"));
//! let binding = namespaces.iter().next().ok_or("missing namespace declaration")?;
//! assert_eq!((binding.prefix, binding.uri), (Some("b"), "urn:books"));
//! # Ok(())
//! # }
//! ```
//!
//! # Declarations and DTD metadata
//!
//! A DTD (document type definition) is the optional `<!DOCTYPE ...>` part before the root
//! element. It can declare attribute types and default values. Readers describe the start of a
//! document with these types:
//!
//! - [`Declaration`] is the XML declaration, such as `<?xml version="1.0"?>`, from
//!   [`EventKind::StartDocument`].
//! - [`DoctypeInfo`] is the root name and the identifiers of a [`EventKind::Doctype`] event.
//! - [`DeclaredIdAttribute`] names an attribute that the DTD declares with type `ID`.
//! - [`AttributeDefaultDecl`] is a default value that the DTD declares for an attribute.
//! - [`EventOrigin`] gives the URI of the external entity that produced an event.
//!
//! ```
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::model::EventKind;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let xml = r#"<?xml version="1.0"?>
//! <!DOCTYPE book [<!ATTLIST book id ID #REQUIRED lang CDATA "en">]>
//! <book id="b1"/>"#;
//! let mut reader = StringEventReader::from_str(xml);
//! let (mut version, mut root) = (None, None);
//! while let Some(event) = reader.next_event() {
//!     match event?.kind() {
//!         EventKind::StartDocument { declaration } => {
//!             version = declaration.and_then(|declaration| declaration.version.clone());
//!         }
//!         EventKind::Doctype(info) => root = Some(info.name.into_string()),
//!         _ => {}
//!     }
//! }
//! assert_eq!(version.as_deref(), Some("1.0"));
//! assert_eq!(root.as_deref(), Some("book"));
//!
//! let id = reader.declared_id_attributes().next().ok_or("missing ID declaration")?;
//! assert_eq!((id.element(), id.attribute()), ("book", "id"));
//! let default = reader.attribute_defaults().next().ok_or("missing default")?;
//! assert_eq!((default.attribute(), default.value()), ("lang", "en"));
//! # Ok(())
//! # }
//! ```
//!
//! # Node kinds and whitespace
//!
//! [`NodeKind`] names the kind of a node in a document tree, such as an element or a comment.
//! The document models and `XPath` use it. [`XmlSpace`] is the `xml:space` value that applies
//! to the current element. A reader tracks it, so you can decide whether to keep
//! whitespace-only text.
//!
//! ```
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::model::{NodeKind, XmlSpace};
//! use exemel::stream::adapters::StringEventReader;
//!
//! assert!(NodeKind::CData.is_character_data());
//! assert!(!NodeKind::Comment.is_character_data());
//!
//! let mut reader = StringEventReader::from_str(r#"<poem xml:space="preserve"> roses </poem>"#);
//! assert_eq!(reader.xml_space(), XmlSpace::Default);
//! let _ = reader.next_event().ok_or("missing start document")??;
//! let _ = reader.next_event().ok_or("missing start tag")??;
//! assert_eq!(reader.xml_space(), XmlSpace::Preserve);
//! # Ok(())
//! # }
//! ```

#[doc(inline)]
pub use crate::chars::is_valid_name;
#[doc(inline)]
pub use crate::event::{Declaration, DoctypeInfo};
#[doc(inline)]
pub use crate::node::NodeKind;
#[doc(inline)]
pub use crate::public_event::{
    Attribute, Attributes, AttributesIter, EventKind, NamespaceBinding, Namespaces, NamespacesIter,
    XmlEvent,
};
#[doc(inline)]
pub use crate::public_names::{ExpandedName, QName};
#[doc(inline)]
pub use crate::public_reader_metadata::{AttributeDefaultDecl, DeclaredIdAttribute};
#[doc(inline)]
pub use crate::reader::{EventOrigin, XmlSpace};
#[doc(inline)]
pub use crate::text::XmlText;
#[doc(inline)]
pub use crate::xml_name::XmlName;
