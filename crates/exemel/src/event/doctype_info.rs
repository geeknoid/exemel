use crate::text::XmlText;

/// The root name and identifiers of a document type declaration, `<!DOCTYPE ...>`.
///
/// A reader reports this value in an [`EventKind::Doctype`](crate::model::EventKind::Doctype)
/// event. The public identifier and the system identifier (often the file name or URL of an
/// external DTD) are `None` when the declaration omits them. The value does not hold the
/// declarations inside the brackets. To load the external DTD, see
/// [`ResourceRequest`](crate::stream::ResourceRequest).
///
/// # Examples
///
/// Read the document type declaration:
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::model::EventKind;
/// use exemel::stream::adapters::StringEventReader;
///
/// let xml = r#"<!DOCTYPE catalog SYSTEM "catalog.dtd"><catalog/>"#;
/// let mut reader = StringEventReader::from_str(xml);
/// let mut system_id = None;
/// while let Some(event) = reader.next_event() {
///     if let EventKind::Doctype(info) = event?.kind() {
///         assert_eq!(info.name.as_str(), "catalog");
///         assert!(info.public_id.is_none());
///         system_id = info.system_id.map(|id| id.into_string());
///     }
/// }
/// assert_eq!(system_id.as_deref(), Some("catalog.dtd"));
/// # Ok(())
/// # }
/// ```
///
/// Build a document type event:
///
/// ```
/// use exemel::model::{DoctypeInfo, EventKind, XmlEvent, XmlText};
///
/// let event = XmlEvent::new(EventKind::Doctype(DoctypeInfo {
///     name: XmlText::from("catalog"),
///     public_id: None,
///     system_id: Some(XmlText::from("catalog.dtd")),
/// }));
/// assert!(matches!(event.kind(), EventKind::Doctype(info) if info.system_id.is_some()));
/// ```
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct DoctypeInfo<'a> {
    /// The name of the root element.
    pub name: XmlText<'a>,
    /// The public identifier, or `None` if the declaration has none.
    pub public_id: Option<XmlText<'a>>,
    /// The system identifier, or `None` if the declaration has none.
    pub system_id: Option<XmlText<'a>>,
}
