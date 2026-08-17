//! Output from an encoded-byte reading operation.

use super::ResourceRequest;
use crate::model::XmlEvent;

/// One item from a [`ReaderItems`](crate::stream::ReaderItems) operation: an event or a
/// resource request.
///
/// Both variants borrow the operation. Use the event before you ask for the next item. To keep
/// a value, copy it, for example with [`XmlEvent::text_cow`] or [`XmlEvent::attribute_cow`].
/// Answer a request before you ask for the next item.
///
/// A reader returns `Resource` only if you create it with
/// [`ByteReader::with_resource_requests`](crate::stream::ByteReader::with_resource_requests).
///
/// # Examples
///
/// ```
/// use exemel::model::EventKind;
/// use exemel::stream::{ByteReader, ReaderItem, ReaderOptions};
///
/// let xml = r#"<!DOCTYPE note SYSTEM "note.dtd"><note>Hi</note>"#;
/// let mut reader = ByteReader::with_resource_requests(&ReaderOptions::default());
/// let mut operation = reader.push(xml)?;
/// let mut log = Vec::new();
/// while let Some(item) = operation.next_item() {
///     match item? {
///         ReaderItem::Event(event) => {
///             if let EventKind::Text(text) = event.kind() {
///                 log.push(format!("text {text}"));
///             }
///         }
///         ReaderItem::Resource(request) => {
///             log.push(format!("request {}", request.system_id()));
///             request.unavailable();
///         }
///     }
/// }
/// assert_eq!(log, ["request note.dtd", "text Hi"]);
/// # Ok::<(), exemel::Error>(())
/// ```
#[derive(Debug)]
pub enum ReaderItem<'a> {
    /// The next event of the document.
    Event(XmlEvent<'a, 'static>),
    /// A request for an external resource. The reader needs the answer before it can continue.
    Resource(ResourceRequest<'a>),
}
