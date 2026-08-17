use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;

/// The kind of a finding: a failed `assert` or a triggered, informational `report`.
///
/// Only [`MessageKind::Assert`] makes a report invalid. With the `serde` feature, the kind
/// serializes as `"Assert"` or `"Report"`.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::schematron::{MessageKind, SchematronForStreaming};
/// use exemel::stream::adapters::StringEventReader;
///
/// let schema = SchematronForStreaming::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<schema><pattern><rule context="item">
///          <assert test="@id">No id.</assert><report test="@draft">A draft.</report>
///        </rule></pattern></schema>"#,
/// ))?)?
/// .into_result()?;
///
/// let report = schema.validate_reader(StringEventReader::from_str("<item draft='yes'/>"))?;
/// let kinds: Vec<MessageKind> = report.messages().map(|message| message.kind()).collect();
/// assert_eq!(kinds, [MessageKind::Assert, MessageKind::Report]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum MessageKind {
    /// An `<assert>` with a test that returned false. This is a validation failure.
    Assert,
    /// A `<report>` with a test that returned true. This is information only.
    Report,
}

/// One finding: an `assert` that failed or a `report` that fired.
///
/// Get messages from [`ValidationReport::messages`](super::ValidationReport::messages) or from
/// a validator. A message owns its text and metadata. It has no public constructor and no
/// link to a node of the instance. `Display` writes only [`Self::text`]. The fields match
/// the attributes of an SVRL `failed-assert` or `successful-report` element.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::schematron::{MessageKind, SchematronForStreaming};
/// use exemel::stream::adapters::StringEventReader;
///
/// let schema = SchematronForStreaming::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<schema><pattern><rule context="order/item">
///          <assert id="item-id" role="error" test="@id"><name/> needs an id.</assert>
///        </rule></pattern></schema>"#,
/// ))?)?
/// .into_result()?;
///
/// let report = schema.validate_reader(StringEventReader::from_str("<order><item id='1'/><item/></order>"))?;
/// let message = report.messages().next().ok_or("no finding")?;
/// assert_eq!(message.kind(), MessageKind::Assert);
/// assert_eq!(message.id(), Some("item-id"));
/// assert_eq!(message.role(), Some("error"));
/// assert_eq!(message.test(), "@id");
/// assert_eq!(message.text(), "item needs an id.");
/// assert_eq!(message.to_string(), message.text());
/// assert_eq!(
///     message.location(),
///     "/*[local-name()='order'][namespace-uri()=''][1]/*[local-name()='item'][namespace-uri()=''][2]",
/// );
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ValidationMessage {
    /// Whether this is a failed `assert` or a triggered `report`.
    kind: MessageKind,
    /// The assertion's `id`, if any.
    id: Option<Arc<str>>,
    /// The assertion's `role`, if any.
    role: Option<Arc<str>>,
    /// The assertion's `test` expression.
    test: Arc<str>,
    /// An absolute `XPath` expression selecting the node the assertion fired on.
    ///
    /// Uses no namespace prefixes.
    /// Readers do not need the source document's prefix bindings. This is SVRL's `@location`.
    location: String,
    /// The rendered human-readable message.
    text: String,
    /// The `<diagnostic>`s referenced by the assertion's `@diagnostics`, or empty when none.
    /// They provide more detailed or localized guidance.
    diagnostics: Vec<Diagnostic>,
    /// The `<property>`s referenced by the assertion's `@properties` (ISO 2016 §5.4.11).
    properties: Vec<Property>,
}

impl ValidationMessage {
    // Sharing metadata does not change validation's conservative materialization allowance.
    pub(crate) const MATERIALIZATION_BYTES: usize =
        size_of::<Self>() + 3 * (size_of::<String>() - size_of::<Arc<str>>());

    #[expect(
        clippy::too_many_arguments,
        reason = "constructs a finding from its independent SVRL fields"
    )]
    pub(crate) fn new(
        kind: MessageKind,
        id: Option<Arc<str>>,
        role: Option<Arc<str>>,
        test: Arc<str>,
        location: String,
        message: String,
        diagnostics: Vec<Diagnostic>,
        properties: Vec<Property>,
    ) -> Self {
        Self {
            kind,
            id,
            role,
            test,
            location,
            text: message,
            diagnostics,
            properties,
        }
    }

    /// Returns the kind of the finding: a failed assertion or an informational report.
    #[must_use]
    pub const fn kind(&self) -> MessageKind {
        self.kind
    }

    /// Returns the `id` attribute of the assertion, if it has one.
    #[must_use]
    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    /// Returns the `role` attribute of the assertion, if it has one.
    ///
    /// The role is metadata for your application. Roles such as `warning` and `error` do not
    /// change [`ValidationReport::is_valid`](super::ValidationReport::is_valid).
    #[must_use]
    pub fn role(&self) -> Option<&str> {
        self.role.as_deref()
    }

    /// Returns the `XPath` text of the `test` attribute, not the result of the test.
    #[must_use]
    pub fn test(&self) -> &str {
        &self.test
    }

    /// Returns an absolute `XPath` expression that selects the node of the finding.
    ///
    /// The expression uses local names, namespace URIs, and sibling positions that start at 1.
    /// It uses no namespace prefixes, so it needs no prefix bindings. Evaluate it against the
    /// document of the finding. For a pattern with a `documents` attribute, this is an
    /// auxiliary document. This value is the SVRL `location` attribute.
    #[must_use]
    pub fn location(&self) -> &str {
        &self.location
    }

    /// Returns the message text, with normalized whitespace.
    ///
    /// The text includes the results of `<value-of>` and `<name>`. It is text, not XML markup.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Returns the diagnostics that the `diagnostics` attribute names, in the order of the
    /// attribute.
    ///
    /// The list leaves out unknown IDs and keeps repeated IDs. It is empty if the assertion
    /// names no diagnostics. The language of each entry is metadata. The validator does not
    /// select or translate entries for the language or region of your application.
    /// [`Diagnostic`] shows an example.
    #[must_use]
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// Returns the properties that the `properties` attribute names, in the order of the
    /// attribute.
    ///
    /// Each value is text, not a typed `XPath` value or a map of attributes. The list leaves
    /// out unknown IDs and keeps repeated IDs. [`Property`] shows an example.
    #[must_use]
    pub fn properties(&self) -> &[Property] {
        &self.properties
    }
}

impl fmt::Display for ValidationMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// The text of a `<diagnostic>` element that a finding names (ISO 2016 §5.4.4).
///
/// [`ValidationMessage::diagnostics`] returns these values when the assertion has a
/// `diagnostics` attribute. A diagnostic gives more help about a finding. It is not a
/// separate finding, and it is not a compile error such as a `CompilationDiagnostic`. It has
/// no public constructor.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::schematron::SchematronForStreaming;
/// use exemel::stream::adapters::StringEventReader;
///
/// let schema = SchematronForStreaming::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<schema>
///          <pattern><rule context="order"><assert test="@id" diagnostics="fix">No id.</assert></rule></pattern>
///          <diagnostics><diagnostic id="fix" xml:lang="en">Add an   id attribute.</diagnostic></diagnostics>
///        </schema>"#,
/// ))?)?
/// .into_result()?;
///
/// let report = schema.validate_reader(StringEventReader::from_str("<order/>"))?;
/// let message = report.messages().next().ok_or("no finding")?;
/// let diagnostic = &message.diagnostics()[0];
/// assert_eq!(diagnostic.id(), "fix");
/// assert_eq!(diagnostic.text(), "Add an id attribute.");
/// assert_eq!(diagnostic.lang(), Some("en"));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Diagnostic {
    /// The diagnostic's `id`.
    id: Arc<str>,
    /// The rendered diagnostic text, with whitespace normalized.
    text: String,
    /// The diagnostic's `xml:lang`, if any.
    lang: Option<Arc<str>>,
}

impl Diagnostic {
    pub(crate) const MATERIALIZATION_BYTES: usize =
        size_of::<Self>() + 2 * (size_of::<String>() - size_of::<Arc<str>>());

    pub(crate) fn new(id: Arc<str>, text: String, lang: Option<Arc<str>>) -> Self {
        Self { id, text, lang }
    }

    /// Returns the `id` of the diagnostic.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Returns the text of the diagnostic, with normalized whitespace.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Returns the `xml:lang` of the diagnostic, if it has one.
    ///
    /// The validator does not use this value to select a language.
    #[must_use]
    pub fn lang(&self) -> Option<&str> {
        self.lang.as_deref()
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.id, self.text)
    }
}

/// The text of a `<property>` element that a finding names (ISO 2016 §5.4.11).
///
/// [`ValidationMessage::properties`] returns these values when the assertion has a
/// `properties` attribute. A property adds text metadata to a finding, and it does not change
/// the validity. It has no public constructor.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::schematron::SchematronForStreaming;
/// use exemel::stream::adapters::StringEventReader;
///
/// let schema = SchematronForStreaming::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<schema>
///          <pattern><rule context="order"><assert test="@id" properties="field">No id.</assert></rule></pattern>
///          <properties><property id="field">id</property></properties>
///        </schema>"#,
/// ))?)?
/// .into_result()?;
///
/// let report = schema.validate_reader(StringEventReader::from_str("<order/>"))?;
/// let message = report.messages().next().ok_or("no finding")?;
/// assert_eq!(message.properties()[0].id(), "field");
/// assert_eq!(message.properties()[0].text(), "id");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Property {
    /// The property's `id`.
    id: Arc<str>,
    /// The rendered property text, with whitespace normalized. This is not a typed `XPath` value.
    text: String,
}

impl Property {
    pub(crate) const MATERIALIZATION_BYTES: usize =
        size_of::<Self>() + size_of::<String>() - size_of::<Arc<str>>();

    pub(crate) fn new(id: Arc<str>, text: String) -> Self {
        Self { id, text }
    }

    /// Returns the `id` of the property.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Returns the text of the property, with normalized whitespace.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }
}
