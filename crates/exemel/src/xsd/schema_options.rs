//! Options that control XSD compilation, and the schema hints that you pass in.
//!
//! The options select the schema rules, the pattern rules, the compilation limits, and the hints.

use crate::xsd::SchemaHint;
use alloc::vec::Vec;
use core::fmt;

/// The XSD version whose rules the compiler applies.
///
/// XSD 1.0 and XSD 1.1 use the same namespace, `http://www.w3.org/2001/XMLSchema`. So the
/// version is a compiler option, not a namespace choice. XSD 1.1 relaxes some content model
/// rules of XSD 1.0. It also adds assertions, conditional types, open content, and overrides.
/// A version does not give full conformance to the standard. See the
/// [supported features](crate::xsd#supported-xml-schema-features).
///
/// # Examples
///
/// XSD 1.1 rejects an attribute that is both prohibited and fixed. XSD 1.0 accepts it as an
/// optional attribute with a fixed value:
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::{Schema, SchemaOptions, SchemaVersion};
///
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///   <xs:element name="e"><xs:complexType>
///     <xs:attribute name="att" use="prohibited" fixed="37"/>
///   </xs:complexType></xs:element>
/// </xs:schema>"#;
/// assert_eq!(SchemaVersion::default(), SchemaVersion::Xsd11);
///
/// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
/// assert!(Schema::compile(source).and_then(|step| step.into_result()).is_err());
///
/// let options = SchemaOptions::new().with_version(SchemaVersion::Xsd10);
/// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
/// let schema = Schema::compile_with_options(source, options)?.into_result()?;
/// let fixed = ReadOnlyDocument::parse(StringEventReader::from_str(r#"<e att="37"/>"#))?;
/// let other = ReadOnlyDocument::parse(StringEventReader::from_str(r#"<e att="9"/>"#))?;
/// assert!(schema.validate(&fixed)?.is_valid());
/// assert!(!schema.validate(&other)?.is_valid());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum SchemaVersion {
    /// Applies the supported XSD 1.0 rules. Rejects the XSD 1.1 features and relaxations that
    /// the compiler implements.
    Xsd10,
    /// Applies the supported XSD 1.1 rules and features. This is the default.
    #[default]
    Xsd11,
}

impl fmt::Display for SchemaVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Xsd10 => "XSD 1.0",
            Self::Xsd11 => "XSD 1.1",
        })
    }
}

/// How strictly the compiler reads the regular expressions in `xs:pattern` facets.
///
/// XSD defines its own grammar for regular expressions (XSD Datatypes, Appendix F).
/// [`Self::Strict`] rejects all extensions of this grammar. [`Self::Lenient`] accepts one
/// extension that schemas from Microsoft .NET tools use: an empty lower bound. So `a{,2}` means
/// `a{0,2}`. Both profiles reject a quantifier at the start, such as `?a`. Both profiles also
/// reject a reversed range, such as `a{2,1}`.
///
/// Neither profile turns XSD patterns into Rust or .NET regular expressions. Backreferences and
/// lookaround are not part of XSD patterns.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::{RegexProfile, Schema, SchemaOptions};
///
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///   <xs:element name="code"><xs:simpleType><xs:restriction base="xs:string">
///     <xs:pattern value="[A-Z]{,2}"/>
///   </xs:restriction></xs:simpleType></xs:element>
/// </xs:schema>"#;
///
/// // The default strict profile rejects `{,2}`.
/// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
/// assert!(Schema::compile(source).and_then(|step| step.into_result()).is_err());
///
/// let options = SchemaOptions::new().with_regex_profile(RegexProfile::Lenient);
/// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
/// let schema = Schema::compile_with_options(source, options)?.into_result()?;
/// let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<code>AB</code>"))?;
/// assert!(schema.validate(&doc)?.is_valid());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum RegexProfile {
    /// Rejects the extensions of the lenient profile. This is the default.
    #[default]
    Strict,
    /// Accepts the empty lower bound `{,m}` from Microsoft .NET.
    Lenient,
}

/// What a pattern escape `\p{Is<Block>}` means when the compiler does not know the block name.
///
/// A Unicode block is a named range of characters, such as `BasicLatin`. By default, the escape
/// `\p{IsTypo}` matches no character, and its negation `\P{IsTypo}` matches every character.
/// To reject a block name with a spelling error, choose [`Self::Error`]. This choice matters when
/// a pattern limits the input that a schema accepts. [`Self::MatchAll`] can make those limits
/// weaker.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::{Schema, SchemaOptions, UnknownBlockPolicy};
///
/// // `BasicLatn` is a spelling error for `BasicLatin`.
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///   <xs:element name="name"><xs:simpleType><xs:restriction base="xs:string">
///     <xs:pattern value="\p{IsBasicLatn}+"/>
///   </xs:restriction></xs:simpleType></xs:element>
/// </xs:schema>"#;
///
/// let options = SchemaOptions::new().with_unknown_block_policy(UnknownBlockPolicy::Error);
/// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
/// assert!(Schema::compile_with_options(source, options).and_then(|step| step.into_result()).is_err());
///
/// // With the default policy, the pattern matches nothing.
/// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
/// let schema = Schema::compile(source)?.into_result()?;
/// let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<name>Ada</name>"))?;
/// assert!(!schema.validate(&doc)?.is_valid());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum UnknownBlockPolicy {
    /// The escape `\p{IsTypo}` matches no character. Its negation `\P{IsTypo}` matches every
    /// character. This is the default.
    #[default]
    EmptySet,
    /// The pattern facet is a schema error. The compiler reports the unknown block name, so the
    /// meaning of the pattern does not change without a warning.
    Error,
    /// The escape `\p{IsTypo}` matches every character. Its negation matches no character. So a
    /// block name with a spelling error can make an allow list accept all input.
    MatchAll,
}

/// The configuration of an XSD compilation: schema rules, pattern rules, limits, and hints.
///
/// Pass the options to [`Schema::compile_with_options`] or
/// [`SchemaForStreaming::compile_with_options`]. [`SchemaOptions::default`] and
/// [`SchemaOptions::new`] give XSD 1.1, strict patterns, the [`UnknownBlockPolicy::EmptySet`]
/// policy, no hints, and these limits:
///
/// | Limit | Default |
/// | --- | --- |
/// | Schema documents, including the main document | 256 |
/// | UTF-8 bytes of all schema documents, including the main document | 32 MiB |
/// | Distinct requested locations, including unavailable locations | 512 |
/// | Component expansion work for all schema documents | 1,000,000 units |
/// | Instructions in all distinct compiled patterns | 1,000,000 |
/// | Schema-wide UPA construction and collision-check work | 10,000,000 units |
/// | Schema-wide content-automaton build work | 10,000,000 units |
/// | Aggregate automaton transition-table entries | 1,048,576 `u32` entries |
///
/// These are compilation limits, not parse or download limits. The compiler counts the bytes of
/// each document as UTF-8 XML text. It checks the expansion and instruction limits before it
/// produces the expanded output. Some limits are fixed. Type derivation can be at most 200 levels
/// deep, and groups can be nested at most 100 levels deep. One pattern can compile to at most
/// 100,000 instructions. [`CompilationResource`] names each limit in an error.
/// Automata are optional: exhausting either automaton limit keeps the generic content matcher.
/// Abandoned automaton builds also consume the allowance. UPA exhaustion instead rejects the
/// schema with a resource-limit error.
///
/// The compiler does not read hints from documents, and it does not fetch documents. You answer
/// each document request.
///
/// # Examples
///
/// ```
/// use exemel::xsd::{RegexProfile, SchemaOptions, SchemaVersion, UnknownBlockPolicy};
///
/// let options = SchemaOptions::default()
///     .with_version(SchemaVersion::Xsd10)
///     .with_regex_profile(RegexProfile::Lenient)
///     .with_unknown_block_policy(UnknownBlockPolicy::Error)
///     .with_max_schema_documents(8)
///     .with_max_schema_serialized_bytes(1024 * 1024);
///
/// assert_eq!(options.version(), SchemaVersion::Xsd10);
/// assert_eq!(options.regex_profile(), RegexProfile::Lenient);
/// assert_eq!(options.unknown_block_policy(), UnknownBlockPolicy::Error);
/// assert_eq!(options.max_schema_documents(), 8);
/// assert_eq!(options.max_schema_requests(), 512);
/// assert!(options.hints().is_empty());
/// ```
///
/// [`Schema::compile_with_options`]: crate::xsd::Schema::compile_with_options
/// [`SchemaForStreaming::compile_with_options`]: crate::xsd::SchemaForStreaming::compile_with_options
/// [`CompilationResource`]: crate::xsd::CompilationResource
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct SchemaOptions {
    version: SchemaVersion,
    regex_profile: RegexProfile,
    unknown_block_policy: UnknownBlockPolicy,
    hints: Vec<SchemaHint>,
    max_schema_documents: usize,
    max_schema_serialized_bytes: usize,
    max_schema_requests: usize,
    max_component_expansions: usize,
    max_regex_instructions: usize,
    max_upa_work: usize,
    max_automaton_build_work: usize,
    max_automaton_table_entries: usize,
}

impl Default for SchemaOptions {
    fn default() -> Self {
        Self {
            version: SchemaVersion::default(),
            regex_profile: RegexProfile::default(),
            unknown_block_policy: UnknownBlockPolicy::default(),
            hints: Vec::new(),
            max_schema_documents: 256,
            max_schema_serialized_bytes: 32 * 1024 * 1024,
            max_schema_requests: 512,
            max_component_expansions: 1_000_000,
            max_regex_instructions: 1_000_000,
            max_upa_work: 10_000_000,
            max_automaton_build_work: 10_000_000,
            max_automaton_table_entries: 1_048_576,
        }
    }
}

impl SchemaOptions {
    /// Returns the schema-wide UPA construction and collision-check work limit (10,000,000).
    #[must_use]
    pub fn max_upa_work(&self) -> usize {
        self.max_upa_work
    }

    /// Sets the schema-wide UPA work limit. Exhaustion returns
    /// [`crate::xsd::CompilationError::ResourceLimit`].
    #[must_use]
    pub fn with_max_upa_work(mut self, limit: usize) -> Self {
        self.max_upa_work = limit;
        self
    }

    /// Returns the schema-wide content-automaton build work limit (10,000,000).
    #[must_use]
    pub fn max_automaton_build_work(&self) -> usize {
        self.max_automaton_build_work
    }

    /// Sets the aggregate automaton build work limit. Exhaustion keeps the generic matcher.
    #[must_use]
    pub fn with_max_automaton_build_work(mut self, limit: usize) -> Self {
        self.max_automaton_build_work = limit;
        self
    }

    /// Returns the aggregate transition-table entry limit (1,048,576 `u32` entries).
    #[must_use]
    pub fn max_automaton_table_entries(&self) -> usize {
        self.max_automaton_table_entries
    }

    /// Sets the aggregate table-entry limit. Entries reserved by abandoned builds also count.
    /// Exhaustion keeps the generic matcher without changing validation semantics.
    #[must_use]
    pub fn with_max_automaton_table_entries(mut self, limit: usize) -> Self {
        self.max_automaton_table_entries = limit;
        self
    }

    /// Returns the limit on the work to expand components, for all schema documents together.
    ///
    /// The default is 1,000,000 units. The work includes repeated references and copies of
    /// content models. The limit bounds the size of the compiled schema as well as the work. A
    /// reference to an empty group also uses units.
    #[must_use]
    pub fn max_component_expansions(&self) -> usize {
        self.max_component_expansions
    }

    /// Returns the options with a new limit on the work to expand components.
    ///
    /// A compilation that goes past the limit returns [`CompilationError::ResourceLimit`] with
    /// [`CompilationResource::ComponentExpansions`].
    ///
    /// [`CompilationError::ResourceLimit`]: crate::xsd::CompilationError::ResourceLimit
    /// [`CompilationResource::ComponentExpansions`]: crate::xsd::CompilationResource::ComponentExpansions
    #[must_use]
    pub fn with_max_component_expansions(mut self, limit: usize) -> Self {
        self.max_component_expansions = limit;
        self
    }

    /// Returns the limit on the instructions in all distinct compiled `xs:pattern` facets.
    ///
    /// The default is 1,000,000 instructions. Patterns with the same text share one compiled
    /// program, also when a derived type inherits a pattern. Each pattern also has a fixed limit
    /// of 100,000 instructions.
    #[must_use]
    pub fn max_regex_instructions(&self) -> usize {
        self.max_regex_instructions
    }

    /// Returns the options with a new limit on the instructions in all compiled patterns.
    ///
    /// A compilation that goes past the limit returns [`CompilationError::ResourceLimit`] with
    /// [`CompilationResource::RegexInstructions`].
    ///
    /// [`CompilationError::ResourceLimit`]: crate::xsd::CompilationError::ResourceLimit
    /// [`CompilationResource::RegexInstructions`]: crate::xsd::CompilationResource::RegexInstructions
    #[must_use]
    pub fn with_max_regex_instructions(mut self, limit: usize) -> Self {
        self.max_regex_instructions = limit;
        self
    }

    /// Returns the default options: XSD 1.1, strict patterns, no hints, and the default limits.
    ///
    /// This is the same as [`SchemaOptions::default`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the limit on the number of schema documents, including the main document.
    ///
    /// The default is 256.
    #[must_use]
    pub fn max_schema_documents(&self) -> usize {
        self.max_schema_documents
    }

    /// Returns the limit on the total UTF-8 size of all schema documents.
    ///
    /// The default is 32 MiB. The total includes the main document.
    #[must_use]
    pub fn max_schema_serialized_bytes(&self) -> usize {
        self.max_schema_serialized_bytes
    }

    /// Returns the limit on the number of distinct requested locations.
    ///
    /// The default is 512. The count includes the locations that you mark as unavailable.
    #[must_use]
    pub fn max_schema_requests(&self) -> usize {
        self.max_schema_requests
    }

    /// Returns the options with a new limit on the number of schema documents.
    ///
    /// The count includes the main document, so zero rejects every schema. An unavailable
    /// location does not count as a document. It still counts as a request (see
    /// [`Self::with_max_schema_requests`]).
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::{CompilationError, CompilationResource, Schema, SchemaOptions};
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#;
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
    /// let options = SchemaOptions::default().with_max_schema_documents(0);
    /// let error = Schema::compile_with_options(source, options).err().ok_or("expected an error")?;
    /// assert!(matches!(
    ///     error,
    ///     CompilationError::ResourceLimit { resource: CompilationResource::SchemaDocuments, .. }
    /// ));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_max_schema_documents(mut self, limit: usize) -> Self {
        self.max_schema_documents = limit;
        self
    }

    /// Returns the options with a new limit on the total UTF-8 size of all schema documents.
    ///
    /// The total includes the main document and every document that you supply for a request.
    /// The compiler writes each document as UTF-8 XML text to count its bytes. So the limit does
    /// not bound the original files, or the bytes that your code downloads. The count of a
    /// document stops as soon as the total goes past the limit. This is the only size limit on
    /// the main document.
    #[must_use]
    pub fn with_max_schema_serialized_bytes(mut self, limit: usize) -> Self {
        self.max_schema_serialized_bytes = limit;
        self
    }

    /// Returns the options with a new limit on the number of distinct requested locations.
    ///
    /// The count includes the locations that you mark as unavailable. Zero allows a schema that
    /// needs no other document, but rejects every request. Two references to the same resolved
    /// location count once.
    #[must_use]
    pub fn with_max_schema_requests(mut self, limit: usize) -> Self {
        self.max_schema_requests = limit;
        self
    }

    pub(super) fn schema_limits(&self) -> (usize, usize, usize) {
        (
            self.max_schema_documents,
            self.max_schema_serialized_bytes,
            self.max_schema_requests,
        )
    }
    /// Returns the XSD version whose rules the compiler applies.
    #[must_use]
    pub fn version(&self) -> SchemaVersion {
        self.version
    }

    /// Returns the profile that the compiler uses to read `xs:pattern` facets.
    #[must_use]
    pub fn regex_profile(&self) -> RegexProfile {
        self.regex_profile
    }

    /// Returns the policy for an escape `\p{Is<Block>}` with an unknown block name.
    #[must_use]
    pub fn unknown_block_policy(&self) -> UnknownBlockPolicy {
        self.unknown_block_policy
    }

    /// Returns the options with a new XSD version. See [`SchemaVersion`] for an example.
    #[must_use]
    pub fn with_version(mut self, version: SchemaVersion) -> Self {
        self.version = version;
        self
    }

    /// Returns the options with a new pattern profile. See [`RegexProfile`] for an example.
    #[must_use]
    pub fn with_regex_profile(mut self, regex_profile: RegexProfile) -> Self {
        self.regex_profile = regex_profile;
        self
    }

    /// Returns the options with a new policy for unknown block names. See [`UnknownBlockPolicy`]
    /// for an example.
    #[must_use]
    pub fn with_unknown_block_policy(mut self, policy: UnknownBlockPolicy) -> Self {
        self.unknown_block_policy = policy;
        self
    }

    /// Returns the schema hints that the compiler uses after the references in the schema.
    #[must_use]
    pub fn hints(&self) -> &[SchemaHint] {
        &self.hints
    }

    /// Returns the options with the hints replaced by `hints`.
    ///
    /// The compiler first requests the documents that the schema references. Then it requests
    /// the location of each hint, unless that location is already loaded. It also skips a hint
    /// when a loaded schema has the same target namespace as the hint. A hint without a namespace
    /// matches a schema without a target namespace.
    ///
    /// A hint from an instance document lets that document choose the locations of requests.
    /// Use hints only from trusted documents, or limit the locations that your code loads. Get
    /// hints from a document with [`extract_hints_from_document`], or create [`SchemaHint`]
    /// values yourself.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::compile::CompilationStep;
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::{Schema, SchemaHint, SchemaOptions};
    ///
    /// let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="order"/>
    /// </xs:schema>"#;
    /// let parts = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
    ///     targetNamespace="urn:parts">
    ///   <xs:element name="part" type="xs:string"/>
    /// </xs:schema>"#;
    ///
    /// let hints = [SchemaHint::new(Some("urn:parts"), "parts.xsd")];
    /// let options = SchemaOptions::default().with_hints(hints);
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(main))?;
    /// let CompilationStep::Document(request) = Schema::compile_with_options(source, options)? else {
    ///     return Err("expected a request for the hint".into());
    /// };
    /// assert_eq!(request.location(), "parts.xsd");
    /// let parts = ReadOnlyDocument::parse(StringEventReader::from_str(parts))?;
    /// let schema = request.provide(parts)?.into_result()?;
    ///
    /// let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
    ///     r#"<p:part xmlns:p="urn:parts">bolt</p:part>"#,
    /// ))?;
    /// assert!(schema.validate(&doc)?.is_valid());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// [`extract_hints_from_document`]: crate::xsd::extract_hints_from_document
    #[must_use]
    pub fn with_hints(mut self, hints: impl IntoIterator<Item = SchemaHint>) -> Self {
        self.hints = hints.into_iter().collect();
        self
    }
}

#[cfg(test)]
mod tests {
    use super::SchemaOptions;

    #[test]
    fn automaton_limit_defaults_and_setters_preserve_exact_values() {
        let defaults = SchemaOptions::default();
        assert_eq!(defaults.max_upa_work(), 10_000_000);
        assert_eq!(defaults.max_automaton_build_work(), 10_000_000);
        assert_eq!(defaults.max_automaton_table_entries(), 1_048_576);

        let custom = defaults
            .with_max_upa_work(12)
            .with_max_automaton_build_work(34)
            .with_max_automaton_table_entries(56);
        assert_eq!(custom.max_upa_work(), 12);
        assert_eq!(custom.max_automaton_build_work(), 34);
        assert_eq!(custom.max_automaton_table_entries(), 56);
    }
}
