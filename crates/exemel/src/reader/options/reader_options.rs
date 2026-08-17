//! Reader configuration and resource limits.

use super::DtdPolicy;

/// The configuration of a reader: limits, DTD handling, and parsing switches.
///
/// Each reader constructor takes a configuration, for example
/// [`ByteReader::with_options`](crate::stream::ByteReader::with_options). The reader copies the
/// value, so one configuration can serve many readers. Each `with_*` method returns a changed
/// copy, and the getter with the same name returns the current value.
///
/// No configuration makes a reader fetch an external DTD, entity, or URI. A reader that makes
/// resource requests asks the caller for that text, and the caller decides what to load.
///
/// A limit is a maximum that stops oversized or hostile input. If the input exceeds a limit,
/// the reader returns an error with the category
/// [`ErrorCategory::ResourceLimit`](crate::ErrorCategory::ResourceLimit). The default limits
/// allow large documents. For untrusted input, start from [`Self::hardened`], which has
/// tighter limits and prohibits DTDs.
///
/// | Limit | Default | `hardened()` |
/// | --- | --- | --- |
/// | [`max_depth`](Self::max_depth) | 512 | 256 |
/// | [`entity_expansion_limit`](Self::entity_expansion_limit) | 10,000,000 | 1,000,000 |
/// | [`max_entity_depth`](Self::max_entity_depth) | 40 | 20 |
/// | [`max_attributes_per_element`](Self::max_attributes_per_element) | 8,192 | 256 |
/// | [`max_document_size`](Self::max_document_size) | `usize::MAX` | 32 MiB |
/// | [`max_name_len`](Self::max_name_len) | 1,024 bytes | 1,024 bytes |
/// | [`max_text_len`](Self::max_text_len) | 16 MiB | 16 MiB |
/// | [`max_lexical_len`](Self::max_lexical_len) | 16 MiB | 16 MiB |
/// | [`max_declaration_len`](Self::max_declaration_len) | 4 KiB | 4 KiB |
/// | [`max_dtd_work`](Self::max_dtd_work) | 64 MiB | 64 MiB |
/// | [`max_incremental_work`](Self::max_incremental_work) | 64 MiB | 64 MiB |
/// | [`max_resource_requests`](Self::max_resource_requests) | 10,000 | 10,000 |
/// | [`max_distinct_names`](Self::max_distinct_names) | `usize::MAX` | 100,000 |
/// | [`max_distinct_name_bytes`](Self::max_distinct_name_bytes) | `usize::MAX` | 8 MiB |
///
/// The other settings have these default values:
///
/// - [`dtd`](Self::dtd) is [`DtdPolicy::Parse`]. [`Self::hardened`] uses
///   [`DtdPolicy::Prohibit`].
/// - [`namespaces`](Self::namespaces) is on.
/// - [`coalesce_character_data`](Self::coalesce_character_data),
///   [`entity_references_as_events`](Self::entity_references_as_events),
///   [`dtd_processing_instructions`](Self::dtd_processing_instructions), and
///   [`recover`](Self::recover) are off.
///
/// # Examples
///
/// Limit the size of each text run in a document:
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::ErrorCategory;
/// use exemel::stream::ReaderOptions;
/// use exemel::stream::adapters::StringEventReader;
///
/// let options = ReaderOptions::hardened().with_max_text_len(8);
/// assert_eq!(options.max_text_len(), 8);
///
/// let xml = "<note>This text is too long.</note>";
/// let mut reader = StringEventReader::from_str_with_options(xml, &options);
/// let mut failure = None;
/// while let Some(event) = reader.next_event() {
///     failure = event.err().or(failure);
/// }
/// let error = failure.ok_or("the reader accepted the long text")?;
/// assert_eq!(error.category(), ErrorCategory::ResourceLimit);
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[non_exhaustive]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent on/off parser toggles, not a state machine"
)]
pub struct ReaderOptions {
    max_depth: usize,
    entity_expansion_limit: usize,
    max_dtd_work: usize,
    max_incremental_work: usize,
    max_entity_depth: usize,
    max_attributes_per_element: usize,
    max_name_len: usize,
    max_text_len: usize,
    max_lexical_len: usize,
    max_declaration_len: usize,
    max_resource_requests: usize,
    max_document_size: usize,
    max_distinct_names: usize,
    max_distinct_name_bytes: usize,
    coalesce_character_data: bool,
    entity_references_as_events: bool,
    dtd_processing_instructions: bool,
    namespaces: bool,
    dtd: DtdPolicy,
    recover: bool,
}

impl Default for ReaderOptions {
    fn default() -> Self {
        Self {
            max_depth: 512,
            entity_expansion_limit: 10_000_000,
            max_dtd_work: 64 * 1024 * 1024,
            max_incremental_work: 64 * 1024 * 1024,
            max_entity_depth: 40,
            // XML/XSD impose no limit on attributes per element; keep a generous bound (large
            // enough for legitimately attribute-heavy documents such as XSTS
            // AttributeGroup_w3c/attgD003, ~2000 attributes). Untrusted input should use the
            // tighter `hardened()` profile.
            max_attributes_per_element: 8192,
            max_name_len: 1024,
            max_text_len: 16 * 1024 * 1024,
            max_lexical_len: 16 * 1024 * 1024,
            max_declaration_len: 4096,
            max_resource_requests: 10_000,
            max_document_size: usize::MAX,
            max_distinct_names: usize::MAX,
            max_distinct_name_bytes: usize::MAX,
            coalesce_character_data: false,
            entity_references_as_events: false,
            dtd_processing_instructions: false,
            namespaces: true,
            dtd: DtdPolicy::Parse,
            recover: false,
        }
    }
}

impl ReaderOptions {
    /// Returns the maximum byte length of a start tag or text outside the root.
    ///
    /// This separate lexical limit bounds incomplete scans, including quoted attribute values
    /// and whitespace, before normalization. The default is 16 MiB.
    #[must_use]
    pub const fn max_lexical_len(&self) -> usize {
        self.max_lexical_len
    }

    /// Sets the byte limit for a start tag or a text run outside the root.
    ///
    /// The limit applies before normalization, on complete and incremental input.
    /// Attribute values must also fit [`Self::max_text_len`] after normalization.
    #[must_use]
    pub const fn with_max_lexical_len(mut self, limit: usize) -> Self {
        self.max_lexical_len = limit;
        self
    }

    /// Returns the maximum number of different external resources that one document can request.
    ///
    /// The default is 10,000. The reader remembers each answer, so a second reference to the same
    /// resource does not count again.
    #[must_use]
    pub const fn max_resource_requests(&self) -> usize {
        self.max_resource_requests
    }

    /// Returns a copy with the maximum number of resource requests set to `limit`.
    ///
    /// With a limit of zero, the reader rejects the first request.
    #[must_use]
    pub const fn with_max_resource_requests(mut self, limit: usize) -> Self {
        self.max_resource_requests = limit;
        self
    }

    /// Returns the maximum length of an XML declaration body, in decoded UTF-8 bytes.
    ///
    /// The default is 4 KiB. The declaration must also fit in [`Self::max_text_len`].
    #[must_use]
    pub const fn max_declaration_len(&self) -> usize {
        self.max_declaration_len
    }

    /// Returns a copy with the maximum XML declaration body length set to `limit`.
    #[must_use]
    pub const fn with_max_declaration_len(mut self, limit: usize) -> Self {
        self.max_declaration_len = limit;
        self
    }

    pub(crate) fn declaration_limit(&self) -> usize {
        self.max_declaration_len.min(self.max_text_len)
    }

    /// Creates the default configuration, the same as [`ReaderOptions::default`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn check_normalized(&self) -> crate::Result<()> {
        if !self.namespaces || self.entity_references_as_events || self.recover {
            return Err(
                crate::Error::unsupported_feature(crate::Position::START).with_context(
                    "XML consumers require resolved namespaces, expanded entities, and no recovery",
                ),
            );
        }
        Ok(())
    }

    /// Creates a configuration for untrusted XML.
    ///
    /// The configuration prohibits DTDs ([`DtdPolicy::Prohibit`]) and has tighter limits than
    /// the default. The type documentation lists each value. It also limits the distinct names
    /// that a reader keeps, so a long stream of new names cannot fill memory. A reader never
    /// fetches external DTDs, entities, or URIs on its own, in this or any other configuration.
    /// Other parts of the crate, such as XSLT, also load other documents only through requests
    /// that the caller answers.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::stream::{DtdPolicy, ReaderOptions};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let options = ReaderOptions::hardened().with_max_document_size(1024 * 1024);
    /// assert_eq!(options.dtd(), DtdPolicy::Prohibit);
    /// assert_eq!(options.max_depth(), 256);
    ///
    /// let mut reader = StringEventReader::from_str_with_options("<order id=\"7\"/>", &options);
    /// while let Some(event) = reader.next_event() {
    ///     event?;
    /// }
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn hardened() -> Self {
        Self {
            dtd: DtdPolicy::Prohibit,
            max_depth: 256,
            entity_expansion_limit: 1_000_000,
            max_entity_depth: 20,
            max_attributes_per_element: 256,
            max_document_size: 32 * 1024 * 1024,
            max_distinct_names: 100_000,
            max_distinct_name_bytes: 8 * 1024 * 1024,
            ..Self::default()
        }
    }

    /// Returns the maximum element nesting depth.
    ///
    /// See [`Self::with_max_depth`] for an example.
    #[must_use]
    pub const fn max_depth(&self) -> usize {
        self.max_depth
    }

    /// Returns a copy with the maximum element nesting depth set to `max_depth`.
    ///
    /// The reader rejects a document with deeper nesting. The limit protects code that handles
    /// nested elements with recursive calls. The default is 512, and [`Self::hardened`] uses 256.
    /// If your code runs on a thread with a small stack, use a lower limit.
    ///
    /// This setting limits only the nesting of the document. XSD schema compilation, `XPath`
    /// expressions, XSLT template calls, `xsl:include` and `xsl:import`, and `XInclude` have
    /// their own limits. A lower `max_depth` does not change them.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::stream::ReaderOptions;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let options = ReaderOptions::default().with_max_depth(2);
    /// let mut reader = StringEventReader::from_str_with_options("<a><b><c/></b></a>", &options);
    /// let error = loop {
    ///     match reader.next_event() {
    ///         Some(Err(error)) => break error,
    ///         Some(Ok(_)) => {}
    ///         None => return Err("the nesting limit did not stop the document".into()),
    ///     }
    /// };
    /// assert!(error.is_depth_limit_exceeded());
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub const fn with_max_depth(mut self, max_depth: usize) -> Self {
        self.max_depth = max_depth;
        self
    }

    /// Returns the total entity expansion allowance for one document.
    ///
    /// Each expansion uses part of the allowance:
    ///
    /// - A character reference or an expansion in an attribute value uses one unit per character.
    /// - Replacement text in content or in a parameter entity uses its length in UTF-8 bytes.
    /// - A default attribute value from the DTD uses the UTF-8 lengths of its name and value,
    ///   plus one.
    #[must_use]
    pub const fn entity_expansion_limit(&self) -> usize {
        self.entity_expansion_limit
    }

    /// Returns a copy with the total entity expansion allowance set to `entity_expansion_limit`.
    ///
    /// The allowance covers the whole document and does not reset for each reference. So it
    /// limits both nested expansion and repeated references to large entities. Content,
    /// attributes, and parameter entities in declarations share one allowance.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::stream::ReaderOptions;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = r#"<!DOCTYPE r [
    ///   <!ENTITY a "aaaaaaaaaa">
    ///   <!ENTITY b "&a;&a;&a;&a;&a;&a;&a;&a;">
    /// ]><r>&b;&b;</r>"#;
    /// let options = ReaderOptions::default().with_entity_expansion_limit(100);
    /// let mut reader = StringEventReader::from_str_with_options(xml, &options);
    /// let mut failure = None;
    /// while let Some(event) = reader.next_event() {
    ///     failure = event.err().or(failure);
    /// }
    /// let error = failure.ok_or("the reader accepted the expansion")?;
    /// assert!(error.is_entity_limit_exceeded());
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub const fn with_entity_expansion_limit(mut self, entity_expansion_limit: usize) -> Self {
        self.entity_expansion_limit = entity_expansion_limit;
        self
    }

    /// Returns the total work allowance for DTD parsing, expansion, and content-model matching.
    ///
    /// The default is 64 MiB. Each parsing pass uses its input length, including incomplete DTDs
    /// and replacement text inside declarations. A retry uses the same input again. Each
    /// parameter-entity reference uses at least 16 units, even if its replacement is short.
    /// Validation also uses units for child-name comparisons and content-model positions.
    ///
    /// New input and resource answers do not restore the allowance. This limit stops repeated
    /// parsing, and it does not change the entity expansion allowance.
    #[must_use]
    pub const fn max_dtd_work(&self) -> usize {
        self.max_dtd_work
    }

    /// Returns a copy with the total DTD work allowance set to `max_dtd_work`.
    ///
    /// Small input chunks can use more work than one complete chunk. If a document exceeds
    /// the allowance, the reader returns a resource-limit error.
    #[must_use]
    pub const fn with_max_dtd_work(mut self, max_dtd_work: usize) -> Self {
        self.max_dtd_work = max_dtd_work;
        self
    }

    /// Returns the maximum stored credit for retry work when input arrives in chunks.
    ///
    /// A push reader sometimes scans the same bytes again when a construct is split across
    /// chunks. This credit limits that repeated work. The default is 64 MiB.
    ///
    /// Each decoded input byte adds eight units of credit, up to this maximum. A scan that
    /// stops at the end of a chunk uses the bytes that it inspected. A retry that still needs
    /// more input uses the whole unconsumed prefix again, including earlier bytes. The limit
    /// does not limit the total size of a stream.
    ///
    /// Parsing a complete input in one step does not use the credit. Successful events and
    /// resource answers do not restore it, and calls without new input do not add to it.
    #[must_use]
    pub const fn max_incremental_work(&self) -> usize {
        self.max_incremental_work
    }

    /// Returns a copy with the maximum stored retry credit set to `max_incremental_work`, in bytes.
    ///
    /// Small chunks can use more work than one complete chunk. If a document exceeds the
    /// credit, the reader returns a resource-limit error. If you control the size and the
    /// delivery of the input, use `usize::MAX` to remove the practical limit.
    #[must_use]
    pub const fn with_max_incremental_work(mut self, max_incremental_work: usize) -> Self {
        self.max_incremental_work = max_incremental_work;
        self
    }

    /// Returns the maximum nesting depth of entity references inside entity replacement text.
    #[must_use]
    pub const fn max_entity_depth(&self) -> usize {
        self.max_entity_depth
    }

    /// Returns a copy with the maximum entity nesting depth set to `max_entity_depth`.
    ///
    /// The reader returns an entity-limit error if one entity refers to another at a deeper level.
    #[must_use]
    pub const fn with_max_entity_depth(mut self, max_entity_depth: usize) -> Self {
        self.max_entity_depth = max_entity_depth;
        self
    }

    /// Returns the maximum number of attributes on one element.
    #[must_use]
    pub const fn max_attributes_per_element(&self) -> usize {
        self.max_attributes_per_element
    }

    /// Returns a copy with the maximum number of attributes on one element set to
    /// `max_attributes_per_element`.
    ///
    /// The count includes ordinary attributes, namespace declarations (`xmlns` and `xmlns:*`),
    /// and default attributes from the DTD.
    #[must_use]
    pub const fn with_max_attributes_per_element(
        mut self,
        max_attributes_per_element: usize,
    ) -> Self {
        self.max_attributes_per_element = max_attributes_per_element;
        self
    }

    /// Returns the maximum length of an XML name, in bytes.
    #[must_use]
    pub const fn max_name_len(&self) -> usize {
        self.max_name_len
    }

    /// Returns a copy with the maximum XML name length set to `max_name_len` bytes.
    #[must_use]
    pub const fn with_max_name_len(mut self, max_name_len: usize) -> Self {
        self.max_name_len = max_name_len;
        self
    }

    /// Returns the maximum byte length of text, CDATA, comment, PI, or decoded attribute data.
    ///
    /// Text, CDATA, comments, and PI data count before normalization.
    /// Attribute values count during decoding and after token normalization.
    /// PI means processing instruction.
    #[must_use]
    pub const fn max_text_len(&self) -> usize {
        self.max_text_len
    }

    /// Sets the maximum length in bytes for character-data values.
    ///
    /// Applies to text, attribute, CDATA, comment, and PI data.
    /// See the [type documentation](Self) for an example.
    #[must_use]
    pub const fn with_max_text_len(mut self, max_text_len: usize) -> Self {
        self.max_text_len = max_text_len;
        self
    }

    /// Returns the maximum total size of the input, in bytes.
    ///
    /// Byte readers count encoded bytes, including a byte-order mark. String readers count
    /// UTF-8 bytes. The count includes input that the reader already parsed and discarded.
    /// Decoded UTF-8 can be larger than the encoded input, and this limit does not apply to
    /// it. [`Self::max_text_len`] limits each decoded text run.
    #[must_use]
    pub const fn max_document_size(&self) -> usize {
        self.max_document_size
    }

    /// Returns a copy with the maximum total input size set to `max_document_size` bytes.
    #[must_use]
    pub const fn with_max_document_size(mut self, max_document_size: usize) -> Self {
        self.max_document_size = max_document_size;
        self
    }

    /// Returns the maximum number of distinct names that the reader stores for one document.
    ///
    /// The reader stores each distinct element name, attribute name, namespace prefix, and
    /// namespace URI once. A validating reader also stores each distinct ID and IDREF value. A
    /// prefixed name can use more than one entry, for example for its prefix, its local part,
    /// and the whole name. The count does not include the names that every reader knows, such
    /// as `xml` and `xmlns`.
    ///
    /// The default is `usize::MAX`, and [`Self::hardened`] uses 100,000. A repeated name does not
    /// count again. The reader keeps the stored names until you drop it. So use this limit with
    /// [`Self::max_distinct_name_bytes`] to limit memory on a long stream.
    #[must_use]
    pub const fn max_distinct_names(&self) -> usize {
        self.max_distinct_names
    }

    /// Returns a copy with the maximum number of distinct stored names set to
    /// `max_distinct_names`.
    ///
    /// If a document has more distinct names, the reader returns a resource-limit error. The
    /// error context is "distinct name limit exceeded". See [`Self::max_distinct_names`] for
    /// the names that count.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::ErrorCategory;
    /// use exemel::stream::ReaderOptions;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let options = ReaderOptions::default().with_max_distinct_names(2);
    /// let mut reader = StringEventReader::from_str_with_options("<a><b/><a/><c/></a>", &options);
    /// let error = loop {
    ///     match reader.next_event() {
    ///         Some(Err(error)) => break error,
    ///         Some(Ok(_)) => {}
    ///         None => return Err("the reader accepted a third name".into()),
    ///     }
    /// };
    /// assert_eq!(error.category(), ErrorCategory::ResourceLimit);
    /// assert_eq!(error.context(), Some("distinct name limit exceeded"));
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub const fn with_max_distinct_names(mut self, max_distinct_names: usize) -> Self {
        self.max_distinct_names = max_distinct_names;
        self
    }

    /// Returns the maximum UTF-8 byte total for distinct stored names.
    ///
    /// Counts the distinct names stored by the reader for one document.
    /// The total adds the length of each name that [`Self::max_distinct_names`] counts. The
    /// default is `usize::MAX`, and [`Self::hardened`] uses 8 MiB.
    #[must_use]
    pub const fn max_distinct_name_bytes(&self) -> usize {
        self.max_distinct_name_bytes
    }

    /// Sets the maximum UTF-8 byte total for distinct stored names.
    ///
    /// If the names of a document exceed `max_distinct_name_bytes`, the reader returns a
    /// resource-limit error. The error context is "distinct name byte limit exceeded".
    #[must_use]
    pub const fn with_max_distinct_name_bytes(mut self, max_distinct_name_bytes: usize) -> Self {
        self.max_distinct_name_bytes = max_distinct_name_bytes;
        self
    }

    /// Returns `true` if the reader combines adjacent text and CDATA into one `Text` event.
    #[must_use]
    pub const fn coalesce_character_data(&self) -> bool {
        self.coalesce_character_data
    }

    /// Controls whether adjacent text and CDATA coalesce into one `Text` event.
    ///
    /// When `coalesce_character_data` is `true`, adjacent text and CDATA sections merge.
    /// By default, a CDATA section produces a separate
    /// [`EventKind::CData`](crate::model::EventKind::CData) event.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::model::EventKind;
    /// use exemel::stream::ReaderOptions;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = "<code>a &lt; b<![CDATA[ && c]]></code>";
    /// let options = ReaderOptions::new().with_coalesce_character_data(true);
    /// let mut reader = StringEventReader::from_str_with_options(xml, &options);
    /// let mut texts = Vec::new();
    /// while let Some(event) = reader.next_event() {
    ///     if let EventKind::Text(text) = event?.kind() {
    ///         texts.push(text.to_owned());
    ///     }
    /// }
    /// assert_eq!(texts, ["a < b && c"]);
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub const fn with_coalesce_character_data(mut self, coalesce_character_data: bool) -> Self {
        self.coalesce_character_data = coalesce_character_data;
        self
    }

    /// Returns `true` if the reader reports entity references as events instead of expanding them.
    #[must_use]
    pub const fn entity_references_as_events(&self) -> bool {
        self.entity_references_as_events
    }

    /// Returns a copy that reports entity references as events, if
    /// `entity_references_as_events` is `true`.
    ///
    /// With this option on, an entity reference produces an
    /// [`EventKind::EntityReference`](crate::model::EventKind::EntityReference) event with the
    /// entity name. The reader does not expand it into text. Consumers that need expanded text,
    /// such as the typed readers in [`crate::serialization`], reject this configuration with an
    /// unsupported-feature error.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::model::EventKind;
    /// use exemel::stream::ReaderOptions;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = r#"<!DOCTYPE note [<!ENTITY sig "Ann">]><note>&sig;</note>"#;
    /// let options = ReaderOptions::new().with_entity_references_as_events(true);
    /// let mut reader = StringEventReader::from_str_with_options(xml, &options);
    /// let mut references = Vec::new();
    /// while let Some(event) = reader.next_event() {
    ///     if let EventKind::EntityReference(name) = event?.kind() {
    ///         references.push(name.to_owned());
    ///     }
    /// }
    /// assert_eq!(references, ["sig"]);
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub const fn with_entity_references_as_events(
        mut self,
        entity_references_as_events: bool,
    ) -> Self {
        self.entity_references_as_events = entity_references_as_events;
        self
    }

    /// Returns `true` if the reader reports processing instructions in the DTD as events.
    #[must_use]
    pub const fn dtd_processing_instructions(&self) -> bool {
        self.dtd_processing_instructions
    }

    /// Returns a copy that reports processing instructions in the DTD, if
    /// `dtd_processing_instructions` is `true`.
    ///
    /// XML 1.0 §2.6 says that a processing instruction (PI) in the DTD must be passed to the
    /// application. When this option is on, the reader reports each PI in the internal subset,
    /// the external subset, and parameter entities as a
    /// [`EventKind::ProcessingInstruction`](crate::model::EventKind::ProcessingInstruction)
    /// event. The PIs come in document order, immediately before the
    /// [`EventKind::Doctype`](crate::model::EventKind::Doctype) event. A PI from external DTD
    /// text has an [`EventOrigin`](crate::model::EventOrigin). Its URI is the location of the
    /// external entity whose text contains the PI. This entity is the external subset or an
    /// external parameter entity. A parameter entity can be in the text of another external
    /// entity. The reader then resolves its location against the location of that other entity.
    /// A PI from an internal parameter entity takes the origin of the text that references the
    /// entity.
    ///
    /// The option is off by default, because the events then look like PIs at the document
    /// level. A DOM that is built from these events stores each DTD PI as a child of the
    /// document node. `XPath`, XSLT, and Schematron then see it as a node, but the `XPath` data
    /// model does not include a PI from the DTD. If a writer copies these events, the output
    /// document contains each PI at the document level. A PI from the external subset is then in
    /// two places: the output and the external subset. A later read with this option reports it
    /// twice.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::model::EventKind;
    /// use exemel::stream::ReaderOptions;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = "<!DOCTYPE r [<?note keep?>]><r/>";
    /// let options = ReaderOptions::new().with_dtd_processing_instructions(true);
    /// let mut reader = StringEventReader::from_str_with_options(xml, &options);
    /// let mut kinds = Vec::new();
    /// while let Some(event) = reader.next_event() {
    ///     match event?.kind() {
    ///         EventKind::ProcessingInstruction { target, .. } => kinds.push(format!("pi {target}")),
    ///         EventKind::Doctype(info) => kinds.push(format!("doctype {}", info.name)),
    ///         _ => {}
    ///     }
    /// }
    /// assert_eq!(kinds, ["pi note", "doctype r"]);
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub const fn with_dtd_processing_instructions(
        mut self,
        dtd_processing_instructions: bool,
    ) -> Self {
        self.dtd_processing_instructions = dtd_processing_instructions;
        self
    }

    /// Returns `true` if the reader applies the Namespaces in XML rules.
    #[must_use]
    pub const fn namespaces(&self) -> bool {
        self.namespaces
    }

    /// Returns a copy that applies the Namespaces in XML rules, if `namespaces` is `true`.
    ///
    /// With the rules on, the reader resolves prefixes and reports namespace URIs. It also
    /// checks the namespace rules, such as the reserved prefixes and the `QName` syntax. With the
    /// rules off, the reader reads plain XML 1.0, and a colon is an ordinary name character.
    /// Consumers that need namespace URIs, such as the typed readers in
    /// [`crate::serialization`], reject this configuration with an unsupported-feature error.
    #[must_use]
    pub const fn with_namespaces(mut self, namespaces: bool) -> Self {
        self.namespaces = namespaces;
        self
    }

    /// Returns how the reader handles a `<!DOCTYPE>` declaration.
    #[must_use]
    pub const fn dtd(&self) -> DtdPolicy {
        self.dtd
    }

    /// Returns a copy with the `<!DOCTYPE>` handling set to `dtd`.
    ///
    /// See [`DtdPolicy`] for the choices and an example.
    #[must_use]
    pub const fn with_dtd(mut self, dtd: DtdPolicy) -> Self {
        self.dtd = dtd;
        self
    }

    /// Returns `true` if the reader recovers from some well-formedness errors.
    #[must_use]
    pub const fn recover(&self) -> bool {
        self.recover
    }

    /// Returns a copy that recovers from some well-formedness errors, if `recover` is `true`.
    ///
    /// By default, the reader rejects malformed input. With recovery on, the reader repairs
    /// these errors and continues:
    ///
    /// - An end tag that matches an open ancestor closes the elements between them.
    /// - The reader drops an end tag that matches no open element.
    /// - At the end of the input, the reader closes the elements that are still open.
    /// - The reader accepts more than one top-level element, and a document with no root element.
    ///
    /// Recovery never accepts a character that XML forbids, such as NUL or another C0 control
    /// character. Such a character still stops the read. Turn on recovery only if you want to
    /// accept malformed input. Consumers that need well-formed input, such as the typed readers
    /// in [`crate::serialization`], reject this configuration with an unsupported-feature error.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::model::EventKind;
    /// use exemel::stream::ReaderOptions;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let options = ReaderOptions::new().with_recover(true);
    /// let xml = "<list><item>one</list>";
    /// let mut reader = StringEventReader::from_str_with_options(xml, &options);
    /// let mut ends = Vec::new();
    /// while let Some(event) = reader.next_event() {
    ///     if let EventKind::EndElement { name } = event?.kind() {
    ///         ends.push(name.local.to_owned());
    ///     }
    /// }
    /// assert_eq!(ends, ["item", "list"]);
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub const fn with_recover(mut self, recover: bool) -> Self {
        self.recover = recover;
        self
    }

    /// Returns a policy that is at least as restrictive as both `self` and `other` on every
    /// limit, DTD policy, namespace validation, and error-recovery setting.
    #[cfg(feature = "xinclude")]
    pub(crate) const fn restrict_with(self, other: Self) -> Self {
        const fn min(a: usize, b: usize) -> usize {
            if a < b { a } else { b }
        }
        Self {
            max_depth: min(self.max_depth, other.max_depth),
            entity_expansion_limit: min(self.entity_expansion_limit, other.entity_expansion_limit),
            max_dtd_work: min(self.max_dtd_work, other.max_dtd_work),
            max_incremental_work: min(self.max_incremental_work, other.max_incremental_work),
            max_entity_depth: min(self.max_entity_depth, other.max_entity_depth),
            max_attributes_per_element: min(
                self.max_attributes_per_element,
                other.max_attributes_per_element,
            ),
            max_name_len: min(self.max_name_len, other.max_name_len),
            max_text_len: min(self.max_text_len, other.max_text_len),
            max_lexical_len: min(self.max_lexical_len, other.max_lexical_len),
            max_declaration_len: min(self.max_declaration_len, other.max_declaration_len),
            max_resource_requests: min(self.max_resource_requests, other.max_resource_requests),
            max_document_size: min(self.max_document_size, other.max_document_size),
            max_distinct_names: min(self.max_distinct_names, other.max_distinct_names),
            max_distinct_name_bytes: min(
                self.max_distinct_name_bytes,
                other.max_distinct_name_bytes,
            ),
            coalesce_character_data: self.coalesce_character_data,
            entity_references_as_events: self.entity_references_as_events,
            dtd_processing_instructions: self.dtd_processing_instructions,
            namespaces: self.namespaces || other.namespaces,
            dtd: self.dtd.restrict_with(other.dtd),
            recover: self.recover && other.recover,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_campaign_normalized_consumers_explain_each_unsupported_option() {
        for options in [
            ReaderOptions::default().with_namespaces(false),
            ReaderOptions::default().with_entity_references_as_events(true),
            ReaderOptions::default().with_recover(true),
        ] {
            let error = options
                .check_normalized()
                .expect_err("campaign fixture must be rejected");
            assert_eq!(error.category(), crate::ErrorCategory::UnsupportedFeature);
            assert_eq!(
                error.context(),
                Some(
                    "XML consumers require resolved namespaces, expanded entities, and no recovery"
                )
            );
        }
    }

    #[test]
    fn default_limits_are_exact() {
        let options = ReaderOptions::default();
        assert_eq!(options.max_depth(), 512);
        assert_eq!(options.entity_expansion_limit(), 10_000_000);
        assert_eq!(options.max_entity_depth(), 40);
        assert_eq!(options.max_attributes_per_element(), 8192);
        assert_eq!(options.max_name_len(), 1024);
        assert_eq!(options.max_text_len(), 16 * 1024 * 1024);
        assert_eq!(options.max_lexical_len(), 16 * 1024 * 1024);
    }
}
