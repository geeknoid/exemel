use super::validate::regex::MatchScratch;
use alloc::vec::Vec;
use core::fmt;

/// Buffers that you own and reuse for one validation after another.
///
/// Pass a workspace to one of these methods:
///
/// - [`Schema::validate_with_workspace`]
/// - [`SchemaForStreaming::validate_events_with_workspace`]
/// - `SchemaForStreaming::byte_validator_with_workspace` and
///   `SchemaForStreaming::byte_validator_with_options_and_workspace` (`std`)
///
/// The workspace keeps the capacity of the pattern-matching buffers and of the buffers for
/// `xs:all` groups in tree validation. It keeps no documents, schema identities, findings, or
/// [`Psvi`] values. A finished validation resets its contents, whether it succeeds or fails.
/// Dropping a streaming session also resets them. So you can use one workspace with different
/// schemas.
///
/// The capacity grows to fit the largest pattern program and `xs:all` group so far. It stays until
/// you call [`Self::clear`]. A workspace serves one validation at a time. Use a separate workspace
/// for each thread to validate at the same time.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::{Schema, ValidationWorkspace};
///
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///   <xs:element name="code" type="xs:int"/>
/// </xs:schema>"#;
/// let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?
///     .into_result()?;
///
/// let mut workspace = ValidationWorkspace::default();
/// for (input, expected) in [("<code>1</code>", true), ("<code>x</code>", false)] {
///     let doc = ReadOnlyDocument::parse(StringEventReader::from_str(input))?;
///     let report = schema.validate_with_workspace(&doc, &mut workspace)?;
///     assert_eq!(report.is_valid(), expected);
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// [`Schema::validate_with_workspace`]: super::Schema::validate_with_workspace
/// [`SchemaForStreaming::validate_events_with_workspace`]: super::SchemaForStreaming::validate_events_with_workspace
/// [`Psvi`]: super::Psvi
#[derive(Default)]
pub struct ValidationWorkspace {
    pub(super) scratch: MatchScratch,
    pub(super) all_counts: Vec<Vec<u32>>,
}

impl fmt::Debug for ValidationWorkspace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ValidationWorkspace")
            .finish_non_exhaustive()
    }
}

impl ValidationWorkspace {
    /// Creates an empty reusable validation workspace.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Releases the buffer capacity that the workspace keeps.
    ///
    /// No validation can use the workspace during this call, because the call borrows it
    /// mutably. The next validation allocates the buffers again.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::xsd::ValidationWorkspace;
    ///
    /// let mut workspace = ValidationWorkspace::default();
    /// // Validate a batch of large documents here, then free the memory.
    /// workspace.clear();
    /// ```
    pub fn clear(&mut self) {
        self.scratch = MatchScratch::default();
        self.all_counts = Vec::new();
    }
}
