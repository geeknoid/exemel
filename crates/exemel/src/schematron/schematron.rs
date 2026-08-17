//! The compiled Schematron model and entry point for owned navigators.

use crate::dom::Navigator;
#[cfg(exemel_seeded_hash)]
use ahash::AHashMap as HashMap;
use alloc::boxed::Box;
#[cfg(not(exemel_seeded_hash))]
use alloc::collections::BTreeMap as HashMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use compact_str::CompactString;
use core::iter;

use super::CompilationError;
use super::compilation_error::CompilationResult;
use super::compiler::{Acc, DocRefOwner, process_schema_root};
use super::include::SchemaSources;
use super::model::{FragmentDocument, MsgPart, Pattern, Phase, SchLet};
use super::schematron_compiler::SchematronCompiler;
use super::schematron_options::SchematronOptions;
use crate::CompilationStep;
use crate::xpath::{Context, MatcherGroups};
use alloc::vec;

const SCHEMATRON_NS: &str = "http://purl.oclc.org/dsdl/schematron";
const SCHEMATRON_NS_LEGACY: &str = "http://www.ascc.net/xml/schematron";

type DiagnosticDefinition = (Arc<str>, Option<Arc<str>>, Vec<MsgPart>);

/// Groups the bare-name and literal-attribute rule contexts of every pattern, so that one walk of
/// the source document matches them all. Rules are numbered across the schema in pattern order.
/// Patterns with `@documents` run against other documents and stay out of the walk.
/// Returns the groups and the offset of each pattern's first rule, followed by the rule count.
fn compile_rule_contexts(patterns: &[Pattern], context: &Context) -> (MatcherGroups, Box<[usize]>) {
    let (offsets, owners) = rule_layout(patterns.iter().map(|pattern| pattern.rules.len()));
    let descriptors = patterns
        .iter()
        .zip(&offsets)
        .filter(|(pattern, _)| pattern.documents.is_none())
        .flat_map(|(pattern, &offset)| {
            pattern
                .rules
                .iter()
                .enumerate()
                .filter_map(move |(index, rule)| {
                    let namespace = |prefix: &str| context.namespace(prefix);
                    rule.context
                        .bare_element_pattern(namespace)
                        .map(|element| (offset + index, element, None))
                        .or_else(|| {
                            rule.context.literal_attribute_pattern(namespace).map(
                                |(element, attribute, value)| {
                                    (offset + index, element, Some((attribute, value)))
                                },
                            )
                        })
                })
        });
    (
        MatcherGroups::rules(owners.into_boxed_slice(), descriptors),
        offsets.into_boxed_slice(),
    )
}

fn rule_layout(rule_counts: impl ExactSizeIterator<Item = usize>) -> (Vec<usize>, Vec<usize>) {
    let mut offsets = Vec::with_capacity(rule_counts.len().saturating_add(1));
    let mut owners = Vec::new();
    for (owner, count) in rule_counts.enumerate() {
        offsets.push(owners.len());
        owners.extend(iter::repeat_n(owner, count));
    }
    #[cfg(all(test, feature = "std"))]
    if offsets.len() == offsets.capacity() {
        crate::dom::campaign_work::record(crate::dom::campaign_work::Work::SchematronOffsetGrowth);
    }
    offsets.push(owners.len());
    (offsets, owners)
}

fn share_diagnostic(
    (id, lang, message): (CompactString, Option<CompactString>, Vec<MsgPart>),
) -> DiagnosticDefinition {
    (
        Arc::from(id.as_str()),
        lang.map(|lang| Arc::from(lang.as_str())),
        message,
    )
}

pub(super) fn is_schematron_ns(ns: Option<&str>) -> bool {
    matches!(ns, None | Some(SCHEMATRON_NS | SCHEMATRON_NS_LEGACY))
}

fn seal_model(acc: &mut Acc) {
    for pattern in &mut acc.patterns {
        pattern.lets.shrink_to_fit();
        for rule in &mut pattern.rules {
            // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Only unused capacity of immutable compiled rule variables is released; evaluation sees the same bindings.")]
            rule.lets.shrink_to_fit();
            for assertion in &mut rule.assertions {
                // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Only unused capacity of immutable message parts is released; rendering sees the same parts.")]
                assertion.message.shrink_to_fit();
            }
            rule.assertions.shrink_to_fit();
        }
        pattern.rules.shrink_to_fit();
    }
    for phase in &mut acc.phases {
        #[cfg(exemel_seeded_hash)]
        phase.active.shrink_to_fit();
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Shrinking spare compiled-phase capacity changes no variable bindings.")]
        phase.lets.shrink_to_fit();
    }
    for (_, _, message) in &mut acc.diagnostics {
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="The compiled diagnostic message retains the same immutable parts; only spare allocation is released.")]
        message.shrink_to_fit();
    }
    for (_, message) in &mut acc.properties {
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="The compiled property message retains the same immutable parts; only spare allocation is released.")]
        message.shrink_to_fit();
    }
    // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Only spare compiled namespace-vector capacity changes; namespace resolution reads the same entries.")]
    acc.namespaces.shrink_to_fit();
    // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Only spare compiled global-let vector capacity is released; variable bindings and order are unchanged.")]
    acc.lets.shrink_to_fit();
    // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Only unused capacity of immutable compiled patterns is released, not pattern contents or order.")]
    acc.patterns.shrink_to_fit();
    // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Only unused capacity of immutable compiled phases is released.")]
    acc.phases.shrink_to_fit();
    // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Only unused capacity of immutable compiled diagnostic definitions is released.")]
    acc.diagnostics.shrink_to_fit();
    // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Only unused capacity of immutable compiled property definitions is released.")]
    acc.properties.shrink_to_fit();
    // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Only unused capacity of immutable compiled fragment references is released.")]
    acc.fragments.shrink_to_fit();
    // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Only unused capacity of immutable external-document references is released.")]
    acc.doc_refs.shrink_to_fit();
    // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Only unused capacity of the immutable base-URI table is released.")]
    acc.doc_ref_base_uris.shrink_to_fit();
    // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Only unused capacity of the immutable reference-owner table is released.")]
    acc.doc_ref_owners.shrink_to_fit();
}

/// A compiled Schematron schema that validates documents.
///
/// Create it with [`Self::compile`] or [`Self::compile_with_options`], and answer the
/// document requests of the [compile protocol](crate::compile). Then validate any number of
/// instances with [`Self::validate`] or [`Self::validate_with_options`]. The schema is
/// `Send + Sync`, so threads can share it.
///
/// Validation borrows each instance and does not change it. You choose the active patterns
/// for each validation with a phase (a named set of active patterns). Failed assertions and
/// triggered reports are findings, not errors. Document validation and the streaming subset in
/// [`SchematronForStreaming`](super::SchematronForStreaming) work without `std`. The
/// [module documentation](super) covers phases, auxiliary documents, and SVRL.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::schematron::{Schematron, ValidationItem};
/// use exemel::stream::adapters::StringEventReader;
///
/// let schema = ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
///          <pattern><rule context="item"><assert test="@id">An item needs an id.</assert></rule></pattern>
///        </schema>"#,
/// ))?;
/// let schema = Schematron::compile(schema)?.into_result()?;
/// let instance = ReadOnlyDocument::parse(StringEventReader::from_str(
///     "<list><item id='a'/><item/></list>",
/// ))?;
/// let mut findings = Vec::new();
/// for item in schema.validate(&instance) {
///     match item? {
///         ValidationItem::Message(message) => findings.push(message.text().to_owned()),
///         ValidationItem::Document(request) => request.unavailable()?,
///     }
/// }
/// assert_eq!(findings, ["An item needs an id."]);
/// # Ok::<(), Box<dyn core::error::Error>>(())
/// ```
/// Clones share the compiled schema; validation sessions have independent state.
#[derive(Debug, Clone)]
pub struct Schematron {
    pub(super) namespaces: Arc<[(CompactString, Box<str>)]>,
    pub(super) namespace_environment: crate::xpath::SharedNamespaces,
    pub(super) lets: Arc<[SchLet]>,
    pub(super) patterns: Arc<[Pattern]>,
    /// The bare-name and literal-attribute rule contexts of all patterns, matched in one walk.
    pub(super) shared_contexts: Arc<MatcherGroups>,
    /// The schema-wide number of each pattern's first rule, followed by the rule count.
    pub(super) rule_offsets: Arc<[usize]>,
    pub(super) phases: Arc<[Phase]>,
    pub(super) default_phase: Option<Arc<str>>,
    pub(super) diagnostics: Arc<[DiagnosticDefinition]>,
    pub(super) properties: Arc<[(Arc<str>, Vec<MsgPart>)]>,
    pub(super) fragments: Arc<[FragmentDocument]>,
    pub(super) doc_refs: Arc<[Box<str>]>,
    pub(super) doc_ref_base_uris: Arc<[Option<Box<str>>]>,
    pub(super) doc_ref_owners: Arc<[DocRefOwner]>,
}

impl Schematron {
    pub(super) fn diagnostic(&self, index: usize) -> &DiagnosticDefinition {
        &self.diagnostics[index]
    }

    pub(super) fn property(&self, index: usize) -> &(Arc<str>, Vec<MsgPart>) {
        &self.properties[index]
    }
    /// Compiles a schema document with the default limits, and returns the first step.
    ///
    /// The step is the compiled schema, or a request for a document that an `<include href>` or
    /// an `<extends href>` names. Answer each request with a parsed, owned document to get the
    /// next step. An unavailable document or a loading failure stops the compilation. The
    /// compiler performs no I/O, so parse the sources before you call this method.
    ///
    /// The compiler requests each distinct location once, after it resolves the location
    /// against its base URI. This also applies when an `<include>` and an `<extends>` name the
    /// same document. The compiler finishes the references of one document before it moves to
    /// the next sibling. An included `<schema>` adds its children. Another included root
    /// element adds itself. An external `<extends href>` adds the body of the target rule.
    ///
    /// The main document and each answer can use different navigator types. Each one must be
    /// `Send + Sync + 'static`, because the compiler keeps it. Therefore, a borrowed document
    /// cannot be a source.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::compile::CompilationStep;
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::schematron::Schematron;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let document = ReadOnlyDocument::parse(StringEventReader::from_str(
    ///     r#"<schema><include href="rules.sch"/></schema>"#,
    /// ))?;
    /// let CompilationStep::Document(request) = Schematron::compile(document)? else {
    ///     return Err("the include needs an answer".into());
    /// };
    /// assert_eq!(request.location(), "rules.sch");
    ///
    /// let rules = ReadOnlyDocument::parse(StringEventReader::from_str(
    ///     r#"<pattern><rule context="item"><assert test="@id">No id.</assert></rule></pattern>"#,
    /// ))?;
    /// let CompilationStep::Complete(schema) = request.provide(rules)? else {
    ///     return Err("the schema has no other include".into());
    /// };
    /// let item = ReadOnlyDocument::parse(StringEventReader::from_str("<item/>"))?;
    /// assert_eq!(schema.validate(&item).count(), 1);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a [`CompilationError`](super::CompilationError) for a schema defect, an
    /// exceeded limit, or a navigator failure. The error holds source paths and requested
    /// locations when the compiler knows them. A navigator does not know byte positions, so
    /// the error holds none.
    pub fn compile(
        doc: impl Navigator + Send + 'static,
    ) -> Result<CompilationStep<Self, CompilationError>, CompilationError> {
        Self::compile_with_options(doc, &SchematronOptions::default())
    }

    /// Compiles a schema document with the limits in `options`, and returns the first step.
    ///
    /// The limits apply to the whole compilation, also to the documents that you supply for
    /// later requests. The referenced-document limits do not count the main schema. Byte
    /// limits count the XML that a document represents, written as UTF-8, not the original
    /// source bytes. The options do not configure your parser, your loader, the validation
    /// phase, or the limits for auxiliary documents.
    ///
    /// # Examples
    ///
    /// With zero referenced documents, a standalone schema compiles, but an include fails:
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::schematron::{CompilationError, CompilationResource, Schematron, SchematronOptions};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let options = SchematronOptions::new().with_max_referenced_documents(0);
    ///
    /// let standalone = ReadOnlyDocument::parse(StringEventReader::from_str(
    ///     r#"<schema><pattern><rule context="item"><assert test="@id">No id.</assert></rule></pattern></schema>"#,
    /// ))?;
    /// let schema = Schematron::compile_with_options(standalone, &options)?.into_result()?;
    /// let item = ReadOnlyDocument::parse(StringEventReader::from_str("<item id='i1'/>"))?;
    /// assert_eq!(schema.validate(&item).count(), 0);
    ///
    /// let with_include = ReadOnlyDocument::parse(StringEventReader::from_str(
    ///     r#"<schema><include href="rules.sch"/></schema>"#,
    /// ))?;
    /// let error = Schematron::compile_with_options(with_include, &options)
    ///     .err()
    ///     .ok_or("the include exceeds the limit")?;
    /// assert!(matches!(
    ///     error,
    ///     CompilationError::ResourceLimit { resource: CompilationResource::ReferencedDocuments, .. }
    /// ));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::compile`].
    pub fn compile_with_options(
        doc: impl Navigator + Send + 'static,
        options: &SchematronOptions,
    ) -> Result<CompilationStep<Self, CompilationError>, CompilationError> {
        SchematronCompiler::from_document(doc, options)?.advance()
    }

    pub(super) fn compile_sources(doc: SchemaSources) -> CompilationResult<Self> {
        let doc = Arc::new(doc);
        let root = doc.document_element().ok_or_else(|| {
            super::CompilationError::Schema(vec![crate::CompilationDiagnostic::new(
                "empty Schematron schema",
            )])
        })?;
        doc.check_expansion(root)?;
        let mut acc = Acc {
            default_phase: root.attribute("defaultPhase").map(CompactString::from),
            ..Acc::default()
        };
        process_schema_root(&doc, root, &mut acc)?;
        let mut diagnostic_index = HashMap::new();
        #[cfg(exemel_seeded_hash)]
        diagnostic_index.reserve(acc.diagnostics.len());
        for (index, (id, _, _)) in acc.diagnostics.iter().enumerate() {
            diagnostic_index.entry(id.clone()).or_insert(index);
        }
        let mut property_index = HashMap::new();
        #[cfg(exemel_seeded_hash)]
        property_index.reserve(acc.properties.len());
        for (index, (id, _)) in acc.properties.iter().enumerate() {
            property_index.entry(id.clone()).or_insert(index);
        }
        for pattern in &mut acc.patterns {
            for rule in &mut pattern.rules {
                for assertion in &mut rule.assertions {
                    assertion.diagnostics.resolve(&diagnostic_index);
                    assertion.properties.resolve(&property_index);
                }
            }
        }
        let namespace_environment = Arc::new(
            acc.namespaces
                .iter()
                .map(|(prefix, uri)| (prefix.clone(), CompactString::from(uri.as_ref())))
                .collect(),
        );
        let (shared_contexts, rule_offsets) = compile_rule_contexts(
            &acc.patterns,
            &crate::xpath::Context::new().with_shared_namespaces(&namespace_environment),
        );
        seal_model(&mut acc);
        Ok(Self {
            namespaces: acc.namespaces.into(),
            namespace_environment,
            lets: acc.lets.into(),
            patterns: acc.patterns.into(),
            shared_contexts: Arc::new(shared_contexts),
            rule_offsets: rule_offsets.into(),
            phases: acc.phases.into(),
            default_phase: acc.default_phase.map(|phase| Arc::from(phase.as_str())),
            diagnostics: acc.diagnostics.into_iter().map(share_diagnostic).collect(),
            properties: acc
                .properties
                .into_iter()
                .map(|(id, message)| (Arc::from(id.as_str()), message))
                .collect(),
            fragments: acc.fragments.into(),
            doc_refs: acc.doc_refs.into(),
            doc_ref_base_uris: acc.doc_ref_base_uris.into(),
            doc_ref_owners: acc.doc_ref_owners.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{SchemaSources, Schematron};
    use crate::schematron::CompilationError;
    use crate::schematron::expansion_budget::ExpansionBudget;
    use alloc::collections::BTreeMap;
    #[cfg(feature = "std")]
    use alloc::format;
    use alloc::string::ToString;
    use alloc::sync::Arc;
    #[cfg(feature = "std")]
    use alloc::vec::Vec;

    #[cfg(feature = "std")]
    #[test]
    fn rule_layout_has_exact_sentinel_capacity_and_excludes_auxiliary_contexts_from_main_matches() {
        let (offsets, owners) = super::rule_layout([2, 0, 1].into_iter());
        assert_eq!(offsets, [0, 2, 2, 3]);
        assert_eq!(owners, [0, 0, 2]);
        assert_eq!(
            offsets.capacity(),
            offsets.len(),
            "boxing the layout must not require a shrink reallocation"
        );
        let schema = crate::schematron::test_compile::compile_schema(
            "<schema><pattern><rule context='r'><assert test='true()'>local</assert></rule></pattern><pattern><rule context='other'><assert test='true()'>other local</assert></rule></pattern><pattern documents=\"'aux'\"><rule context='r'><assert test='true()'>auxiliary</assert></rule></pattern></schema>",
            |_| None,
        ).expect("schema");
        let doc = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<r/>"),
        )
        .expect("document");
        let matches = schema
            .shared_contexts
            .collect_rules(
                doc.root().as_node(),
                &crate::xpath::MaterializationBudget::default(),
                |_| true,
            )
            .expect("matches")
            .expect("local context");
        assert_eq!(matches[0].as_ref().expect("local matches").len(), 1);
        assert_eq!(matches[1].as_ref().expect("other local matches").len(), 0);
        assert!(
            matches[2].is_none(),
            "auxiliary rules must not retain main-document matches"
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn prepared_rule_offsets_reserve_the_terminal_sentinel_before_populating_patterns() {
        let body = "<pattern><rule context='r'/></pattern>".repeat(16);
        let source = format!("<schema>{body}</schema>");
        let (schema, work) = crate::dom::campaign_work::observe(|| {
            crate::schematron::test_compile::compile_schema(source, |_| None).expect("schema")
        });
        assert_eq!(&*schema.rule_offsets, &(0..=16).collect::<Vec<_>>());
        assert!(!work.contains_key(&crate::dom::campaign_work::Work::SchematronOffsetGrowth));
    }

    #[test]
    fn compilation_from_retained_sources_rejects_an_empty_main_document() {
        let sources = SchemaSources::new(
            Arc::new(
                crate::dom::ro_store::RoBuilder::new_fragment()
                    .expect("empty document")
                    .finish(),
            ),
            BTreeMap::new(),
            ExpansionBudget::default(),
            None,
        )
        .expect("retaining an empty source does not invent an element");
        let error = Schematron::compile_sources(sources).expect_err("missing schema element");
        assert!(matches!(
            error,
            CompilationError::Schema(diagnostics)
                if diagnostics.len() == 1
                    && diagnostics[0].to_string().contains("empty Schematron schema")
        ));
    }
}
