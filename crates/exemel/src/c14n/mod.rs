//! Canonical XML output for documents, subtrees, selected nodes, events, and encoded bytes.
//!
//! Canonical XML is one standard byte form for an XML document.
//! Two documents with the same logical content give the same canonical bytes.
//! XML signatures need this form, because a digest changes when one byte changes.
//! Use canonicalization when a protocol requires canonical XML, or to compare two documents.
//! Canonicalization does not remove every difference between documents with a similar meaning.
//! See [What canonicalization does not do](#what-canonicalization-does-not-do).
//!
//! Canonicalization makes these changes, and some others:
//!
//! - It encodes the output as UTF-8.
//! - It removes the XML declaration and the document type declaration.
//! - It writes namespace declarations first, then sorts the attributes by namespace URI and local name.
//! - It puts every attribute value in double quotes.
//! - It writes each empty element as a start tag and an end tag.
//! - It expands character and entity references, and it replaces each CDATA section with its text.
//! - It escapes special characters with a fixed set of references.
//! - It removes comments, unless you ask to keep them.
//!
//! To canonicalize, build a reusable [`CanonicalizationEngine`] with [`CanonicalizationEngine::builder`].
//! Then call one of its operations.
//! This example reads a string and collects the complete output:
//!
//! ```
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use bytesbuf::mem::GlobalPool;
//! use exemel::c14n::CanonicalizationEngine;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let xml = "<?xml version='1.0'?>\n\
//!            <order id='7' date='2024-05-01'><item/><note><![CDATA[a < b]]></note></order>";
//! let engine = CanonicalizationEngine::builder().build();
//! let memory = GlobalPool::new();
//! let output = engine.canonicalize_reader(StringEventReader::from_str(xml), &memory)?;
//! assert_eq!(
//!     output.to_vec(),
//!     br#"<order date="2024-05-01" id="7"><item></item><note>a &lt; b</note></order>"#,
//! );
//! # Ok(())
//! # }
//! ```
//!
//! # Choose a mode
//!
//! [`CanonicalizationMode`] selects one of three standard algorithms:
//!
//! - [`InclusiveXml10`](CanonicalizationMode::InclusiveXml10) is Canonical XML 1.0. This is the default.
//! - [`InclusiveXml11`](CanonicalizationMode::InclusiveXml11) is Canonical XML 1.1.
//!   It changes how a subtree gets `xml:base` and `xml:id` from omitted ancestors.
//! - [`Exclusive`](CanonicalizationMode::Exclusive) is Exclusive XML Canonicalization 1.0.
//!   It writes only the namespace declarations that the output uses.
//!
//! The inclusive modes keep every namespace declaration, even when no name uses it.
//! Exclusive mode suits a fragment that moves between documents, such as a signed message part.
//! Each mode removes comments by default.
//! Call [`comments(true)`](CanonicalizationEngineBuilder::comments) to keep them.
//! So the three modes give six algorithms in total.
//!
//! An inclusive prefix is a prefix that exclusive mode always declares.
//! List these prefixes with [`inclusive_prefixes`](CanonicalizationEngineBuilder::inclusive_prefixes).
//! The inclusive modes ignore the list.
//!
//! ```
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use bytesbuf::mem::GlobalPool;
//! use exemel::c14n::{CanonicalizationEngine, CanonicalizationMode};
//! use exemel::stream::adapters::StringEventReader;
//!
//! let xml = "<order xmlns:unused='urn:u'><!--draft--><item/></order>";
//! let memory = GlobalPool::new();
//! let inclusive = CanonicalizationEngine::builder().build();
//! let output = inclusive.canonicalize_reader(StringEventReader::from_str(xml), &memory)?;
//! assert_eq!(output.to_vec(), br#"<order xmlns:unused="urn:u"><item></item></order>"#);
//!
//! let exclusive = CanonicalizationEngine::builder()
//!     .mode(CanonicalizationMode::Exclusive)
//!     .comments(true)
//!     .build();
//! let output = exclusive.canonicalize_reader(StringEventReader::from_str(xml), &memory)?;
//! assert_eq!(output.to_vec(), b"<order><!--draft--><item></item></order>");
//! # Ok(())
//! # }
//! ```
//!
//! # Canonicalize a document tree
//!
//! Three operations read a document through a [`Navigator`](crate::dom::Navigator), such as `dom::Document`:
//!
//! - [`canonicalize`](CanonicalizationEngine::canonicalize) writes the whole document.
//! - [`canonicalize_subtree`](CanonicalizationEngine::canonicalize_subtree) writes one node and its descendants.
//! - [`canonicalize_subset`](CanonicalizationEngine::canonicalize_subset) writes only the nodes that you select.
//!
//! Each operation borrows the document. It does not copy the tree or parse it again.
//! Each operation returns a [`DocCanonicalizer`], an iterator of output chunks.
//! The apex of a subtree or subset is a topmost element in the output.
//! The apex gets the namespace declarations of its omitted ancestors.
//! The inclusive modes also copy inherited `xml:*` attributes, such as `xml:lang`, to the apex.
//! Exclusive mode does not inherit `xml:*` attributes.
//!
//! ```
//! # #[cfg(feature = "readwrite-dom")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use bytesbuf::mem::GlobalPool;
//! use exemel::c14n::CanonicalizationEngine;
//! use exemel::dom::Document;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let doc = Document::parse(StringEventReader::from_str(
//!     "<book xmlns='urn:books' xml:lang='en'><title>Dune</title></book>",
//! ))?;
//! let book = doc.document_element().ok_or("missing root element")?;
//! let title = book.as_node().child_elements().next().ok_or("missing title")?;
//! let engine = CanonicalizationEngine::builder().build();
//! let memory = GlobalPool::new();
//! let mut output = Vec::new();
//! for chunk in engine.canonicalize_subtree(title.as_node(), &memory) {
//!     chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
//! }
//! assert_eq!(output, br#"<title xmlns="urn:books" xml:lang="en">Dune</title>"#);
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "readwrite-dom"))]
//! # fn main() {}
//! ```
//!
//! # Read output in chunks
//!
//! Every operation returns output as `BytesView` chunks.
//! Each operation takes a memory provider, which supplies the storage for the chunks.
//! Use `bytesbuf::mem::GlobalPool`, or your own `bytesbuf::mem::Memory` implementation.
//! A chunk owns its memory, so it can outlive the operation and the source document.
//! You can keep the chunks, collect the bytes, or write them to a destination.
//! You can also await other work between two chunks.
//!
//! A chunk holds at most 65,536 bytes by default.
//! Change this limit with [`output_chunk_size`](CanonicalizationEngineBuilder::output_chunk_size).
//! A chunk can hold more than one slice, so consume every slice.
//! Read each iterator until it returns `None`.
//! An iterator returns an error at most once, and then it returns `None`.
//!
//! ```
//! # #[cfg(feature = "readwrite-dom")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use std::num::NonZeroUsize;
//!
//! use bytesbuf::mem::GlobalPool;
//! use exemel::c14n::CanonicalizationEngine;
//! use exemel::dom::Document;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let doc = Document::parse(StringEventReader::from_str("<list><item/></list>"))?;
//! let engine = CanonicalizationEngine::builder()
//!     .output_chunk_size(NonZeroUsize::new(8).ok_or("zero size")?)
//!     .build();
//! let memory = GlobalPool::new();
//! let mut chunks = Vec::new();
//! for chunk in engine.canonicalize(&doc, &memory) {
//!     chunks.push(chunk?.to_vec());
//! }
//! assert!(chunks.iter().all(|chunk| chunk.len() <= 8));
//! assert_eq!(chunks.concat(), b"<list><item></item></list>");
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "readwrite-dom"))]
//! # fn main() {}
//! ```
//!
//! The walks over a tree keep their stack on the heap, so a deep tree cannot overflow the call stack.
//! Namespace scopes, attribute data, subset indexes, and parser storage use memory outside the chunks.
//! The operations need no async runtime.
//! Sessions are `Send` but not `Sync`.
//!
//! # Canonicalize events as they arrive
//!
//! [`EventCanonicalizer`] takes the events of one whole document and returns output after each push.
//! Start a session with [`canonicalize_events`](CanonicalizationEngine::canonicalize_events).
//! [`push`](EventCanonicalizer::push) takes one event, and [`push_many`](EventCanonicalizer::push_many) takes a batch.
//! Each push returns [`CanonicalizationChunks`], which borrows the session and the input.
//! Read it until it returns `None`, even after the last chunk, before the next push.
//! If you drop it early, the session is cancelled.
//! At the end, call [`finish`](EventCanonicalizer::finish) to make sure that the document is complete.
//! The `finish` call produces no output.
//!
//! The events must contain `StartDocument`, one root element, and `EndDocument`.
//! Before you push the events, normalize their values, expand entities, and resolve names.
//! Events cannot give a subtree or a subset.
//! Those operations need ancestor and namespace information that a filtered event stream does not contain.
//!
//! ```
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use bytesbuf::mem::GlobalPool;
//! use exemel::c14n::CanonicalizationEngine;
//! use exemel::model::{EventKind, XmlEvent, XmlName};
//!
//! let name = XmlName::new("greeting");
//! let events = [
//!     XmlEvent::new(EventKind::StartDocument { declaration: None }),
//!     XmlEvent::start_element(name),
//!     XmlEvent::text("Hello & welcome"),
//!     XmlEvent::end_element(name),
//!     XmlEvent::new(EventKind::EndDocument),
//! ];
//! let engine = CanonicalizationEngine::builder().build();
//! let memory = GlobalPool::new();
//! let mut session = engine.canonicalize_events(&memory);
//! let mut output = Vec::new();
//! for chunk in session.push_many(&events)? {
//!     chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
//! }
//! session.finish()?;
//! assert_eq!(output, b"<greeting>Hello &amp; welcome</greeting>");
//! # Ok(())
//! # }
//! ```
//!
//! # Canonicalize encoded bytes
//!
//! With the `std` feature, [`ByteCanonicalizer`] takes encoded XML in chunks of any size.
//! A chunk can end in the middle of a character or an XML token.
//! Start a session with [`canonicalize_bytes`] or [`canonicalize_bytes_with_options`].
//! The session detects the encoding from a byte order mark or the XML declaration.
//! It never fetches external resources.
//! Its `finish` method ends the input and returns the last output chunks.
//!
//! ```
//! # #[cfg(feature = "std")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use bytesbuf::mem::GlobalPool;
//! use exemel::c14n::CanonicalizationEngine;
//!
//! let engine = CanonicalizationEngine::builder().build();
//! let memory = GlobalPool::new();
//! let mut session = engine.canonicalize_bytes(&memory);
//! let mut output = Vec::new();
//! for chunk in session.push(b"<?xml version='1.0' encoding='ISO-8859-1'?><city>M\xfcnchen</city>")? {
//!     chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
//! }
//! for chunk in session.finish()? {
//!     chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
//! }
//! assert_eq!(output, "<city>München</city>".as_bytes());
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "std"))]
//! # fn main() {}
//! ```
//!
//! # Collect the complete output
//!
//! [`canonicalize_reader`](CanonicalizationEngine::canonicalize_reader) reads an
//! [`EventReader`](crate::stream::adapters::EventReader) to its end.
//! It returns all the output as one `BytesView`, and it works without `std`.
//! It reads the input in steps without a document tree, but it keeps all the output in memory.
//! For a string, use [`StringEventReader::from_str`](crate::stream::adapters::StringEventReader::from_str).
//! With `std`, use `stream::adapters::IoEventReader::from_file` or `stream::adapters::IoEventReader::from_reader` for I/O.
//!
//! Set the parsing policy and the limits on the reader, because the engine cannot inspect the reader configuration.
//! Turn off recovery, and supply normalized events.
//! The standard readers process internal DTDs by default without requests for external resources.
//! Prohibit DTDs when you do not need them.
//! Otherwise, resolve the external declarations and entities that you need before canonicalization.
//! An error discards the partial output:
//!
//! ```
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use bytesbuf::mem::GlobalPool;
//! use exemel::c14n::{CanonicalizationEngine, CanonicalizerErrorKind};
//! use exemel::stream::adapters::StringEventReader;
//!
//! let engine = CanonicalizationEngine::builder().build();
//! let memory = GlobalPool::new();
//! let result = engine.canonicalize_reader(StringEventReader::from_str("<a><b></a>"), &memory);
//! let error = result.err().ok_or("mismatched tags must fail")?;
//! assert_eq!(error.kind(), CanonicalizerErrorKind::Read);
//! # Ok(())
//! # }
//! ```
//!
//! # Handle errors
//!
//! Every operation reports failures as a [`CanonicalizerError`].
//! Its [`kind`](CanonicalizerError::kind) gives the cause:
//!
//! - [`Read`](CanonicalizerErrorKind::Read): XML processing failed. This includes reader errors and session errors, such as a cancelled session.
//! - [`InvalidEvent`](CanonicalizerErrorKind::InvalidEvent): the event sequence is incomplete, out of order, or mismatched, or it has an unexpanded entity.
//! - [`InvalidUtf8`](CanonicalizerErrorKind::InvalidUtf8): the canonical output was not valid UTF-8.
//! - `Write`: with `std`, an output writer failed.
//!
//! An error ends the session. Each later call on the session returns the same error.
//! The `?` operator converts a [`CanonicalizerError`] into an [`exemel::Error`](crate::Error).
//!
//! ```
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use bytesbuf::mem::GlobalPool;
//! use exemel::c14n::{CanonicalizationEngine, CanonicalizerErrorKind};
//! use exemel::model::{EventKind, XmlEvent};
//!
//! let engine = CanonicalizationEngine::builder().build();
//! let memory = GlobalPool::new();
//! let mut session = engine.canonicalize_events(&memory);
//! let start = XmlEvent::new(EventKind::StartDocument { declaration: None });
//! for chunk in session.push(&start)? {
//!     chunk?;
//! }
//! let error = session.finish().err().ok_or("an incomplete document must fail")?;
//! assert_eq!(error.kind(), CanonicalizerErrorKind::InvalidEvent);
//! assert_eq!(error.to_string(), "invalid XML event stream: incomplete XML document");
//! # Ok(())
//! # }
//! ```
//!
//! # What canonicalization does not do
//!
//! Canonical XML removes differences in syntax, but other differences stay:
//!
//! - Prefixes stay as written. Two documents that use different prefixes for one namespace give different bytes.
//! - Whitespace text inside the document element stays. A change in indentation changes the output.
//! - A prefix inside an attribute value or text, such as `type="p:Order"`, is plain text.
//!   Exclusive mode can omit the declaration of such a prefix, unless you list it as an inclusive prefix.
//! - Canonicalization does not validate the document against a schema.
//! - The engine does not write to a file or a socket. Your code writes each chunk.
//!
//! # Main types
//!
//! These are the main types of this module:
//!
//! - [`CanonicalizationEngine`] holds a fixed configuration and starts every operation.
//! - [`CanonicalizationEngineBuilder`] sets the mode, comments, inclusive prefixes, and chunk size.
//! - [`CanonicalizationMode`] selects the algorithm.
//! - [`DocCanonicalizer`] returns the output of a document, subtree, or subset operation.
//! - [`EventCanonicalizer`] is a session for events that your code supplies.
//! - [`ByteCanonicalizer`] is a session for encoded bytes. It needs the `std` feature.
//! - [`CanonicalizationChunks`] returns the output of one push, or of `finish` on a byte session.
//! - [`CanonicalizerError`] and [`CanonicalizerErrorKind`] report and classify failures.
//!
// The byte session needs `std`. Without it, these links point to the section about it.
#![cfg_attr(feature = "std", doc = "[`ByteCanonicalizer`]: ByteCanonicalizer")]
#![cfg_attr(
    feature = "std",
    doc = "[`canonicalize_bytes`]: CanonicalizationEngine::canonicalize_bytes"
)]
#![cfg_attr(
    feature = "std",
    doc = "[`canonicalize_bytes_with_options`]: CanonicalizationEngine::canonicalize_bytes_with_options"
)]
#![cfg_attr(
    not(feature = "std"),
    doc = "[`ByteCanonicalizer`]: #canonicalize-encoded-bytes"
)]
#![cfg_attr(
    not(feature = "std"),
    doc = "[`canonicalize_bytes`]: #canonicalize-encoded-bytes"
)]
#![cfg_attr(
    not(feature = "std"),
    doc = "[`canonicalize_bytes_with_options`]: #canonicalize-encoded-bytes"
)]
#![expect(
    clippy::future_not_send,
    reason = "internal resumable futures are polled locally and borrow caller-owned sources and memory"
)]

extern crate alloc;

#[cfg(any(feature = "std", test))]
extern crate std;

#[cfg(test)]
#[path = "../../tests/c14n/support/collected.rs"]
pub(crate) mod test_support;

#[cfg(test)]
use memory::test_memory;

mod attr_entry;
#[cfg(feature = "std")]
mod byte_canonicalizer;
mod canonicalization_chunks;
mod canonicalization_engine;
mod canonicalization_engine_builder;
mod canonicalization_mode;
mod canonicalizer_error;
mod chunk_driver;
mod chunk_output;
mod doc_canonicalizer;
mod document;
mod escape;
mod event_canonicalizer;
mod event_engine;
mod single_event_chunks;
#[cfg(feature = "dsig")]
pub(crate) use event_engine::EventEngine as SignatureEventValidator;
mod event_input;
mod namespace_scope;
mod position_set;
mod prefix_list;
mod scratch;
mod serializer;
mod subset;
mod unobserved;
mod walk_observer;
mod xml_attrs;

#[cfg(feature = "dsig")]
pub(crate) use walk_observer::WalkObserver;
#[cfg(feature = "dsig")]
pub(crate) use xml_attrs::has_scheme_uri;

#[cfg(feature = "std")]
#[doc(inline)]
pub use byte_canonicalizer::ByteCanonicalizer;
#[doc(inline)]
pub use canonicalization_chunks::CanonicalizationChunks;
#[doc(inline)]
pub use canonicalization_engine::CanonicalizationEngine;
#[doc(inline)]
pub use canonicalization_engine_builder::CanonicalizationEngineBuilder;
#[doc(inline)]
pub use canonicalization_mode::CanonicalizationMode;
#[doc(inline)]
pub use canonicalizer_error::{CanonicalizerError, CanonicalizerErrorKind};
#[doc(inline)]
pub use doc_canonicalizer::DocCanonicalizer;
#[doc(inline)]
pub use event_canonicalizer::EventCanonicalizer;

#[cfg(test)]
mod memory {
    use bytesbuf::mem::GlobalPool;
    use std::sync::OnceLock;

    pub(super) fn test_memory() -> &'static GlobalPool {
        static MEMORY: OnceLock<GlobalPool> = OnceLock::new();
        MEMORY.get_or_init(GlobalPool::new)
    }
}
