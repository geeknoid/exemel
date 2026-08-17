//! Read and write XML events without building a document tree.
//!
//! This module has the streaming sessions. A session is a long-lived reader or writer that the
//! caller drives one call at a time. The sessions do no I/O. You give them bytes or events, and
//! they give back events or bytes. So the same code works in blocking programs, in async tasks,
//! and without the standard library.
//!
//! - [`ByteReader`] parses encoded bytes into events.
//! - [`EventWriter`] writes events as encoded bytes.
//! - [`ReaderOptions`] and [`WriterOptions`] hold their configuration.
//! - The [`adapters`] module has simpler readers and writers for strings, collected bytes, and
//!   `std::io`.
//!
//! # Read events from a string
//!
//! If the whole document is already in a string, use [`adapters::StringEventReader`]. Call
//! `next_event` until it returns `None`. Each event borrows the reader, so use the event before
//! you ask for the next one. [`XmlEvent::kind`](crate::model::XmlEvent::kind) gives the names,
//! attributes, and text. The reader stores the names, and the events borrow names and values
//! where possible.
//!
//! ```
//! use exemel::model::EventKind;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let mut reader = StringEventReader::from_str("<root><item>hello</item></root>");
//! let mut names = Vec::new();
//! while let Some(event) = reader.next_event() {
//!     if let EventKind::StartElement { name, .. } = event?.kind() {
//!         names.push(name.local.to_owned());
//!     }
//! }
//! assert_eq!(names, ["root", "item"]);
//! # Ok::<(), exemel::Error>(())
//! ```
//!
//! # Read bytes in chunks
//!
//! [`ByteReader`] accepts the input in chunks, which are blocks of bytes that arrive one after
//! another. Each call to [`ByteReader::push`] returns an operation, [`ReaderItems`]. An
//! operation is the borrowed sequence of results from one call. Call
//! [`ReaderItems::next_item`] until it returns `None`, then push the next chunk. After the last
//! chunk, call [`ByteReader::finish`] and drain that operation too. The last operation reports
//! an error if the document is incomplete.
//!
//! A chunk can end anywhere, even inside a name or a multi-byte character. An empty chunk does
//! not end the input. Do not drop an operation before it returns `None`. The reader then
//! cancels the session.
//!
//! ```
//! use exemel::model::EventKind;
//! use exemel::stream::{ByteReader, ReaderItem};
//!
//! // The split falls inside the two bytes of "é".
//! let (first, second) = "<note>café</note>".as_bytes().split_at(10);
//! let mut reader = ByteReader::new();
//! let mut text = String::new();
//! for chunk in [first, second] {
//!     let mut operation = reader.push(chunk)?;
//!     while let Some(item) = operation.next_item() {
//!         if let ReaderItem::Event(event) = item? {
//!             if let EventKind::Text(part) = event.kind() {
//!                 text.push_str(part);
//!             }
//!         }
//!     }
//! }
//! let mut operation = reader.finish()?;
//! while let Some(item) = operation.next_item() {
//!     item?;
//! }
//! assert_eq!(text, "café");
//! # Ok::<(), exemel::Error>(())
//! ```
//!
//! # Answer resource requests
//!
//! A document can refer to an external DTD subset or to an external entity in another file. No
//! reader fetches these resources on its own. By default, the reader skips them. To load them,
//! create the reader with [`ByteReader::with_resource_requests`]. The operation then can return
//! [`ReaderItem::Resource`] with a [`ResourceRequest`]. Answer each request before you call
//! `next_item` again:
//!
//! - [`ResourceRequest::provide`] gives the reader the decoded text of the resource.
//! - [`ResourceRequest::unavailable`] tells the reader to continue without the resource.
//! - [`ResourceRequest::fail`] stops the read with your own error.
//!
//! The request has the system ID and the public ID from the document. Treat them as untrusted
//! input, and load only the resources that your application allows.
//!
//! ```
//! use exemel::model::EventKind;
//! use exemel::stream::{ByteReader, ReaderItem, ReaderItems, ReaderOptions};
//!
//! fn drain<B>(mut operation: ReaderItems<'_, B>, text: &mut String) -> exemel::Result<()>
//! where
//!     B: AsRef<[u8]>,
//! {
//!     while let Some(item) = operation.next_item() {
//!         match item? {
//!             ReaderItem::Event(event) => {
//!                 if let EventKind::Text(part) = event.kind() {
//!                     text.push_str(part);
//!                 }
//!             }
//!             ReaderItem::Resource(request) if request.system_id() == "note.dtd" => {
//!                 request.provide(r#"<!ENTITY sig "Ann">"#);
//!             }
//!             ReaderItem::Resource(request) => request.unavailable(),
//!         }
//!     }
//!     Ok(())
//! }
//!
//! let xml = r#"<!DOCTYPE note SYSTEM "note.dtd"><note>Thanks, &sig;</note>"#;
//! let mut reader = ByteReader::with_resource_requests(&ReaderOptions::default());
//! let mut text = String::new();
//! drain(reader.push(xml)?, &mut text)?;
//! drain(reader.finish()?, &mut text)?;
//! assert_eq!(text, "Thanks, Ann");
//! # Ok::<(), exemel::Error>(())
//! ```
//!
//! # Write events
//!
//! [`EventWriter`] turns events into encoded bytes. It takes a memory provider, the `bytesbuf`
//! value that supplies storage for the output chunks. `bytesbuf::mem::GlobalPool` is a simple
//! choice. Each call to [`EventWriter::push`] returns a [`WriterChunks`] operation, which is an
//! iterator of output chunks. Drain it through `None`, even when it yields nothing.
//!
//! The writer yields only full chunks, 65,536 bytes by default, and keeps the rest between
//! events. [`EventWriter::flush`] returns the partial chunk early, without a complete document.
//! After the `EndDocument` event, [`EventWriter::finish`] returns the last partial chunk. The
//! chunks own their storage from the memory provider, so they can outlive the writer.
//!
//! The writer makes sure that the events form well-formed XML. For example, it rejects an
//! illegal name, an end tag that does not match, and a second root element. A drop does not
//! complete or flush a session.
//!
//! ```
//! use bytesbuf::mem::GlobalPool;
//! use exemel::model::{Attribute, EventKind, XmlEvent, XmlName};
//! use exemel::stream::EventWriter;
//!
//! let memory = GlobalPool::new();
//! let mut writer = EventWriter::new(&memory);
//! let id = [Attribute { name: XmlName::new("id"), value: "7" }];
//! let events = [
//!     XmlEvent::new(EventKind::StartDocument { declaration: None }),
//!     XmlEvent::start_element(XmlName::new("order")).with_attributes(&id)?,
//!     XmlEvent::text("2 books"),
//!     XmlEvent::end_element(XmlName::new("order")),
//!     XmlEvent::new(EventKind::EndDocument),
//! ];
//! let mut output = Vec::new();
//! for event in &events {
//!     for chunk in writer.push(event)? {
//!         chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
//!     }
//! }
//! if let Some(mut last) = writer.finish()? {
//!     last.consume_all_slices(|slice| output.extend_from_slice(slice));
//! }
//! assert_eq!(output, br#"<?xml version="1.0"?><order id="7">2 books</order>"#);
//! # Ok::<(), exemel::Error>(())
//! ```
//!
//! If you want all the output at once, use [`adapters::BytesWriter`]. It collects every chunk in
//! memory. With the `std` feature, `adapters::IoEventWriter` writes to a `std::io::Write`
//! destination. It writes each full chunk at once and the partial chunk at `flush` or `finish`.
//!
//! # Configure the output
//!
//! [`WriterOptions`] controls the format of the output. It sets the indentation, the XML
//! declaration, the encoding, the byte-order mark, and the chunk size. Indentation adds
//! whitespace text between elements, so use it only for output that people read.
//!
//! ```
//! use bytesbuf::mem::GlobalPool;
//! use exemel::stream::WriterOptions;
//! use exemel::stream::adapters::{BytesWriter, StringEventReader};
//!
//! let memory = GlobalPool::new();
//! let options = WriterOptions::new().with_write_declaration(false).with_indent(Some("  ".into()));
//! let mut writer = BytesWriter::with_utf8_options(options, &memory)?;
//! let mut reader = StringEventReader::from_str("<order><item>pen</item><item>ink</item></order>");
//! while let Some(event) = reader.next_event() {
//!     writer.push(&event?)?;
//! }
//! assert_eq!(
//!     writer.finish_string()?,
//!     "<order>\n  <item>pen</item>\n  <item>ink</item>\n</order>",
//! );
//! # Ok::<(), exemel::Error>(())
//! ```
//!
//! With [`WriterOptions::with_fragments`], a writer accepts balanced fragments instead of a
//! whole document. A fragment is element content without the document events, so it can have
//! more than one top-level element. Every event writer supports fragments.
//!
//! ```
//! use bytesbuf::mem::GlobalPool;
//! use exemel::model::{XmlEvent, XmlName};
//! use exemel::stream::WriterOptions;
//! use exemel::stream::adapters::BytesWriter;
//!
//! let memory = GlobalPool::new();
//! let options = WriterOptions::new().with_fragments(true);
//! let mut writer = BytesWriter::with_utf8_options(options, &memory)?;
//! for title in ["Dune", "Emma"] {
//!     writer.push(&XmlEvent::start_element(XmlName::new("title")))?;
//!     writer.push(&XmlEvent::text(title))?;
//!     writer.push(&XmlEvent::end_element(XmlName::new("title")))?;
//! }
//! assert_eq!(writer.finish_string()?, "<title>Dune</title><title>Emma</title>");
//! # Ok::<(), exemel::Error>(())
//! ```
//!
//! The writer uses a faster implementation for UTF-8 output without indentation, a byte-order
//! mark, duplicate-namespace omission, or empty-element tags. Both implementations make sure
//! that the XML is well-formed.
//!
//! # Configure the reader
//!
//! [`ReaderOptions`] holds the limits, the DTD handling, and the parsing switches. A limit is a
//! maximum that stops oversized or hostile input. The default configuration never fetches
//! external resources and has limits on depth, size, and entity expansion. For untrusted input,
//! start from [`ReaderOptions::hardened`], which also prohibits DTDs.
//!
//! ```
//! use exemel::ErrorCategory;
//! use exemel::stream::{ByteReader, ReaderOptions};
//!
//! let options = ReaderOptions::hardened().with_max_attributes_per_element(2);
//! let mut reader = ByteReader::with_options(&options);
//! let mut operation = reader.push(r#"<order id="7" date="2024-05-01" rush="yes"/>"#)?;
//! let mut failure = None;
//! while let Some(item) = operation.next_item() {
//!     failure = item.err().or(failure);
//! }
//! assert_eq!(failure.map(|error| error.category()), Some(ErrorCategory::ResourceLimit));
//! # Ok::<(), exemel::Error>(())
//! ```
//!
//! # Handle errors
//!
//! Each session keeps its first failure. An error from an operation appears once and ends that
//! operation. Every later call on the session returns the same error, and `failure()` returns
//! it too. XML errors are permanent.
//!
//! An I/O error from `adapters::IoEventWriter` is different. The writer keeps the unwritten
//! bytes, so retry with `flush` or `finish`. Do not push the same event again.
//!
//! ```
//! use exemel::stream::ByteReader;
//!
//! let mut reader = ByteReader::new();
//! let error = {
//!     let mut operation = reader.push("<order></item>")?;
//!     let mut failure = None;
//!     while let Some(item) = operation.next_item() {
//!         failure = item.err().or(failure);
//!     }
//!     failure
//! };
//! assert!(error.as_ref().is_some_and(|error| error.is_mismatched_end_tag()));
//! assert_eq!(reader.failure(), error.as_ref());
//! assert_eq!(reader.push("<order/>").err(), error);
//! # Ok::<(), exemel::Error>(())
//! ```
//!
//! # Use sessions from async code
//!
//! The crate depends on no async runtime. An async task feeds chunks to a session and drains
//! each operation at the points that its runtime requires. The caller controls backpressure,
//! because a session only asks for more input or returns a result.
//!
//! The sessions and their operations are `Send` but not `Sync`. So a task on a multi-threaded
//! runtime can hold a session across an `.await`. A typical task awaits a chunk, pushes it, and
//! drains the operation before its next `.await`. A task can also hold a [`ResourceRequest`]
//! across an `.await` while it loads the resource.
//!
//! ```
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::model::EventKind;
//! use exemel::stream::{ByteReader, ReaderItem, ReaderItems};
//!
//! // This function stands for an async source, such as a socket.
//! async fn next_chunk(chunks: &mut std::vec::IntoIter<&'static str>) -> Option<&'static str> {
//!     chunks.next()
//! }
//!
//! fn count_starts<B: AsRef<[u8]>>(mut operation: ReaderItems<'_, B>) -> exemel::Result<usize> {
//!     let mut count = 0;
//!     while let Some(item) = operation.next_item() {
//!         if let ReaderItem::Event(event) = item? {
//!             count += usize::from(matches!(event.kind(), EventKind::StartElement { .. }));
//!         }
//!     }
//!     Ok(count)
//! }
//!
//! async fn count_elements(chunks: Vec<&'static str>) -> exemel::Result<usize> {
//!     let mut chunks = chunks.into_iter();
//!     let mut reader = ByteReader::new();
//!     let mut count = 0;
//!     while let Some(chunk) = next_chunk(&mut chunks).await {
//!         count += count_starts(reader.push(chunk)?)?;
//!     }
//!     count += count_starts(reader.finish()?)?;
//!     Ok(count)
//! }
//!
//! let task = count_elements(vec!["<order><it", "em/><item/></order>"]);
//! fn require_send<T: Send>(_: &T) {}
//! require_send(&task);
//! # let mut task = std::pin::pin!(task);
//! # let mut context = std::task::Context::from_waker(std::task::Waker::noop());
//! # let std::task::Poll::Ready(count) = task.as_mut().poll(&mut context) else {
//! #     return Err("the task did not finish".into());
//! # };
//! # assert_eq!(count?, 3);
//! # Ok(())
//! # }
//! ```
//!
//! # Main types
//!
//! Choose a type by where your input comes from and where your output goes:
//!
//! - [`adapters::StringEventReader`] reads a `&str` that holds a whole document.
//! - With the `std` feature, `adapters::IoEventReader` reads from a `std::io::Read` source.
//! - [`ByteReader`] reads bytes that the caller pushes in chunks, with optional
//!   [`ResourceRequest`]s.
//! - [`EventWriter`] writes events as chunks that the caller drains.
//! - [`adapters::BytesWriter`] collects all the output as bytes or a string.
//! - With the `std` feature, `adapters::IoEventWriter` writes to a `std::io::Write` destination.
//!
//! The typed record readers and the traits that map events to Rust values are in
//! [`crate::serialization`]. A complete record does not prove that the outer document is
//! well-formed. Read and finish the whole input to get that guarantee.

pub mod adapters;
#[doc(inline)]
pub use crate::reader::{
    ByteReader, DtdPolicy, ReaderItem, ReaderItems, ReaderOptions, ResourceRequest,
};
#[doc(inline)]
pub use crate::writer::{EventWriter, OutputEncoding, WriterChunks, WriterOptions};

mod framing;

pub(crate) use framing::Framing;
