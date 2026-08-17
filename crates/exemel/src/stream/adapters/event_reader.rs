//! The lending pull-reader contract for XML event sources.

use crate::model::{DeclaredIdAttribute, EventKind, XmlEvent};
use crate::stream::ResourceRequest;
use crate::{Error, Position};
use alloc::string::String;
use alloc::vec::Vec;

/// A source of events that lends one event at a time.
///
/// [`StringEventReader`](super::StringEventReader) and, with the `std` feature,
/// `IoEventReader` implement this trait. You can implement it too. Code that takes an
/// `impl EventReader` then accepts your source, for example the typed readers in
/// [`crate::serialization`].
///
/// Each event borrows the reader, so use the event before you ask for the next one. An event
/// carries its own names and values, so the caller needs no name table. The `'input` lifetime
/// is the lifetime of the input that the events can borrow from.
///
/// Only [`next_event`](Self::next_event) is required. The other methods have default bodies.
/// A reader that can load external resources or that knows DTD metadata overrides them.
///
/// # Examples
///
/// A custom source that produces `<ping>pong</ping>`:
///
/// ```
/// use exemel::model::{EventKind, XmlEvent, XmlName};
/// use exemel::serialization::FromXmlEvents;
/// use exemel::stream::adapters::EventReader;
///
/// /// Produces `<ping>pong</ping>` one event at a time.
/// struct Ping {
///     step: usize,
/// }
///
/// impl<'input> EventReader<'input> for Ping {
///     fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'input>>> {
///         let name = XmlName::new("ping");
///         let event = match self.step {
///             0 => XmlEvent::new(EventKind::StartDocument { declaration: None }),
///             1 => XmlEvent::start_element(name),
///             2 => XmlEvent::text("pong"),
///             3 => XmlEvent::end_element(name),
///             4 => XmlEvent::new(EventKind::EndDocument),
///             _ => return None,
///         };
///         self.step += 1;
///         Some(Ok(event))
///     }
/// }
///
/// let mut reader = Ping { step: 0 };
/// let mut text = String::new();
/// while let Some(event) = reader.next_event() {
///     if let EventKind::Text(value) = event?.kind() {
///         text.push_str(value);
///     }
/// }
/// assert_eq!(text, "pong");
///
/// // Library consumers accept any reader.
/// assert_eq!(String::from_events(&mut Ping { step: 0 })?, "pong");
/// # Ok::<(), Box<dyn core::error::Error>>(())
/// ```
pub trait EventReader<'input> {
    /// Returns the next event, or `None` at the end of the input.
    ///
    /// The readers in this crate return an error once and then `None`. Read through `None` to
    /// make sure that the whole document is well-formed.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::EventKind;
    /// use exemel::stream::adapters::{EventReader, StringEventReader};
    ///
    /// let mut reader = StringEventReader::from_str("<a><b/></a>");
    /// let mut depth = 0;
    /// let mut max_depth = 0;
    /// while let Some(event) = EventReader::next_event(&mut reader) {
    ///     match event?.kind() {
    ///         EventKind::StartElement { .. } => depth += 1,
    ///         EventKind::EndElement { .. } => depth -= 1,
    ///         _ => {}
    ///     }
    ///     max_depth = max_depth.max(depth);
    /// }
    /// assert_eq!(max_depth, 2);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error for malformed XML, a resource that the reader cannot load, or an input
    /// failure.
    fn next_event(&mut self) -> Option<crate::Result<XmlEvent<'_, 'input>>>;

    /// Returns the next event, and calls `on_resource` for each external resource that it needs.
    ///
    /// Call this method instead of `next_event` for every event, starting with the first one.
    /// The reader then asks for the external DTD subset and for external entities. The function
    /// must answer each [`ResourceRequest`] with `provide`, `unavailable`, or `fail`. If it
    /// drops a request without an answer, the reader stops with a cancellation error.
    ///
    /// The reader resolves a relative system identifier against `base_uri`. A base URI that
    /// the reader already has, such as one from `with_base_uri`, takes precedence. The default
    /// body ignores both arguments and calls `next_event`.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::EventKind;
    /// use exemel::stream::ResourceRequest;
    /// use exemel::stream::adapters::{EventReader, StringEventReader};
    ///
    /// let xml = r#"<!DOCTYPE note SYSTEM "note.dtd"><note>&sig;</note>"#;
    /// let mut reader = StringEventReader::from_str(xml);
    /// let mut requested = Vec::new();
    /// let mut answer = |request: ResourceRequest<'_>| {
    ///     requested.push(request.system_id().to_owned());
    ///     request.provide(r#"<!ENTITY sig "Ann">"#);
    ///     Ok(())
    /// };
    /// let base = Some("https://example.org/notes/today.xml");
    /// let mut text = String::new();
    /// while let Some(event) = reader.next_event_with_resources(base, &mut answer) {
    ///     if let EventKind::Text(part) = event?.kind() {
    ///         text.push_str(part);
    ///     }
    /// }
    /// assert_eq!(text, "Ann");
    /// assert_eq!(requested, ["https://example.org/notes/note.dtd"]);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns parse errors and the errors that `on_resource` returns, unchanged. Returns a
    /// [`Cancelled`](crate::ErrorCategory::Cancelled) error if `on_resource` drops a request
    /// without an answer.
    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Dec10:5b47d826d678 The default trait bodies explicitly ignore base_uri and the visit callback respectively. Default-shadowing the ignored Option or returning unit changes neither callback use nor next_event.")]
    fn next_event_with_resources(
        &mut self,
        base_uri: Option<&str>,
        on_resource: &mut dyn FnMut(ResourceRequest<'_>) -> crate::Result<()>,
    ) -> Option<crate::Result<XmlEvent<'_, 'input>>> {
        let _ = (base_uri, on_resource);
        self.next_event()
    }

    /// Returns the `ID` attribute declarations that the reader found in the DTD so far.
    ///
    /// The default body returns an empty list.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::stream::adapters::{EventReader, StringEventReader};
    ///
    /// let xml = "<!DOCTYPE shelf [<!ATTLIST book code ID #REQUIRED>]><shelf/>";
    /// let mut reader = StringEventReader::from_str(xml);
    /// while let Some(event) = reader.next_event() {
    ///     event?;
    /// }
    /// let ids = EventReader::declared_id_attributes(&reader);
    /// assert_eq!(ids.len(), 1);
    /// assert_eq!(ids[0].attribute(), "code");
    /// # Ok::<(), exemel::Error>(())
    /// ```
    fn declared_id_attributes(&self) -> Vec<DeclaredIdAttribute<'_>> {
        Vec::new()
    }

    /// Calls `visit` with the name and the system identifier of each unparsed entity.
    ///
    /// An unparsed entity is a DTD entity with an `NDATA` notation, such as an image file. The
    /// reader never reads its content. The default body calls `visit` zero times.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::stream::adapters::{EventReader, StringEventReader};
    ///
    /// let xml = r#"<!DOCTYPE doc [
    ///     <!NOTATION png SYSTEM "image/png">
    ///     <!ENTITY logo SYSTEM "logo.png" NDATA png>
    /// ]><doc/>"#;
    /// let mut reader = StringEventReader::from_str(xml);
    /// while let Some(event) = reader.next_event() {
    ///     event?;
    /// }
    /// let mut entities = Vec::new();
    /// EventReader::for_each_unparsed_entity(&reader, &mut |name, system_id| {
    ///     entities.push(format!("{name} = {system_id}"));
    /// });
    /// assert_eq!(entities, ["logo = logo.png"]);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    // #[gamma::skip(fn_value.unit, tag = "equivalent", reason = "Dec10:d696b8ddec2e The default trait bodies explicitly ignore base_uri and the visit callback respectively. Default-shadowing the ignored Option or returning unit changes neither callback use nor next_event.")]
    fn for_each_unparsed_entity<'s>(&'s self, visit: &mut dyn FnMut(&'s str, &'s str)) {
        let _ = visit;
    }

    /// Returns the URI of the input, or `None` if the reader does not know it.
    ///
    /// The default body returns `None`.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::stream::adapters::{EventReader, StringEventReader};
    ///
    /// let reader = StringEventReader::from_str("<a/>").with_base_uri("https://example.org/a.xml");
    /// assert_eq!(EventReader::base_uri(&reader), Some("https://example.org/a.xml"));
    /// ```
    fn base_uri(&self) -> Option<&str> {
        None
    }

    /// Returns the base-URI boundary of the last event, or `None` if the event has none.
    ///
    /// An event from an external entity has the URI of that entity as its origin. See
    /// [`EventOrigin`](crate::model::EventOrigin) for an example. The default body returns
    /// `None`.
    fn event_origin(&self) -> Option<crate::model::EventOrigin<'_>> {
        None
    }

    /// Returns `true` if the reader is in recovery mode.
    ///
    /// In recovery mode, a document can have no root element or more than one. Consumers use
    /// this value to accept such documents. See
    /// [`ReaderOptions::with_recover`](crate::stream::ReaderOptions::with_recover). The default
    /// body returns `false`.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::stream::ReaderOptions;
    /// use exemel::stream::adapters::{EventReader, StringEventReader};
    ///
    /// let options = ReaderOptions::default().with_recover(true);
    /// let reader = StringEventReader::from_str_with_options("<a/><b/>", &options);
    /// assert!(reader.is_recovering());
    /// ```
    fn is_recovering(&self) -> bool {
        false
    }

    /// Reads and drops the rest of the current element, through its end tag.
    ///
    /// Call this method after you read the `StartElement` event of the element. The next event
    /// is then the one after the matching `EndElement`.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::EventKind;
    /// use exemel::stream::adapters::{EventReader, StringEventReader};
    ///
    /// let xml = "<doc><skip><a/>text</skip><keep/></doc>";
    /// let mut reader = StringEventReader::from_str(xml);
    /// let mut names = Vec::new();
    /// while let Some(event) = reader.next_event() {
    ///     let event = event?;
    ///     let EventKind::StartElement { name, .. } = event.kind() else { continue };
    ///     let name = name.local.to_owned();
    ///     if name == "skip" {
    ///         reader.skip_element()?;
    ///     }
    ///     names.push(name);
    /// }
    /// assert_eq!(names, ["doc", "skip", "keep"]);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the error of the reader. Returns an error for which
    /// [`Error::is_unexpected_eof`] is `true` if the events end inside the element. Returns an
    /// [`InvalidState`](crate::ErrorCategory::InvalidState) error if the method reads a
    /// `StartDocument` or `EndDocument` event, because then no element was open.
    fn skip_element(&mut self) -> crate::Result<()> {
        let mut depth = 1_usize;
        while let Some(event) = self.next_event() {
            match event?.kind() {
                EventKind::StartElement { .. } => depth += 1,
                EventKind::EndElement { .. } => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(());
                    }
                }
                EventKind::StartDocument { .. } | EventKind::EndDocument => {
                    return Err(Error::invalid_state(Position::START)
                        .with_context("expected content of an already-open XML element"));
                }
                _ => {}
            }
        }
        Err(Error::unexpected_eof(Position::START).with_context("unexpected end of XML element"))
    }

    /// Returns all the text in the current element and its descendants, and reads its end tag.
    ///
    /// Call this method after you read the `StartElement` event of the element. It also works
    /// for an empty element. The method joins the text and CDATA of the element and of all its
    /// descendants. The next sibling of the element is not read.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::model::EventKind;
    /// use exemel::stream::adapters::{EventReader, StringEventReader};
    ///
    /// let xml = "<root><v>a <b>bold</b> text</v><empty/></root>";
    /// let mut reader = StringEventReader::from_str(xml);
    /// let mut values = Vec::new();
    /// while let Some(event) = reader.next_event() {
    ///     let event = event?;
    ///     let EventKind::StartElement { name, .. } = event.kind() else { continue };
    ///     if name.local != "root" {
    ///         values.push(reader.read_element_text()?);
    ///     }
    /// }
    /// assert_eq!(values, ["a bold text", ""]);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the error of the reader, for example for malformed XML. Returns an error for
    /// which [`Error::is_unexpected_eof`] is `true` if the events end inside the element.
    /// Returns an [`InvalidState`](crate::ErrorCategory::InvalidState) error in these cases:
    ///
    /// - The method reads an `EntityReference` event, because its value is unknown.
    /// - The method reads a `StartDocument` event.
    /// - The method reads an `EndDocument` event, because then no element was open.
    fn read_element_text(&mut self) -> crate::Result<String> {
        let mut depth = 1_usize;
        let mut text = String::new();
        while let Some(event) = self.next_event() {
            match event?.kind() {
                EventKind::StartElement { .. } => depth += 1,
                EventKind::EndElement { .. } => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(text);
                    }
                }
                EventKind::Text(value) | EventKind::CData(value) => {
                    text.push_str(value);
                }
                EventKind::EntityReference(_) => {
                    return Err(Error::invalid_state(Position::START)
                        .with_context("unexpanded entity reference in scalar value"));
                }
                EventKind::StartDocument { .. } | EventKind::EndDocument => {
                    return Err(Error::invalid_state(Position::START)
                        .with_context("expected content of an already-open XML element"));
                }
                _ => {}
            }
        }
        Err(Error::unexpected_eof(Position::START).with_context("unexpected end of XML element"))
    }
}

impl<'input, R: EventReader<'input> + ?Sized> EventReader<'input> for &mut R {
    fn next_event(&mut self) -> Option<crate::Result<XmlEvent<'_, 'input>>> {
        (**self).next_event()
    }

    fn next_event_with_resources(
        &mut self,
        base_uri: Option<&str>,
        on_resource: &mut dyn FnMut(ResourceRequest<'_>) -> crate::Result<()>,
    ) -> Option<crate::Result<XmlEvent<'_, 'input>>> {
        (**self).next_event_with_resources(base_uri, on_resource)
    }

    fn declared_id_attributes(&self) -> Vec<DeclaredIdAttribute<'_>> {
        (**self).declared_id_attributes()
    }

    fn for_each_unparsed_entity<'s>(&'s self, visit: &mut dyn FnMut(&'s str, &'s str)) {
        (**self).for_each_unparsed_entity(visit);
    }

    fn base_uri(&self) -> Option<&str> {
        (**self).base_uri()
    }

    fn event_origin(&self) -> Option<crate::model::EventOrigin<'_>> {
        (**self).event_origin()
    }

    fn is_recovering(&self) -> bool {
        (**self).is_recovering()
    }
}
