use crate::dom::Navigator;
use crate::xsd::XSI_NS;
use crate::{Error, Position, Result};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// A schema location that an instance document names, with an optional namespace.
///
/// An instance document can name its schemas with the `xsi:schemaLocation` and
/// `xsi:noNamespaceSchemaLocation` attributes. These names are hints. Create a hint with
/// [`Self::new`], or read the hints of a document with [`extract_hints_from_document`]. Pass
/// them to [`SchemaOptions::with_hints`] to use them in a compilation.
///
/// A hint does not load a schema. The compiler sends a [`DocumentRequest`] for its location, and
/// your code answers the request. For a location from XML that you do not trust, apply the
/// loading policy of your application.
///
/// # Examples
///
/// ```
/// use exemel::xsd::{SchemaHint, SchemaOptions};
///
/// let hint = SchemaHint::new(Some("urn:orders"), "orders.xsd");
/// assert_eq!(hint.namespace(), Some("urn:orders"));
/// assert_eq!(hint.location(), "orders.xsd");
///
/// let options = SchemaOptions::new().with_hints(vec![hint]);
/// assert_eq!(options.hints().len(), 1);
/// ```
///
/// [`SchemaOptions::with_hints`]: crate::xsd::SchemaOptions::with_hints
/// [`DocumentRequest`]: crate::compile::DocumentRequest
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SchemaHint {
    /// The namespace of the location, or `None` for `xsi:noNamespaceSchemaLocation`.
    pub(crate) namespace: Option<String>,
    /// The location as the instance gives it, not resolved.
    pub(crate) location: String,
}

impl SchemaHint {
    /// Creates a hint from a namespace and a location.
    ///
    /// Pass the namespace from a pair in `xsi:schemaLocation`. Pass `None` for a location from
    /// `xsi:noNamespaceSchemaLocation`. This function reads no document. It keeps the location
    /// unchanged, and it does not check the syntax of the namespace or the URI. Your code decides
    /// whether to load the location when the compiler requests it. Use hints only from trusted
    /// documents, or limit the locations that your code loads.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::xsd::{SchemaHint, SchemaOptions};
    ///
    /// let hints = vec![
    ///     SchemaHint::new(Some("urn:items"), "items.xsd"),
    ///     SchemaHint::new(None, "plain.xsd"),
    /// ];
    /// let options = SchemaOptions::default().with_hints(hints);
    /// assert_eq!(options.hints()[0].location(), "items.xsd");
    /// assert_eq!(options.hints()[1].namespace(), None);
    /// ```
    #[must_use]
    pub fn new(namespace: Option<&str>, location: impl AsRef<str>) -> Self {
        Self {
            namespace: namespace.map(ToString::to_string),
            location: location.as_ref().to_string(),
        }
    }

    /// Returns the namespace of the location, or `None` for `xsi:noNamespaceSchemaLocation`.
    #[must_use]
    pub fn namespace(&self) -> Option<&str> {
        self.namespace.as_deref()
    }

    /// Returns the location as the instance gives it, not resolved.
    #[must_use]
    pub fn location(&self) -> &str {
        &self.location
    }
}

fn append_attribute(
    hints: &mut Vec<SchemaHint>,
    namespace: Option<&str>,
    local: &str,
    value: &str,
) -> Result<()> {
    if namespace != Some(XSI_NS) {
        return Ok(());
    }
    match local {
        "schemaLocation" => {
            let mut tokens = value.split_whitespace();
            while let Some(namespace) = tokens.next() {
                let location = tokens.next().ok_or_else(|| {
                    Error::well_formedness(Position::START)
                        .with_context("xsi:schemaLocation must contain namespace/location pairs")
                })?;
                hints.push(SchemaHint {
                    namespace: Some(namespace.to_string()),
                    location: location.to_string(),
                });
            }
        }
        "noNamespaceSchemaLocation" => {
            let location = value.trim();
            if !location.is_empty() {
                hints.push(SchemaHint {
                    namespace: None,
                    location: location.to_string(),
                });
            }
        }
        _ => {}
    }
    Ok(())
}

/// Reads the schema hints from the attributes of the root element of a document.
///
/// The function reads only the `xsi:schemaLocation` and `xsi:noNamespaceSchemaLocation`
/// attributes, in the XML Schema instance namespace. The hints keep the order of the attributes,
/// and the pairs keep their order inside `xsi:schemaLocation`. The locations are not changed,
/// except that the function trims the spaces around the `xsi:noNamespaceSchemaLocation` value.
/// The function does not read hints on other elements. It does not resolve locations or load
/// schema documents.
///
/// The function borrows any navigator, such as a [`ReadOnlyDocument`]. For streamed input, do not
/// read events only to call this function. Create [`SchemaHint`] values from the information that
/// your application already has.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::{extract_hints_from_document, SchemaOptions};
///
/// let instance = ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
///         xsi:schemaLocation="urn:items items.xsd urn:prices prices.xsd"
///         xsi:noNamespaceSchemaLocation=" plain.xsd "/>"#,
/// ))?;
/// let hints = extract_hints_from_document(&instance)?;
///
/// assert_eq!(hints.len(), 3);
/// assert_eq!(hints[0].namespace(), Some("urn:items"));
/// assert_eq!(hints[0].location(), "items.xsd");
/// assert_eq!(hints[1].location(), "prices.xsd");
/// assert_eq!(hints[2].namespace(), None);
/// assert_eq!(hints[2].location(), "plain.xsd");
///
/// let options = SchemaOptions::default().with_hints(hints);
/// assert_eq!(options.hints().len(), 3);
/// # Ok::<(), exemel::Error>(())
/// ```
///
/// # Errors
///
/// Returns an error when the document has no root element. Returns an error when
/// `xsi:schemaLocation` has a namespace without a location. These errors come from reading the
/// hints. They are not validation findings, and they give no byte position in the document.
///
/// [`ReadOnlyDocument`]: crate::dom::ReadOnlyDocument
pub fn extract_hints_from_document(doc: &(impl Navigator + ?Sized)) -> Result<Vec<SchemaHint>> {
    let root = doc
        .root()
        .child_elements()
        .next()
        .ok_or_else(|| Error::not_single_root(Position::START))?;
    let mut hints = Vec::new();
    for attribute in root.attributes() {
        let local = attribute.local_name();
        let value = attribute.value();
        append_attribute(&mut hints, attribute.namespace_uri(), local, value.as_ref())?;
    }
    Ok(hints)
}
