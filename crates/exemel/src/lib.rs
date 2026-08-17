//! Read, write, query, transform, validate, and sign XML.
//!
//! Exemel is an XML library for Rust. It has these parts:
//!
//! - A parser for XML 1.0 and XML 1.1, with namespaces and DTDs.
//! - A streaming reader and writer for XML events.
//! - Two document trees in memory. You can edit one of them. The other is compact and read-only.
//! - `XPath` 1.0 queries and XSLT 1.0 transformations.
//! - Validation with ISO Schematron and with a supported subset of XML Schema (XSD) 1.0 and 1.1.
//! - Canonical XML and XML signatures.
//! - Conversion between Rust values and XML, with derive macros.
//!
//! All parts share one set of names, events, errors, and document types.
//! Thus the events from a reader go directly into a writer, a document tree, or a validator.
//!
//! The parser and the writer never do I/O. Your code supplies the input bytes and takes the output bytes.
//! This design is named sans I/O. It lets one engine serve blocking code, async code, and embedded code.
//! The [Sans I/O design](#sans-io-design) section explains the model and its benefits.
//! Most of the crate also works without the Rust standard library.
//!
//! # Quick start
//!
//! Add the crate with the features that you need:
//!
//! ```toml
//! [dependencies]
//! exemel = { version = "0.1", features = ["readwrite-dom", "xpath"] }
//! ```
//!
//! Parse a document, query it, edit it, and write it again:
//!
//! ```
//! # #[cfg(all(feature = "readwrite-dom", feature = "xpath"))]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::dom::Document;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xpath::XPath;
//!
//! let xml = r#"<library><book id="1">Rust</book><book id="2">XML</book></library>"#;
//! let mut doc = Document::parse(StringEventReader::from_str(xml))?;
//!
//! // Read the text of the second book with an XPath query.
//! let query = XPath::compile("string(/library/book[@id = '2'])")?;
//! assert_eq!(query.evaluate_string(doc.root().as_node())?, "XML");
//!
//! // Change the text of the first book, then write the document.
//! let library = doc.document_element().ok_or("missing library")?;
//! let first = library.as_node().child_elements().next().ok_or("missing book")?.handle();
//! doc.edit_element(first)?.set_text("Rust in Action")?;
//! assert!(doc.to_xml_string()?.ends_with(
//!     r#"<library><book id="1">Rust in Action</book><book id="2">XML</book></library>"#
//! ));
//! # Ok(())
//! # }
//! # #[cfg(not(all(feature = "readwrite-dom", feature = "xpath")))]
//! # fn main() {}
//! ```
//!
//! # Feature areas
//!
//! This section gives a short tour of each module. Each module page has the complete guide.
//! The [Cargo features](#cargo-features) section lists the feature that turns on each module.
//!
//! ## Names, text, and events
//!
//! The [`model`] module holds the vocabulary that all other modules share.
//! An event is one item of XML, such as a start tag, a run of text, or a comment.
//! [`model::XmlEvent`] is an event, and [`model::EventKind`] tells you what it contains.
//! A qualified name ([`model::QName`]) is a name as written, with an optional prefix, such as `bk:title`.
//! An expanded name ([`model::ExpandedName`]) is a namespace URI and a local name.
//! Names and text borrow from their source when possible, so most events do not allocate memory.
//!
//! ```
//! use exemel::model::{EventKind, ExpandedName, QName, XmlEvent, XmlName};
//!
//! let lexical = QName::prefixed("bk", "title");
//! let expanded = ExpandedName::new(Some("urn:books"), "title");
//! assert_eq!(lexical.to_string(), "bk:title");
//! assert_eq!(expanded.local, "title");
//!
//! // You can also make events yourself, for example to write XML.
//! let event = XmlEvent::start_element(XmlName::new("title"));
//! assert!(matches!(event.kind(), EventKind::StartElement { .. }));
//! ```
//!
//! ## Streaming
//!
//! The [`stream`] module reads and writes XML as a sequence of events, without a tree.
//! Memory use depends on the largest single construct in the input, not on the size of the document.
//! These are the main readers and writers:
//!
//! - [`stream::adapters::StringEventReader`] reads a `&str` that is already in memory. Its events borrow from the input.
//! - [`stream::ByteReader`] reads encoded bytes that your code supplies in chunks.
//! - [`stream::adapters::IoEventReader`] reads from a `std::io::Read` source.
//! - [`stream::EventWriter`] turns events into chunks of encoded bytes.
//! - [`stream::adapters::BytesWriter`] collects the complete output in memory.
//! - [`stream::adapters::IoEventWriter`] writes to a `std::io::Write` destination.
//!
//! [`stream::ReaderOptions`] sets the parser rules and the resource limits.
//! [`stream::WriterOptions`] sets the output encoding, the indentation, and the XML declaration.
//! The I/O adapters need the `std` feature.
//!
//! This example reads events from a string and collects the text:
//!
//! ```
//! use exemel::model::EventKind;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let mut reader = StringEventReader::from_str("<message>Hello &amp; goodbye</message>");
//! let mut text = String::new();
//! while let Some(event) = reader.next_event() {
//!     if let EventKind::Text(chunk) = event?.kind() {
//!         text.push_str(chunk);
//!     }
//! }
//! assert_eq!(text, "Hello & goodbye");
//! # Ok::<(), exemel::Error>(())
//! ```
//!
//! Adjacent `Text` events can contain parts of the same text, so join them when you need the complete value.
//!
//! This example copies events from a reader to a writer.
//! The writer escapes special characters in the output:
//!
//! ```
//! # #[cfg(feature = "std")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::stream::adapters::{IoEventWriter, StringEventReader};
//!
//! let memory = bytesbuf::mem::GlobalPool::new();
//! let mut output = Vec::new();
//! let mut writer = IoEventWriter::new(&mut output, &memory);
//! let mut reader = StringEventReader::from_str(r#"<note lang="en">Fish &amp; chips</note>"#);
//! while let Some(event) = reader.next_event() {
//!     writer.push(&event?)?;
//! }
//! writer.finish()?;
//! assert_eq!(
//!     String::from_utf8(output)?,
//!     r#"<?xml version="1.0"?><note lang="en">Fish &amp; chips</note>"#
//! );
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "std"))]
//! # fn main() {}
//! ```
//!
//! ## Documents
//!
//! The [`dom`] module keeps a document in memory as a tree of nodes.
//! DOM means document object model. The module has two stores:
//!
//! - [`dom::Document`] is editable. It needs the `readwrite-dom` feature.
//! - [`dom::ReadOnlyDocument`] is compact and read-only. It needs the `readonly-dom` feature. It builds faster than `Document`.
//!
//! Both stores implement the [`dom::Navigator`] trait.
//! Thus code that reads a tree, such as an `XPath` query, works with both stores.
//! A reference, such as `ElementRef`, borrows a node for reading.
//! A handle, such as `ElementHandle`, is a small value that identifies a node. It stays valid when you edit the document.
//! To use your own tree type, implement [`dom::NodeProvider`] and wrap it in [`dom::SourceDocument`].
//!
//! ```
//! # #[cfg(feature = "readonly-dom")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let xml = r#"<order><item price="4">Tea</item><item price="3">Milk</item></order>"#;
//! let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml))?;
//! let order = doc.document_element().ok_or("missing order")?;
//!
//! let mut total = 0;
//! for item in order.as_node().child_elements_named("item") {
//!     total += item.attribute_as::<u32>("price").ok_or("missing price")??;
//! }
//! assert_eq!(total, 7);
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "readonly-dom"))]
//! # fn main() {}
//! ```
//!
//! ## `XPath` queries
//!
//! The [`xpath`] module evaluates `XPath` 1.0 expressions on any navigator.
//! Compile an expression once, then use it on many documents.
//! The result of a query is a set of nodes, a string, a number, or a boolean.
//! An evaluation context supplies variables, namespace prefixes, and your own functions.
//!
//! ```
//! # #[cfg(all(feature = "xpath", feature = "readonly-dom"))]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xpath::XPath;
//!
//! let xml = "<library><book>Rust</book><book>XML</book><magazine>News</magazine></library>";
//! let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml))?;
//!
//! let books = XPath::compile("/library/book")?;
//! assert_eq!(books.select_nodes(doc.root().as_node())?.len(), 2);
//!
//! let count = XPath::compile("count(/library/*)")?;
//! assert_eq!(count.evaluate_string(doc.root().as_node())?, "3");
//! # Ok(())
//! # }
//! # #[cfg(not(all(feature = "xpath", feature = "readonly-dom")))]
//! # fn main() {}
//! ```
//!
//! ## XSLT transformations
//!
//! The [`xslt`] module runs XSLT 1.0 stylesheets.
//! Compile a stylesheet once, then use it to transform many documents.
//! A transformation gives you output chunks, the messages from `xsl:message`, and requests for other documents.
//! [`xslt::StylesheetForStreaming`] transforms a stream of events without a tree. It supports a restricted subset of XSLT.
//!
//! ```
//! # #[cfg(feature = "xslt")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::dom::Document;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xslt::{Stylesheet, TransformationItem};
//!
//! let stylesheet = Document::parse(StringEventReader::from_str(
//!     r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
//!          <xsl:output method="text"/>
//!          <xsl:template match="/">Total: <xsl:value-of select="sum(//item/@price)"/></xsl:template>
//!        </xsl:stylesheet>"#,
//! ))?;
//! let stylesheet = Stylesheet::compile(stylesheet)?.into_result()?;
//!
//! let input = Document::parse(StringEventReader::from_str(
//!     r#"<order><item price="4"/><item price="3"/></order>"#,
//! ))?;
//! let memory = bytesbuf::mem::GlobalPool::new();
//! let mut output = Vec::new();
//! for item in stylesheet.transform(&input, &memory) {
//!     match item? {
//!         TransformationItem::Output(mut chunk) => {
//!             chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
//!         }
//!         TransformationItem::Message(message) => println!("{message}"),
//!         TransformationItem::Document(request) => request.unavailable()?,
//!     }
//! }
//! assert_eq!(String::from_utf8(output)?, "Total: 7");
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "xslt"))]
//! # fn main() {}
//! ```
//!
//! ## Rust types
//!
//! The [`serialization`] module converts Rust values to XML and back.
//! The derive macros write this code for you. They need the `derive` feature, which is on by default.
//! There are two families of traits:
//!
//! - [`FromXmlEvents`] and [`ToXmlEvents`] read and write events directly, without a tree.
//! - [`FromXmlElement`] reads from an element of a document, and [`ToXmlElement`] builds an element.
//!
//! The `#[xml(...)]` attributes select how each field appears in XML, for example as an attribute or as a child element.
//! [`serialization::Records`] reads a long list of records one at a time, with bounded memory.
//!
//! ```
//! # #[cfg(feature = "derive")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::model::XmlName;
//! use exemel::serialization::{FromXmlEvents, ToXmlEvents};
//!
//! #[derive(Debug, PartialEq, FromXmlEvents, ToXmlEvents)]
//! struct Book {
//!     #[xml(attribute)]
//!     id: u32,
//!     title: String,
//!     #[xml(rename = "author")]
//!     authors: Vec<String>,
//! }
//!
//! let book = Book {
//!     id: 7,
//!     title: "Rust & XML".into(),
//!     authors: vec!["Ana".into(), "Ben".into()],
//! };
//! let xml = book.to_xml_string(XmlName::new("book"))?;
//! assert!(xml.ends_with(concat!(
//!     r#"<book id="7"><title>Rust &amp; XML</title>"#,
//!     "<author>Ana</author><author>Ben</author></book>",
//! )));
//! assert_eq!(Book::from_xml_str(&xml)?, book);
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "derive"))]
//! # fn main() {}
//! ```
//!
//! ## Validation
//!
//! The [`xsd`] module validates documents with XML Schema. It supports a subset of XSD 1.0 and 1.1.
//! It can also report the schema type of each node, infer a schema from sample documents, and generate Rust types from a schema.
//! The [`schematron`] module validates documents with ISO Schematron.
//! A Schematron rule uses `XPath` tests to state facts that a document must meet.
//!
//! In both modules, you compile a schema once and use it for many documents.
//! A validation report lists each problem that the validator found.
//! A report with problems is still an `Ok` result, so call `is_valid` on the report.
//! A schema can include or import other documents. The [`compile`] module explains how your code supplies them.
//!
//! ```
//! # #[cfg(feature = "xsd")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xsd::Schema;
//!
//! let schema = ReadOnlyDocument::parse(StringEventReader::from_str(
//!     r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
//!          <xs:element name="quantity" type="xs:positiveInteger"/>
//!        </xs:schema>"#,
//! ))?;
//! let schema = Schema::compile(schema)?.into_result()?;
//!
//! let good = ReadOnlyDocument::parse(StringEventReader::from_str("<quantity>2</quantity>"))?;
//! assert!(schema.validate(&good)?.is_valid());
//!
//! let bad = ReadOnlyDocument::parse(StringEventReader::from_str("<quantity>0</quantity>"))?;
//! let report = schema.validate(&bad)?;
//! assert!(!report.is_valid());
//! assert_eq!(report.findings().len(), 1);
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "xsd"))]
//! # fn main() {}
//! ```
//!
//! ```
//! # #[cfg(feature = "schematron")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::schematron::{Schematron, ValidationItem};
//! use exemel::stream::adapters::StringEventReader;
//!
//! let rules = ReadOnlyDocument::parse(StringEventReader::from_str(
//!     r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
//!          <pattern>
//!            <rule context="order">
//!              <assert test="@id">An order needs an id.</assert>
//!            </rule>
//!          </pattern>
//!        </schema>"#,
//! ))?;
//! let schema = Schematron::compile(rules)?.into_result()?;
//!
//! let order = ReadOnlyDocument::parse(StringEventReader::from_str("<order/>"))?;
//! let mut problems = Vec::new();
//! for item in schema.validate(&order) {
//!     match item? {
//!         ValidationItem::Message(message) => problems.push(message.text().to_owned()),
//!         ValidationItem::Document(request) => request.unavailable()?,
//!     }
//! }
//! assert_eq!(problems, ["An order needs an id."]);
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "schematron"))]
//! # fn main() {}
//! ```
//!
//! ## Canonical XML and signatures
//!
//! The [`c14n`] module writes canonical XML.
//! Canonical XML is a standard byte form of a document.
//! Two documents that differ only in details such as attribute order or quote style have the same canonical form.
//! The module supports Canonical XML 1.0 and 1.1, and Exclusive XML Canonicalization, each with or without comments.
//!
//! ```
//! # #[cfg(all(feature = "c14n", feature = "std"))]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::c14n::CanonicalizationEngine;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let engine = CanonicalizationEngine::builder().build();
//! let memory = bytesbuf::mem::GlobalPool::new();
//! let output = engine.canonicalize_reader(StringEventReader::from_str("<r b='2' a='1'/>"), &memory)?;
//! assert_eq!(output.to_vec(), br#"<r a="1" b="2"></r>"#);
//! # Ok(())
//! # }
//! # #[cfg(not(all(feature = "c14n", feature = "std")))]
//! # fn main() {}
//! ```
//!
//! The [`dsig`] module creates and verifies XML signatures.
//! The module contains no cryptography. When it needs a digest or a signature, it gives your code a request.
//! Your code computes the value with the cryptography library of its choice and answers the request.
//! Your code also decides which keys to trust.
//! The [`dsig`] module page has complete examples for signing and verification.
//!
//! ## Catalogs and `XInclude`
//!
//! [`Catalog`] maps public and system identifiers to locations with OASIS XML Catalogs.
//! It does not load the resource at the location. Your code does that.
//! The `xinclude` feature expands `XInclude` 1.1 `xi:include` elements while a document loads.
//! Your code supplies each included resource. The [`dom`] module page shows how.
//!
//! # Sans I/O design
//!
//! Sans I/O means "without input and output".
//! The parser and the writer are state machines that never read a file, open a socket, block, or start a thread.
//! Your code moves the bytes. It gives input to the parser and takes output from the writer.
//!
//! The model works in these steps:
//!
//! 1. Your code pushes a chunk of bytes into a session, such as [`stream::ByteReader`]. A session processes one input from start to end.
//! 2. The session returns an operation. An operation is an iterator of items.
//! 3. Your code reads the items until the operation returns `None`. An item is an event, a request, or an error.
//! 4. A request asks for an external resource, such as an external DTD. Your code answers it, and then reads the next item.
//! 5. After the last chunk, your code calls `finish` and reads the final items.
//!
//! The convenience adapters, such as `StringEventReader` and `IoEventWriter`, use the same engine. They only move the bytes for you.
//! The higher layers use the same model. XSD, Schematron, and XSLT compilation, the XSLT `document()` function, `XInclude`, and signature cryptography all give requests to your code.
//!
//! The design has these benefits:
//!
//! - One engine serves all callers. Blocking code, async code on any runtime, and code without an operating system use the same parser.
//! - You choose the I/O. Read from a file, a socket, a message queue, or memory. The crate does not depend on an async runtime.
//! - Memory stays bounded. The reader keeps the current chunk and the unfinished construct, not the whole document. Your code controls buffering and backpressure.
//! - Network access is never hidden. The crate never fetches a DTD, an entity, a schema, or a stylesheet by itself. Your code decides what to load and from where.
//! - Reads can avoid copies. When the input is already in memory, events borrow their names and text from the input.
//! - The same code runs without the standard library, for example on embedded devices and WebAssembly.
//! - Tests are deterministic. A test can split the input at every byte and make sure that the result stays the same.
//!
//! This example pushes the input in small chunks and answers a request for an external entity.
//! The chunk boundaries can fall anywhere, even inside a tag or a character:
//!
//! ```
//! use exemel::model::EventKind;
//! use exemel::stream::{ByteReader, ReaderItem, ReaderItems, ReaderOptions};
//!
//! // Read every item of one operation. Collect the text and answer each request.
//! fn drain<B: AsRef<[u8]>>(mut items: ReaderItems<'_, B>, text: &mut String) -> exemel::Result<()> {
//!     while let Some(item) = items.next_item() {
//!         match item? {
//!             ReaderItem::Event(event) => {
//!                 if let EventKind::Text(chunk) = event.kind() {
//!                     text.push_str(chunk);
//!                 }
//!             }
//!             // Your code decides which resources to load, and from where.
//!             ReaderItem::Resource(request) => match request.system_id() {
//!                 "signature.txt" => request.provide("Ana"),
//!                 _ => request.unavailable(),
//!             },
//!         }
//!     }
//!     Ok(())
//! }
//!
//! let input = br#"<!DOCTYPE note [<!ENTITY signature SYSTEM "signature.txt">]><note>Thanks, &signature;</note>"#;
//! let mut reader = ByteReader::with_resource_requests(&ReaderOptions::default());
//! let mut text = String::new();
//! for chunk in input.chunks(7) {
//!     drain(reader.push(chunk)?, &mut text)?;
//! }
//! drain(reader.finish()?, &mut text)?;
//! assert_eq!(text, "Thanks, Ana");
//! # Ok::<(), exemel::Error>(())
//! ```
//!
//! Sessions are `Send`, so an async task can keep one across an `.await` point, also on a multithreaded runtime.
//! Read all items of an operation before the next `.await`.
//! This example reads chunks from an async source.
//! A stand-in function takes the place of a socket, and a no-op waker takes the place of a runtime:
//!
//! ```
//! use core::pin::pin;
//! use core::task::{Context, Poll, Waker};
//! use exemel::model::EventKind;
//! use exemel::stream::{ByteReader, ReaderItem};
//!
//! // A stand-in for an async read from a socket or a file.
//! async fn next_chunk(chunks: &mut Vec<&'static [u8]>) -> Option<&'static [u8]> {
//!     chunks.pop()
//! }
//!
//! async fn count_elements(mut chunks: Vec<&'static [u8]>) -> exemel::Result<usize> {
//!     chunks.reverse();
//!     let mut reader = ByteReader::new();
//!     let mut count = 0;
//!     while let Some(chunk) = next_chunk(&mut chunks).await {
//!         let mut items = reader.push(chunk)?;
//!         while let Some(item) = items.next_item() {
//!             match item? {
//!                 ReaderItem::Event(event) => {
//!                     if matches!(event.kind(), EventKind::StartElement { .. }) {
//!                         count += 1;
//!                     }
//!                 }
//!                 ReaderItem::Resource(request) => request.unavailable(),
//!             }
//!         }
//!     }
//!     let mut items = reader.finish()?;
//!     while let Some(item) = items.next_item() {
//!         if let ReaderItem::Resource(request) = item? {
//!             request.unavailable();
//!         }
//!     }
//!     Ok(count)
//! }
//!
//! // The compiler confirms that the future can move to another thread.
//! fn require_send<T: Send>(value: T) -> T {
//!     value
//! }
//!
//! let future = pin!(require_send(count_elements(vec![b"<list><it", b"em/><item/></list>"])));
//! let Poll::Ready(count) = future.poll(&mut Context::from_waker(Waker::noop())) else {
//!     panic!("the stand-in source never waits");
//! };
//! assert_eq!(count?, 3);
//! # Ok::<(), exemel::Error>(())
//! ```
//!
//! # Threads
//!
//! The types follow these rules:
//!
//! - Documents and compiled values are `Send + Sync`. Many threads can read one of them at the same time. Examples are [`Document`](dom::Document), [`ReadOnlyDocument`](dom::ReadOnlyDocument), [`XPath`](xpath::XPath), [`Schema`](xsd::Schema), [`Schematron`](schematron::Schematron), and [`Stylesheet`](xslt::Stylesheet).
//! - Sessions are `Send`, but not `Sync`. Examples are [`ByteReader`](stream::ByteReader), [`EventWriter`](stream::EventWriter), the validators, and the transformers. You can move a session to another thread, but only one thread can use it at a time.
//! - Output memory comes from a [`bytesbuf`] memory provider that your code passes as `&(dyn Memory + Sync)`. Sessions on many threads can share one provider.
//!
//! ```
//! # #[cfg(all(feature = "xpath", feature = "readonly-dom"))]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xpath::XPath;
//!
//! let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r><a/><a/><b/></r>"))?;
//! let query = XPath::compile("count(//a)")?;
//!
//! // Two threads use the same document and the same compiled query.
//! let results = std::thread::scope(|scope| {
//!     let first = scope.spawn(|| query.evaluate_string(doc.root().as_node()));
//!     let second = scope.spawn(|| query.evaluate_string(doc.root().as_node()));
//!     [first.join(), second.join()]
//! });
//! for result in results {
//!     assert_eq!(result.map_err(|_| "thread panicked")??, "2");
//! }
//! # Ok(())
//! # }
//! # #[cfg(not(all(feature = "xpath", feature = "readonly-dom")))]
//! # fn main() {}
//! ```
//!
//! # Errors
//!
//! Most functions return the crate-level [`Result`] with the crate-level [`Error`].
//! An [`Error`] has a category, a position in the input, and optional context, such as the name that caused it.
//! Use [`Error::category`] to decide what to do, for example to reject bad input or to retry an I/O failure.
//! A [`Position`] gives the line, the column, and the byte offset.
//! Some modules have their own error types for failures that only they can have, such as a schema compilation error.
//!
//! ```
//! use exemel::ErrorCategory;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let mut reader = StringEventReader::from_str("<a>\n  <b></a>");
//! let error = loop {
//!     match reader.next_event() {
//!         Some(Ok(_)) => {}
//!         Some(Err(error)) => break error,
//!         None => panic!("the input is not well-formed"),
//!     }
//! };
//! assert!(error.is_mismatched_end_tag());
//! assert_eq!(error.category(), ErrorCategory::InvalidInput);
//! assert_eq!(error.position().line, 2);
//! ```
//!
//! # Security
//!
//! The crate has these protections by default:
//!
//! - It never fetches an external DTD, entity, schema, stylesheet, or included document. Your code gets a request and decides.
//! - The reader limits the nesting depth, the entity expansion, the name and text lengths, and the number of attributes. [`stream::ReaderOptions`] sets each limit.
//! - The writers escape special characters in text and attribute values. They reject names that are not valid XML.
//! - XSLT transforms inside XML signatures need the separate `dsig-xslt` feature, because the signed document selects its own transforms.
//!
//! For input from a source that you do not trust, use [`stream::ReaderOptions::hardened`].
//! It prohibits DTDs and sets lower limits.
//! The [security guide](https://github.com/geeknoid/exemel/blob/main/crates/exemel/docs/SECURITY.md) explains the threat model.
//!
//! # Performance
//!
//! These design choices make Exemel fast:
//!
//! - Events borrow names and text from input in memory. The reader does not copy them.
//! - The crate stores each distinct name once, and compares names as small integers.
//! - The document stores keep nodes in large arrays, not in one heap allocation for each node.
//! - The scanners find markup with fast byte-search routines. With `std`, these routines use SIMD instructions when the CPU has them.
//! - `XPath`, XSLT, XSD, and Schematron compile their input once into a form that runs fast.
//!
//! The repository measures each workload in CPU instructions. Fewer instructions are better.
//! This table shows some results:
//!
//! | Workload | Exemel | Other crate |
//! | --- | ---: | ---: |
//! | Count the elements in 1 MiB of text-heavy XML | 13.3 million | 23.6 million (quick-xml) |
//! | Count the elements in 1 MiB of flat records | 44.9 million | 35.6 million (quick-xml) |
//! | Parse and walk a tree of 1 MiB of flat records | 63.4 million | 72.8 million (roxmltree) |
//! | Evaluate an `XPath` query on 500 records | 0.73 million | 5.19 million (sxd-xpath) |
//! | Validate 500 records with XSD | 6.2 million | 25.8 million (fastxml) |
//! | Transform 500 records with XSLT | 8.3 million | 1,126 million (xrust) |
//!
//! The numbers change from release to release.
//! [PERF.md](https://github.com/geeknoid/exemel/blob/main/crates/exemel/docs/PERF.md) has the complete tables and explains each measurement.
//!
//! Use these tips to get the best performance:
//!
//! - For input that is already in memory, use `StringEventReader`. Its events borrow from the input.
//! - For read-only work on a tree, use `ReadOnlyDocument`.
//! - Compile an `XPath` expression, a stylesheet, or a schema once, and use it many times.
//! - When you validate many documents with one XSD schema, reuse one `ValidationWorkspace`.
//! - You do not need special compiler flags. For example, `-C target-cpu=x86-64-v3` changes the reader results by less than 5 percent.
//!
//! # Cargo features
//!
//! The default features are `std` and `derive`. All other features are off by default.
//! A feature turns on the features that it needs. For example, `xslt` turns on `xpath` and `readwrite-dom`.
//!
//! | Feature | What it adds | Start here |
//! | --- | --- | --- |
//! | Always on | Names, events, errors, streaming, and value mapping | [`model`], [`stream`], [`serialization`] |
//! | `std` | I/O adapters, file output, and runtime CPU detection | [`stream::adapters::IoEventReader`] |
//! | `derive` | The derive macros for value mapping | [`FromXmlEvents`] |
//! | `dom` | Tree navigation that both stores share | [`dom::Navigator`] |
//! | `readwrite-dom` | The editable document store | [`dom::Document`] |
//! | `readonly-dom` | The compact read-only document store | [`dom::ReadOnlyDocument`] |
//! | `xpath` | `XPath` 1.0 queries | [`xpath`] |
//! | `xslt` | XSLT 1.0 transformations | [`xslt`] |
//! | `xsd` | XSD validation, schema inference, and code generation | [`xsd`] |
//! | `schematron` | ISO Schematron validation | [`schematron`] |
//! | `c14n` | Canonical XML 1.0 and 1.1, and Exclusive XML Canonicalization | [`c14n`] |
//! | `dsig` | XML signatures with cryptography that your code supplies | [`dsig`] |
//! | `dsig-xslt` | XSLT transforms inside XML signatures | [`dsig`] |
//! | `catalog` | OASIS XML Catalog resolution | [`Catalog`] |
//! | `xinclude` | `XInclude` 1.1 processing while a document loads | [`dom`] |
//! | `serde` | `serde::Serialize` for positions and for XSD and Schematron reports | [`Position`] |
//!
//! The `internal-bench` feature exists only for the benchmarks of the crate. It is not a supported API.
//!
//! For a small build, turn off the default features and select only the features that you need:
//!
//! ```toml
//! [dependencies]
//! exemel = { version = "0.1", default-features = false, features = ["readonly-dom"] }
//! ```
//!
//! Without `std`, the crate needs only `alloc`.
//! The parser, the writer, both document stores, and the processing modules work without `std`.
//! The I/O adapters, file output, and some byte-input adapters need `std`.
//!
//! # Other XML crates
//!
//! The Rust ecosystem has other XML crates:
//!
//! - [`quick-xml`](https://crates.io/crates/quick-xml) reads and writes XML events.
//! - [`roxmltree`](https://crates.io/crates/roxmltree) builds a read-only document tree.
//! - [`xml-rs`](https://crates.io/crates/xml-rs) reads and writes XML events.
//! - [`sxd-document`](https://crates.io/crates/sxd-document) and [`sxd-xpath`](https://crates.io/crates/sxd-xpath) give an in-memory document with `XPath`.
//!
// Links to items that a feature gates point to the feature table when the build leaves them out.
#![cfg_attr(
    feature = "readwrite-dom",
    doc = "[`dom::Document`]: crate::dom::Document"
)]
#![cfg_attr(
    not(feature = "readwrite-dom"),
    doc = "[`dom::Document`]: #cargo-features"
)]
#![cfg_attr(
    feature = "readonly-dom",
    doc = "[`dom::ReadOnlyDocument`]: crate::dom::ReadOnlyDocument"
)]
#![cfg_attr(
    not(feature = "readonly-dom"),
    doc = "[`dom::ReadOnlyDocument`]: #cargo-features"
)]
#![cfg_attr(feature = "dom", doc = "[`dom::Navigator`]: crate::dom::Navigator")]
#![cfg_attr(not(feature = "dom"), doc = "[`dom::Navigator`]: #cargo-features")]
#![cfg_attr(
    feature = "dom",
    doc = "[`dom::NodeProvider`]: crate::dom::NodeProvider"
)]
#![cfg_attr(not(feature = "dom"), doc = "[`dom::NodeProvider`]: #cargo-features")]
#![cfg_attr(
    feature = "dom",
    doc = "[`dom::SourceDocument`]: crate::dom::SourceDocument"
)]
#![cfg_attr(not(feature = "dom"), doc = "[`dom::SourceDocument`]: #cargo-features")]
#![cfg_attr(
    feature = "std",
    doc = "[`stream::adapters::IoEventReader`]: crate::stream::adapters::IoEventReader"
)]
#![cfg_attr(
    not(feature = "std"),
    doc = "[`stream::adapters::IoEventReader`]: #cargo-features"
)]
#![cfg_attr(
    feature = "std",
    doc = "[`stream::adapters::IoEventWriter`]: crate::stream::adapters::IoEventWriter"
)]
#![cfg_attr(
    not(feature = "std"),
    doc = "[`stream::adapters::IoEventWriter`]: #cargo-features"
)]
#![cfg_attr(
    feature = "dom",
    doc = "[`FromXmlElement`]: trait@crate::serialization::FromXmlElement"
)]
#![cfg_attr(not(feature = "dom"), doc = "[`FromXmlElement`]: #cargo-features")]
#![cfg_attr(
    feature = "readwrite-dom",
    doc = "[`ToXmlElement`]: trait@crate::serialization::ToXmlElement"
)]
#![cfg_attr(
    not(feature = "readwrite-dom"),
    doc = "[`ToXmlElement`]: #cargo-features"
)]
#![cfg_attr(feature = "dom", doc = "[`dom`]: crate::dom")]
#![cfg_attr(not(feature = "dom"), doc = "[`dom`]: #cargo-features")]
#![cfg_attr(feature = "xpath", doc = "[`xpath`]: crate::xpath")]
#![cfg_attr(not(feature = "xpath"), doc = "[`xpath`]: #cargo-features")]
#![cfg_attr(feature = "xslt", doc = "[`xslt`]: crate::xslt")]
#![cfg_attr(not(feature = "xslt"), doc = "[`xslt`]: #cargo-features")]
#![cfg_attr(
    feature = "xslt",
    doc = "[`xslt::StylesheetForStreaming`]: crate::xslt::StylesheetForStreaming"
)]
#![cfg_attr(
    not(feature = "xslt"),
    doc = "[`xslt::StylesheetForStreaming`]: #cargo-features"
)]
#![cfg_attr(feature = "c14n", doc = "[`c14n`]: crate::c14n")]
#![cfg_attr(not(feature = "c14n"), doc = "[`c14n`]: #cargo-features")]
#![cfg_attr(feature = "dsig", doc = "[`dsig`]: crate::dsig")]
#![cfg_attr(not(feature = "dsig"), doc = "[`dsig`]: #cargo-features")]
#![cfg_attr(
    any(feature = "xsd", feature = "schematron", feature = "xslt"),
    doc = "[`compile`]: crate::compile"
)]
#![cfg_attr(
    not(any(feature = "xsd", feature = "schematron", feature = "xslt")),
    doc = "[`compile`]: #cargo-features"
)]
#![cfg_attr(feature = "xsd", doc = "[`xsd`]: crate::xsd")]
#![cfg_attr(not(feature = "xsd"), doc = "[`xsd`]: #cargo-features")]
#![cfg_attr(feature = "schematron", doc = "[`schematron`]: crate::schematron")]
#![cfg_attr(not(feature = "schematron"), doc = "[`schematron`]: #cargo-features")]
#![cfg_attr(feature = "catalog", doc = "[`Catalog`]: crate::Catalog")]
#![cfg_attr(not(feature = "catalog"), doc = "[`Catalog`]: #cargo-features")]
//! [`FromXmlEvents`]: trait@crate::serialization::FromXmlEvents
//! [`ToXmlEvents`]: trait@crate::serialization::ToXmlEvents
#![no_std]
#![forbid(unsafe_code)]
#![cfg_attr(not(test), warn(clippy::print_stdout, clippy::print_stderr))]
#![cfg_attr(docsrs, feature(doc_cfg))]

extern crate alloc;
#[cfg(feature = "internal-bench")]
#[path = "../benches/support/internal/facades/mod.rs"]
mod benchmarks;
extern crate self as exemel;
#[cfg(any(feature = "std", test))]
extern crate std;

// no_std XPath needs libm even when std builds use intrinsic math.
#[cfg(all(feature = "std", feature = "xpath"))]
use libm as _;

// no_std builds need spin for OnceSlot even when std builds use std::sync::OnceLock.
#[cfg(all(
    feature = "std",
    not(any(
        feature = "c14n",
        feature = "xpath",
        all(
            feature = "xinclude",
            any(feature = "readwrite-dom", feature = "readonly-dom")
        )
    ))
))]
use spin as _;

// Unseeded std targets without DOM fall back to BTreeMap instead of hashbrown.
#[cfg(all(feature = "std", not(exemel_seeded_hash), not(feature = "dom")))]
use hashbrown as _;

#[cfg(feature = "xpath")]
mod float_math;

#[cfg(feature = "catalog")]
mod catalog;
#[expect(
    unreachable_pub,
    reason = "internal XML algorithms, also used by the benchmark facade"
)]
mod chars;
#[cfg(any(feature = "xsd", feature = "schematron", feature = "xslt"))]
mod compilation_diagnostic;
#[cfg(any(feature = "xsd", feature = "schematron", feature = "xslt"))]
pub mod compile;
#[cfg(all(test, feature = "std"))]
#[path = "../tests/support/io_failure.rs"]
mod io_failure;
#[cfg(all(test, feature = "std"))]
#[path = "../tests/support/scratch_dir.rs"]
mod scratch_dir;
#[cfg(feature = "catalog")]
#[doc(inline)]
pub use catalog::{Catalog, CatalogEntry, CatalogIter, CatalogOptions};
#[cfg(any(feature = "xsd", feature = "schematron", feature = "xslt"))]
mod compilation_step;
#[cfg(any(feature = "xsd", feature = "schematron", feature = "xslt"))]
pub(crate) use compilation_diagnostic::CompilationDiagnostic;
#[cfg(any(feature = "xsd", feature = "schematron", feature = "xslt"))]
mod document_request;
mod error;
#[cfg_attr(
    not(any(
        feature = "xslt",
        feature = "c14n",
        feature = "dsig",
        feature = "internal-bench",
        test
    )),
    expect(
        dead_code,
        reason = "builds without document processing do not use canonical escaping modes"
    )
)]
#[expect(
    unreachable_pub,
    reason = "internal XML algorithms, also used by the benchmark facade"
)]
mod escape;
mod event;
mod interner;
pub mod model;
mod name;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom", feature = "c14n"))]
mod normalized_event;
mod public_event;
mod public_names;
mod public_reader_metadata;
#[cfg(any(feature = "xsd", feature = "schematron", feature = "xslt"))]
mod schema_loading;
mod xml_name;
pub(crate) use xml_name::XmlName;
mod node;
mod nonmax;
#[cfg(any(feature = "xsd", feature = "schematron", feature = "xslt"))]
mod request_continuation;
pub mod serialization;
mod sink;
mod sync;
#[cfg(any(
    feature = "schematron",
    feature = "xslt",
    feature = "dsig",
    all(
        feature = "xinclude",
        any(feature = "readwrite-dom", feature = "readonly-dom")
    )
))]
pub(crate) use sync::LockCell;
#[cfg(any(feature = "c14n", feature = "xpath"))]
pub(crate) use sync::SpinCell;
#[cfg(feature = "xpath")]
pub(crate) use sync::{OnceSlot, SyncCell, U64Cell, UsizeCell};
mod text;
#[cfg(feature = "internal-bench")]
#[doc(hidden)]
pub mod uri;
#[cfg(not(feature = "internal-bench"))]
pub(crate) mod uri;

#[cfg(any(feature = "xsd", feature = "schematron", feature = "xslt"))]
pub(crate) use compilation_step::CompilationStep;
#[cfg(any(feature = "xsd", feature = "schematron", feature = "xslt"))]
pub(crate) use document_request::DocumentRequest;
#[doc(inline)]
pub use error::{Error, ErrorCategory, Position, Result};
pub(crate) use event::{Attribute, Declaration, DoctypeInfo, NamespaceBinding, XmlEvent};
pub(crate) use interner::{Atom, Interner};
pub(crate) use interner::{XML_NS_URI, XMLNS_NS_URI};
#[cfg(any(feature = "xpath", feature = "xsd"))]
pub(crate) use name::local_name;
pub(crate) use name::split_qname;
pub(crate) use name::split_qname_validated;
pub(crate) use name::{ExpandedName, QName};
#[cfg(feature = "dom")]
pub(crate) use node::NodeKind;
pub(crate) use text::XmlText;
pub(crate) use text::collapse_ascii_spaces;
#[cfg(any(
    feature = "xpath",
    feature = "xslt",
    feature = "xsd",
    feature = "internal-bench"
))]
pub(crate) use text::collapse_xml_whitespace;
pub(crate) use text::decode_predefined_entity;

#[cfg(feature = "c14n")]
pub mod c14n;
#[cfg(feature = "dom")]
pub mod dom;
mod reader;
pub mod stream;
/// Benchmark-only access to raw-reader measurements without exposing raw token types.
#[cfg(feature = "internal-bench")]
#[doc(hidden)]
pub use benchmarks::reader as bench_reader;
/// Benchmark-only workloads without exposing internal writer types.
#[cfg(feature = "internal-bench")]
#[doc(hidden)]
pub use benchmarks::writer as bench_writer;
#[cfg_attr(
    not(feature = "internal-bench"),
    expect(
        unreachable_pub,
        reason = "scanner items are exported only by the opt-in benchmark facade"
    )
)]
mod simd;
mod writer;
#[cfg(feature = "xpath")]
pub mod xpath;
#[cfg(feature = "xslt")]
pub mod xslt;

#[cfg(feature = "xsd")]
pub mod xsd;

#[cfg(feature = "schematron")]
pub mod schematron;

#[cfg(feature = "dsig")]
pub mod dsig;

/// Scanner access for the crate's standalone benchmarks.
#[cfg(feature = "internal-bench")]
#[doc(hidden)]
pub use benchmarks::simd as bench_simd;

/// Character classification and escaping access for the crate's standalone benchmarks.
#[cfg(feature = "internal-bench")]
#[doc(hidden)]
pub use benchmarks::core as bench_core;
