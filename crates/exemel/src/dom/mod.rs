//! Read, navigate, edit, and write XML documents as trees of nodes.
//!
//! A document holds a whole XML input in memory as a tree. One document node is at the top.
//! Below it are elements, text, comments, and the other kinds of nodes.
//! This module gives two document stores, shared ways to move through a tree, and ways to
//! write a tree as XML.
//!
//! # Choose a store
//!
//! Each store has its own Cargo feature. You can enable one store or both.
//!
//! | Store | Feature | Use it when |
//! |-------|---------|-------------|
//! | [`Document`] | `readwrite-dom` | You must change the tree after you parse it. |
//! | [`ReadOnlyDocument`] | `readonly-dom` | You only read the tree. It uses a compact layout. |
//!
//! Both stores have the same read methods. The read examples on this page work with either store.
//! With both features, `Document::from_document` and `ReadOnlyDocument::from_document` copy a
//! document from one store to the other.
//!
//! The `dom` feature alone gives the shared parts without a store. These parts are the
//! [`Navigator`] trait, references, handles, events, and output. With them, you can read your own
//! tree through [`SourceDocument`]. Other features, such as `xpath` and `c14n`, use the same parts.
//!
//! # Parse a document
//!
//! To parse XML text, give a [`StringEventReader`] to `parse`. To parse a file or another
//! `std::io::Read` source, use `IoEventReader` (feature `std`). Set parser limits and decoding
//! options on the reader.
//!
//! ```
//! # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # #[cfg(feature = "readwrite-dom")]
//! use exemel::dom::Document;
//! # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
//! # use exemel::dom::ReadOnlyDocument as Document;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let doc = Document::parse(StringEventReader::from_str("<greeting>Hello</greeting>"))?;
//! let greeting = doc.document_element().ok_or("missing greeting")?;
//! assert_eq!(greeting.local_name(), "greeting");
//! assert_eq!(greeting.as_node().string_value(), "Hello");
//! # Ok(())
//! # }
//! # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
//! # fn main() {}
//! ```
//!
//! `parse_with_options` takes [`DocumentLoadOptions`] and an optional [`LoadHandler`].
//! The options use [`DocumentOptions`] and [`DocumentFilter`] to choose which information to keep.
//! The defaults keep all information.
//! The handler answers each [`LoadRequest`]. For example, `LoadRequest::Resource` asks for
//! external DTD or entity text. With `xinclude`, the handler also answers XML, text, and
//! selection requests through `LoadRequest::Include`.
//! A store never loads a resource by itself. Without a handler, the loader answers each
//! request as unavailable.
//!
//! A document keeps the DTD ID declarations and unparsed entities that the reader reports.
//! A source URI from the reader wins over the fallback URI in the load options.
//! File readers report the absolute URI of the input file.
//!
//! # Navigate a document
//!
//! A reference is a small `Copy` view of one node. It borrows the document.
//! [`NodeRef`] points at a node of any kind. A typed reference points at one kind of node only.
//! The typed references are [`ElementRef`], [`AttributeRef`], [`TextRef`], [`CDataRef`],
//! [`CommentRef`], [`ProcessingInstructionRef`], [`NamespaceRef`], [`DocumentTypeRef`], and
//! [`DocumentRef`]. Each typed reference dereferences to [`NodeRef`], so it has every
//! `NodeRef` method too.
//!
//! Start at `document_element` for the top element, or at `root` for the document node.
//! Axes such as `children`, `child_elements`, `descendants`, and `ancestors` are lazy iterators.
//! They visit one node at a time and do not collect the nodes first.
//! Use ordinary iterator adapters, such as `filter` and `map`, to build queries.
//!
//! ```
//! # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # #[cfg(feature = "readwrite-dom")]
//! use exemel::dom::Document;
//! # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
//! # use exemel::dom::ReadOnlyDocument as Document;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let xml = r#"<library>
//!     <book xml:id="b1" year="1965"><title>Dune</title></book>
//!     <book xml:id="b2" year="1989"><title>Hyperion</title></book>
//! </library>"#;
//! let doc = Document::parse(StringEventReader::from_str(xml))?;
//! let library = doc.document_element().ok_or("missing library")?;
//!
//! // Read the text of each title.
//! let mut titles = Vec::new();
//! for book in library.as_node().child_elements_named("book") {
//!     let title = book.as_node().child_elements_named("title").next().ok_or("missing title")?;
//!     titles.push(title.as_node().string_value().into_owned());
//! }
//! assert_eq!(titles, ["Dune", "Hyperion"]);
//!
//! // Read an attribute as text, then as a number.
//! let first = library.as_node().child_elements().next().ok_or("missing book")?;
//! assert_eq!(first.attribute("year").as_deref(), Some("1965"));
//! assert_eq!(first.attribute_as::<u32>("year").transpose()?, Some(1965));
//!
//! // Count the elements below the library. Whitespace text nodes are not elements.
//! let elements = library.as_node().descendants().filter(|node| node.is_element()).count();
//! assert_eq!(elements, 4);
//!
//! // Find an element by its `xml:id` value.
//! let second = doc.element_by_id("b2").ok_or("missing b2")?;
//! assert_eq!(second.attribute("year").as_deref(), Some("1989"));
//! # Ok(())
//! # }
//! # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
//! # fn main() {}
//! ```
//!
//! An element can have a namespace. `namespace_uri` returns it, and `attribute_ns` finds an
//! attribute by namespace and local name. `namespaces_in_scope` lists the prefixes that apply
//! to an element, and `namespace_for_prefix` looks up one prefix.
//!
//! ```
//! # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # #[cfg(feature = "readwrite-dom")]
//! use exemel::dom::Document;
//! # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
//! # use exemel::dom::ReadOnlyDocument as Document;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let xml = r#"<a:feed xmlns:a="urn:atom" a:lang="en"><a:entry/></a:feed>"#;
//! let doc = Document::parse(StringEventReader::from_str(xml))?;
//! let feed = doc.document_element().ok_or("missing feed")?;
//! assert_eq!(feed.local_name(), "feed");
//! assert_eq!(feed.namespace_uri(), Some("urn:atom"));
//! assert_eq!(feed.attribute_ns(Some("urn:atom"), "lang").as_deref(), Some("en"));
//! assert_eq!(feed.namespace_for_prefix(Some("a")), Some("urn:atom"));
//! # Ok(())
//! # }
//! # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
//! # fn main() {}
//! ```
//!
//! Text methods return `Cow<str>`. When the text comes from one stored run, the `Cow` borrows it.
//! Text that joins several runs is a new `String`.
//!
//! # Write generic code with `Navigator`
//!
//! The [`Navigator`] trait gives the same read access to both stores and to your own trees.
//! Write a function against `Navigator` to accept any of them. `Navigator::root` returns the
//! document node. [`NavigatorExt`] adds `document_element`, `node`, and `element_by_id` to
//! every navigator.
//!
//! ```
//! # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # #[cfg(feature = "readwrite-dom")]
//! use exemel::dom::Document;
//! # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
//! # use exemel::dom::ReadOnlyDocument as Document;
//! use exemel::dom::Navigator;
//! use exemel::stream::adapters::StringEventReader;
//!
//! fn count_items(doc: &(impl Navigator + ?Sized)) -> usize {
//!     doc.root()
//!         .descendants()
//!         .filter(|node| node.local_name() == Some("item"))
//!         .count()
//! }
//!
//! let doc = Document::parse(StringEventReader::from_str("<list><item/><item/></list>"))?;
//! assert_eq!(count_items(&doc), 2);
//!
//! // A trait object works too.
//! let source: &dyn Navigator = &doc;
//! assert_eq!(count_items(source), 2);
//! # Ok(())
//! # }
//! # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
//! # fn main() {}
//! ```
//!
//! # Handles and references
//!
//! A reference borrows the document. So you cannot keep a reference while you change the
//! document. A handle is a small `Copy` identifier for a node, and it borrows nothing.
//! Keep a handle when you need a node again after an edit, or when you store nodes in your
//! own data. Turn a handle into a reference with `resolve`. With `Document`, turn it into an
//! editable view with `edit`.
//!
//! [`NodeHandle`] identifies a node of any kind. [`ElementHandle`], [`DocumentHandle`],
//! [`AttributeHandle`], [`TextHandle`], [`CDataHandle`], [`CommentHandle`],
//! [`ProcessingInstructionHandle`], [`NamespaceHandle`], and [`DocumentTypeHandle`] each
//! identify one kind of node.
//!
//! Each document has its own identity, and each handle records the identity of its document.
//! `resolve` and `edit` reject a handle from another document with
//! [`NodeAccessError::InvalidHandle`], in every build. Copies such as `clone_deep` and
//! `from_document` get a new identity, so they reject the handles of the source document.
//! A detached node keeps its handle because a store never reuses a node slot.
//! Moving a document keeps its identity. [`DocumentIdentity`] makes handles for your own trees.
//!
//! ```
//! # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # #[cfg(feature = "readwrite-dom")]
//! use exemel::dom::Document;
//! # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
//! # use exemel::dom::ReadOnlyDocument as Document;
//! use exemel::dom::NodeAccessError;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let doc = Document::parse(StringEventReader::from_str("<root><item/></root>"))?;
//! let item = doc
//!     .document_element()
//!     .ok_or("missing root")?
//!     .as_node().child_elements()
//!     .next()
//!     .ok_or("missing item")?
//!     .handle();
//!
//! // The handle borrows nothing. Resolve it to read the node again.
//! assert_eq!(doc.resolve_element(item)?.local_name(), "item");
//!
//! // Another document rejects the handle.
//! let other = Document::parse(StringEventReader::from_str("<root><item/></root>"))?;
//! assert_eq!(other.resolve(item).err(), Some(NodeAccessError::InvalidHandle));
//! # Ok(())
//! # }
//! # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
//! # fn main() {}
//! ```
//!
//! # Edit a document
//!
//! A [`Document`] can change after you parse it. `Document::edit` and
//! `Document::edit_element` turn a handle into an editable view, such as [`NodeMut`] or
//! [`ElementMut`]. `Document::root_mut` edits the document node. An editable view borrows the
//! document exclusively. [`ElementMut`] lists all the edits that an element supports.
//!
//! ```
//! # #[cfg(feature = "readwrite-dom")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::dom::Document;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let mut doc = Document::parse(StringEventReader::from_str("<books><book>Old</book></books>"))?;
//! let books = doc.document_element().ok_or("missing books")?;
//! let book = books.as_node().child_elements().next().ok_or("missing book")?.handle();
//!
//! let mut editor = doc.edit_element(book)?;
//! editor.set_text("New")?.set_attribute("lang", "en")?;
//! editor.append_element("note")?.set_text("Second edition")?;
//!
//! assert_eq!(
//!     doc.document_element().ok_or("missing books")?.as_node().to_xml_string()?,
//!     r#"<books><book lang="en">New<note>Second edition</note></book></books>"#,
//! );
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "readwrite-dom"))]
//! # fn main() {}
//! ```
//!
//! An editable view can move to a parent, child, or sibling. The borrowing form returns `None`
//! when no such node exists. The consuming form returns the original view in its error.
//! Visitors on editable views use a snapshot from the start of the visit. They skip inserted
//! nodes. They visit each original node once, also after an edit moves or detaches the node.
//!
//! `Document::append_events`, `ElementMut::append_events`, and `NodeMut::append_events` copy a
//! document or one element subtree from an event reader into the tree. Each method returns the
//! same parent, so you can chain calls. The events go straight into the tree, without a
//! temporary tree. After an error, the nodes inserted before the error stay in the tree.
//!
//! # Parse input in chunks
//!
//! A parser session builds a document from input that arrives in parts, for example from a
//! network. A session does no I/O itself.
//!
//! - [`ByteParser`] takes encoded byte chunks and builds a `Document`.
//! - [`EventParser`] takes parsed events with explicit document boundaries.
//! - [`ReadOnlyByteParser`] and [`ReadOnlyEventParser`] build a `ReadOnlyDocument` directly.
//!
//! Each `push` call starts an operation. Read the items of the operation until it returns
//! `None`, then push the next chunk. After the last chunk, call `finish`. Read items until
//! [`ParserItem::Complete`] gives the document. `EventParser::finish` returns a
//! [`DocumentFinish`] that you advance to the document in the same way.
//!
//! ```
//! # #[cfg(feature = "readwrite-dom")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::dom::{ByteParser, ParserItem};
//!
//! let mut parser = ByteParser::new()?;
//! for chunk in [b"<note>Hel".as_slice(), b"lo</note>"] {
//!     let mut operation = parser.push(chunk)?;
//!     while let Some(item) = operation.next_item() {
//!         if let ParserItem::Resource(request) = item? {
//!             request.unavailable();
//!         }
//!     }
//! }
//!
//! let mut operation = parser.finish()?;
//! let item = operation.next_item().ok_or("the parser stopped early")?;
//! let ParserItem::Complete(doc) = item? else {
//!     return Err("the parser asked for a resource".into());
//! };
//! assert_eq!(doc.root().as_node().string_value(), "Hello");
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "readwrite-dom"))]
//! # fn main() {}
//! ```
//!
//! # `XInclude`
//!
//! With the `xinclude` feature, `DocumentOptions::with_xinclude` turns on `XInclude`
//! processing. You load each included resource yourself. Inclusion requests start only after
//! the parser accepts the whole main input. Answer each request with `provide`, `unavailable`,
//! or `fail`. An unanswered request cancels construction. Later calls return the first error.
//! The session returns the document only after all inclusions are done.
//!
//! The main events before the first inclusion go straight into the store. The parser holds
//! the remaining main events until parsing succeeds. It holds each resource and fallback in a
//! buffer until its expansion succeeds. A pointer selection builds a temporary read-only tree of
//! the resource, not an editable document. See `XIncludeSession` and `IncludeRequest` for
//! details. The [`Catalog`] type (feature `catalog`) maps public and system identifiers to URIs.
//!
//! # Write XML
//!
//! Both stores and every reference can write XML.
//!
//! - `to_xml_string` returns a `String`. A document includes its XML declaration when it has
//!   one. A node never includes a declaration.
//! - `to_bytes` returns bytes in the output encoding.
//! - `to_chunks` returns [`WriterChunks`], an iterator of owned byte chunks. It writes into
//!   memory that you supply. Buffering follows the largest event, not the whole document.
//! - `write_file` (feature `std`) creates or truncates the destination file, writes XML through a
//!   buffered writer, and flushes it.
//! - `events` returns [`Events`], a lending reader of XML events.
//!
//! The `_with_options` forms take [`WriterOptions`].
//!
//! ```
//! # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # #[cfg(feature = "readwrite-dom")]
//! use exemel::dom::Document;
//! # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
//! # use exemel::dom::ReadOnlyDocument as Document;
//! use exemel::model::EventKind;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let xml = r#"<?xml version="1.0"?><root><item>1</item></root>"#;
//! let doc = Document::parse(StringEventReader::from_str(xml))?;
//! assert_eq!(doc.to_xml_string()?, xml);
//!
//! // A node writes only its subtree, without the declaration.
//! let root = doc.document_element().ok_or("missing root")?;
//! let item = root.as_node().child_elements().next().ok_or("missing item")?;
//! assert_eq!(item.as_node().to_xml_string()?, "<item>1</item>");
//!
//! // Read the same subtree as events.
//! let mut names = Vec::new();
//! let mut events = item.events();
//! while let Some(event) = events.next() {
//!     if let EventKind::StartElement { name, .. } = event?.kind() {
//!         names.push(name.local.to_owned());
//!     }
//! }
//! assert_eq!(names, ["item"]);
//! # Ok(())
//! # }
//! # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
//! # fn main() {}
//! ```
//!
//! Document events include the start and end of the document. Element events cover only the
//! subtree. Event names and namespace bindings borrow from the reader. Namespace repair can
//! add generated prefixes that the source does not have. To write event by event, give each
//! event to `IoEventWriter::push`.
//!
//! `write_file` opens the destination directly with `File::create`, writes XML through a
//! `BufWriter`, and flushes it. It does not perform atomic replacement; callers that need atomic
//! file updates should write to a temporary file and rename it themselves.
//!
//! # Map Rust types
//!
//! `FromXmlElement` and `FromXmlElementBorrowed` read Rust values from either store or from any
//! navigator. With `readwrite-dom`, `ToXmlElement` writes Rust values into elements. Import
//! these traits from [`crate::serialization`]. Enable `derive` for their derive macros.
//!
//! # Read your own tree
//!
//! To use these APIs on a tree that you store yourself, implement [`NodeProvider`] for it. Then
//! wrap the value in [`SourceDocument`]. `SourceDocument` implements `Navigator`, so all
//! navigation and output methods work on it. The [`NodeProvider`] page has a full example.
//!
//! # Threads
//!
//! `Document` and `ReadOnlyDocument` are `Send` and `Sync`. You can move a document to another
//! thread, or share it behind an `Arc`. Many threads can read one document at the same time.
//! An edit needs `&mut Document`, so the compiler stops other access during an edit.
//! Each [`Navigator`] is `Sync`.
//!
//! # Limits and errors
//!
//! The capacity of each store is limited, for example to about 4.29 billion nodes.
//! The `Document` and `ReadOnlyDocument` pages list the limits. These are storage limits, not
//! input limits. For untrusted input, set stricter limits on the reader.
//!
//! Methods that take a handle or change a tree return [`NodeAccessError`]. The `?` operator
//! converts it into [`crate::Error`].
//!
#![cfg_attr(feature = "readwrite-dom", doc = "[`Document`]: Document")]
#![cfg_attr(not(feature = "readwrite-dom"), doc = "[`Document`]: #choose-a-store")]
#![cfg_attr(feature = "readwrite-dom", doc = "[`NodeMut`]: NodeMut")]
#![cfg_attr(not(feature = "readwrite-dom"), doc = "[`NodeMut`]: #edit-a-document")]
#![cfg_attr(feature = "readwrite-dom", doc = "[`ElementMut`]: ElementMut")]
#![cfg_attr(
    not(feature = "readwrite-dom"),
    doc = "[`ElementMut`]: #edit-a-document"
)]
#![cfg_attr(feature = "readwrite-dom", doc = "[`ByteParser`]: ByteParser")]
#![cfg_attr(
    not(feature = "readwrite-dom"),
    doc = "[`ByteParser`]: #parse-input-in-chunks"
)]
#![cfg_attr(feature = "readwrite-dom", doc = "[`EventParser`]: EventParser")]
#![cfg_attr(
    not(feature = "readwrite-dom"),
    doc = "[`EventParser`]: #parse-input-in-chunks"
)]
#![cfg_attr(
    feature = "readonly-dom",
    doc = "[`ReadOnlyDocument`]: ReadOnlyDocument"
)]
#![cfg_attr(
    not(feature = "readonly-dom"),
    doc = "[`ReadOnlyDocument`]: #choose-a-store"
)]
#![cfg_attr(
    feature = "readonly-dom",
    doc = "[`ReadOnlyByteParser`]: ReadOnlyByteParser"
)]
#![cfg_attr(
    not(feature = "readonly-dom"),
    doc = "[`ReadOnlyByteParser`]: #parse-input-in-chunks"
)]
#![cfg_attr(
    feature = "readonly-dom",
    doc = "[`ReadOnlyEventParser`]: ReadOnlyEventParser"
)]
#![cfg_attr(
    not(feature = "readonly-dom"),
    doc = "[`ReadOnlyEventParser`]: #parse-input-in-chunks"
)]
#![cfg_attr(feature = "catalog", doc = "[`Catalog`]: crate::Catalog")]
#![cfg_attr(not(feature = "catalog"), doc = "[`Catalog`]: #xinclude")]
//!
//! [`StringEventReader`]: crate::stream::adapters::StringEventReader
//! [`WriterOptions`]: crate::stream::WriterOptions

extern crate alloc;

#[cfg(feature = "std")]
extern crate std;

#[cfg(feature = "readwrite-dom")]
pub(crate) mod append_sink;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
mod atom_imports;
#[cfg(feature = "readwrite-dom")]
mod attribute_mut;
mod attribute_ref;
mod attribute_refs;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
mod byte_parse_engine;
#[cfg(feature = "readwrite-dom")]
mod byte_parser;
#[cfg(all(test, feature = "std", feature = "readwrite-dom"))]
mod campaign_source;
#[cfg(all(test, feature = "std"))]
pub(crate) mod campaign_work;
#[cfg(feature = "readwrite-dom")]
mod chain;
mod default_navigator;
#[cfg(all(test, feature = "readwrite-dom"))]
mod descendants;
mod doc_tag;
#[cfg(all(test, feature = "std"))]
pub(crate) use doc_tag::DocTag;
#[cfg(feature = "readwrite-dom")]
mod document;
#[cfg(feature = "readwrite-dom")]
mod document_api;
mod document_filter;
mod document_finish;
mod document_handle;
mod document_identity;
#[cfg(feature = "readwrite-dom")]
mod document_limits;
mod document_load_options;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
mod document_loading;
mod document_options;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
mod document_sink;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
mod dtd_metadata;
#[cfg(feature = "dsig")]
mod edit_epoch;
mod element_handle;
#[cfg(feature = "readwrite-dom")]
mod element_mut;
#[cfg(feature = "readwrite-dom")]
mod element_name_lookup;
mod element_ref;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
mod entity_origins;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
mod event_parse_engine;
#[cfg(feature = "readwrite-dom")]
mod event_parser;
#[cfg(any(
    feature = "readwrite-dom",
    all(feature = "readonly-dom", feature = "xinclude")
))]
mod event_reader;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom", feature = "xpath"))]
mod id_attribute;
#[cfg(feature = "readwrite-dom")]
mod name_index_cell;
#[cfg(feature = "xpath")]
pub(crate) mod subtree_navigator;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
pub(crate) use crate::writer::event_structure;
#[doc(hidden)]
pub mod derive_support;
mod events;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
mod filtered_sink;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
mod load_builder;
mod load_request;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
mod loading;
#[cfg(feature = "readwrite-dom")]
mod mutable_navigation;
mod namespace_axis_view;
mod namespace_repair;
#[cfg(feature = "readwrite-dom")]
mod namespace_run;
mod namespace_scope;
mod navigator;
#[cfg(all(
    test,
    any(
        feature = "xsd",
        feature = "xslt",
        all(feature = "readwrite-dom", feature = "readonly-dom")
    )
))]
mod navigator_attributes;
#[cfg(all(
    test,
    any(
        feature = "schematron",
        feature = "xslt",
        all(feature = "readwrite-dom", feature = "readonly-dom")
    )
))]
mod navigator_children;
#[cfg(all(test, any(feature = "readwrite-dom", feature = "xsd")))]
mod navigator_descendants;
mod navigator_ext;
#[cfg(all(
    test,
    any(
        feature = "xslt",
        all(feature = "readwrite-dom", feature = "readonly-dom")
    )
))]
mod navigator_namespaces;
#[cfg(feature = "readwrite-dom")]
mod node;
mod node_access_error;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
mod node_data;
mod node_handle;
mod node_index;
#[cfg(feature = "readwrite-dom")]
mod node_mut;
mod node_name;
mod node_output;
mod node_ref;
mod node_ref_ops;
mod parser_item;
#[cfg(feature = "readwrite-dom")]
mod parser_items;
#[cfg(feature = "readonly-dom")]
mod read_only_byte_parser;
#[cfg(feature = "readonly-dom")]
mod read_only_document_api;
#[cfg(feature = "readonly-dom")]
mod read_only_event_parser;
#[cfg(feature = "readonly-dom")]
mod read_only_parser_items;
#[cfg(any(
    feature = "readonly-dom",
    all(feature = "xinclude", feature = "readwrite-dom")
))]
pub(crate) mod ro_store;
mod serialization;
#[cfg(feature = "readwrite-dom")]
mod text_value;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
mod tree_builder;
mod typed_node_handles;
#[cfg(feature = "readwrite-dom")]
mod typed_node_muts;
mod typed_node_refs;
mod writer_chunks;
#[cfg(feature = "xinclude")]
mod xinclude;

#[doc(inline)]
#[cfg(feature = "readwrite-dom")]
pub use attribute_mut::AttributeMut;
#[doc(inline)]
pub use attribute_ref::AttributeRef;
#[doc(inline)]
#[cfg(feature = "readwrite-dom")]
pub use byte_parser::ByteParser;
#[cfg(all(feature = "readwrite-dom", any(test, feature = "xinclude")))]
pub(crate) use chain::Attributes;
#[cfg(feature = "readwrite-dom")]
pub(crate) use chain::{Children, Namespaces};
use default_navigator::DefaultNavigator;
#[cfg(all(test, feature = "readwrite-dom"))]
pub(crate) use descendants::Descendants;
#[doc(inline)]
#[cfg(feature = "readwrite-dom")]
pub use document::Document;
#[doc(inline)]
pub use document_filter::DocumentFilter;
#[doc(inline)]
pub use document_finish::DocumentFinish;
#[doc(inline)]
pub use document_handle::DocumentHandle;
#[doc(inline)]
pub use document_identity::DocumentIdentity;
#[doc(inline)]
pub use document_load_options::DocumentLoadOptions;
#[doc(inline)]
pub use document_options::DocumentOptions;
#[cfg(feature = "readwrite-dom")]
use document_sink::DocumentSink;
#[doc(inline)]
pub use element_handle::ElementHandle;
#[doc(inline)]
#[cfg(feature = "readwrite-dom")]
pub use element_mut::ElementMut;
#[doc(inline)]
pub use element_ref::ElementRef;
#[doc(inline)]
#[cfg(feature = "readwrite-dom")]
pub use event_parser::EventParser;
#[doc(inline)]
pub use events::Events;
#[doc(inline)]
pub use load_request::{LoadHandler, LoadRequest};
#[doc(inline)]
pub use namespace_axis_view::NamespaceAxisView;
#[doc(inline)]
pub use navigator::Navigator;
#[cfg(all(
    test,
    any(
        feature = "xsd",
        feature = "xslt",
        all(feature = "readwrite-dom", feature = "readonly-dom")
    )
))]
pub(crate) use navigator_attributes::NavigatorAttributes;
#[cfg(all(
    test,
    any(
        feature = "schematron",
        feature = "xslt",
        all(feature = "readwrite-dom", feature = "readonly-dom")
    )
))]
pub(crate) use navigator_children::NavigatorChildren;
#[cfg(all(test, any(feature = "readwrite-dom", feature = "xsd")))]
pub(crate) use navigator_descendants::NavigatorDescendants;
#[doc(inline)]
pub use navigator_ext::NavigatorExt;
#[cfg(all(
    test,
    any(
        feature = "xslt",
        all(feature = "readwrite-dom", feature = "readonly-dom")
    )
))]
pub(crate) use navigator_namespaces::NavigatorNamespaces;
#[doc(inline)]
pub use node_access_error::NodeAccessError;
#[doc(inline)]
pub use node_handle::NodeHandle;
#[doc(inline)]
#[cfg(feature = "readwrite-dom")]
pub use node_mut::NodeMut;
#[doc(inline)]
pub use node_ref::NodeRef;
#[doc(inline)]
pub use parser_item::ParserItem;
#[doc(inline)]
#[cfg(feature = "readwrite-dom")]
pub use parser_items::ParserItems;
#[cfg(feature = "readonly-dom")]
#[doc(inline)]
pub use read_only_byte_parser::ReadOnlyByteParser;
#[cfg(feature = "readonly-dom")]
#[doc(inline)]
pub use read_only_event_parser::ReadOnlyEventParser;
#[cfg(feature = "readonly-dom")]
#[doc(inline)]
pub use read_only_parser_items::ReadOnlyParserItems;
#[cfg(feature = "readonly-dom")]
#[doc(inline)]
pub use ro_store::ReadOnlyDocument;
#[cfg(all(
    feature = "xinclude",
    feature = "readwrite-dom",
    not(feature = "readonly-dom")
))]
use ro_store::ReadOnlyDocument;
#[doc(inline)]
pub use typed_node_handles::{
    AttributeHandle, CDataHandle, CommentHandle, DocumentTypeHandle, NamespaceHandle,
    ProcessingInstructionHandle, TextHandle,
};
#[doc(inline)]
#[cfg(feature = "readwrite-dom")]
pub use typed_node_muts::{
    CDataMut, CommentMut, DocumentMut, DocumentTypeMut, NamespaceMut, ProcessingInstructionMut,
    TextMut,
};
#[doc(inline)]
pub use typed_node_refs::{
    CDataRef, CommentRef, DocumentRef, DocumentTypeRef, NamespaceRef, ProcessingInstructionRef,
    TextRef,
};
#[doc(inline)]
pub use writer_chunks::WriterChunks;
#[doc(inline)]
#[cfg(all(feature = "xinclude", feature = "readwrite-dom"))]
pub use xinclude::XIncludeSession;
#[cfg(feature = "xinclude")]
#[doc(inline)]
pub use xinclude::{IncludeParseMode, IncludeRequest, IncludeSelection, XIncludeOptions};

#[cfg(feature = "schematron")]
mod native_store;
mod node_provider;
mod node_read;
mod node_storage;
mod source_document;
mod source_nodes;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
mod source_text;
mod storage_access;
mod storage_interface;
pub(crate) use source_nodes::SourceNodes;
#[cfg(any(
    all(test, feature = "readwrite-dom"),
    feature = "readonly-dom",
    feature = "xpath",
    all(feature = "xinclude", feature = "readwrite-dom")
))]
mod legacy_navigator;
#[cfg(any(
    feature = "xslt",
    all(
        test,
        any(feature = "readwrite-dom", feature = "xsd", feature = "schematron")
    )
))]
mod legacy_navigator_ext;
mod node_descendants;
#[cfg(feature = "dsig")]
pub(crate) use edit_epoch::{EditEpoch, EditObserver};
#[cfg(any(
    all(test, feature = "readwrite-dom"),
    feature = "readonly-dom",
    feature = "xpath",
    all(feature = "xinclude", feature = "readwrite-dom")
))]
pub(crate) use legacy_navigator::LegacyNavigator;
#[cfg(any(
    feature = "xslt",
    all(
        test,
        any(feature = "readwrite-dom", feature = "xsd", feature = "schematron")
    )
))]
pub(crate) use legacy_navigator_ext::LegacyNavigatorExt;
#[cfg(feature = "schematron")]
pub(crate) use native_store::NativeStore;
#[doc(inline)]
pub use node_provider::NodeProvider;
pub(crate) use node_read::NodeRead as NodeSource;
pub(crate) use node_storage::NodeStorage;
#[doc(inline)]
pub use source_document::SourceDocument;
