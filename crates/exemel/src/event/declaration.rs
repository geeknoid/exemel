use alloc::string::String;

/// The XML declaration at the start of a document, such as `<?xml version="1.0"?>`.
///
/// A reader puts it in the [`EventKind::StartDocument`](crate::model::EventKind::StartDocument)
/// event when the document has one. A field is `None` when the declaration omits it. A writer
/// uses the value when it writes the start of a document.
///
/// # Examples
///
/// Read the declaration of a document:
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::model::EventKind;
/// use exemel::stream::adapters::StringEventReader;
///
/// let xml = r#"<?xml version="1.0" standalone="yes"?><order/>"#;
/// let mut reader = StringEventReader::from_str(xml);
/// let event = reader.next_event().ok_or("missing start document")??;
/// let EventKind::StartDocument { declaration: Some(declaration) } = event.kind() else {
///     return Err("expected a declaration".into());
/// };
/// assert_eq!(declaration.version.as_deref(), Some("1.0"));
/// assert_eq!(declaration.encoding, None);
/// assert_eq!(declaration.standalone, Some(true));
/// # Ok(())
/// # }
/// ```
///
/// Build a declaration for an event:
///
/// ```
/// use exemel::model::{Declaration, EventKind, XmlEvent};
///
/// let declaration = Declaration { version: Some("1.0".into()), ..Default::default() };
/// let event = XmlEvent::new(EventKind::StartDocument { declaration: Some(&declaration) });
/// assert!(matches!(event.kind(), EventKind::StartDocument { declaration: Some(_) }));
/// ```
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct Declaration {
    /// The `version` value, for example `1.0` or `1.1`.
    pub version: Option<String>,
    /// The `encoding` value as the document writes it, for example `UTF-8`.
    pub encoding: Option<String>,
    /// The `standalone` value: `true` for `yes` and `false` for `no`.
    pub standalone: Option<bool>,
}

impl Declaration {
    /// Creates an empty XML declaration.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}
