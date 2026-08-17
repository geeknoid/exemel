//! Simple readers and writers for strings, collected bytes, and `std::io`.
//!
//! The sessions in [`crate::stream`] leave all I/O to the caller. The adapters in this module
//! do the common cases for you. Each adapter finishes the work for one event before it returns.
//!
//! | Type | Input or output | Needs `std` |
//! | --- | --- | --- |
//! | [`StringEventReader`] | Reads a `&str` or UTF-8 bytes | No |
//! | `IoEventReader` | Reads a `std::io::Read` source | Yes |
//! | [`BytesWriter`] | Collects bytes or a `String` | No |
//! | `IoEventWriter` | Writes to a `std::io::Write` destination | Yes |
//! | `ElementScope` | Writes the children of an element in a callback | Yes |
//!
//! The [`EventReader`] trait is the shared interface of the readers. Code that takes an
//! `impl EventReader` works with every reader, and with your own event sources too. The typed
//! readers in [`crate::serialization`], such as [`crate::serialization::Records`], accept any
//! event reader.
//!
//! For full control of the input and the output, use [`ByteReader`](super::ByteReader) and
//! [`EventWriter`](super::EventWriter). The adapters use the same configuration types,
//! [`ReaderOptions`](super::ReaderOptions) and [`WriterOptions`](super::WriterOptions).
//!
//! # Read events
//!
//! A reader lends one event at a time. Each event borrows the reader, so use the event before
//! you ask for the next one. Read through `None` to make sure that the whole document is
//! well-formed. An error appears once and ends the reading.
//!
//! [`StringEventReader`] reads a whole document from a string, without a copy. Its events
//! borrow names and text from the string where possible. With the `std` feature,
//! `IoEventReader` reads and decodes bytes from a file, a socket, or another
//! `std::io::Read` source. It keeps only part of the document in memory.
//!
//! ```
//! use exemel::stream::adapters::{EventReader, StringEventReader};
//!
//! fn count<'a>(mut reader: impl EventReader<'a>) -> exemel::Result<usize> {
//!     let mut count = 0;
//!     while let Some(event) = reader.next_event() {
//!         event?;
//!         count += 1;
//!     }
//!     Ok(count)
//! }
//!
//! // StartDocument, StartElement, EndElement, and EndDocument.
//! assert_eq!(count(StringEventReader::from_str("<root/>"))?, 4);
//! # Ok::<(), exemel::Error>(())
//! ```
//!
//! The same function reads from `std::io`:
//!
//! ```
//! # #[cfg(feature = "std")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::stream::adapters::{EventReader, IoEventReader};
//! use std::io::Cursor;
//!
//! fn count<'a>(mut reader: impl EventReader<'a>) -> exemel::Result<usize> {
//!     let mut count = 0;
//!     while let Some(event) = reader.next_event() {
//!         event?;
//!         count += 1;
//!     }
//!     Ok(count)
//! }
//!
//! let source = Cursor::new(b"<list><item/><item/></list>");
//! assert_eq!(count(IoEventReader::from_reader(source))?, 8);
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "std"))]
//! # fn main() {}
//! ```
//!
//! # Answer resource requests
//!
//! The readers read the internal DTD subset, but they never load an external resource on their
//! own. To load external resources, call [`EventReader::next_event_with_resources`] for every
//! event, starting with the first one. The reader calls your function with each
//! [`ResourceRequest`](super::ResourceRequest). The function must answer the request.
//!
//! ```
//! use exemel::model::EventKind;
//! use exemel::stream::ResourceRequest;
//! use exemel::stream::adapters::{EventReader, StringEventReader};
//!
//! let xml = r#"<!DOCTYPE note [<!ENTITY sig SYSTEM "sig.txt">]><note>Thanks, &sig;</note>"#;
//! let mut reader = StringEventReader::from_str(xml);
//! let mut answer = |request: ResourceRequest<'_>| {
//!     match request.system_id() {
//!         "sig.txt" => request.provide("Ann"),
//!         _ => request.unavailable(),
//!     }
//!     Ok(())
//! };
//! let mut text = String::new();
//! while let Some(event) = reader.next_event_with_resources(None, &mut answer) {
//!     if let EventKind::Text(part) = event?.kind() {
//!         text.push_str(part);
//!     }
//! }
//! assert_eq!(text, "Thanks, Ann");
//! # Ok::<(), exemel::Error>(())
//! ```
//!
//! # Write events
//!
//! By default, every writer needs a whole document. With
//! [`WriterOptions::with_fragments`](super::WriterOptions::with_fragments), it accepts
//! fragments. Call `finish` to make sure that the output is complete and to get the last bytes.
//!
//! [`BytesWriter`] collects all the output in memory. With the `std` feature, `IoEventWriter`
//! writes to a `std::io::Write` destination. After a destination error, it keeps the unwritten
//! bytes, so you can retry with `flush`. Its `element` and `document` methods take a callback
//! that writes the children of an element through an `ElementScope`. The writer then closes the
//! element for you.
//!
//! ```
//! use bytesbuf::mem::GlobalPool;
//! use exemel::stream::WriterOptions;
//! use exemel::stream::adapters::{BytesWriter, StringEventReader};
//!
//! let memory = GlobalPool::new();
//! let options = WriterOptions::new().with_write_declaration(false);
//! let mut writer = BytesWriter::with_utf8_options(options, &memory)?;
//! let mut reader = StringEventReader::from_str("<note>Tom &amp; Ann</note>");
//! while let Some(event) = reader.next_event() {
//!     writer.push(&event?)?;
//! }
//! assert_eq!(writer.finish_string()?, "<note>Tom &amp; Ann</note>");
//! # Ok::<(), exemel::Error>(())
//! ```
//!
//! Write a document with element callbacks:
//!
//! ```
//! # #[cfg(feature = "std")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::model::XmlName;
//! use exemel::stream::WriterOptions;
//! use exemel::stream::adapters::IoEventWriter;
//!
//! let memory = bytesbuf::mem::GlobalPool::new();
//! let options = WriterOptions::new().with_write_declaration(false);
//! let mut writer = IoEventWriter::with_options(Vec::new(), options, &memory);
//! writer.document(XmlName::new("order"), |order| {
//!     order.text_element(XmlName::new("item"), "pen")?;
//!     order.element(XmlName::new("note"), |note| note.text("Gift & card"))
//! })?;
//! writer.finish()?;
//! let output = writer.into_inner().map_err(|_| "the writer did not finish")?;
//! assert_eq!(output, b"<order><item>pen</item><note>Gift &amp; card</note></order>");
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "std"))]
//! # fn main() {}
//! ```
//!
//! # Implement an event source
//!
//! Implement [`EventReader`] to give your own events to code that reads events. Only
//! `next_event` is required. The other methods have default bodies. For example,
//! [`EventReader::read_element_text`] works with every implementation.
//!
//! ```
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::model::{EventKind, XmlEvent, XmlName};
//! use exemel::stream::adapters::EventReader;
//!
//! struct Replay<'a>(std::vec::IntoIter<XmlEvent<'a, 'a>>);
//!
//! impl<'a> EventReader<'a> for Replay<'a> {
//!     fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'a>>> {
//!         self.0.next().map(Ok)
//!     }
//! }
//!
//! let name = XmlName::new("note");
//! let mut reader = Replay(vec![
//!     XmlEvent::new(EventKind::StartDocument { declaration: None }),
//!     XmlEvent::start_element(name),
//!     XmlEvent::text("Hi"),
//!     XmlEvent::end_element(name),
//!     XmlEvent::new(EventKind::EndDocument),
//! ].into_iter());
//! reader.next_event().ok_or("missing start document")??;
//! reader.next_event().ok_or("missing root element")??;
//! assert_eq!(reader.read_element_text()?, "Hi");
//! # Ok(())
//! # }
//! ```

#[cfg(feature = "std")]
mod blocking_writer_backend;
#[cfg(feature = "std")]
mod blocking_writer_core;
mod bytes_writer;
mod destination_writer;
#[cfg(feature = "c14n")]
pub(crate) use destination_writer::ensure_collectable;
#[cfg(feature = "std")]
mod element_scope;
mod event_reader;
#[cfg(feature = "std")]
mod io_event_writer;
#[cfg(feature = "std")]
mod io_event_writer_into_inner_error;
#[cfg(feature = "std")]
mod scope_guard;
#[cfg(feature = "std")]
mod scoped_output;

#[cfg(feature = "std")]
#[doc(inline)]
pub use crate::reader::IoEventReader;
#[doc(inline)]
pub use crate::reader::StringEventReader;
#[doc(inline)]
pub use bytes_writer::BytesWriter;
#[cfg(feature = "std")]
#[doc(inline)]
pub use element_scope::ElementScope;
#[doc(inline)]
pub use event_reader::EventReader;
#[cfg(feature = "std")]
#[doc(inline)]
pub use io_event_writer::IoEventWriter;
#[cfg(feature = "std")]
#[doc(inline)]
pub use io_event_writer_into_inner_error::IoEventWriterIntoInnerError;
