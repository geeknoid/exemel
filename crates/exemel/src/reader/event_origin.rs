/// A base-URI boundary for one XML event.
///
/// A base URI is the address that relative links in the content resolve against. When a reader
/// expands an external entity, the content comes from another URI. The reader then attaches an
/// origin to each start-element or processing-instruction event from that entity.
///
/// The URI replaces the enclosing base URI for the event. It does not add an `xml:base`
/// attribute. Descendants inherit this boundary until another boundary replaces it. A relative
/// `xml:base` on the element applies after this URI.
///
/// Readers expose this value through
/// [`EventReader::event_origin`](crate::stream::adapters::EventReader::event_origin) and
/// [`ReaderItems::event_origin`](crate::stream::ReaderItems::event_origin). The value borrows
/// the reader and cannot outlive that borrow.
///
/// # Examples
///
/// Find the origin of an element that an external entity produced:
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::model::EventKind;
/// use exemel::stream::adapters::{EventReader, StringEventReader};
///
/// const PART: &str = "https://example.org/part.xml";
/// let xml = r#"<!DOCTYPE r [<!ENTITY part SYSTEM "https://example.org/part.xml">]><r>&part;</r>"#;
/// let mut reader = StringEventReader::from_str(xml);
/// let mut origins = Vec::new();
/// loop {
///     let mut answer = |request: exemel::stream::ResourceRequest<'_>| {
///         request.provide("<chapter/>");
///         Ok(())
///     };
///     let Some(event) = reader.next_event_with_resources(None, &mut answer) else { break };
///     let event = event?;
///     let EventKind::StartElement { name, .. } = event.kind() else { continue };
///     let name = name.local.to_string();
///     let origin = reader.event_origin().map(|origin| origin.base_uri().to_string());
///     origins.push((name, origin));
/// }
/// assert_eq!(origins, [("r".into(), None), ("chapter".into(), Some(PART.into()))]);
/// # Ok(())
/// # }
/// ```
///
/// Attach an origin to an event that you build:
///
/// ```
/// use exemel::model::{EventOrigin, XmlEvent, XmlName};
///
/// let origin = EventOrigin::new("https://example.org/entities/part.xml");
/// assert_eq!(origin.base_uri(), "https://example.org/entities/part.xml");
///
/// let event = XmlEvent::start_element(XmlName::new("chapter")).with_origin(Some(origin));
/// assert_eq!(event.event_origin(), Some(origin));
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct EventOrigin<'a> {
    base_uri: &'a str,
}

impl<'a> EventOrigin<'a> {
    /// Creates a base-URI boundary from a resource URI that is already absolute.
    #[must_use]
    pub const fn new(base_uri: &'a str) -> Self {
        Self { base_uri }
    }

    /// Returns the resource URI that starts this boundary.
    #[must_use]
    pub const fn base_uri(&self) -> &'a str {
        self.base_uri
    }
}
