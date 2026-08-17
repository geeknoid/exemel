//! XSLT type `Stylesheet`.

use super::shared_template_index;
use crate::LockCell;
use crate::U64Cell;

use crate::CompilationStep;
use crate::chars::is_valid_name;
#[cfg(test)]
use crate::dom::NavigatorExt;
use crate::dom::{Document, Navigator, NodeHandle};
use crate::dom::{LegacyNavigator, LegacyNavigatorExt, NodeSource};
use crate::xpath::{Context, PreparedXPath, Value, VariableUse, XPath};
use crate::xslt::decimal_format::{DecimalFormat, NumberPictureCache};
use crate::xslt::document_exchange::SharedExchange;
use crate::xslt::helpers::*;
use crate::xslt::key_decl::KeyDecl;
use crate::xslt::pattern_alt::PatternAlt;
use crate::xslt::prepared_stylesheet::PreparedStylesheet;
use crate::xslt::result::{OutputSettings, ResultWriter};
use crate::xslt::stylesheet_cache::StylesheetCache;
use crate::xslt::stylesheet_compiler::StylesheetCompiler;
use crate::xslt::stylesheet_document::{OwnedNavigator, StylesheetDocument};
use crate::xslt::template::Template;
#[cfg(test)]
use crate::xslt::test_support::collected::CollectTransform as _;
use crate::xslt::transform::{
    BodyPrograms, CompositeNavigator, DocumentRoots, Instr, LiteralElementInfo,
    NativeTemplateNames, NodeIndex, NumberCache, OutputNamespaces, Transform, Workspace,
};
#[cfg(test)]
use crate::xslt::transformation_options::charge_default_work;
use crate::xslt::transformation_options::{DEFAULT_WORK_LIMIT, TransformationOptions};
use crate::xslt::{CompilationError, DocTransformer, StylesheetOptions};
use crate::{Error, NodeKind, Position, Result};
#[cfg(test)]
use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use compact_str::CompactString;
use core::cell::{Cell, RefCell};
use core::fmt;
use core::result;

#[cfg(test)]
fn legacy_matcher_policy(templates: usize, enabled: bool) -> bool {
    templates >= 8 && enabled
}

/// A compiled XSLT 1.0 stylesheet that can transform any number of documents.
///
/// Create a stylesheet with [`Self::compile`]. Then call [`Self::transform`] or
/// [`Self::transform_with_options`] for each source document. A compiled stylesheet does not
/// change. It is `Send + Sync`, so threads can share it and run separate transformations at the
/// same time.
///
/// # Examples
///
/// ```
/// use exemel::dom::Document;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xslt::{Stylesheet, TransformationItem};
///
/// let stylesheet = Document::parse(StringEventReader::from_str(r#"
///     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
///       <xsl:output method="text"/>
///       <xsl:template match="/">Hello, <xsl:value-of select="/name"/>!</xsl:template>
///     </xsl:stylesheet>"#))?;
/// let stylesheet = Stylesheet::compile(stylesheet)?.into_result()?;
/// let input = Document::parse(StringEventReader::from_str("<name>Ada</name>"))?;
/// let memory = bytesbuf::mem::GlobalPool::new();
/// let mut output = Vec::new();
/// for item in stylesheet.transform(&input, &memory) {
///     match item? {
///         TransformationItem::Output(chunk) => output.extend(chunk.to_vec()),
///         TransformationItem::Message(_) => {}
///         TransformationItem::Document(request) => request.unavailable()?,
///     }
/// }
/// assert_eq!(output, b"Hello, Ada!");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
/// Clones share compiled programs and caches; transformations have independent state.
#[derive(Clone)]
pub struct Stylesheet {
    pub(super) doc: Arc<StylesheetDocument>,
    /// The original, unflattened main stylesheet document used by `document('')`.
    pub(super) self_document: OwnedNavigator,
    pub(super) self_document_bytes: usize,
    pub(super) templates: Arc<[Template]>,
    pub(super) named: Arc<BTreeMap<String, NodeHandle>>,
    pub(super) namespaces: Arc<[(String, String)]>,
    pub(super) keys: Arc<[KeyDecl]>,
    pub(super) decimal_formats: Arc<BTreeMap<Option<String>, DecimalFormat>>,
    pub(super) attribute_sets: Arc<BTreeMap<String, Vec<NodeHandle>>>,
    /// `xsl:namespace-alias` mappings: stylesheet-namespace URI -> (result-prefix, result-namespace
    /// URI). A literal result element (or namespace node) in a stylesheet-namespace is output in the
    /// result namespace, using the result-prefix, instead (XSLT 1.0 §7.1.1). `result-prefix` is
    /// `None` when the alias's result-prefix is `#default`.
    pub(super) namespace_aliases:
        Arc<BTreeMap<CompactString, (Option<CompactString>, CompactString)>>,
    pub(super) output: Arc<OutputSettings>,
    pub(super) strip_space: Arc<[SpaceRule]>,
    pub(super) preserve_space: Arc<[SpaceRule]>,
    /// Top-level `xsl:variable`/`xsl:param` declarations (global scope), in document order.
    pub(super) globals: Arc<[NodeHandle]>,
    /// Winning declaration per name. The last declaration wins among declarations with equal precedence.
    pub(super) global_index: Arc<BTreeMap<Arc<str>, NodeHandle>>,
    /// Whether navigator attribute values mention the `namespace::` axis.
    uses_namespace_axis: bool,
    /// Declared `xsl:param` names for every matched or named template body, keyed by its body node.
    /// The compiler computes these once (§11.6).
    /// Filtering supplied `with-param`s then needs no DOM walk for each application.
    pub(super) template_params: Arc<BTreeMap<NodeHandle, Box<[CompactString]>>>,
    /// Effective `xml:space` scope for every node in `doc`, indexed by arena ordinal.
    pub(super) xml_space_scopes: Arc<[bool]>,
    pub(super) prepared: Arc<PreparedStylesheet>,
    pub(super) body_programs: Arc<BodyPrograms>,
    /// Instructions classified during compilation.
    pub(super) instr_cache: Arc<StylesheetCache<Arc<Instr>>>,
    /// Literal-result-element metadata prepared during compilation.
    pub(super) literal_cache: Arc<StylesheetCache<Arc<LiteralElementInfo>>>,
    /// Whether each stylesheet element is an extension element (§14.1), resolved on first use.
    pub(super) extension_cache: Arc<StylesheetCache<bool>>,
    pub(super) fragment_trees_required: bool,
    #[cfg(test)]
    pub(super) rebuild_auxiliary_atoms: bool,
}

impl fmt::Debug for Stylesheet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stylesheet")
            .field("doc", &self.doc)
            .field("templates", &self.templates)
            .field("output", &self.output)
            .finish_non_exhaustive()
    }
}

fn collect_xml_space_scopes(doc: &StylesheetDocument) -> Vec<bool> {
    let mut scopes = Vec::new();
    let mut stack = Vec::from([(doc.root(), false)]);
    while let Some((node, inherited)) = stack.pop() {
        let effective = xml_space_scope(node, inherited);
        let ordinal = node.position();
        if ordinal >= scopes.len() {
            scopes.resize(ordinal + 1, false);
        }
        scopes[ordinal] = effective;
        stack.extend(node.children().map(|child| (child, effective)));
    }
    scopes
}

impl Stylesheet {
    /// Compiles a stylesheet from a navigator and returns the first compilation step.
    ///
    /// The method takes ownership of the navigator and does not copy its tree. A module is an
    /// included or imported stylesheet. If the stylesheet has `xsl:include` or `xsl:import`
    /// elements, the step is a request for a module. Answer each request with a parsed document, and
    /// repeat until the step is complete. Compilation does not load resources, so your application
    /// controls access and parser limits.
    ///
    /// Compilation reports `XPath` syntax errors in instructions and attribute value templates. It
    /// does not evaluate expressions, call extension functions, or load the documents of
    /// `document()`. In forward-compatible mode, XSLT reports some errors only when the instruction
    /// runs. The engine keeps those errors until then.
    ///
    /// # Examples
    ///
    /// This example gives included modules from a table in your application. You can also hold a
    /// request across an `.await` while you load its document.
    ///
    /// ```
    /// use exemel::compile::CompilationStep;
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xslt::{Stylesheet, TransformationItem};
    ///
    /// let main = Document::parse(StringEventReader::from_str(r#"
    ///   <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
    ///     <xsl:include href="shared.xsl"/>
    ///     <xsl:output method="text"/>
    ///   </xsl:stylesheet>"#))?;
    /// let mut step = Stylesheet::compile(main)?;
    /// let stylesheet = loop {
    ///     step = match step {
    ///         CompilationStep::Complete(stylesheet) => break stylesheet,
    ///         CompilationStep::Document(request) => {
    ///             assert_eq!(request.location(), "shared.xsl");
    ///             let module = Document::parse(StringEventReader::from_str(r#"
    ///               <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
    ///                 <xsl:template match="/">loaded</xsl:template>
    ///               </xsl:stylesheet>"#));
    ///             match module {
    ///                 Ok(document) => request.provide(document)?,
    ///                 Err(error) => request.fail(error)?,
    ///             }
    ///         }
    ///     };
    /// };
    ///
    /// let input = Document::parse(StringEventReader::from_str("<root/>"))?;
    /// let memory = bytesbuf::mem::GlobalPool::new();
    /// let mut output = Vec::new();
    /// for item in stylesheet.transform(&input, &memory) {
    ///     match item? {
    ///         TransformationItem::Output(chunk) => output.extend(chunk.to_vec()),
    ///         TransformationItem::Message(_) => {}
    ///         TransformationItem::Document(request) => request.unavailable()?,
    ///     }
    /// }
    /// assert_eq!(output, b"loaded");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a [`CompilationError`](super::CompilationError) for a declaration that is not valid,
    /// a loading failure, or a limit. The original errors stay available as sources. The answer to a
    /// module request can also return an error.
    pub fn compile(
        doc: impl Navigator + Send + 'static,
    ) -> result::Result<CompilationStep<Self, CompilationError>, CompilationError> {
        Self::compile_with_options(doc, StylesheetOptions::new())
    }

    /// Compiles a stylesheet with limits on module requests and stored tree data.
    ///
    /// See [`StylesheetOptions`] for the limits and an example. Templates from an imported module
    /// have lower import precedence than the templates of the stylesheet that imports it. If two
    /// templates match a node, XSLT uses the one with the higher import precedence. Pass the options
    /// for a transformation later, to [`Self::transform_with_options`].
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::compile`], and a resource-limit error when the stylesheet
    /// goes over a limit.
    pub fn compile_with_options(
        doc: impl Navigator + Send + 'static,
        options: StylesheetOptions,
    ) -> result::Result<CompilationStep<Self, CompilationError>, CompilationError> {
        StylesheetCompiler::new(Arc::new(doc), options)?.advance()
    }

    #[expect(
        clippy::too_many_lines,
        reason = "stylesheet compilation is one ordered validation and indexing pass"
    )]
    pub(super) fn from_document(
        doc: StylesheetDocument,
        self_document: OwnedNavigator,
    ) -> Result<Self> {
        let uses_namespace_axis = doc.root().descendants().any(|node| {
            node.as_element()
                .into_iter()
                .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
                .any(|attr| {
                    attr.stylesheet_text()
                        .is_some_and(|value| value.contains("namespace::"))
                })
        });
        let root = doc
            .root()
            .child_elements()
            .next()
            .map(crate::dom::ElementRef::as_node)
            .expect("add_module rejects a module without a document element");
        validate_stylesheet_root(root)?;
        let namespaces = gather_namespaces(root);
        let mut templates = Vec::new();
        let mut named = BTreeMap::new();
        let mut keys = Vec::new();
        let mut key_expressions = BTreeMap::new();
        let mut decimal_formats = BTreeMap::new();
        decimal_formats.insert(None, DecimalFormat::default());
        let mut attribute_sets: BTreeMap<String, Vec<NodeHandle>> = BTreeMap::new();
        let mut namespace_aliases: BTreeMap<CompactString, (Option<CompactString>, CompactString)> =
            BTreeMap::new();
        let mut declared_decimal_formats: BTreeSet<Option<String>> = BTreeSet::new();
        let mut output = OutputSettings::default();
        let mut strip_space = Vec::new();
        let mut preserve_space = Vec::new();
        let mut globals = Vec::new();

        for child in doc.declarations() {
            if child.namespace_uri() != Some(XSL_NS) {
                // §2.2: a top-level element in a non-null, non-XSLT namespace is user data and is
                // ignored; a top-level element in the null namespace is an error.
                if child.namespace_uri().is_none() {
                    return Err(Error::well_formedness(Position::START)
                        .with_context("top-level element must not be in the null namespace"));
                }
                continue;
            }
            match child.local_name() {
                Some("template") => parse_template(child, &mut templates, &mut named)?,
                Some("key") => parse_key(child, &mut keys, &mut key_expressions)?,
                Some("decimal-format") => declare_decimal_format(
                    child,
                    &mut declared_decimal_formats,
                    &mut decimal_formats,
                )?,
                Some("attribute-set") => {
                    // §7.1.4: the name attribute is required.
                    let name = child.stylesheet_attribute("name").ok_or_else(|| {
                        Error::well_formedness(Position::START)
                            .with_context("xsl:attribute-set requires a name attribute")
                    })?;
                    attribute_sets
                        .entry(expand_ref_name(child, name))
                        .or_default()
                        .push(child.handle());
                }
                Some("output") => parse_output(child, &mut output),
                Some("namespace-alias") => {
                    parse_namespace_alias(child, &mut namespace_aliases)?;
                }
                Some("variable" | "param") => globals.push(child),
                Some("strip-space") => {
                    parse_space_rules(child, template_precedence(child), &mut strip_space);
                }
                Some("preserve-space") => {
                    parse_space_rules(child, template_precedence(child), &mut preserve_space);
                }
                _ => {
                    // §2.2: an unrecognized XSLT-namespace element is not permitted as a top-level
                    // element. In strict 1.0 mode this is a must-signal error (forward-compatible
                    // mode tolerates it). include/import are already consumed by preprocessing.
                    if !forward_compatible_at(child) {
                        return Err(Error::well_formedness(Position::START)
                            .with_context("unexpected top-level XSLT element"));
                    }
                }
            }
        }
        if attribute_set_cycle(&doc, &attribute_sets) {
            return Err(Error::well_formedness(Position::START)
                .with_context("circular xsl:attribute-set reference (use-attribute-sets)"));
        }
        run_static_validation(&doc, &named, &attribute_sets, &templates, true)?;
        let template_params = collect_template_params(&doc, &templates, &named);
        // Precompile valid instruction operands for the per-node hot path.
        let xml_space_scopes = collect_xml_space_scopes(&doc);
        // Declarations arrive in ascending import precedence, so the last binding of a name wins.
        debug_assert!(
            globals
                .iter()
                .map(|&decl| template_precedence(decl))
                .is_sorted(),
            "global declarations must be in ascending import precedence"
        );
        let mut winners: BTreeMap<String, NodeHandle> = BTreeMap::new();
        for &decl in &globals {
            let name = decl.stylesheet_attribute("name").unwrap_or(
                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Globals are collected only after required-name validation; every retained declaration has a name.")]
                "",
            );
            winners.insert(expand_ref_name(decl, name), decl.handle());
        }
        let global_index = winners
            .into_iter()
            .map(|(name, decl)| (Arc::from(name), decl))
            .collect();
        let node_count = doc.arena_len();
        let self_document_bytes = doc.bytes();
        // XPath coercions retain the Rtf tag and never read its optional root. Node conversion
        // rejects it or treats it as empty. Only node-set/copy-of expose that root, while
        // generate-id observes arena ordinals.
        // Dynamic evaluation and host functions (checked at runtime) must keep the general path.
        // Prefix aliases still contain the local function name. False positives only disable this optimization.
        let fragment_trees_required = doc.root().descendants().any(|node| {
            (node.namespace_uri() == Some(XSL_NS) && node.local_name() == Some("copy-of"))
                || node
                    .as_element()
                    .into_iter()
                    .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
                    .any(|attr| {
                        attr.stylesheet_text().is_some_and(|text| {
                            text.contains("node-set")
                                || text.contains("evaluate")
                                || text.contains("generate-id")
                        })
                    })
        });
        let globals = globals
            .into_iter()
            .map(crate::dom::NodeRef::handle)
            .collect::<Vec<_>>();
        // Freeze read-only collections into boxed slices.
        let mut sheet = Self {
            doc: Arc::new(doc),
            self_document,
            self_document_bytes,
            templates: templates.into(),
            named: Arc::new(named),
            namespaces: namespaces.into(),
            keys: keys.into(),
            decimal_formats: Arc::new(decimal_formats),
            attribute_sets: Arc::new(attribute_sets),
            namespace_aliases: Arc::new(namespace_aliases),
            output: Arc::new(output),
            strip_space: strip_space.into(),
            preserve_space: preserve_space.into(),
            globals: globals.into(),
            global_index: Arc::new(global_index),
            uses_namespace_axis,
            template_params: Arc::new(template_params),
            xml_space_scopes: xml_space_scopes.into(),
            prepared: Arc::new(PreparedStylesheet::default()),
            body_programs: Arc::new(BodyPrograms::default()),
            instr_cache: Arc::new(StylesheetCache::new(node_count)),
            literal_cache: Arc::new(StylesheetCache::new(node_count)),
            extension_cache: Arc::new(StylesheetCache::new(node_count)),
            fragment_trees_required,
            #[cfg(test)]
            rebuild_auxiliary_atoms: false,
        };
        sheet.prepared = Arc::new(PreparedStylesheet::compile(&sheet, key_expressions)?);
        let pictures = super::prepared_number_pictures::PreparedNumberPictures::compile(&sheet);
        Arc::get_mut(&mut sheet.prepared)
            .expect("unshared compilation")
            .number_pictures = pictures;
        let registry = Transform::declared_function_registry(&sheet, None)?;
        // #[gamma::skip(stmt.delete_assign, option.some_to_none, tag = "equivalent", reason = "Absent this unmetered dispatch cache, function_registry reconstructs the same builtin/EXSLT callbacks, declaration order and effects without materialization or work charges.")]
        let fixed_functions = Some(super::fixed_functions::FixedFunctions::new(
            &sheet, &registry,
        ));
        Arc::get_mut(&mut sheet.prepared)
            .expect("unshared compilation")
            .fixed_functions = fixed_functions;
        let bindings = sheet
            .prepared
            .expressions
            .values()
            .map(|prepared| {
                prepared
                    .as_ref()
                    .map_err(Clone::clone)
                    .and_then(|prepared| prepared.prepare_binding(&registry))
            })
            .collect();
        Arc::get_mut(&mut sheet.prepared)
            .expect("unshared compilation")
            .bindings = bindings;
        for key in Arc::get_mut(&mut sheet.keys).expect("unshared compilation") {
            key.use_slot = sheet.prepared.expression_slots.get(&key.use_expr).copied();
        }
        for node in sheet.doc.root().descendants() {
            if
            // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Descendant traversal excludes attributes and namespaces; only elements can carry the XSLT namespace.")]
            node.kind() == NodeKind::Element && node.namespace_uri() == Some(XSL_NS) {
                sheet.classify_instr(node);
            }
        }
        let dependencies = PreparedStylesheet::prepare_globals(&sheet);
        Arc::get_mut(&mut sheet.prepared)
            .expect("unshared compilation")
            .global_dependencies = dependencies;
        sheet.body_programs = Arc::new(BodyPrograms::compile(&sheet));
        Ok(sheet)
    }

    /// Starts a transformation of a borrowed document with the default options.
    ///
    /// The transformation does not copy or change the document. It starts, and can report errors,
    /// only when you call [`Iterator::next`] on the returned [`DocTransformer`]. Without an
    /// `xsl:output` method, the engine chooses XML or HTML from the result. To choose the output
    /// format yourself, use [`Self::transform_with_options`]. The output chunks use `memory`, and
    /// they can outlive the transformer. See the [type documentation](Self) for an example.
    ///
    /// The transformer cannot outlive the source document:
    ///
    /// ```compile_fail,E0597
    /// # fn example(sheet: &exemel::xslt::Stylesheet) -> exemel::Result<()> {
    /// let memory = bytesbuf::mem::GlobalPool::new();
    /// let mut transform = {
    ///     let doc = exemel::dom::Document::parse(exemel::stream::adapters::StringEventReader::from_str("<r/>"))?;
    ///     sheet.transform(&doc, &memory)
    /// };
    /// transform.next().transpose()?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn transform<'a, S: Navigator + ?Sized>(
        &'a self,
        doc: &'a S,
        memory: &'a (dyn bytesbuf::mem::Memory + Sync),
    ) -> DocTransformer<'a, S> {
        DocTransformer::new(self, doc, memory)
    }

    /// Starts a transformation of a borrowed document with parameters, limits, or output settings.
    ///
    /// The transformer borrows the document and any callbacks in the options for its whole life. It
    /// takes ownership of the options. The transformation starts at [`Iterator::next`], as for
    /// [`Self::transform`]. The output format of the options replaces the `xsl:output` method. If
    /// the options have no format, the engine uses the method of the stylesheet. Without either, the
    /// engine chooses XML or HTML from the result. The other `xsl:output` settings stay in effect.
    /// The output chunks use `memory`. See [`TransformationOptions`] for the options.
    pub fn transform_with_options<'a, S: Navigator + ?Sized>(
        &'a self,
        doc: &'a S,
        options: TransformationOptions<'a>,
        memory: &'a (dyn bytesbuf::mem::Memory + Sync),
    ) -> DocTransformer<'a, S> {
        DocTransformer::with_options(self, doc, options, memory)
    }

    /// Remove whitespace-only source text nodes selected by `xsl:strip-space` (§3.4), so the
    /// stripped tree is what every `XPath` expression and template sees. Applied to secondary
    /// documents before folding them into the transformation's arena.
    pub(super) fn strip_source_whitespace(&self, doc: &mut Document) {
        if self.strip_space.is_empty() {
            return;
        }
        let mut remove = Vec::new();
        let mut stack = Vec::new();
        stack.push((doc.root().as_node(), false));
        while let Some((n, inherited_space)) = stack.pop() {
            #[cfg(all(test, feature = "std"))]
            super::helpers::campaign_probe::record("whitespace-source-visit", n.position());
            let space_preserved = xml_space_scope(n, inherited_space);
            stack.extend(n.children().map(|child| (child, space_preserved)));
            if source_text_stripped_rules(
                n,
                &self.strip_space,
                &self.preserve_space,
                space_preserved,
            ) {
                remove.push(n.handle());
            }
        }
        for n in remove {
            doc.detach(n);
        }
    }

    /// Prepare a borrowed primary tree and separate mutable storage for folded documents.
    ///
    /// A visibility mask hides stripped whitespace.
    /// Neither the mask nor the creation of namespace-axis nodes changes the caller's tree.
    /// The document-answer cache starts empty: neither the primary source nor loaded
    /// stylesheet modules authorize explicit URI access. Its keys distinguish caller
    /// answers (`false`) from intrinsic stylesheet identities (`true`).
    pub(super) fn prepare_navigator_workspace<'a, S: Navigator + ?Sized>(
        &self,
        doc: &'a S,
        _options: &TransformationOptions<'_>,
    ) -> Result<(CompositeNavigator<'a, S>, DocumentRoots)> {
        let mut workspace = CompositeNavigator::new(doc, self.uses_namespace_axis)?;
        #[cfg(test)]
        workspace.set_rebuild_atoms(self.rebuild_auxiliary_atoms);
        if !self.strip_space.is_empty() {
            let mut remove = Vec::new();
            let mut stack = vec![(workspace.primary_root(), false)];
            while let Some((node, inherited_space)) = stack.pop() {
                #[cfg(all(test, feature = "std"))]
                super::helpers::campaign_probe::record(
                    "borrowed-whitespace-source-visit",
                    node.position(),
                );
                let space_preserved = xml_space_scope(node, inherited_space);
                stack.extend(node.children().map(|child| (child, space_preserved)));
                if source_text_stripped_rules(
                    node,
                    &self.strip_space,
                    &self.preserve_space,
                    space_preserved,
                ) {
                    remove.push(node.handle());
                }
            }
            for node in remove {
                workspace.hide_source_text(node);
            }
        }
        Ok((workspace, BTreeMap::new()))
    }

    pub(super) async fn prepare_transform<'a, 'r>(
        &'a self,
        workspace: Workspace<'a>,
        options: &TransformationOptions<'r>,
        workspace_docs: DocumentRoots,
        documents: SharedExchange,
    ) -> Result<Box<Transform<'a, 'r>>> {
        self.prepare_transform_with_policy(
            workspace,
            options,
            workspace_docs,
            documents,
            crate::xpath::MaterializationBudget::default(),
            #[cfg(test)]
            false,
        )
        .await
    }

    #[expect(
        clippy::too_many_lines,
        reason = "initializes the shared transform workspace and dispatch indexes together"
    )]
    async fn prepare_transform_with_policy<'a, 'r>(
        &'a self,
        workspace: Workspace<'a>,
        options: &TransformationOptions<'r>,
        workspace_docs: DocumentRoots,
        documents: SharedExchange,
        materialization: crate::xpath::MaterializationBudget,
        #[cfg(test)] legacy: bool,
    ) -> Result<Box<Transform<'a, 'r>>> {
        let meter = options.work_meter;
        let default_remaining = meter
            .is_none()
            .then(|| Arc::new(U64Cell::new(DEFAULT_WORK_LIMIT)));
        let materialization = match &default_remaining {
            Some(remaining) => materialization.with_operation_work_budget(
                Arc::clone(remaining),
                "XSLT default work limit exceeded",
            ),
            None => materialization,
        };
        // Build the node -> candidate-templates index for two-level dispatch in `find_template`.
        let root = workspace.root_handle();
        let materialize_fragments = self.fragment_trees_required || options.functions.is_some();
        // Heap-allocate the large transform state so it does not inflate the awaiting futures,
        // which are copied when they are boxed.
        let mut tx = Box::new(Transform {
            sheet: self,
            sort_key_limit: usize::MAX,
            sort_reservation_limit: usize::MAX,
            workspace,
            documents,
            secondary_usage: (0, 0),
            secondary_limits: (
                options.max_secondary_documents,
                options.max_secondary_tree_bytes,
            ),
            unavailable_docs: BTreeSet::new(),
            node_index: NodeIndex::default(),
            key_indexes: RefCell::new(BTreeMap::new()),
            resolved_key_names: RefCell::new(BTreeMap::new()),
            external_artifacts: RefCell::new(BTreeMap::new()),
            workspace_docs,
            key_error: RefCell::new(None),
            out: ResultWriter::with_work_limit(
                self.output.as_ref().clone(),
                meter,
                default_remaining.clone(),
            )
            .with_output_chunk_size(options.output_chunk_size),
            work_meter: meter,
            default_remaining,
            materialization,
            materialize_fragments,
            lazy_name_dispatch:
                // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Global initialization dispatch matches templates directly while global_state is Some, and base_ctx is None so secondary folding does not index; this field is overwritten before post-global dispatch can read it.")]
                false,
            native_template_names: NativeTemplateNames::default(),
            unindexed_fragments: BTreeSet::new(),
            rtf_doe_nodes: BTreeSet::new(),
            globals: Vars::new(),
            global_state: None,
            global_binding_ctx: None,
            global_binding_depth: None,
            ctx_position: 1,
            ctx_size: 1,
            current_node: Cell::new(root),
            current_owner: Cell::new(None),
            scope_start: Cell::new(
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Every content frame replaces scope_start with its actual local-scope boundary before binding locals; before a frame exists locals are empty and the initial boundary has no reader.")]
                0,
            ),
            text_only_content: Cell::new(false),
            no_attr_target: Cell::new(false),
            out_ns: OutputNamespaces::default(),
            xpath_cache: RefCell::new(BTreeMap::new()),
            bound_slots: RefCell::new(Vec::new()),
            function_registry: Transform::function_registry(self, options.functions)?,
            base_ctx: None,
            owner_ctx: LockCell::new(BTreeMap::new()),
            avt_cache: RefCell::new(BTreeMap::new()),
            number_picture_cache: RefCell::new(NumberPictureCache::default()),
            number_cache: RefCell::new(NumberCache::default()),
            xml_space_cache: RefCell::new(Vec::new()),
            host_params: Arc::new(options.params.clone()),
            host_functions: options.functions,
            depth: 0,
        });
        tx.bind_globals().await?;
        // Reuse the final namespace/global context for evaluations without locals.
        tx.base_ctx = Some(tx.sheet.xpath_context_budgeted(
            None,
            &tx.globals,
            &Vars::new(),
            &tx.materialization,
        )?);
        // Precompute each template's match set (with globals in scope), then invert into a
        // node -> candidate-templates index (ascending template order).
        let mut node_index = NodeIndex::default();
        let mut shared_matches = None;
        let mut indexed_tail = None;
        let prepared_index = &self.prepared.template_index;
        #[cfg(test)]
        let legacy_matcher = legacy_matcher_policy(self.templates.len(), legacy);
        #[cfg(not(test))]
        // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "legacy_matcher only selects between the shared/lazy template indexing fast path and per-template eval_matcher_budgeted; both construct the identical NodeIndex and transformation results.")]
        let legacy_matcher = false;
        tx.lazy_name_dispatch =
            // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "SharedTemplateIndex::compile populates lazy_names only below eight templates. legacy_matcher can be true only at eight or more templates, independently of the compile-time override. Nonempty lazy_names therefore already implies !legacy_matcher in every configuration.")]
            !legacy_matcher && !prepared_index.lazy_names.is_empty();
        // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        tx.prepare_native_template_names();
        for (i, t) in self.templates.iter().enumerate() {
            tx.charge_work(1)?;
            // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Membership implies nonempty lazy_names, which SharedTemplateIndex::compile produces only below eight templates; that also forces legacy_matcher=false. The preceding assignment therefore makes lazy_name_dispatch true whenever membership is true, in every configuration.")]
            if tx.lazy_name_dispatch && prepared_index.lazy_names.contains(&(i as u32)) {
                continue;
            }
            if !legacy_matcher && prepared_index.first == Some(i) && tx.workspace_docs.is_empty() {
                if shared_template_index::index_identical_name_tail(
                    prepared_index,
                    tx.source(),
                    &self.templates,
                    i,
                    &mut node_index,
                    |units| tx.charge_work(units),
                )? {
                    indexed_tail = Some(i);
                } else {
                    shared_matches = prepared_index
                        .groups
                        .collect(tx.source().root(), &tx.materialization)?;
                }
            }
            if indexed_tail.is_some_and(|first| i >= first) {
                continue;
            }
            // key() patterns are deferred to `Transform::index_key_patterns` (they need the key
            // machinery, which requires the constructed transform).
            if t.uses_key {
                continue;
            }
            let set = if let Some(set) = shared_matches
                .as_mut()
                .and_then(|matches| matches[i].take())
            {
                set
            } else {
                self.eval_matcher_budgeted(
                    crate::dom::NodeRef::from_position(tx.source(), (tx.source()).storage_root()),
                    &t.matcher,
                    Some(crate::dom::NodeRef::new(&self.doc, t.body)),
                    &tx.globals,
                    false,
                    &tx.materialization,
                    tx.work_meter,
                )?
            };
            tx.charge_work(u64::try_from(set.len()).unwrap_or(
                // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Supported pointer widths are at most 64 bits, so converting a real Vec length from usize to u64 cannot fail. This fallback is unreachable.")]
                u64::MAX,
            ))?;
            for node in set {
                node_index
                    .entry(tx.source().node_ordinal(node))
                    .push(i as u32);
            }
            // Index secondary roots separately so absolute patterns dispatch to user templates.
            for &wroot in tx.workspace_docs.values() {
                let set = self.eval_matcher_budgeted(
                    crate::dom::NodeRef::new(tx.source(), wroot),
                    &t.matcher,
                    Some(crate::dom::NodeRef::new(&self.doc, t.body)),
                    &tx.globals,
                    true,
                    &tx.materialization,
                    tx.work_meter,
                )?;
                tx.charge_work(u64::try_from(set.len()).unwrap_or(
                    // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Supported pointer widths are at most 64 bits, so converting a real Vec length from usize to u64 cannot fail. This fallback is unreachable.")]
                    u64::MAX,
                ))?;
                for node in set {
                    node_index
                        .entry(tx.source().node_ordinal(node))
                        .push(i as u32);
                }
            }
        }
        tx.node_index = node_index;
        tx.index_key_patterns().await?;
        Ok(tx)
    }

    #[cfg(test)]
    pub(super) fn eval_pattern(
        &self,
        doc: &(impl Navigator + ?Sized),
        pattern: &str,
        owner: Option<crate::xslt::stylesheet_document::SheetRef<'_>>,
        globals: &Vars,
    ) -> Result<Vec<NodeHandle>> {
        self.eval_pattern_rooted(doc, pattern, owner, globals, None)
    }

    /// As [`Self::eval_pattern`], but with a match pattern compiled with the stylesheet.
    /// Each `transform` then avoids parsing and compiling the alternatives from doc text again.
    /// The non-`key` template match set uses this to build the dispatch index.
    #[cfg(test)]
    pub(super) fn eval_matcher(
        &self,
        doc: &(impl Navigator + ?Sized),
        matcher: &[PatternAlt],
        owner: Option<crate::xslt::stylesheet_document::SheetRef<'_>>,
        globals: &Vars,
    ) -> Result<Vec<NodeHandle>> {
        self.eval_matcher_rooted(doc, matcher, owner, globals, None)
    }

    /// As [`Self::eval_pattern_rooted`], but over a precompiled matcher (see [`Self::eval_matcher`]).
    #[cfg(test)]
    pub(super) fn eval_matcher_rooted(
        &self,
        doc: &(impl Navigator + ?Sized),
        matcher: &[PatternAlt],
        owner: Option<crate::xslt::stylesheet_document::SheetRef<'_>>,
        globals: &Vars,
        root: Option<NodeHandle>,
    ) -> Result<Vec<NodeHandle>> {
        self.eval_matcher_budgeted(
            root.map_or_else(
                || crate::dom::NodeRef::from_position(doc, (doc).storage_root()),
                |root| crate::dom::NodeRef::new(doc, root),
            ),
            matcher,
            owner,
            globals,
            root.is_some(),
            &crate::xpath::MaterializationBudget::default(),
            None,
        )
    }

    /// The nodes under `start` that `matcher` selects. Node visits charge `budget` and, when one is
    /// set, the caller's `work_meter`.
    #[expect(
        clippy::too_many_arguments,
        reason = "the transform's budget and meter travel together with the matcher's scope"
    )]
    pub(super) fn eval_matcher_budgeted(
        &self,
        start: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        matcher: &[PatternAlt],
        owner: Option<crate::xslt::stylesheet_document::SheetRef<'_>>,
        globals: &Vars,
        rooted: bool,
        budget: &crate::xpath::MaterializationBudget,
        work_meter: Option<&(dyn Fn(u64) -> Result<()> + Sync)>,
    ) -> Result<Vec<NodeHandle>> {
        let doc = start.document();
        let mut out = Vec::new();
        let mut ctx: Option<Context> = None;
        for alt in matcher {
            match alt {
                PatternAlt::Root => out.push(start.handle()),
                PatternAlt::ElementName { namespace, local } => {
                    let indexed = doc
                        .interner()
                        .get(local)
                        .and_then(|name| start.indexed_descendant_elements(name, false));
                    let mut visited = 0usize;
                    if let Some(nodes) = indexed {
                        out.extend(
                            nodes
                                .inspect(|_| visited += 1)
                                .filter(|node| node.namespace_uri() == namespace.as_deref())
                                .map(crate::dom::NodeRef::handle),
                        );
                    } else {
                        out.extend(
                            start
                                .descendants()
                                .inspect(|_| visited += 1)
                                .filter(|node| {
                                    // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Descendants contain no attributes or namespace nodes; all remaining non-elements lack an expanded local name and still fail local_name == Some(local).")]
                                    node.kind() == NodeKind::Element
                                        && node.local_name() == Some(local)
                                        && node.namespace_uri() == namespace.as_deref()
                                })
                                .map(crate::dom::NodeRef::handle),
                        );
                    }
                    if let Some(meter) = work_meter {
                        meter(u64::try_from(visited).unwrap_or(
                            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "usize fits u64 on supported 32/64-bit targets, so this failed conversion fallback cannot be evaluated.")]
                            u64::MAX,
                        ))?;
                    }
                    budget.charge_work(visited)?;
                }
                PatternAlt::Path(xp) => {
                    if ctx.is_none() {
                        let mut new_ctx =
                            self.xpath_context_budgeted(owner, globals, &Vars::new(), budget)?;
                        if rooted {
                            new_ctx = new_ctx.with_context_root(start.handle());
                        }
                        ctx = Some(new_ctx);
                    }
                    let ctx = ctx
                        .as_ref()
                        .expect("matcher context initialized before XPath evaluation");
                    out.extend(pattern_nodes(xp.evaluate_with_work_meter(
                        start,
                        ctx,
                        work_meter.map(|meter| meter as &dyn Fn(u64) -> Result<()>),
                    )?)?);
                }
                // key()-headed alternatives are evaluated through the transform's key machinery,
                // never this sheet-level path (their templates are gated out by `uses_key`).
                PatternAlt::Key => {}
            }
        }
        Ok(doc.cursor_in_document_order(out))
    }

    /// As [`Self::eval_pattern`], with absolute steps rooted at `root`.
    #[cfg(test)]
    pub(super) fn eval_pattern_rooted(
        &self,
        doc: &(impl Navigator + ?Sized),
        pattern: &str,
        owner: Option<crate::xslt::stylesheet_document::SheetRef<'_>>,
        globals: &Vars,
        root: Option<NodeHandle>,
    ) -> Result<Vec<NodeHandle>> {
        let start = root.unwrap_or_else(|| doc.root_handle());
        let mut out = Vec::new();
        for part in split_pattern_alternatives(pattern) {
            let part = part.trim();
            let expr = if part == "/" {
                out.push(start);
                continue;
            } else if part.starts_with("id(") {
                part.to_string()
            } else if let Some(rest) = part.strip_prefix('/') {
                if let Some(after) = part.strip_prefix("//") {
                    format!("//{after}")
                } else {
                    format!("/{rest}")
                }
            } else {
                format!("//{part}")
            };
            let xp = XPath::compile(&expr)?;
            let mut ctx = self.xpath_context_with_for(owner, globals, &Vars::new());
            if let Some(root) = root {
                ctx = ctx.with_context_root(root);
            }
            if let Value::Nodes(v) = xp.evaluate_with(crate::dom::NodeRef::new(doc, start), &ctx)? {
                out.extend(v);
            }
        }
        Ok(doc.cursor_in_document_order(out))
    }

    #[cfg(test)]
    pub(super) fn xpath_context(&self, vars: &Vars) -> Context {
        self.xpath_context_for(None, vars)
    }

    /// The (prefix, uri) namespace pairs in scope for an expression.
    /// This uses the stylesheet's in-scope namespaces at `owner`, or the stylesheet-wide set when no owner element exists.
    pub(super) fn context_namespaces(
        &self,
        owner: Option<crate::xslt::stylesheet_document::SheetRef<'_>>,
    ) -> Vec<(String, String)> {
        let mut pairs = Vec::new();
        if let Some(owner) = owner {
            // #[gamma::skip(iter.remove_rev, tag = "equivalent", reason = "namespaces_in_scope already resolves shadowing and yields each prefix once. Consumers collect these pairs by prefix or search that unique prefix; pair order affects neither bindings, output, charges nor the same bounded number of copied strings.")]
            for ns in owner
                .as_element()
                .map_or_else(Vec::new, |element| element.namespaces_in_scope().collect())
                .into_iter()
                .rev()
            {
                if let Some(prefix) = ns.prefix() {
                    pairs.push((prefix.to_string(), ns.uri().to_string()));
                }
            }
        } else {
            pairs.extend_from_slice(&self.namespaces);
        }
        pairs
    }

    #[cfg(test)]
    fn xpath_context_for(
        &self,
        owner: Option<crate::xslt::stylesheet_document::SheetRef<'_>>,
        vars: &Vars,
    ) -> Context {
        let ns = self.context_namespaces(owner);
        let mut ctx = Context::new();
        for (p, u) in &ns {
            ctx = ctx.with_namespace(p, u);
        }
        vars.fold_oldest(ctx, |ctx, n, v| bind_context_variable(ctx, &ns, n, v))
    }

    /// Build an evaluation context with global bindings plus local variables (locals
    /// shadow globals of the same name).
    #[cfg(test)]
    pub(super) fn xpath_context_with(&self, globals: &Vars, locals: &Vars) -> Context {
        self.xpath_context_with_for(None, globals, locals)
    }

    /// The namespace pairs in scope at `owner` together with a context carrying them and the
    /// global bindings. These are all parts of an evaluation context that depend only on `owner`.
    ///
    /// The returned pair lets callers bind local variables without recomputing namespace pairs.
    /// `bind_locals` needs those pairs to expand prefixed variable names.
    pub(super) fn xpath_context_parts(
        &self,
        owner: Option<crate::xslt::stylesheet_document::SheetRef<'_>>,
        globals: &Vars,
        budget: &crate::xpath::MaterializationBudget,
    ) -> Result<(Arc<super::prepared_namespaces::PreparedNamespaces>, Context)> {
        let ns = self.owner_namespaces(owner);
        let ctx = Context::new()
            .with_shared_namespaces(&ns.environment)
            .with_materialization_budget(budget);
        let ctx = bind_budgeted_vars(ctx, globals, budget)?;
        Ok((Arc::clone(ns), ctx))
    }

    fn owner_namespaces(
        &self,
        owner: Option<crate::xslt::stylesheet_document::SheetRef<'_>>,
    ) -> &Arc<super::prepared_namespaces::PreparedNamespaces> {
        match owner {
            Some(node) if node.as_element().is_none() => &self.prepared.empty_namespaces,
            _ => self
                .prepared
                .namespace_plans
                .get(&owner.map(crate::dom::NodeRef::handle))
                .expect("stylesheet element namespace environment was compiled"),
        }
    }

    pub(super) fn global_binding_context(
        &self,
        owner: Option<crate::xslt::stylesheet_document::SheetRef<'_>>,
        ctx: Context,
    ) -> (Arc<super::prepared_namespaces::PreparedNamespaces>, Context) {
        let ns = self.owner_namespaces(owner);
        (Arc::clone(ns), ctx.with_shared_namespaces(&ns.environment))
    }

    /// Bind local variables onto a context that already carries the namespaces and globals.
    pub(super) fn bind_locals(
        ctx: Context,
        ns: &[(String, String)],
        locals: &Vars,
        budget: &crate::xpath::MaterializationBudget,
        usage: Option<&VariableUse>,
    ) -> Result<Context> {
        locals.fold_bindings(Ok(ctx), |ctx, name, binding| {
            #[cfg(all(test, feature = "std"))]
            super::helpers::campaign_probe::record("local-binding-visit", name.len());
            let ctx = ctx?;
            if let Some(usage) = usage
                && !usage.read_all
                && !usage
                    .references
                    .iter()
                    .any(|reference| variable_reference_matches(reference, name, ns))
            {
                return Ok(ctx);
            }
            let value = binding.shared_value(budget)?;
            Ok(ctx.with_shared_variable(name, value))
        })
    }

    pub(super) fn xpath_context_budgeted(
        &self,
        owner: Option<crate::xslt::stylesheet_document::SheetRef<'_>>,
        globals: &Vars,
        locals: &Vars,
        budget: &crate::xpath::MaterializationBudget,
    ) -> Result<Context> {
        let (ns, ctx) = self.xpath_context_parts(owner, globals, budget)?;
        Self::bind_locals(ctx, &ns.pairs, locals, budget, None)
    }

    /// The context [`Self::xpath_context_budgeted`] builds, without its variable bindings, for
    /// an expression that cannot read them. Global charging retains its startup policy.
    pub(super) fn xpath_context_unbound(
        &self,
        owner: Option<crate::xslt::stylesheet_document::SheetRef<'_>>,
        globals: &Vars,
        _locals: &Vars,
        budget: &crate::xpath::MaterializationBudget,
    ) -> Result<Context> {
        let ns = self.owner_namespaces(owner);
        charge_budgeted_vars(globals, budget)?;
        Ok(Context::new()
            .with_shared_namespaces(&ns.environment)
            .with_materialization_budget(budget))
    }

    #[cfg(test)]
    fn xpath_context_with_for(
        &self,
        owner: Option<crate::xslt::stylesheet_document::SheetRef<'_>>,
        globals: &Vars,
        locals: &Vars,
    ) -> Context {
        let ns = self.context_namespaces(owner);
        let mut ctx = Context::new();
        for (p, u) in &ns {
            ctx = ctx.with_namespace(p, u);
        }
        let ctx = globals.fold_oldest(ctx, |ctx, n, v| bind_context_variable(ctx, &ns, n, v));
        locals.fold_oldest(ctx, |ctx, n, v| bind_context_variable(ctx, &ns, n, v))
    }
}

/// The nodes selected by one anchored match-pattern alternative.
/// An alternative such as `a or b` parses as an `XPath` expression, but it yields no node-set, so it
/// is not a pattern (XSLT 1.0 §5.2).
pub(super) fn pattern_nodes(value: Value) -> Result<Vec<NodeHandle>> {
    match value {
        Value::Nodes(nodes) => Ok(nodes),
        _ => Err(Error::well_formedness(Position::START)
            .with_context("an XSLT match pattern must select a node-set")),
    }
}

fn validate_stylesheet_root(root: crate::xslt::stylesheet_document::SheetRef<'_>) -> Result<()> {
    if root.namespace_uri() == Some(XSL_NS)
        && matches!(root.local_name(), Some("stylesheet" | "transform"))
    {
        return Ok(());
    }
    Err(Error::well_formedness(Position::START).with_context("root is not xsl:stylesheet"))
}

/// Expand a `QName` reference (a `name`/`use-attribute-sets` token) to `{uri}local` form with the namespace bindings in scope at `node`.
/// Under XSLT §2.4, the default namespace does not apply to an unprefixed name.
/// An unprefixed name, or a prefix that resolves to no namespace, returns unchanged.
/// Null-namespace names therefore compare by their literal local parts.
/// Definitions and references keyed through this function match by expanded name (§6, §7.1.4).
/// Different prefixes bound to the same namespace can therefore refer to the same template or attribute set.
pub(super) fn expand_ref_name(
    node: crate::xslt::stylesheet_document::SheetRef<'_>,
    name: &str,
) -> String {
    #[cfg(all(test, feature = "std"))]
    super::helpers::campaign_probe::record("expanded-reference-name", name.len());
    match name.split_once(':') {
        Some((prefix, local)) => match node.namespace_for_prefix(Some(prefix)) {
            Some(uri) => format!("{{{uri}}}{local}"),
            None => name.to_string(),
        },
        None => name.to_string(),
    }
}

/// Bind an `XPath` variable.
/// Key a prefixed name by both its literal and `{uri}local` expanded form.
/// A reference through a different prefix bound to the same namespace then resolves.
/// Under §11, a variable name is a `QName` compared by expanded name.
#[cfg(test)]
fn bind_context_variable(
    ctx: Context,
    ns: &[(String, String)],
    name: &str,
    value: &Value,
) -> Context {
    let ctx = ctx.with_variable(name, value.clone());
    if !name.starts_with('{')
        && let Some((prefix, local)) = name.split_once(':')
        && let Some((_, uri)) = ns.iter().find(|(p, _)| p == prefix)
    {
        return ctx.with_variable(format!("{{{uri}}}{local}"), value.clone());
    }
    ctx
}

/// Bind each variable under its stored expanded name.
fn bind_budgeted_vars(
    ctx: Context,
    vars: &Vars,
    budget: &crate::xpath::MaterializationBudget,
) -> Result<Context> {
    vars.fold_bindings(Ok(ctx), |ctx, name, binding| {
        let ctx = ctx?;
        budget.charge_clone(binding.as_value())?;
        let value = binding.charged_shared_value();
        Ok(ctx.with_shared_variable(name, value))
    })
}

fn variable_reference_matches(reference: &str, name: &str, ns: &[(String, String)]) -> bool {
    if reference == name {
        return true;
    }
    let Some((prefix, local)) = reference.split_once(':') else {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The selected expression is the boolean literal false. The replacement is bool::default(), which is false; neither expression performs a call or has a side effect.")]
            false;
    };
    let Some((_, uri)) = ns.iter().find(|(candidate, _)| candidate == prefix) else {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The selected expression is the boolean literal false. The replacement is bool::default(), which is false; neither expression performs a call or has a side effect.")]
            false;
    };
    if let Some(rest) = name.strip_prefix('{')
        && let Some((binding_uri, binding_local)) = rest.split_once('}')
    {
        return binding_uri == uri && binding_local == local;
    }
    false
}

/// Charge what [`bind_budgeted_vars`] charges, in the same order, without binding anything.
fn charge_budgeted_vars(vars: &Vars, budget: &crate::xpath::MaterializationBudget) -> Result<()> {
    vars.fold_oldest(Ok(()), |charged, _name, value| {
        charged?;
        budget.charge_clone(value)?;
        Ok(())
    })
}

/// Detect a circular `use-attribute-sets` reference among the named attribute sets.
///
/// XSLT 1.0 §7.1.4 makes it a static error for an attribute set to use itself directly or
/// indirectly. Without this guard the transform recurses until the stack overflows.
fn attribute_set_cycle(doc: &StylesheetDocument, sets: &BTreeMap<String, Vec<NodeHandle>>) -> bool {
    let mut color: BTreeMap<String, u8> = BTreeMap::new();
    for name in sets.keys() {
        let mut pending = vec![(name.clone(), false)];
        while let Some((name, complete)) = pending.pop() {
            if complete {
                color.insert(
                    name,
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Completed DFS names are stored as color 2, but the only color tests are Some(1) for an active-cycle node, Some(_) for every completed node, and None for unseen. Changing completed 2 to 3 preserves exactly those classifications, traversal operations, map sizes, and returned cycle result.")]

                    // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Completed DFS color 2 becomes 0. Neither color is 1, and both are present Some(_) entries; the algorithm never treats zero as unseen, because unseen is None. All active/complete transitions, lookups, allocations, iteration counts and cycle results therefore remain identical.")]
                    2,
                );
                continue;
            }
            match color.get(&name) {
                Some(1) => return true,
                Some(_) => continue,
                None => {}
            }
            // #[gamma::skip(stmt.delete_call, tag="outofmem", reason="Recorded gamma OOM: without the active mark a cyclic attribute-set graph keeps expanding.")]
            color.insert(name.clone(), 1);
            pending.push((name.clone(), true));
            for &node in sets.get(&name).into_iter().flatten() {
                let node = crate::dom::NodeRef::new(doc, node);
                if let Some(refs) = node.stylesheet_attribute("use-attribute-sets") {
                    pending.extend(
                        refs.split_whitespace()
                            .map(|referenced| (expand_ref_name(node, referenced), false)),
                    );
                }
            }
        }
    }
    false
}

/// Parse one top-level `xsl:key` and make sure that it follows §12.2.
/// It requires a `QName` `name`, a `match` pattern, and a `use` expression.
/// Both the pattern and the expression must have valid syntax.
fn parse_key(
    child: crate::xslt::stylesheet_document::SheetRef<'_>,
    keys: &mut Vec<KeyDecl>,
    expressions: &mut BTreeMap<Box<str>, Result<PreparedXPath>>,
) -> Result<()> {
    let key_err = |msg: &str| Error::well_formedness(Position::START).with_context(msg.to_string());
    let (Some(name), Some(match_pattern), Some(use_expr)) = (
        child.stylesheet_attribute("name"),
        child.stylesheet_attribute("match"),
        child.stylesheet_attribute("use"),
    ) else {
        return Err(key_err("xsl:key requires name, match, and use attributes"));
    };
    if !is_valid_name(name) {
        return Err(key_err("xsl:key name is not a valid QName"));
    }
    XPath::compile(match_pattern).map_err(|_e| key_err("xsl:key match is not a valid pattern"))?;
    if !expressions.contains_key(use_expr) {
        let expression = PreparedXPath::compile(use_expr)
            .map_err(|_e| key_err("xsl:key use is not a valid expression"))?;
        expressions.insert(use_expr.into(), Ok(expression));
    }
    // §12.2: neither the match nor the use expression of xsl:key may contain a variable reference.
    if expr_has_variable_ref(match_pattern) || expr_has_variable_ref(use_expr) {
        return Err(key_err(
            "xsl:key match/use must not contain a variable reference",
        ));
    }
    // §12.4: current() must not be used in a pattern.
    if pattern_has_current(match_pattern) {
        return Err(key_err("xsl:key match must not use current()"));
    }
    keys.push(KeyDecl {
        name: expanded_name(child, name).into(),
        match_pattern: match_pattern.into(),
        use_expr: use_expr.into(),
        use_slot: None,
        node: child.handle(),
    });
    Ok(())
}

/// Parse one top-level `xsl:template`, recording its name (if any) and one `Template` per match
/// pattern alternative.
/// The import precedence of a top-level element from its injected `PREC_ATTR`.
/// The main stylesheet uses the default 1000. Imported stylesheets have strictly lower values.
fn template_precedence(node: crate::xslt::stylesheet_document::SheetRef<'_>) -> i32 {
    internal_attribute(node, PREC_ATTR)
        .and_then(|p| p.parse::<i32>().ok())
        .unwrap_or(1_000)
}

fn parse_template(
    child: crate::xslt::stylesheet_document::SheetRef<'_>,
    templates: &mut Vec<Template>,
    named: &mut BTreeMap<String, NodeHandle>,
) -> Result<()> {
    let doc = child.document();
    if let Some(name) = child.stylesheet_attribute("name") {
        let key = expand_ref_name(child, name);
        let prec = template_precedence(child);
        if let Some(&existing) = named.get(&key) {
            let existing_prec = template_precedence(crate::dom::NodeRef::new(doc, existing));
            // §6: it is an error for a stylesheet to contain more than one template with the same
            // name and the same import precedence. Different precedences are an import override —
            // the highest-precedence definition wins.
            if existing_prec == prec {
                return Err(Error::well_formedness(Position::START)
                    .with_context("duplicate xsl:template name at the same import precedence"));
            }
            if
            // #[gamma::skip(relational.gt_to_ge, tag = "equivalent", reason = "Equal import precedences returned the duplicate-name error immediately above; every reachable comparison has unequal operands.")]
            prec > existing_prec {
                named.insert(key, child.handle());
            }
        } else {
            named.insert(key, child.handle());
        }
    }
    let Some(pat) = child.stylesheet_attribute("match") else {
        return Ok(());
    };
    // §5.5: priority, when present, must be a real number.
    let explicit_priority = match child.stylesheet_attribute("priority") {
        Some(p) => Some(parse_priority(p).ok_or_else(|| {
            Error::well_formedness(Position::START)
                .with_context("xsl:template priority is not a real number")
        })?),
        None => None,
    };
    let alternatives = split_pattern_alternatives(pat);
    // Identical alternatives share the body, mode, and priority, so one template matches them all.
    let mut seen = BTreeSet::new();
    for alt in &alternatives {
        if !seen.insert(alt.as_str()) {
            continue;
        }
        let priority = explicit_priority.unwrap_or_else(|| default_priority(alt));
        let matcher = Box::from([crate::xslt::pattern_alt::compile_alt(child, alt)?]);
        templates.push(Template {
            body: child.handle(),
            uses_key: alt.contains("key("),
            matcher,
            pattern: alt.as_str().into(),
            priority,
            mode: child
                .stylesheet_attribute("mode")
                .map(|m| expanded_name(child, m).into()),
            import_precedence: internal_attribute(child, PREC_ATTR)
                .and_then(|p| p.parse::<i32>().ok())
                .unwrap_or(1_000),
            import_low: internal_attribute(child, PREC_LOW_ATTR)
                .and_then(|p| p.parse::<i32>().ok())
                .unwrap_or(i32::MIN),
        });
    }
    Ok(())
}

/// The names of `xsl:param` declarations directly on a template body (§11.6), computed once at compile time.
/// Applying a parameterized template then avoids walking the body's children again to find which supplied `with-param`s it declares.
fn declared_params(body: crate::xslt::stylesheet_document::SheetRef<'_>) -> Box<[CompactString]> {
    body.child_elements()
        .filter(|&c| {
            c.as_node().namespace_uri() == Some(XSL_NS) && c.as_node().local_name() == Some("param")
        })
        .filter_map(|c| {
            let node = c.as_node();
            node.stylesheet_attribute("name")
                .map(|raw| CompactString::from(expand_ref_name(node, raw)))
        })
        .collect()
}

/// Record one `xsl:decimal-format` declaration.
///
/// Under §12.3, repeated declarations of the same decimal-format name, or the default, with conflicting values are errors.
/// Only an explicit repeated declaration conflicts.
/// The implicit default that the caller puts in the table is not a declaration.
/// The set of declared names therefore stays separate from the table of formats.
fn declare_decimal_format(
    child: crate::xslt::stylesheet_document::SheetRef<'_>,
    declared: &mut BTreeSet<Option<String>>,
    formats: &mut BTreeMap<Option<String>, DecimalFormat>,
) -> Result<()> {
    validate_decimal_format(child)?;
    let name = child
        .stylesheet_attribute("name")
        .map(|name| expanded_name(child, name));
    let df = parse_decimal_format(child);
    if !declared.insert(name.clone()) && formats.get(&name) != Some(&df) {
        return Err(Error::well_formedness(Position::START)
            .with_context("duplicate xsl:decimal-format with conflicting values"));
    }
    formats.insert(name, df);
    Ok(())
}

/// Collect each template body's declared `xsl:param` names (§11.6), for both matched and named
/// templates, so applying a parameterized template never re-walks the body. Bodies are shared
/// between the two tables, hence the keyed-by-body deduplication.
fn collect_template_params(
    doc: &StylesheetDocument,
    templates: &[Template],
    named: &BTreeMap<String, NodeHandle>,
) -> BTreeMap<NodeHandle, Box<[CompactString]>> {
    let mut params: BTreeMap<NodeHandle, Box<[CompactString]>> = BTreeMap::new();
    for &body in templates.iter().map(|t| &t.body).chain(named.values()) {
        params
            .entry(body)
            .or_insert_with(|| declared_params(crate::dom::NodeRef::new(doc, body)));
    }
    params
}

/// Parse an `xsl:template` `priority` value per §5.5: an optionally-signed real number matching the
/// `XPath` `Number` production (no exponent, no `inf`/`NaN`, no thousands separators).
fn parse_priority(s: &str) -> Option<f64> {
    let t = s.trim();
    let body = t
        .strip_prefix('-')
        .or_else(|| t.strip_prefix('+'))
        .unwrap_or(t);
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Only an empty body reaches different control flow. Without the early return, the empty character loop leaves seen_digit=false and the unchanged !seen_digit guard returns None. This adds only fixed flag/empty-iterator checks, with no parsing, allocation, or effects.")]
    body.is_empty() {
        return None;
    }
    let mut seen_dot = false;
    let mut seen_digit =
        // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "This initializes seen_digit=true instead of false. If the character loop sees a digit, both versions finish with true. If it sees a forbidden character or a second dot, both return None inside the unchanged loop. The only nonempty accepted loop body without a digit is a single dot; with an optional leading sign, Rust f64 parsing of dot/plus-dot/minus-dot returns None, matching the original guard. Extra parse work is bounded by two input bytes, with no allocation or errors exposed.")]
        false;
    for c in body.chars() {
        #[cfg(all(test, feature = "std"))]
        crate::xslt::helpers::campaign_probe::record("priority-character", 1);
        match c {
            '0'..='9' => seen_digit = true,
            '.' if !seen_dot => {
                seen_dot = true;
            }
            _ => return None,
        }
    }
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "With the initial empty-body check and unchanged character loop, !seen_digit is true on completion only for a one-dot body (optionally signed in the original string). Bypassing that guard calls f64 parsing on dot, plus-dot or minus-dot, which all return None. Extra work is bounded by two bytes; all digit-containing/invalid-character inputs follow unchanged paths.")]
    !seen_digit {
        return None;
    }
    t.parse::<f64>().ok()
}

/// The forward-compatibility version of the original stylesheet doc, before preprocessing.
/// This is the `version` attribute on an `xsl:stylesheet`/`xsl:transform` root.
/// For a simplified stylesheet, it is `xsl:version` on the literal-result-element root.
/// Returns `None` if the version cannot be determined.
#[cfg(test)]
fn original_version(doc: &(impl Navigator + ?Sized)) -> Option<String> {
    let root = doc
        .root()
        .child_elements()
        .next()
        .map(crate::dom::ElementRef::as_node)?;
    if root.namespace_uri() == Some(XSL_NS)
        && matches!(root.local_name(), Some("stylesheet" | "transform"))
    {
        return root.as_element()?.attribute("version").map(Cow::into_owned);
    }
    // Simplified stylesheet: xsl:version on the literal result element root.
    root.as_element()
        .into_iter()
        .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
        .find(|&a| a.local_name() == Some("version") && a.namespace_uri() == Some(XSL_NS))
        .map(|a| a.string_value().into_owned())
}

/// Run every compile-time static validation pass over the (preprocessed) stylesheet tree.
fn run_static_validation(
    doc: &StylesheetDocument,
    named: &BTreeMap<String, NodeHandle>,
    attribute_sets: &BTreeMap<String, Vec<NodeHandle>>,
    templates: &[Template],
    strict_1_0: bool,
) -> Result<()> {
    validate_prefix_lists(doc)?;
    validate_content_models(doc)?;
    validate_required_attributes(doc)?;
    validate_avt_attributes(doc)?;
    // §2.5: invalid attribute *values* on known elements are tolerated in forward-compatible mode,
    // so the enumerated/name-typed attribute checks only apply in strict 1.0.
    if strict_1_0 {
        validate_enumerated_attributes(doc)?;
    }
    validate_references(doc, named, attribute_sets)?;
    validate_variable_bindings(doc)?;
    if strict_1_0 {
        validate_element_attributes(doc)?;
        validate_qname_names(doc)?;
    }
    validate_sort_order(doc)?;
    // §12.4: current() must not be used in a template match pattern.
    for t in templates {
        if strict_1_0
            && !forward_compatible_at(crate::dom::NodeRef::new(doc, t.body))
            && expr_has_variable_ref(&t.pattern)
        {
            return Err(Error::well_formedness(Position::START)
                .with_context("xsl:template match must not contain a variable reference"));
        }
        if pattern_has_current(&t.pattern) {
            return Err(Error::well_formedness(Position::START)
                .with_context("current() must not be used in a match pattern"));
        }
    }
    // §2.5: placement is only enforced in strict 1.0 mode (forward-compatible mode falls back).
    if strict_1_0 {
        validate_placement(doc)?;
    }
    Ok(())
}

/// Make sure that `xsl:sort` children precede all other content of an `xsl:for-each` (XSLT 1.0 §10).
/// The `xsl:sort` elements must be the first children.
/// A sort after other content is an error that the compiler must report.
fn validate_sort_order(doc: &StylesheetDocument) -> Result<()> {
    for node in doc.root().descendants() {
        if (
            // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Descendants exclude attributes and namespaces; every non-element has no namespace and still fails the XSLT namespace check.")]
            node.kind() != NodeKind::Element || node.namespace_uri() != Some(XSL_NS)
        ) || node.local_name() != Some("for-each")
        {
            continue;
        }
        let mut seen_non_sort = false;
        for child in node.children() {
            if matches!(child.kind(), NodeKind::Text | NodeKind::CData) {
                seen_non_sort |= !child
                    .stylesheet_text()
                    .unwrap_or(
                        // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "StylesheetDocument retains text for every Text and CData leaf; this fallback is unreachable.")]
                        "",
                    )
                    .trim_ascii()
                    .is_empty();
                // #[gamma::skip(loop.delete_continue, tag = "equivalent", reason = "The following child.kind != Element check also continues for every Text/CData node; seen_non_sort was already updated.")]
                continue;
            }
            if child.kind() != NodeKind::Element {
                continue;
            }
            let is_sort =
                child.namespace_uri() == Some(XSL_NS) && child.local_name() == Some("sort");
            if is_sort {
                if seen_non_sort {
                    return Err(Error::well_formedness(Position::START)
                        .with_context("xsl:sort must be the first child of xsl:for-each"));
                }
            } else {
                seen_non_sort = true;
            }
        }
    }
    Ok(())
}

/// Make sure that instructions have their required parents (XSLT 1.0 §2.6.2, §10, §11).
/// `xsl:import` and `xsl:include` are top-level only.
/// `xsl:sort` must be a child of `xsl:for-each` or `xsl:apply-templates`.
/// `xsl:param` must be a child of `xsl:stylesheet`, `xsl:transform`, or `xsl:template`.
/// `xsl:with-param` must be a child of `xsl:apply-templates` or `xsl:call-template`.
/// A misplaced instruction is a static error that the compiler must report.
fn validate_placement(doc: &StylesheetDocument) -> Result<()> {
    for node in doc.root().descendants() {
        if (
            // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Descendants exclude attributes and namespaces; every non-element has no namespace and still fails the XSLT namespace check.")]
            node.kind() != NodeKind::Element || node.namespace_uri() != Some(XSL_NS)
        ) || forward_compatible_at(node)
        {
            continue;
        }
        if node.local_name() == Some("template")
            && node.stylesheet_attribute("mode").is_some()
            && node.stylesheet_attribute("match").is_none()
        {
            return Err(Error::well_formedness(Position::START)
                .with_context("xsl:template mode requires a match attribute"));
        }
        let allowed: &[&str] = match node.local_name() {
            Some("import" | "include") => &["stylesheet", "transform"],
            Some("sort") => &["for-each", "apply-templates"],
            Some("param") => &["stylesheet", "transform", "template"],
            Some("with-param") => &["apply-templates", "call-template"],
            _ => continue,
        };
        let parent_ok = node.parent().is_some_and(|p| {
            p.namespace_uri() == Some(XSL_NS)
                && p.local_name().is_some_and(|l| allowed.contains(&l))
        });
        if !parent_ok {
            let mut msg = String::from("xsl:");
            msg.push_str(node.local_name().unwrap_or(
                // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "Only recognized import/include/sort/param/with-param elements reach this diagnostic, so their local name is present.")]
                "?",
            ));
            msg.push_str(" is not allowed here");
            return Err(Error::well_formedness(Position::START).with_context(msg));
        }
    }
    Ok(())
}

/// Make sure that named references resolve (XSLT 1.0 §6, §7.1.4).
/// Every `xsl:call-template` must name a defined template.
/// Every `use-attribute-sets` or `xsl:use-attribute-sets` token must name a defined `xsl:attribute-set`.
/// An unresolved reference is a static error that the compiler must report.
fn validate_references(
    doc: &StylesheetDocument,
    named: &BTreeMap<String, NodeHandle>,
    attribute_sets: &BTreeMap<String, Vec<NodeHandle>>,
) -> Result<()> {
    for node in doc.root().descendants() {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Non-element descendants have no XSLT namespace or attributes, so every reference check remains inactive.")]
        node.kind() != NodeKind::Element {
            // #[gamma::skip(loop.delete_continue, tag = "equivalent", reason = "Non-element descendants have no XSLT namespace or attributes, so every reference check remains inactive.")]
            continue;
        }
        let on_xsl = node.namespace_uri() == Some(XSL_NS);
        if on_xsl
            && node.local_name() == Some("call-template")
            && let Some(name) = node.stylesheet_attribute("name")
            && !named.contains_key(&expand_ref_name(node, name))
        {
            let mut msg = String::from("xsl:call-template names an undefined template '");
            msg.push_str(name);
            msg.push('\'');
            return Err(Error::well_formedness(Position::START).with_context(msg));
        }
        // use-attribute-sets: unprefixed on xsl:element/xsl:copy/xsl:attribute-set, xsl:-prefixed on
        // a literal result element.
        let sets = if on_xsl {
            matches!(
                node.local_name(),
                Some("element" | "copy" | "attribute-set")
            )
            .then(|| node.stylesheet_attribute("use-attribute-sets"))
            .flatten()
        } else {
            node.as_element()
                .into_iter()
                .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
                .find(|&a| {
                    a.namespace_uri() == Some(XSL_NS)
                        && a.local_name() == Some("use-attribute-sets")
                })
                .and_then(crate::dom::NodeRef::stylesheet_text)
        };
        if let Some(sets) = sets {
            for tok in sets.split_whitespace() {
                if !attribute_sets.contains_key(&expand_ref_name(node, tok)) {
                    let mut msg =
                        String::from("use-attribute-sets names an undefined attribute-set '");
                    msg.push_str(tok);
                    msg.push('\'');
                    return Err(Error::well_formedness(Position::START).with_context(msg));
                }
            }
        }
    }
    Ok(())
}

/// Make sure that literal enumerated and name-typed instruction attributes are valid (XSLT 1.0 §10, §7.7, §7.6.3, §5.7).
/// Attributes that accept AVTs (`order`/`case-order`/`data-type`/`letter-value`/`name`) undergo this test only for literal values, with no `{`.
/// Computed values wait until runtime. `xsl:number`'s `level` and the `mode` `QName` are never AVTs.
/// An out-of-range value is a static error that the compiler must report.
///
/// Reject an invalid `QName` in a name-typed attribute that is not an attribute-value template.
/// Under XSLT 1.0 §6/§11, `xsl:variable`/`param`/`with-param`/`call-template` names and an `xsl:template` name are `QName`s, never AVTs.
/// A literal value that is not a valid `QName` is an error that the compiler must report.
fn validate_qname_names(doc: &StylesheetDocument) -> Result<()> {
    for node in doc.root().descendants() {
        if forward_compatible_at(node) {
            continue;
        }
        if
        // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Non-element descendants have no namespace and still fail the XSLT namespace check.")]
        node.kind() != NodeKind::Element || node.namespace_uri() != Some(XSL_NS) {
            continue;
        }
        let checks_name = matches!(
            node.local_name(),
            Some(
                "variable"
                    | "param"
                    | "with-param"
                    | "call-template"
                    | "template"
                    | "decimal-format"
            )
        );
        if checks_name
            && let Some(v) = node.stylesheet_attribute("name")
            && !is_valid_qname(v)
        {
            let mut msg = String::from("xsl:");
            msg.push_str(node.local_name().unwrap_or(
                // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "checks_name is true only for recognized named XSLT elements, whose local name is present.")]
                "?",
            ));
            msg.push_str(" name is not a valid QName");
            return Err(Error::well_formedness(Position::START).with_context(msg));
        }
        // §2.4: a prefixed name QName must use a declared namespace prefix (`xml` is always bound).
        if checks_name
            && let Some(v) = node.stylesheet_attribute("name")
            && let Some((prefix, _)) = v.split_once(':')
            && prefix !=
                // #[gamma::skip(literal.str_to_empty, tag = "equivalent", reason = "it performs the normal namespace lookup instead of skipping it. XML is always bound to XML_NS_URI by namespace_for_prefix, so the final is_none check is false. Other prefixes retain their original validation; added work is one fixed three-byte prefix lookup.")]
                "xml"
            && node.namespace_for_prefix(Some(prefix)).is_none()
        {
            let mut msg = String::from("xsl:");
            msg.push_str(node.local_name().unwrap_or(
                // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "checks_name is true only for recognized named XSLT elements, whose local name is present.")]
                "?",
            ));
            msg.push_str(" name uses an undeclared namespace prefix");
            return Err(Error::well_formedness(Position::START).with_context(msg));
        }
    }
    Ok(())
}

/// The null-namespace attributes permitted on each XSLT instruction/declaration element (XSLT 1.0).
/// `None` skips the element, for example `xsl:stylesheet`, whose attribute set is open-ended with injected precedence markers.
/// Literal result elements are non-XSLT and never reach here.
fn allowed_xsl_attributes(local: &str) -> Option<&'static [&'static str]> {
    Some(match local {
        "template" => &["match", "name", "priority", "mode"],
        "apply-templates" => &["select", "mode"],
        "call-template" | "processing-instruction" => &["name"],
        "element" => &["name", "namespace", "use-attribute-sets"],
        "attribute" => &["name", "namespace"],
        "attribute-set" => &["name", "use-attribute-sets"],
        "value-of" => &["select", "disable-output-escaping"],
        "for-each" | "copy-of" => &["select"],
        "if" | "when" => &["test"],
        "copy" => &["use-attribute-sets"],
        "number" => &[
            "level",
            "count",
            "from",
            "value",
            "format",
            "lang",
            "letter-value",
            "grouping-separator",
            "grouping-size",
        ],
        "sort" => &["select", "lang", "data-type", "order", "case-order"],
        "variable" | "param" | "with-param" => &["name", "select"],
        "text" => &["disable-output-escaping"],
        "comment" | "otherwise" | "choose" | "fallback" | "apply-imports" => &[],
        "message" => &["terminate"],
        "key" => &["name", "match", "use"],
        "decimal-format" => &[
            "name",
            "decimal-separator",
            "grouping-separator",
            "infinity",
            "minus-sign",
            "NaN",
            "percent",
            "per-mille",
            "zero-digit",
            "digit",
            "pattern-separator",
        ],
        "namespace-alias" => &["stylesheet-prefix", "result-prefix"],
        "include" | "import" => &["href"],
        "strip-space" | "preserve-space" => &["elements"],
        "output" => &[
            "method",
            "version",
            "encoding",
            "omit-xml-declaration",
            "standalone",
            "doctype-public",
            "doctype-system",
            "cdata-section-elements",
            "indent",
            "media-type",
        ],
        _ => return None,
    })
}

/// Reject an unexpected null-namespace attribute on an XSLT instruction/declaration element (XSLT 1.0
/// §2.2). Attributes in foreign namespaces are always allowed.
/// The engine's injected precedence markers use the private `INTERNAL_NS` namespace, so they need no special handling here.
/// Only enforced in strict 1.0 (forward-compatible mode tolerates extras).
fn validate_element_attributes(doc: &StylesheetDocument) -> Result<()> {
    for node in doc.root().descendants() {
        if (
            // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Non-element descendants have no namespace and still fail the XSLT namespace check.")]
            node.kind() != NodeKind::Element || node.namespace_uri() != Some(XSL_NS)
        ) || forward_compatible_at(node)
        {
            continue;
        }
        let Some(allowed) = node.local_name().and_then(allowed_xsl_attributes) else {
            continue;
        };
        for en in node
            .as_element()
            .into_iter()
            .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
            .filter_map(crate::dom::NodeRef::raw_expanded_name)
        {
            if en.namespace.is_some() {
                continue; // foreign-namespaced attributes are permitted
            }
            let local = doc.interner().resolve(en.local);
            if !allowed.contains(&local) {
                let mut msg = String::from("unexpected attribute '");
                msg.push_str(local);
                msg.push_str("' on xsl:");
                msg.push_str(node.local_name().unwrap_or(
                    // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "The allowed-attributes table was selected by a present, recognized local name before this diagnostic.")]
                    "?",
                ));
                return Err(Error::well_formedness(Position::START).with_context(msg));
            }
        }
    }
    Ok(())
}

/// Make sure that variable and parameter bindings follow duplicate-name rules (XSLT 1.0 §11.1).
/// Two sibling binding elements (`xsl:variable`/`xsl:param`) with the same name have overlapping scope.
/// This is an error that the compiler must report, except for top-level globals.
/// Top-level globals can repeat a name only at different import precedences. Higher precedence overrides lower precedence.
/// `xsl:with-param` uses a separate per-invocation mechanism and does not undergo this test.
fn validate_variable_bindings(doc: &StylesheetDocument) -> Result<()> {
    let root = doc.root();
    let doc_elem = doc
        .root()
        .child_elements()
        .next()
        .map(crate::dom::ElementRef::as_node);
    for node in root.descendants_and_self() {
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "A non-element has no child elements, so falling through performs an empty binding-validation loop.")]
        if node.kind() != NodeKind::Element {
            // #[gamma::skip(loop.delete_continue, tag = "equivalent", reason = "A non-element has no child elements, so the remaining binding-validation loop is empty.")]
            continue;
        }
        let is_stylesheet = Some(node) == doc_elem;
        let mut seen: Vec<(String, Option<String>)> = Vec::new();
        for child in node.child_elements() {
            if child.as_node().namespace_uri() != Some(XSL_NS)
                || !matches!(child.as_node().local_name(), Some("variable" | "param"))
            {
                continue;
            }
            let Some(name) = child.as_node().stylesheet_attribute("name") else {
                continue;
            };
            // Globals may repeat a name at different import precedences (import override).
            let prec = if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Only top-level declarations receive injected precedence metadata; local variable/param children have no such metadata, so probing it returns the same None as the local arm.")]
            is_stylesheet {
                internal_attribute(child.as_node(), PREC_ATTR).map(ToString::to_string)
            } else {
                None
            };
            let expanded = expand_ref_name(child.as_node(), name);
            if seen.iter().any(|(n, p)| n == &expanded && *p == prec) {
                return Err(Error::well_formedness(Position::START)
                    .with_context("duplicate variable/param binding in the same scope"));
            }
            seen.push((expanded, prec));
        }
    }
    Ok(())
}

pub(super) fn is_valid_encoding_name(s: &str) -> bool {
    let mut bytes = s.bytes();
    let Some(first) = bytes.next() else {
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is literally false.")]
        return false;
    };
    first.is_ascii_alphabetic()
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub(super) fn is_valid_pubid(s: &str) -> bool {
    s.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b' ' | b'\r'
                    | b'\n'
                    | b'-'
                    | b'\''
                    | b'('
                    | b')'
                    | b'+'
                    | b','
                    | b'.'
                    | b'/'
                    | b':'
                    | b'='
                    | b'?'
                    | b';'
                    | b'!'
                    | b'*'
                    | b'#'
                    | b'@'
                    | b'$'
                    | b'_'
                    | b'%'
            )
    })
}

pub(super) fn is_valid_system_id(s: &str) -> bool {
    !s.chars().any(char::is_control) && !s.contains('>') && (!s.contains('"') || !s.contains('\''))
}

fn is_valid_mime_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

pub(super) fn is_valid_media_type(s: &str) -> bool {
    let (main, params) = match s.split_once(';') {
        Some((head, tail)) => (head.trim(), Some(tail)),
        None => (s.trim(), None),
    };
    let Some((ty, sub)) = main.split_once('/') else {
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is literally false.")]
        return false;
    };
    if !is_valid_mime_token(ty) || !is_valid_mime_token(sub) {
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is literally false.")]
        return false;
    }
    params.is_none_or(|tail| {
        tail.split(';').all(|param| {
            let param = param.trim();
            let Some((name, value)) = param.split_once('=') else {
                return false;
            };
            is_valid_mime_token(name.trim()) && is_valid_mime_token(value.trim())
        })
    })
}

/// Validate `<xsl:output>` serialization header fields that are interpolated into XML/DOCTYPE
/// declarations or HTTP/HTML `Content-Type` headers. Runs unconditionally, including under
/// forward-compatible mode (`version != "1.0"`), so untrusted stylesheets cannot inject raw
/// prolog or DOCTYPE markup.
fn validate_output_header_attributes(
    node: crate::xslt::stylesheet_document::SheetRef<'_>,
) -> Result<()> {
    let bad = |m: &'static str| Err(Error::well_formedness(Position::START).with_context(m));
    if let Some(v) = node.stylesheet_attribute("encoding")
        && !is_valid_encoding_name(v)
    {
        return bad("xsl:output encoding must be a valid XML EncName");
    }
    if let Some(v) = node.stylesheet_attribute("doctype-public")
        && !is_valid_pubid(v)
    {
        return bad("xsl:output doctype-public must contain only XML PubidChar characters");
    }
    if let Some(v) = node.stylesheet_attribute("doctype-system")
        && !is_valid_system_id(v)
    {
        return bad(
            "xsl:output doctype-system must not contain control characters, '>', or both quote types",
        );
    }
    if let Some(v) = node.stylesheet_attribute("media-type")
        && !is_valid_media_type(v)
    {
        return bad("xsl:output media-type must be a valid MIME type/subtype");
    }
    Ok(())
}

/// Make sure that `xsl:output` attribute values follow XSLT 1.0 §16.
/// `cdata-section-elements` is a list of
/// `QNames`, `standalone`/`indent` are yes/no, and `method` is `xml`/`html`/`text` or a prefixed
/// `QName`.
fn validate_output_attributes(node: crate::xslt::stylesheet_document::SheetRef<'_>) -> Result<()> {
    let bad = |m: &'static str| Err(Error::well_formedness(Position::START).with_context(m));
    if let Some(v) = node.stylesheet_attribute("cdata-section-elements") {
        for tok in v.split_whitespace() {
            if !is_valid_qname(tok) {
                return bad("cdata-section-elements must be a list of QNames");
            }
        }
    }
    for a in
        // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Both attributes have the same yes/no validation and identical diagnostic; their validation has no callbacks or resource charges.")]
        ["standalone", "indent"]
    {
        if let Some(v) = node.stylesheet_attribute(a)
            && v != "yes"
            && v != "no"
        {
            return bad("xsl:output standalone/indent must be 'yes' or 'no'");
        }
    }
    if let Some(v) = node.stylesheet_attribute("method")
        && v != "xml"
        && v != "html"
        && v != "text"
        && !v.contains(':')
    {
        return bad("xsl:output method must be xml/html/text or a prefixed QName");
    }
    validate_output_header_attributes(node)
}

/// Make sure that `xsl:sort` and `xsl:number` enumerated and literal attributes follow §10 and §7.7.
fn validate_sort_number_attrs(node: crate::xslt::stylesheet_document::SheetRef<'_>) -> Result<()> {
    let bad = |m: &'static str| Err(Error::well_formedness(Position::START).with_context(m));
    let literal = |v: &str| -> bool { !v.contains('{') };
    let local = node.local_name();
    if local == Some("sort") {
        let data_type = node.stylesheet_attribute("data-type").unwrap_or(
            // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "The default is only compared with number; all replacement strings follow the same text-language validation path.")]
            "text",
        );
        if literal(data_type)
            && data_type != "number"
            && let Some(language) = node.stylesheet_attribute("lang").filter(|v| literal(v))
            && !crate::chars::is_language(language)
        {
            return bad("xsl:sort lang must be a language tag");
        }
        if let Some(v) = node.stylesheet_attribute("order").filter(|v| literal(v))
            && v != "ascending"
            && v != "descending"
        {
            return bad("xsl:sort order must be 'ascending' or 'descending'");
        }
        if let Some(v) = node
            .stylesheet_attribute("case-order")
            .filter(|v| literal(v))
            && v != "upper-first"
            && v != "lower-first"
        {
            return bad("xsl:sort case-order must be 'upper-first' or 'lower-first'");
        }
        if let Some(v) = node
            .stylesheet_attribute("data-type")
            .filter(|v| literal(v))
            && v != "text"
            && v != "number"
            && !v.contains(':')
        {
            return bad("xsl:sort data-type must be 'text', 'number', or a prefixed name");
        }
        return Ok(());
    }
    // Callers only invoke this helper for xsl:sort/xsl:number; after the sort case above, the
    // remaining path is xsl:number.
    if let Some(v) = node.stylesheet_attribute("level")
        && v != "single"
        && v != "multiple"
        && v != "any"
    {
        return bad("xsl:number level must be 'single', 'multiple', or 'any'");
    }
    if let Some(v) = node
        .stylesheet_attribute("letter-value")
        .filter(|v| literal(v))
        && v != "alphabetic"
        && v != "traditional"
    {
        return bad("xsl:number letter-value must be 'alphabetic' or 'traditional'");
    }
    // §7.7: grouping-separator is a single character (an AVT, so only a literal value is
    // checked statically; a computed `{...}` value is a runtime concern).
    if let Some(v) = node
        .stylesheet_attribute("grouping-separator")
        .filter(|v| literal(v))
        && v.chars().count() != 1
    {
        return bad("xsl:number grouping-separator must be a single character");
    }
    // §7.7: the count/from patterns must be non-empty, syntactically-valid patterns.
    // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Both pattern attributes have identical validation and the same error; swapping their order preserves the result.")]
    for attr in ["count", "from"] {
        if let Some(v) = node.stylesheet_attribute(attr)
            && (v.trim().is_empty()
                || split_pattern_alternatives(v)
                    .iter()
                    .any(|p| XPath::compile(p.trim()).is_err()))
        {
            return bad("xsl:number count/from is not a valid pattern");
        }
    }
    Ok(())
}

fn validate_enumerated_attributes(doc: &StylesheetDocument) -> Result<()> {
    let bad = |m: &'static str| Err(Error::well_formedness(Position::START).with_context(m));
    let literal = |v: &str| -> bool { !v.contains('{') };
    for node in doc.root().descendants() {
        if
        // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Descendant traversal excludes attributes and namespace nodes; only an element can have the XSLT namespace.")]
        node.kind() != NodeKind::Element || node.namespace_uri() != Some(XSL_NS) {
            continue;
        }
        // #[gamma::skip(cond.always_true, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        if node.local_name() == Some("output") {
            validate_output_header_attributes(node)?;
        }
        if forward_compatible_at(node) {
            continue;
        }
        match node.local_name() {
            Some("sort" | "number") => validate_sort_number_attrs(node)?,
            Some("processing-instruction") => {
                if let Some(v) = node.stylesheet_attribute("name").filter(|v| literal(v))
                    && (v.eq_ignore_ascii_case("xml") || !is_valid_qname(v) || v.contains(':'))
                {
                    return bad("xsl:processing-instruction name must be a non-'xml' NCName");
                }
            }
            Some("template" | "apply-templates") => {
                if let Some(v) = node.stylesheet_attribute("mode")
                    && !is_valid_qname(v)
                {
                    return bad("mode must be a QName");
                }
                // §5.3: xsl:template must have a match or a name attribute.
                if node.local_name() == Some("template")
                    && node.stylesheet_attribute("match").is_none()
                    && node.stylesheet_attribute("name").is_none()
                {
                    return bad("xsl:template requires a match or name attribute");
                }
            }
            Some("value-of" | "text") => {
                if let Some(v) = node.stylesheet_attribute("disable-output-escaping")
                    && v != "yes"
                    && v != "no"
                {
                    return bad("disable-output-escaping must be 'yes' or 'no'");
                }
            }
            Some("message") => {
                if let Some(v) = node.stylesheet_attribute("terminate")
                    && v != "yes"
                    && v != "no"
                {
                    return bad("xsl:message terminate must be 'yes' or 'no'");
                }
            }
            Some("output") => validate_output_attributes(node)?,
            // §11.2: a binding must not have both a select attribute and non-empty content.
            Some("variable" | "param" | "with-param")
                if node.stylesheet_attribute("select").is_some()
                    && node.children().any(|c| match c.kind() {
                        NodeKind::Element | NodeKind::CData => true,
                        NodeKind::Text => {
                            !c.stylesheet_text()
                                .unwrap_or(
                                    // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Stylesheet text leaves always have retained text, so this fallback cannot be used.")]
                                    "",
                                )
                                .trim_ascii()
                                .is_empty()
                        }
                        _ => false,
                    }) =>
            {
                return bad("a variable/param binding must not have both select and content");
            }
            _ => {}
        }
        // §9.2: an xsl:choose must contain at least one xsl:when.
        if node.local_name() == Some("choose")
            && !node.child_elements().any(|c| {
                c.as_node().namespace_uri() == Some(XSL_NS)
                    && c.as_node().local_name() == Some("when")
            })
        {
            return Err(Error::well_formedness(Position::START)
                .with_context("xsl:choose requires at least one xsl:when"));
        }
    }
    Ok(())
}

/// Make sure that attribute-value-template braces follow §7.6.2 across the stylesheet.
/// AVTs occur on every non-`xsl:` attribute of literal result elements and on these XSLT instruction attributes:
/// - `xsl:element`/`xsl:attribute` name/namespace.
/// - `xsl:sort` lang/data-type/order/case-order.
/// - `xsl:number` format/lang/letter-value/grouping-separator/grouping-size.
/// - `xsl:processing-instruction` name.
///
/// Expression attributes (`select`/`test`/`match`) are not AVTs.
fn validate_avt_attributes(doc: &StylesheetDocument) -> Result<()> {
    for node in doc.root().descendants() {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "A non-element SheetRef returns None from as_element, so after removing this early kind guard the following attribute iterator is empty and no AVT validator runs. Element behavior is unchanged; added work is a fixed Option/empty-iterator check with no allocation, errors, or metered charges.")]
        node.kind() != NodeKind::Element {
            // #[gamma::skip(loop.delete_continue, tag = "equivalent", reason = "Deleting continue on a non-element reaches as_element().into_iter(), which is empty for that node. There are no attributes, validations, allocations or charges before the outer loop resumes, so only a fixed empty-iterator check is added.")]
            continue;
        }
        for a in node
            .as_element()
            .into_iter()
            .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
        {
            if is_avt_attribute(node, a) {
                validate_avt(a.stylesheet_text().unwrap_or(
                    // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "The selected fallback belongs to stylesheet_text() on a real retained attribute obtained from ElementRef::attributes. StylesheetDocument stores and exposes a value for every attribute; None cannot occur at this call, including an empty attribute whose value is Some(\"\"). Thus replacing the unreachable fallback with xyzzy has no effect.")]
                    "",
                ))?;
            }
        }
    }
    Ok(())
}

pub(super) fn is_avt_attribute(
    node: crate::xslt::stylesheet_document::SheetRef<'_>,
    attr: crate::xslt::stylesheet_document::SheetRef<'_>,
) -> bool {
    if node.namespace_uri() != Some(XSL_NS) {
        return !matches!(attr.namespace_uri(), Some(XSL_NS | INTERNAL_NS));
    }
    if attr.namespace_uri().is_some() {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The selected expression is the boolean literal false. The replacement is bool::default(), which is false; neither expression performs a call or has a side effect.")]
            false;
    }
    matches!(
        (node.local_name(), attr.local_name()),
        (Some("element" | "attribute"), Some("name" | "namespace"))
            | (
                Some("sort"),
                Some("lang" | "data-type" | "order" | "case-order")
            )
            | (
                Some("number"),
                Some("format" | "lang" | "letter-value" | "grouping-separator" | "grouping-size")
            )
            | (Some("processing-instruction"), Some("name"))
    )
}

/// Make sure that attribute-value-template braces follow XSLT 1.0 §7.6.2.
/// Outside an expression, a literal brace must appear twice (`{{`/`}}`).
/// A single `{` opens an expression that must close with a single `}`. Parsing honors quotes inside the expression.
/// An unclosed `{` or an undoubled `}` is a static error that the compiler must report.
fn validate_avt(value: &str) -> Result<()> {
    let err = |m: &'static str| Err(Error::well_formedness(Position::START).with_context(m));
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
            }
            '{' => {
                let mut quote: Option<char> = None;
                let mut closed = false;
                for ec in chars.by_ref() {
                    if let Some(q) = quote {
                        if ec == q {
                            quote = None;
                        }
                    } else if ec == '}' {
                        closed = true;
                        break;
                    } else if ec == '\'' || ec == '"' {
                        quote = Some(ec);
                    }
                }
                if !closed {
                    return err("unterminated '{' in attribute value template");
                }
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
            }
            '}' => return err("unbalanced '}' in attribute value template"),
            _ => {}
        }
    }
    Ok(())
}

/// Make sure that XSLT instructions carry their required attributes (XSLT 1.0, per element).
/// A missing required attribute is a static error that the compiler must report (§17).
/// This pass handles only unambiguous required attributes.
/// Other passes handle alternative requirements, such as `xsl:template` needing `match` or `name`.
/// Dedicated parsers handle `xsl:key`, `xsl:attribute-set`, and `xsl:namespace-alias`.
fn validate_required_attributes(doc: &StylesheetDocument) -> Result<()> {
    for node in doc.root().descendants() {
        if
        // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Non-element descendants have no namespace and still fail the XSLT namespace check.")]
        node.kind() != NodeKind::Element || node.namespace_uri() != Some(XSL_NS) {
            continue;
        }
        let required: &[&str] = match node.local_name() {
            Some(
                "call-template"
                | "element"
                | "attribute"
                | "variable"
                | "param"
                | "with-param"
                | "processing-instruction",
            ) => &["name"],
            Some("value-of" | "for-each" | "copy-of") => &["select"],
            Some("if" | "when") => &["test"],
            Some("include" | "import") => &["href"],
            _ => continue,
        };
        for name in required {
            if node.stylesheet_attribute(name).is_none() {
                let mut msg = String::from("xsl:");
                msg.push_str(node.local_name().unwrap_or(
                    // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "The required-attributes table was selected by a present, recognized local name before this diagnostic.")]
                    "?",
                ));
                msg.push_str(" requires a ");
                msg.push_str(name);
                msg.push_str(" attribute");
                return Err(Error::well_formedness(Position::START).with_context(msg));
            }
        }
    }
    Ok(())
}

/// Make sure that XSLT instructions follow their element-only child models (XSLT 1.0 §5.4/§7.5/§7.6/§9.2/§7.1.3).
/// `xsl:apply-templates` admits only `xsl:sort` and `xsl:with-param`.
/// `xsl:call-template` admits only `xsl:with-param`.
/// `xsl:choose` admits only `xsl:when` and `xsl:otherwise`.
/// `xsl:attribute-set` admits only `xsl:attribute`.
/// `xsl:text` admits no child elements.
///
/// A disallowed child or non-whitespace character data in an element-only model is a static error that the compiler must report.
fn validate_content_models(doc: &StylesheetDocument) -> Result<()> {
    for node in doc.root().descendants() {
        if
        // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Descendant traversal excludes attributes and namespace nodes; only an element can have the XSLT namespace.")]
        node.kind() != NodeKind::Element || node.namespace_uri() != Some(XSL_NS) {
            continue;
        }
        if matches!(
            node.local_name(),
            Some("stylesheet" | "transform" | "template")
        ) {
            let top_level = node.local_name() != Some("template");
            let mut seen_body = false;
            for child in node.children() {
                match child.kind() {
                    NodeKind::Text | NodeKind::CData
                        if !child
                            .stylesheet_text()
                            .unwrap_or(
                                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Text and CDATA leaves always have retained text, so this fallback cannot be used.")]
                                "",
                            )
                            .trim_ascii()
                            .is_empty() =>
                    {
                        if top_level {
                            return Err(Error::well_formedness(Position::START)
                                .with_context("character data not allowed in xsl:stylesheet"));
                        }
                        seen_body = true;
                    }
                    NodeKind::Element if !top_level => {
                        if child.namespace_uri() == Some(XSL_NS)
                            && child.local_name() == Some("param")
                        {
                            if seen_body {
                                return Err(Error::well_formedness(Position::START)
                                    .with_context("xsl:param must precede template body content"));
                            }
                        } else {
                            seen_body = true;
                        }
                    }
                    _ => {}
                }
            }
        }
        let allowed: &[&str] = match node.local_name() {
            Some("apply-templates") => &["sort", "with-param"],
            Some("call-template") => &["with-param"],
            Some("choose") => &["when", "otherwise"],
            Some("attribute-set") => &["attribute"],
            Some("text" | "sort" | "apply-imports" | "value-of" | "copy-of" | "number") => &[],
            _ => continue,
        };
        for child in node.children() {
            match child.kind() {
                NodeKind::Element => {
                    let ok = child.namespace_uri() == Some(XSL_NS)
                        && child.local_name().is_some_and(|l| allowed.contains(&l));
                    if !ok {
                        return Err(
                            Error::well_formedness(Position::START).with_context(format!(
                                "disallowed child of xsl:{}",
                                node.local_name().unwrap_or("?")
                            )),
                        );
                    }
                }
                NodeKind::Text | NodeKind::CData
                    if node.local_name() != Some("text")
                        && !child
                            .stylesheet_text()
                            .unwrap_or(
                                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Text and CDATA leaves always have retained text, so this fallback cannot be used.")]
                                "",
                            )
                            .trim_ascii()
                            .is_empty() =>
                {
                    // xsl:text legitimately holds character data; the element-only models do not.
                    return Err(
                        Error::well_formedness(Position::START).with_context(format!(
                            "character data not allowed in xsl:{}",
                            node.local_name().unwrap_or("?")
                        )),
                    );
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// A literal result element's `xsl:version` overrides the containing stylesheet's version.
pub(super) fn forward_compatible_at(node: crate::xslt::stylesheet_document::SheetRef<'_>) -> bool {
    if !node.document().has_forward_versions() {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The selected expression is the boolean literal false. The replacement is bool::default(), which is false; neither expression performs a call or has a side effect.")]
            false;
    }
    let mut current = Some(node);
    while let Some(n) = current {
        #[cfg(all(test, feature = "std"))]
        super::helpers::campaign_probe::record("forward-version-visit", n.position());
        let version = if n.namespace_uri() == Some(XSL_NS) {
            matches!(n.local_name(), Some("stylesheet" | "transform"))
                .then(|| n.stylesheet_attribute("version"))
                .flatten()
        } else {
            n.as_element()
                .into_iter()
                .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
                .find(|&a| a.namespace_uri() == Some(XSL_NS) && a.local_name() == Some("version"))
                .and_then(crate::dom::NodeRef::stylesheet_text)
        };
        if let Some(version) = version {
            return version != "1.0";
        }
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The version lookup must advance through ancestors.")]
        current = n.parent();
    }
    false
}

/// Make sure that prefix-list attributes follow strict XSLT 1.0 (§14.1 / §7.1.1). Undeclared prefixes
/// are errors unless forward-compatible processing is in effect at the element.
fn validate_prefix_lists(doc: &StylesheetDocument) -> Result<()> {
    for node in doc.root().descendants() {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Non-element descendants have no attributes, so the directive iterator is empty.")]
        node.kind() != NodeKind::Element {
            // #[gamma::skip(loop.delete_continue, tag = "equivalent", reason = "Non-element descendants have no attributes, so the directive iterator is empty.")]
            continue;
        }
        let on_xsl = node.namespace_uri() == Some(XSL_NS);
        for (a, en) in node
            .as_element()
            .into_iter()
            .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
            .filter_map(|a| a.raw_expanded_name().map(|en| (a, en)))
        {
            let attr_ns = en.namespace.map(|x| doc.interner().resolve(x));
            let is_directive = if on_xsl {
                attr_ns.is_none()
            } else {
                attr_ns == Some(XSL_NS)
            };
            if !is_directive {
                continue;
            }
            let local = doc.interner().resolve(en.local);
            if local != "extension-element-prefixes" && local != "exclude-result-prefixes" {
                continue;
            }
            if forward_compatible_at(node) {
                // #[gamma::skip(loop.continue_to_break, tag = "equivalent", reason = "This continue is inside the attribute loop after forward_compatible_at(node) returned true. That result depends only on the immutable node/ancestors and is identical for every other attribute. Every remaining attribute is either ignored by the directive/name filters or reaches this same true check and continues without validation/effects. Breaking therefore skips only read-only tests of attributes that cannot cause any effect; it adds no work, allocation or changed diagnostic.")]
                continue;
            }
            for tok in a
                .stylesheet_text()
                .unwrap_or(
                    // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Every attribute node has its retained value in StylesheetDocument; the fallback cannot be reached.")]
                    "",
                )
                .split_whitespace()
            {
                let prefix = (tok != "#default").then_some(tok);
                if node.namespace_for_prefix(prefix).is_none_or(str::is_empty) {
                    return Err(Error::well_formedness(Position::START)
                        .with_context(format!("undeclared namespace prefix '{tok}' in {local}")));
                }
            }
        }
    }
    Ok(())
}

/// Parse one top-level `xsl:namespace-alias` (XSLT 1.0 §7.1.1) into a stylesheet-URI ->
/// result-URI mapping. The `stylesheet-prefix`/`result-prefix` attributes are prefixes declared in
/// the stylesheet (or `#default` for the default namespace), resolved against the element's
/// in-scope namespaces. Both attributes are required and must resolve to a namespace.
fn parse_namespace_alias(
    node: crate::xslt::stylesheet_document::SheetRef<'_>,
    aliases: &mut BTreeMap<CompactString, (Option<CompactString>, CompactString)>,
) -> Result<()> {
    let err = |msg: &'static str| Err(Error::well_formedness(Position::START).with_context(msg));
    let (Some(sp), Some(rp)) = (
        node.stylesheet_attribute("stylesheet-prefix"),
        node.stylesheet_attribute("result-prefix"),
    ) else {
        return err("xsl:namespace-alias requires stylesheet-prefix and result-prefix");
    };
    let resolve = |token: &str| -> Option<CompactString> {
        if token == "#default" {
            // The default namespace, or the null namespace when none is declared (a valid alias
            // target: aliased elements are then emitted with no namespace).
            return Some(CompactString::from(
                node.namespace_for_prefix(None).unwrap_or(""),
            ));
        }
        node.namespace_for_prefix(Some(token))
            .map(CompactString::from)
    };
    let (Some(stylesheet_uri), Some(result_uri)) = (resolve(sp), resolve(rp)) else {
        return err("xsl:namespace-alias prefix is not a declared namespace");
    };
    // The result-prefix names the prefix used to output the aliased namespace; `#default` means the
    // result namespace is the default (unprefixed) namespace.
    let result_prefix = (rp != "#default").then(|| CompactString::from(rp));
    aliases.insert(stylesheet_uri, (result_prefix, result_uri));
    Ok(())
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test fixtures and table-driven compiler assertions"
)]
mod tests {
    use super::*;
    use crate::dom::NodeRef;
    use crate::stream::adapters::StringEventReader;
    use crate::xpath::MaterializationBudget;
    use crate::xslt::stylesheet_document::StylesheetDocument as Document;
    use alloc::vec;
    use core::sync::atomic;

    const TEST_XSL: &str = "http://www.w3.org/1999/XSL/Transform";

    #[cfg(feature = "std")]
    #[test]
    fn interrupted_campaign_priority_rejects_a_second_decimal_point_without_scanning_the_suffix() {
        for suffix in [0, 4096] {
            let input = format!("..{}", "1".repeat(suffix));
            let (priority, work) =
                crate::xslt::helpers::campaign_probe::measure("priority-character", || {
                    parse_priority(&input)
                });
            assert_eq!(priority, None);
            assert_eq!(work.len(), 2);
        }
        assert_eq!(
            parse_priority("1.25").map(f64::to_bits),
            Some(1.25_f64.to_bits())
        );
    }

    fn test_doc(xml: &str) -> Document {
        Document::parse(StringEventReader::from_str(xml)).unwrap()
    }

    fn sheet_doc(body: &str) -> Document {
        test_doc(&format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}">{body}</xsl:stylesheet>"#
        ))
    }

    fn template_doc(body: &str) -> Document {
        sheet_doc(&format!(r#"<xsl:template match="/">{body}</xsl:template>"#))
    }

    #[test]
    fn interrupted_campaign_rooted_matchers_respect_the_selected_document_boundary() {
        let sheet = crate::xslt::test_support::compile(format!(
            "<xsl:stylesheet version='1.0' xmlns:xsl='{TEST_XSL}'><xsl:template match='/'/></xsl:stylesheet>"
        )).unwrap();
        let source =
            crate::dom::Document::parse(crate::stream::adapters::StringEventReader::from_str(
                "<r><group><item/></group><item/></r>",
            ))
            .unwrap();
        let start = source
            .document_element()
            .unwrap()
            .as_node()
            .first_child()
            .unwrap();
        let matcher = [PatternAlt::Path(Arc::new(
            XPath::compile("//item").unwrap(),
        ))];
        for (rooted, expected) in [(true, 1), (false, 2)] {
            let nodes = sheet
                .eval_matcher_budgeted(
                    start,
                    &matcher,
                    None,
                    &Vars::new(),
                    rooted,
                    &MaterializationBudget::default(),
                    None,
                )
                .unwrap();
            assert_eq!(nodes.len(), expected, "rooted={rooted}");
        }
        let mut globals = Vars::new();
        globals.insert("g".into(), Value::Str("payload".into()));
        assert_eq!(
            sheet
                .eval_matcher_budgeted(
                    start,
                    &matcher,
                    None,
                    &globals,
                    false,
                    &MaterializationBudget::new(0),
                    None,
                )
                .unwrap_err()
                .context(),
            Some("XPath materialization budget exceeded")
        );
        let mut locals = Vars::new();
        locals.insert("a".into(), Value::Str("first".into()));
        locals.insert("b".into(), Value::Str("second".into()));
        assert_eq!(
            Stylesheet::bind_locals(
                Context::new(),
                &[],
                &locals,
                &MaterializationBudget::new(0),
                None,
            )
            .unwrap_err()
            .context(),
            Some("XPath materialization budget exceeded")
        );
    }

    #[test]
    fn interrupted_campaign_strict_qname_checks_continue_after_forward_compatible_siblings() {
        let doc = sheet_doc("<literal xsl:version='2.0'/><xsl:template name='xyzzy:missing'/>");
        assert!(
            validate_qname_names(&doc)
                .unwrap_err()
                .context()
                .unwrap()
                .contains("undeclared namespace prefix")
        );
        let doc = template_doc(
            "<xsl:param name='p'/><xsl:variable name='v' select='1'/><literal name='other'/>",
        );
        let body = doc
            .root()
            .descendants()
            .find(|node| node.local_name() == Some("template"))
            .unwrap();
        assert_eq!(declared_params(body).as_ref(), [CompactString::from("p")]);
    }

    #[test]
    fn interrupted_campaign_forward_versions_require_the_xslt_namespace_and_attribute_name() {
        let doc = sheet_doc(
            "<future xsl:version='2.0'/><literal version='2.0'/><other xsl:use-attribute-sets='2.0'/>",
        );
        assert!(doc.has_forward_versions());
        assert!(!forward_compatible_at(doc.root()));
        for local in ["literal", "other"] {
            let node = doc
                .root()
                .descendants()
                .find(|node| node.local_name() == Some(local))
                .unwrap();
            assert!(!forward_compatible_at(node), "{local}");
        }
    }

    #[test]
    fn interrupted_campaign_namespaced_instruction_attributes_are_not_avt_syntax() {
        let doc = template_doc("<xsl:element xmlns:e='urn:e' name='ok' e:name='{' e:other='{'/>");
        validate_avt_attributes(&doc).unwrap();
        let node = doc
            .root()
            .descendants()
            .find(|node| node.local_name() == Some("element"))
            .unwrap();
        for attribute in node.as_element().unwrap().attributes() {
            assert_eq!(
                is_avt_attribute(node, attribute.as_node()),
                attribute.namespace_uri().is_none()
            );
        }
    }

    #[test]
    fn stopped_campaign_generic_matchers_count_exact_visits_and_reuse_contexts() {
        use crate::xslt::stylesheet_document::capacity_tests::ProbeNavigator;
        let sheet = crate::xslt::test_support::compile(format!(
            "<xsl:stylesheet version='1.0' xmlns:xsl='{TEST_XSL}'><xsl:template match='/'/></xsl:stylesheet>"
        )).unwrap();
        let source = ProbeNavigator {
            document: crate::dom::Document::parse(
                crate::stream::adapters::StringEventReader::from_str(
                    "<r><i/><p:i xmlns:p='urn:p'/><?i data?><!--c-->t</r>",
                ),
            )
            .unwrap(),
            storage_len: None,
            element_first: false,
            stop_before_names: false,
        };
        let visits = U64Cell::new(0);
        let meter = |units| {
            visits.set(visits.get() + units);
            Ok(())
        };
        let matcher = [PatternAlt::ElementName {
            namespace: None,
            local: "i".into(),
        }];
        let start = NodeRef::from_position(&source, source.storage_root());
        let positions = sheet
            .eval_matcher_budgeted(
                start,
                &matcher,
                None,
                &Vars::new(),
                false,
                &MaterializationBudget::default(),
                Some(&meter),
            )
            .unwrap();
        assert_eq!(positions.len(), 1);
        assert_eq!(visits.get(), 6);
        let deny = |_| Err(Error::resource_limit(Position::START).with_context("walk denied"));
        assert_eq!(
            sheet
                .eval_matcher_budgeted(
                    start,
                    &matcher,
                    None,
                    &Vars::new(),
                    false,
                    &MaterializationBudget::default(),
                    Some(&deny)
                )
                .unwrap_err()
                .context(),
            Some("walk denied")
        );
        let budget = MaterializationBudget::default()
            .with_operation_work_budget(Arc::new(U64Cell::new(5)), "walk denied");
        assert_eq!(
            sheet
                .eval_matcher_budgeted(start, &matcher, None, &Vars::new(), false, &budget, None)
                .unwrap_err()
                .context(),
            Some("walk denied")
        );
        let indexed = crate::dom::Document::parse(
            crate::stream::adapters::StringEventReader::from_str("<i><i/></i>"),
        )
        .unwrap();
        assert_eq!(
            sheet
                .eval_matcher_budgeted(
                    indexed.document_element().unwrap().as_node(),
                    &matcher,
                    None,
                    &Vars::new(),
                    false,
                    &MaterializationBudget::default(),
                    None
                )
                .unwrap()
                .len(),
            1
        );
        let mut globals = Vars::new();
        globals.insert("g".into(), Value::Str("value".into()));
        let path = Arc::new(XPath::compile("self::missing").unwrap());
        let one = MaterializationBudget::new(100_000);
        let two = MaterializationBudget::new(100_000);
        assert_eq!(
            sheet
                .eval_matcher_budgeted(
                    start,
                    &[PatternAlt::Path(Arc::clone(&path))],
                    None,
                    &globals,
                    false,
                    &one,
                    None
                )
                .unwrap(),
            []
        );
        assert_eq!(
            sheet
                .eval_matcher_budgeted(
                    start,
                    &[PatternAlt::Path(Arc::clone(&path)), PatternAlt::Path(path)],
                    None,
                    &globals,
                    false,
                    &two,
                    None
                )
                .unwrap(),
            []
        );
        assert_eq!(one.remaining(), two.remaining());
    }

    #[test]
    fn stopped_campaign_static_validators_keep_namespace_scope_and_later_errors() {
        let invalid_root = test_doc("<wrong/>");
        let source = Arc::new(
            crate::dom::Document::parse(crate::stream::adapters::StringEventReader::from_str(
                "<wrong/>",
            ))
            .unwrap(),
        );
        Stylesheet::from_document(invalid_root, source)
            .err()
            .unwrap();
        assert_eq!(
            validate_placement(&sheet_doc("<xsl:template name='n' mode='m'/>"))
                .unwrap_err()
                .context(),
            Some("xsl:template mode requires a match attribute")
        );
        validate_placement(&test_doc(&format!(
            "<for-each xmlns:xsl='{TEST_XSL}'><xsl:sort/></for-each>"
        )))
        .unwrap_err();
        validate_references(
            &template_doc("<call-template name='missing'/>"),
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        validate_references(
            &template_doc("<out use-attribute-sets='missing'/>"),
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        validate_sort_order(&template_doc(
            "<xsl:apply-templates><out/><xsl:sort/></xsl:apply-templates>",
        ))
        .unwrap();
        validate_sort_order(&template_doc(
            "<xsl:for-each select='.'><out/><sort/></xsl:for-each>",
        ))
        .unwrap();
        validate_sort_order(&template_doc(
            "<xsl:for-each select='.'>text<xsl:sort/></xsl:for-each>",
        ))
        .unwrap_err();
        validate_variable_bindings(&template_doc(
            "<variable name='v'/><xsl:variable name='v'/>",
        ))
        .unwrap();
        assert!(
            validate_variable_bindings(&template_doc(
                "<xsl:variable/><xsl:variable name='v'/><xsl:param name='v'/>"
            ))
            .is_err()
        );
        assert!(validate_prefix_lists(&sheet_doc("<xsl:template xmlns:f='urn:f' f:exclude-result-prefixes='ignored' exclude-result-prefixes='missing' match='/'/>")).is_err());
        let mut doc = sheet_doc("<xsl:variable name='v'/><xsl:variable name='v'/>");
        let nodes: Vec<_> = doc
            .root()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .child_elements()
            .map(|n| n.as_node().handle())
            .collect();
        doc.set_precedence(nodes[0], 1);
        doc.set_precedence(nodes[1], 2);
        validate_variable_bindings(&doc).unwrap();
        let alternatives = crate::xslt::test_support::compile(format!(
            "<xsl:stylesheet version='1.0' xmlns:xsl='{TEST_XSL}'><xsl:output method='text'/><xsl:template match='r|r|i'>hit</xsl:template></xsl:stylesheet>"
        )).unwrap();
        assert_eq!(
            alternatives
                .collect_transform(&test_doc("<i/>"))
                .unwrap()
                .output,
            "hit"
        );
        assert_eq!(validate_avt(r#"{concat("}", 'x')}"#), Ok(()));
        let no_method = crate::xslt::test_support::compile(format!(
            "<xsl:stylesheet version='1.0' xmlns:xsl='{TEST_XSL}'><xsl:output omit-xml-declaration='yes'/><xsl:template match='/'><out/></xsl:template></xsl:stylesheet>"
        )).unwrap();
        assert_eq!(
            no_method
                .collect_transform(&test_doc("<r/>"))
                .unwrap()
                .output,
            "<out></out>"
        );
        let mut permissive = crate::xslt::test_support::compile(format!(
            "<xsl:stylesheet version='1.0' xmlns:xsl='{TEST_XSL}'><xsl:template match='/'/></xsl:stylesheet>"
        )).unwrap();
        Arc::get_mut(&mut permissive.templates).unwrap()[0].pattern = "$v".into();
        run_static_validation(
            &permissive.doc,
            &permissive.named,
            &permissive.attribute_sets,
            &permissive.templates,
            false,
        )
        .unwrap();
        assert!(
            run_static_validation(
                &permissive.doc,
                &permissive.named,
                &permissive.attribute_sets,
                &permissive.templates,
                true
            )
            .is_err()
        );
        let required = template_doc("<xsl:text/><xsl:value-of/>");
        assert!(validate_required_attributes(&required).is_err());
        let pattern = (0..40).map(|_| "r").collect::<Vec<_>>().join("|");
        let xml = format!(
            "<xsl:stylesheet version='1.0' xmlns:xsl='{TEST_XSL}'><xsl:template match='{pattern}'/></xsl:stylesheet>"
        );
        let error = crate::xslt::test_support::compile_with_options(
            xml,
            &StylesheetOptions::new().with_max_stylesheet_tree_bytes(512),
        )
        .unwrap_err();
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
    }

    #[test]
    fn variable_references_match_prefixed_names_only_through_declared_namespaces() {
        let ns = [
            ("p".to_string(), "urn:a".to_string()),
            ("q".to_string(), "urn:a".to_string()),
            ("r".to_string(), "urn:b".to_string()),
        ];
        assert!(variable_reference_matches("p:x", "{urn:a}x", &ns));
        assert!(variable_reference_matches("q:x", "{urn:a}x", &ns));
        assert!(!variable_reference_matches("p:x", "{urn:b}x", &ns));
        assert!(!variable_reference_matches("p:x", "{urn:a}y", &ns));
        assert!(!variable_reference_matches("u:x", "{urn:a}x", &ns));
        assert!(!variable_reference_matches("p:x", "x", &ns));
        assert!(!variable_reference_matches("x", "{urn:a}x", &ns));
    }

    #[test]
    fn forward_compatibility_shortcut_sees_every_version_source() {
        let forward = |doc: &Document| {
            doc.root()
                .descendants()
                .filter(|&node| node.kind() == NodeKind::Element && forward_compatible_at(node))
                .filter_map(|node| node.local_name().map(ToString::to_string))
                .collect::<Vec<_>>()
        };
        let source = |xml: &str| -> OwnedNavigator {
            Arc::new(crate::dom::Document::parse(StringEventReader::from_str(xml)).unwrap())
        };

        let plain = template_doc(r#"<out version="1.0" a="2.0"/>"#);
        assert!(!plain.has_forward_versions());
        assert_eq!(forward(&plain), Vec::<String>::new());

        let literal = template_doc(r#"<out xsl:version="2.0"><in/></out>"#);
        assert_eq!(forward(&literal), ["out", "in"]);

        let transform = test_doc(&format!(
            r#"<xsl:transform version="1.1" xmlns:xsl="{TEST_XSL}"><xsl:template match="/"/></xsl:transform>"#
        ));
        assert_eq!(forward(&transform), ["transform", "template"]);

        let simplified = Document::new(
            source(&format!(
                r#"<out xmlns:xsl="{TEST_XSL}" xsl:version="2.0"/>"#
            )),
            &StylesheetOptions::new(),
        )
        .unwrap();
        assert_eq!(forward(&simplified), ["stylesheet", "template", "out"]);

        let mut imported = sheet_doc("");
        let module = imported
            .add_module(
                source(&format!(
                    r#"<xsl:stylesheet version="2.0" xmlns:xsl="{TEST_XSL}"/>"#
                )),
                "imported.xsl".into(),
                &StylesheetOptions::new(),
                true,
            )
            .unwrap();
        assert!(!forward_compatible_at(NodeRef::new(
            &imported,
            imported.module_root(0)
        )));
        assert!(forward_compatible_at(NodeRef::new(
            &imported,
            imported.module_root(module)
        )));
    }

    #[test]
    fn unbound_context_preserves_global_charges_without_copying_locals() {
        use crate::xpath::{MaterializationBudget, Value};

        let sheet = crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}" xmlns:p="urn:p">
                 <xsl:template match="/"><xsl:value-of select="'v'"/></xsl:template>
               </xsl:stylesheet>"#
        ))
        .unwrap();
        let owner = sheet
            .doc
            .cursor_descendants(sheet.doc.root_handle())
            .find(|&node| sheet.doc.local_name(node) == Some("value-of"))
            .map(|node| crate::dom::NodeRef::new(sheet.doc.as_ref(), node));
        let node = sheet.doc.root_handle();
        let mut globals = Vars::new();
        globals.insert("p:a".into(), Value::Str("abc".into()));
        globals.insert("q:b".into(), Value::Nodes(vec![node, node]));
        globals.insert(
            "c".into(),
            Value::Seq(vec![
                Value::Str("xy".into()),
                Value::Nodes(vec![node]),
                Value::Num(1.0),
            ]),
        );
        let mut locals = Vars::new();
        locals.insert("p:d".into(), Value::Seq(vec![Value::Bool(true)]));

        let unlimited = MaterializationBudget::new(usize::MAX);
        sheet
            .xpath_context_parts(owner, &globals, &unlimited)
            .unwrap();
        let total = usize::MAX - unlimited.remaining();
        assert!(total > 0);
        for limit in 0..=total {
            let bound = MaterializationBudget::new(limit);
            let unbound = MaterializationBudget::new(limit);
            let bound_result = sheet
                .xpath_context_parts(owner, &globals, &bound)
                .map(drop)
                .map_err(|error| error.to_string());
            let unbound_result = sheet
                .xpath_context_unbound(owner, &globals, &locals, &unbound)
                .map(drop)
                .map_err(|error| error.to_string());
            assert_eq!(bound_result, unbound_result, "limit {limit}");
            assert_eq!(bound.remaining(), unbound.remaining(), "limit {limit}");
        }
    }

    #[test]
    fn referenced_locals_share_values_and_keep_qname_shadowing_after_scope_exit() {
        use crate::xpath::{MaterializationBudget, VariableUse};

        let mut locals = Vars::new();
        locals.insert(
            "unused".into(),
            Value::Str("must not be copied".repeat(100)),
        );
        locals.insert("{urn:scope}x".into(), Value::Str("outer".into()));
        locals.insert("{urn:scope}x".into(), Value::Str("inner".into()));
        let namespaces = vec![
            ("p".into(), "urn:scope".into()),
            ("q".into(), "urn:scope".into()),
        ];
        let usage = VariableUse {
            references: vec!["q:x".into()].into_boxed_slice(),
            read_all: false,
        };
        let budget = MaterializationBudget::new(15);
        let context = Stylesheet::bind_locals(
            Context::new()
                .with_namespace("p", "urn:scope")
                .with_namespace("q", "urn:scope")
                .with_materialization_budget(&budget),
            &namespaces,
            &locals,
            &budget,
            Some(&usage),
        )
        .expect("only the referenced QName aliases are copied once");
        let doc = test_doc("<r/>");
        assert_eq!(
            XPath::compile("$q:x")
                .unwrap()
                .evaluate_with(crate::dom::NodeRef::new(&doc, doc.root_handle()), &context)
                .unwrap(),
            Value::Str("inner".into())
        );
        assert_eq!(budget.remaining(), 0);
        locals.truncate(0);
        assert_eq!(
            XPath::compile("string-length($p:x)")
                .unwrap()
                .evaluate_with(crate::dom::NodeRef::new(&doc, doc.root_handle()), &context)
                .unwrap(),
            Value::Num(5.0)
        );
    }

    #[test]
    fn opaque_contexts_keep_unmentioned_locals_and_shared_nodes_revalidate() {
        use crate::xpath::{MaterializationBudget, VariableUse};

        let doc = test_doc("<r/>");
        let foreign = test_doc("<foreign/>");
        let mut locals = Vars::new();
        locals.insert("hidden".into(), Value::Str("ok".into()));
        locals.insert(
            "rows".into(),
            Value::Nodes(vec![doc.root_handle(), foreign.root_handle()]),
        );
        let usage = VariableUse {
            references: Box::default(),
            read_all: true,
        };
        let budget = MaterializationBudget::default();
        let context = Stylesheet::bind_locals(
            Context::new().with_materialization_budget(&budget),
            &[],
            &locals,
            &budget,
            Some(&usage),
        )
        .unwrap();
        assert_eq!(
            XPath::compile("string-length($hidden)")
                .unwrap()
                .evaluate_with(crate::dom::NodeRef::new(&doc, doc.root_handle()), &context)
                .unwrap(),
            Value::Num(2.0)
        );
        let expression = XPath::compile("count($rows)").unwrap();
        let reference = Context::new().with_variable(
            "rows",
            Value::Nodes(vec![doc.root_handle(), foreign.root_handle()]),
        );
        let expected = expression
            .evaluate_with(
                crate::dom::NodeRef::new(&doc, doc.root_handle()),
                &reference,
            )
            .unwrap_err();
        for _ in 0..2 {
            let error = expression
                .evaluate_with(crate::dom::NodeRef::new(&doc, doc.root_handle()), &context)
                .unwrap_err();
            assert_eq!(error.category(), expected.category());
            assert_eq!(error.to_string(), expected.to_string());
        }
    }

    #[test]
    fn compiled_xpath_scope_does_not_bind_shadowed_xslt_locals() {
        use crate::xpath::{FunctionRegistry, MaterializationBudget, PreparedXPath};

        let prepared = PreparedXPath::compile("for $x in 1 return $x").unwrap();
        let expression = prepared
            .bind(&Arc::new(FunctionRegistry::<()>::new()))
            .unwrap();
        let mut locals = Vars::new();
        locals.insert("x".into(), Value::Str("unread outer value".repeat(100)));
        let budget = MaterializationBudget::new(128);
        let context = Stylesheet::bind_locals(
            Context::new().with_materialization_budget(&budget),
            &[],
            &locals,
            &budget,
            expression.variable_use(),
        )
        .expect("the XPath loop owns x");
        let doc = test_doc("<r/>");
        assert_eq!(
            expression
                .evaluate(
                    crate::dom::NodeRef::new(&doc, doc.root_handle()),
                    &context,
                    &()
                )
                .unwrap(),
            Value::Seq(vec![Value::Num(1.0)])
        );
    }

    #[test]
    fn static_validators_cover_recovery_and_acyclic_edges() {
        let bad_root =
            Document::parse(StringEventReader::from_str(r#"<bad xmlns="urn:not-xsl"/>"#)).unwrap();
        assert!(
            validate_stylesheet_root(crate::dom::NodeRef::new(
                &bad_root,
                bad_root.document_element_handle().unwrap()
            ))
            .is_err()
        );

        let doc = Document::parse(StringEventReader::from_str(r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                <xsl:attribute-set name="a" use-attribute-sets="b"/>
                <xsl:attribute-set name="b"><xsl:attribute name="ok">v</xsl:attribute></xsl:attribute-set>
                <xsl:template match="/">
                    <xsl:variable select="'nameless is validated elsewhere'"/>
                    <xsl:choose><xsl:when test="false()"/><xsl:fallback/></xsl:choose>
                </xsl:template>
            </xsl:stylesheet>"#))
        .unwrap();
        let mut sets: BTreeMap<String, Vec<NodeHandle>> = BTreeMap::new();
        for node in doc.cursor_descendants(doc.root_handle()) {
            if doc.local_name(node) == Some("attribute-set") {
                sets.entry(doc.attribute(node, "name").unwrap().to_string())
                    .or_default()
                    .push(node);
            }
        }
        assert!(!attribute_set_cycle(&doc, &sets));
        validate_variable_bindings(&doc).unwrap();
        validate_enumerated_attributes(&doc).unwrap();
    }

    #[test]
    fn stylesheet_root_requires_xsl_namespace_and_stylesheet_name() {
        let wrong_local = test_doc(&format!(r#"<xsl:not-stylesheet xmlns:xsl="{TEST_XSL}"/>"#));
        assert!(
            validate_stylesheet_root(crate::dom::NodeRef::new(
                &wrong_local,
                wrong_local.document_element_handle().unwrap()
            ))
            .is_err()
        );

        let wrong_namespace = test_doc(r#"<stylesheet version="1.0"/>"#);
        assert!(
            validate_stylesheet_root(crate::dom::NodeRef::new(
                &wrong_namespace,
                wrong_namespace.document_element_handle().unwrap()
            ))
            .is_err()
        );
    }

    #[test]
    fn xpath_context_includes_stylesheet_namespaces_and_variables() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}" xmlns:v="urn:v">
                <xsl:template match="/"/>
            </xsl:stylesheet>"#
        ))
        .unwrap();
        let doc = test_doc("<r/>");
        let mut vars = Vars::new();
        vars.insert("v:answer".into(), Value::Num(42.0));

        let value = XPath::compile("$v:answer")
            .unwrap()
            .evaluate_with(
                crate::dom::NodeRef::new(&doc, doc.root_handle()),
                &sheet.xpath_context(&vars),
            )
            .unwrap();
        assert!((value.to_number(&doc) - 42.0).abs() < f64::EPSILON);
    }

    #[test]
    fn pattern_evaluators_cover_deferred_keys_and_all_anchoring_forms() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}">
                <xsl:template match="/"/>
            </xsl:stylesheet>"#
        ))
        .unwrap();
        let doc = test_doc(r#"<r><item xml:id="target"><leaf/></item><item><leaf/></item></r>"#);
        let globals = Vars::new();

        let matcher = [
            PatternAlt::Root,
            PatternAlt::Path(Arc::new(XPath::compile("//leaf").unwrap())),
            PatternAlt::Key,
        ];
        let selected_nodes = sheet.eval_matcher(&doc, &matcher, None, &globals).unwrap();
        assert_eq!(selected_nodes[0], doc.root_handle());
        assert_eq!(
            selected_nodes
                .iter()
                .filter(|&&n| doc.local_name(n) == Some("leaf"))
                .count(),
            2
        );

        assert_eq!(
            sheet
                .eval_pattern(&doc, "id('target')", None, &globals)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            sheet
                .eval_pattern(&doc, "//leaf", None, &globals)
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            sheet
                .eval_pattern(&doc, "/r/item", None, &globals)
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn prefixed_context_variable_binds_only_its_resolved_namespace() {
        let doc = test_doc("<r/>");
        let ns = vec![
            ("p".to_string(), "urn:p".to_string()),
            ("q".to_string(), "urn:q".to_string()),
        ];
        let ctx = Context::new()
            .with_namespace("p", "urn:p")
            .with_namespace("q", "urn:q");
        let ctx = bind_context_variable(ctx, &ns, "p:x", &Value::Num(7.0));

        let value = XPath::compile("$p:x")
            .unwrap()
            .evaluate_with(crate::dom::NodeRef::new(&doc, doc.root_handle()), &ctx)
            .unwrap()
            .to_number(&doc);
        assert!((value - 7.0).abs() < f64::EPSILON);
        XPath::compile("$q:x")
            .unwrap()
            .evaluate_with(crate::dom::NodeRef::new(&doc, doc.root_handle()), &ctx)
            .unwrap_err();
    }

    #[test]
    fn template_priority_and_original_version_boundaries_are_strict() {
        assert!(parse_priority("1.2.3").is_none());
        crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}">
                    <xsl:template match="/" priority="1.2.3"/>
                </xsl:stylesheet>"#
        ))
        .unwrap_err();
        crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}">
                    <xsl:template match="/" priority="1.5"/>
                </xsl:stylesheet>"#
        ))
        .expect("valid template priority");
        assert_eq!(
            original_version(
                &Document::parse(StringEventReader::from_str(
                    &(format!(r#"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}"/>"#))
                ))
                .unwrap()
            )
            .as_deref(),
            Some("1.0")
        );
        assert_eq!(
            original_version(
                &Document::parse(StringEventReader::from_str(
                    r#"<stylesheet version="2.0"/>"#
                ))
                .unwrap()
            ),
            None
        );
        assert_eq!(
            original_version(
                &Document::parse(StringEventReader::from_str(
                    &(format!(
                        r#"<out version="bogus" xmlns:xsl="{TEST_XSL}" xsl:version="2.0"/>"#
                    ))
                ))
                .unwrap()
            )
            .as_deref(),
            Some("2.0")
        );
    }

    #[test]
    fn xsl_attribute_allow_lists_include_distinctive_attributes() {
        for (element, attribute) in [
            ("template", "priority"),
            ("apply-templates", "mode"),
            ("call-template", "name"),
            ("processing-instruction", "name"),
            ("element", "use-attribute-sets"),
            ("attribute", "namespace"),
            ("attribute-set", "use-attribute-sets"),
            ("for-each", "select"),
            ("copy-of", "select"),
            ("if", "test"),
            ("when", "test"),
            ("copy", "use-attribute-sets"),
            ("number", "grouping-size"),
            ("sort", "case-order"),
            ("variable", "select"),
            ("param", "select"),
            ("with-param", "select"),
            ("message", "terminate"),
            ("key", "use"),
            ("decimal-format", "pattern-separator"),
            ("namespace-alias", "stylesheet-prefix"),
            ("include", "href"),
            ("import", "href"),
            ("strip-space", "elements"),
            ("preserve-space", "elements"),
            ("output", "cdata-section-elements"),
        ] {
            let allowed = allowed_xsl_attributes(element).unwrap_or(&[]);
            assert!(
                allowed.contains(&attribute),
                "xsl:{element} should allow {attribute}"
            );
            assert!(!allowed.contains(&"definitely-not-an-xslt-attribute"));
        }
    }

    #[test]
    fn validators_ignore_non_xsl_elements_with_xsl_local_names() {
        let doc = template_doc(
            r#"<template bogus="x"/>
               <for-each><literal/><xsl:sort xmlns:xsl="http://www.w3.org/1999/XSL/Transform"/></for-each>
               <variable name="not a qname"/>
               <sort order="sideways"/>
               <value-of/>
               <choose><bad/></choose>"#,
        );

        validate_element_attributes(&doc).unwrap();
        validate_sort_order(&doc).unwrap();
        validate_qname_names(&doc).unwrap();
        validate_enumerated_attributes(&doc).unwrap();
        validate_required_attributes(&doc).unwrap();
        validate_content_models(&doc).unwrap();
    }

    #[test]
    fn placement_rules_reject_misplaced_restricted_instructions() {
        let non_xsl_sort = template_doc(r"<sort/>");
        validate_placement(&non_xsl_sort).unwrap();

        for body in [
            r#"<xsl:template match="/"><xsl:include href="other.xsl"/></xsl:template>"#,
            r#"<xsl:template match="/"><xsl:call-template name="t"><xsl:sort select="."/></xsl:call-template></xsl:template><xsl:template name="t"/>"#,
            r#"<xsl:template match="/"><xsl:with-param name="p" select="'v'"/></xsl:template>"#,
        ] {
            let doc = sheet_doc(body);
            assert!(validate_placement(&doc).is_err(), "{body}");
        }
    }

    #[test]
    fn enumerated_attribute_edges_are_checked() {
        let valid_apply = template_doc(r#"<xsl:apply-templates mode="m"/>"#);
        validate_enumerated_attributes(&valid_apply).unwrap();

        let named_template = sheet_doc(r#"<xsl:template name="named"/>"#);
        validate_enumerated_attributes(&named_template).unwrap();

        let binding_with_element_content = template_doc(
            r#"<xsl:variable name="v" select="'x'"><xsl:value-of select="."/></xsl:variable>"#,
        );
        assert!(validate_enumerated_attributes(&binding_with_element_content).is_err());

        let invalid_pi = template_doc(r#"<xsl:processing-instruction name="xml"/>"#);
        assert!(validate_enumerated_attributes(&invalid_pi).is_err());

        let prefixed_pi = template_doc(r#"<xsl:processing-instruction name="p:i"/>"#);
        assert!(validate_enumerated_attributes(&prefixed_pi).is_err());
    }

    #[test]
    fn avt_validation_covers_xsl_sort_number_and_processing_instruction() {
        for body in [
            r#"<xsl:for-each select="."><xsl:sort order="{not-closed"/></xsl:for-each>"#,
            r#"<xsl:number format="{not-closed"/>"#,
            r#"<xsl:processing-instruction name="{not-closed"/>"#,
        ] {
            let doc = template_doc(body);
            assert!(validate_avt_attributes(&doc).is_err(), "{body}");
        }
    }

    #[test]
    fn required_attributes_cover_include_import_and_content_models_cover_call_template_choose() {
        for body in [r"<xsl:include/>", r"<xsl:import/>"] {
            let doc = sheet_doc(body);
            assert!(validate_required_attributes(&doc).is_err(), "{body}");
        }

        let bad_call = sheet_doc(
            r#"<xsl:template match="/"><xsl:call-template name="t"><xsl:value-of select="."/></xsl:call-template></xsl:template><xsl:template name="t"/>"#,
        );
        assert!(validate_content_models(&bad_call).is_err());

        let bad_choose = template_doc(r#"<xsl:choose><xsl:if test="true()"/></xsl:choose>"#);
        assert!(validate_content_models(&bad_choose).is_err());
    }

    fn assert_parse_error(body: &str, expected: &str) {
        let error = crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}">{body}</xsl:stylesheet>"#
        ))
        .unwrap_err()
        .to_string();
        assert!(
            error.contains(expected),
            "expected {expected:?} in parse error {error:?} for {body}"
        );
    }

    #[test]
    fn namespace_axis_detection_checks_each_attribute_without_false_positives() {
        for (body, expected) in [
            (
                "<xsl:template match='/'><xsl:value-of select='namespace::*' disable-output-escaping='no'/></xsl:template>",
                true,
            ),
            (
                "<xsl:template match='/'><xsl:value-of select='.'/></xsl:template>",
                false,
            ),
        ] {
            let sheet = crate::xslt::test_support::compile(format!(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}">{body}</xsl:stylesheet>"#
            ))
            .expect("valid stylesheet");
            assert_eq!(sheet.uses_namespace_axis, expected, "{body}");
        }
    }

    #[test]
    fn static_instruction_validation_distinguishes_literals_and_foreign_children() {
        for (body, message) in [
            (
                "<xsl:processing-instruction name='1bad'/>",
                "xsl:processing-instruction name must be a non-'xml' NCName",
            ),
            (
                "<xsl:choose><when test='true()'/></xsl:choose>",
                "xsl:choose requires at least one xsl:when",
            ),
        ] {
            let error = validate_enumerated_attributes(&template_doc(body)).unwrap_err();
            assert!(error.to_string().contains(message), "{body}: {error}");
        }
        for (attributes, valid) in [
            ("lang='en-US'", true),
            ("lang='not_a_language'", false),
            ("data-type='number' lang='not_a_language'", true),
            ("data-type=\"{'text'}\" lang='not_a_language'", true),
            ("data-type='p:custom'", true),
            ("data-type='text'", true),
            ("data-type='unknown'", false),
        ] {
            let doc = template_doc(&format!(
                "<xsl:for-each select='/'><xsl:sort {attributes}/></xsl:for-each>"
            ));
            assert_eq!(
                validate_enumerated_attributes(&doc).is_ok(),
                valid,
                "{attributes}"
            );
        }
    }

    #[test]
    fn template_parameter_and_instruction_children_keep_namespace_and_diagnostics() {
        for body in ["<out/><xsl:param name='p'/>", "body<xsl:param name='p'/>"] {
            let error = validate_content_models(&template_doc(body)).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("xsl:param must precede template body content"),
                "{error}"
            );
        }
        let foreign_param = template_doc("<param/><xsl:param name='p'/>");
        assert!(validate_content_models(&foreign_param).is_err());
        let foreign_when = template_doc("<xsl:choose><when/></xsl:choose>");
        let error = validate_content_models(&foreign_when).unwrap_err();
        assert!(
            error.to_string().contains("disallowed child of xsl:choose"),
            "{error}"
        );
        let valid = template_doc("<xsl:param name='p'/><!--ignored--><?p ignored?><out/>");
        validate_content_models(&valid).expect("parameters precede the body");
    }

    #[test]
    fn static_error_diagnostics_identify_the_failed_rule() {
        for (body, expected) in [
            (
                "<plain/>",
                "top-level element must not be in the null namespace",
            ),
            (
                "<xsl:attribute-set/>",
                "xsl:attribute-set requires a name attribute",
            ),
            ("<xsl:unknown/>", "unexpected top-level XSLT element"),
            (
                r#"<xsl:attribute-set name="a" use-attribute-sets="a"/>"#,
                "circular xsl:attribute-set reference (use-attribute-sets)",
            ),
            (
                r#"<xsl:key name="k" match="*"/>"#,
                "xsl:key requires name, match, and use attributes",
            ),
            (
                r#"<xsl:key name="not valid" match="*" use="."/>"#,
                "xsl:key name is not a valid QName",
            ),
            (
                r#"<xsl:key name="k" match="[" use="."/>"#,
                "xsl:key match is not a valid pattern",
            ),
            (
                r#"<xsl:key name="k" match="*" use="["/>"#,
                "xsl:key use is not a valid expression",
            ),
            (
                r#"<xsl:key name="k" match="$v" use="."/>"#,
                "xsl:key match/use must not contain a variable reference",
            ),
            (
                r#"<xsl:key name="k" match="current()" use="."/>"#,
                "xsl:key match must not use current()",
            ),
            (
                r#"<xsl:template name="same"/><xsl:template name="same"/>"#,
                "duplicate xsl:template name at the same import precedence",
            ),
            (
                r#"<xsl:template match="/" priority="1.2.3"/>"#,
                "xsl:template priority is not a real number",
            ),
            (
                r#"<xsl:decimal-format name="d" decimal-separator="."/>
                   <xsl:decimal-format name="d" decimal-separator=","/>"#,
                "duplicate xsl:decimal-format with conflicting values",
            ),
            (
                r#"<xsl:template match="item[current()]"/>"#,
                "current() must not be used in a match pattern",
            ),
            (
                r#"<xsl:template match="/"><xsl:for-each select="."><xsl:value-of select="."/><xsl:sort/></xsl:for-each></xsl:template>"#,
                "xsl:sort must be the first child of xsl:for-each",
            ),
            (
                r#"<xsl:template match="/"><xsl:call-template name="missing"/></xsl:template>"#,
                "xsl:call-template names an undefined template 'missing'",
            ),
            (
                r#"<xsl:template match="/"><out xsl:use-attribute-sets="missing"/></xsl:template>"#,
                "use-attribute-sets names an undefined attribute-set 'missing'",
            ),
            (
                r#"<xsl:template match="/"><xsl:variable name="not valid"/></xsl:template>"#,
                "xsl:variable name is not a valid QName",
            ),
            (
                r#"<xsl:template match="/"><xsl:param name="p:missing"/></xsl:template>"#,
                "xsl:param name uses an undeclared namespace prefix",
            ),
            (
                r#"<xsl:template match="/" bogus="x"/>"#,
                "unexpected attribute 'bogus' on xsl:template",
            ),
            (
                r#"<xsl:template match="/"><xsl:param name="v"/><xsl:variable name="v"/></xsl:template>"#,
                "duplicate variable/param binding in the same scope",
            ),
            (
                r#"<xsl:output cdata-section-elements="not valid!"/>"#,
                "cdata-section-elements must be a list of QNames",
            ),
            (
                r#"<xsl:output standalone="maybe"/>"#,
                "xsl:output standalone/indent must be 'yes' or 'no'",
            ),
            (
                r#"<xsl:output method="binary"/>"#,
                "xsl:output method must be xml/html/text or a prefixed QName",
            ),
            (
                r#"<xsl:template match="/"><xsl:for-each select="."><xsl:sort order="sideways"/></xsl:for-each></xsl:template>"#,
                "xsl:sort order must be 'ascending' or 'descending'",
            ),
            (
                r#"<xsl:template match="/"><xsl:for-each select="."><xsl:sort case-order="middle-first"/></xsl:for-each></xsl:template>"#,
                "xsl:sort case-order must be 'upper-first' or 'lower-first'",
            ),
            (
                r#"<xsl:template match="/"><xsl:for-each select="."><xsl:sort data-type="binary"/></xsl:for-each></xsl:template>"#,
                "xsl:sort data-type must be 'text', 'number', or a prefixed name",
            ),
            (
                r#"<xsl:template match="/"><xsl:number level="adjacent"/></xsl:template>"#,
                "xsl:number level must be 'single', 'multiple', or 'any'",
            ),
            (
                r#"<xsl:template match="/"><xsl:number letter-value="roman"/></xsl:template>"#,
                "xsl:number letter-value must be 'alphabetic' or 'traditional'",
            ),
            (
                r#"<xsl:template match="/"><xsl:number grouping-separator=",,"/></xsl:template>"#,
                "xsl:number grouping-separator must be a single character",
            ),
            (
                r#"<xsl:template match="/"><xsl:number count="["/></xsl:template>"#,
                "xsl:number count/from is not a valid pattern",
            ),
            (
                r#"<xsl:template match="/"><xsl:processing-instruction name="xml"/></xsl:template>"#,
                "xsl:processing-instruction name must be a non-'xml' NCName",
            ),
            (
                r#"<xsl:template mode="not valid" match="/"/>"#,
                "mode must be a QName",
            ),
            (
                "<xsl:template/>",
                "xsl:template requires a match or name attribute",
            ),
            (
                r#"<xsl:template match="/"><xsl:value-of select="." disable-output-escaping="maybe"/></xsl:template>"#,
                "disable-output-escaping must be 'yes' or 'no'",
            ),
            (
                r#"<xsl:template match="/"><xsl:message terminate="maybe"/></xsl:template>"#,
                "xsl:message terminate must be 'yes' or 'no'",
            ),
            (
                r#"<xsl:template match="/"><xsl:variable name="v" select="1">content</xsl:variable></xsl:template>"#,
                "a variable/param binding must not have both select and content",
            ),
            (
                r#"<xsl:template match="/"><xsl:choose><xsl:otherwise/></xsl:choose></xsl:template>"#,
                "xsl:choose requires at least one xsl:when",
            ),
            (
                r#"<xsl:template match="/"><out bad="{"/></xsl:template>"#,
                "unterminated '{' in attribute value template",
            ),
            (
                r#"<xsl:template match="/"><out bad="}"/></xsl:template>"#,
                "unbalanced '}' in attribute value template",
            ),
            (
                r#"<xsl:template match="/"><xsl:value-of/></xsl:template>"#,
                "xsl:value-of requires a select attribute",
            ),
            (
                r#"<xsl:template match="/"><xsl:call-template/></xsl:template>"#,
                "xsl:call-template requires a name attribute",
            ),
            (
                r#"<xsl:template match="/"><xsl:sort/></xsl:template>"#,
                "xsl:sort is not allowed here",
            ),
            (
                r#"<xsl:template match="/"><xsl:apply-templates><literal/></xsl:apply-templates></xsl:template>"#,
                "disallowed child of xsl:apply-templates",
            ),
            (
                r#"<xsl:template match="/"><xsl:apply-templates>text</xsl:apply-templates></xsl:template>"#,
                "character data not allowed in xsl:apply-templates",
            ),
            (
                r#"<xsl:template match="/" exclude-result-prefixes="missing"/>"#,
                "undeclared namespace prefix 'missing' in exclude-result-prefixes",
            ),
            (
                "<xsl:namespace-alias/>",
                "xsl:namespace-alias requires stylesheet-prefix and result-prefix",
            ),
            (
                r#"<xsl:namespace-alias stylesheet-prefix="missing" result-prefix="also-missing"/>"#,
                "xsl:namespace-alias prefix is not a declared namespace",
            ),
        ] {
            assert_parse_error(body, expected);
        }
    }

    #[test]
    fn priority_parser_accepts_only_xpath_real_number_grammar() {
        for (input, expected) in [
            ("0", Some(0.0)),
            ("1", Some(1.0)),
            ("+1.5", Some(1.5)),
            ("-.5", Some(-0.5)),
            ("5.", Some(5.0)),
            (" 2.25 ", Some(2.25)),
            ("", None),
            ("+", None),
            (".", None),
            ("1.2.3", None),
            ("1e3", None),
            ("NaN", None),
        ] {
            assert_eq!(parse_priority(input), expected, "{input:?}");
        }
    }

    #[test]
    fn xml_space_scope_collection_tracks_inheritance_and_overrides_by_ordinal() {
        let doc = test_doc(
            r#"<root><a xml:space="preserve"><b/><c xml:space="default"><d/></c></a><e/></root>"#,
        );
        let scopes = collect_xml_space_scopes(&doc);
        for (local, expected) in [
            ("root", false),
            ("a", true),
            ("b", true),
            ("c", false),
            ("d", false),
            ("e", false),
        ] {
            let node = doc
                .cursor_descendants(doc.root_handle())
                .find(|&node| doc.local_name(node) == Some(local))
                .unwrap();
            assert_eq!(scopes[doc.node_ordinal(node)], expected, "{local}");
        }
        let last_ordinal = doc
            .cursor_descendants(doc.root_handle())
            .map(|node| doc.node_ordinal(node))
            .max()
            .unwrap();
        assert_eq!(scopes.len(), last_ordinal + 1);
        for (ordinal, &scope) in scopes.iter().enumerate() {
            if !doc
                .cursor_descendants(doc.root_handle())
                .any(|node| doc.node_ordinal(node) == ordinal)
            {
                assert!(!scope, "non-child node at ordinal {ordinal}");
            }
        }
    }

    #[test]
    fn valid_enumerated_values_remain_accepted() {
        for body in [
            r#"<xsl:output standalone="no" indent="no" method="text"/>"#,
            r#"<xsl:template match="/"><xsl:for-each select="."><xsl:sort order="ascending" data-type="text"/></xsl:for-each></xsl:template>"#,
            r#"<xsl:template match="/"><xsl:number level="single" letter-value="alphabetic" from="item"/></xsl:template>"#,
            r#"<xsl:template match="/"><xsl:number level="multiple" letter-value="traditional" count="a|b" from="c|d"/></xsl:template>"#,
            r#"<xsl:template match="/"><xsl:value-of select="." disable-output-escaping="no"/><xsl:message terminate="yes"/></xsl:template>"#,
        ] {
            crate::xslt::test_support::compile(format!(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}">{body}</xsl:stylesheet>"#
            ))
            .unwrap();
        }
    }

    #[test]
    fn non_strict_static_validation_skips_strict_attribute_and_placement_checks() {
        for (body, diagnostic) in [
            (r#"<xsl:output indent="sometimes"/>"#, "indent"),
            (
                r#"<xsl:variable name="not valid" select="'value'"/>"#,
                "QName",
            ),
            ("<xsl:sort/>", "xsl:sort is not allowed here"),
        ] {
            let doc = sheet_doc(body);
            assert!(!forward_compatible_at(doc.root()));
            run_static_validation(&doc, &BTreeMap::new(), &BTreeMap::new(), &[], false).unwrap();
            let error = run_static_validation(&doc, &BTreeMap::new(), &BTreeMap::new(), &[], true)
                .unwrap_err();
            assert!(error.to_string().contains(diagnostic), "{body}: {error}");
        }
    }

    #[test]
    fn validators_scan_past_irrelevant_nodes_and_attributes() {
        let placement = template_doc(r"<foreign/><xsl:sort/>");
        assert!(
            validate_placement(&placement)
                .unwrap_err()
                .to_string()
                .contains("xsl:sort is not allowed here")
        );

        let references = template_doc(r#"<foreign/><xsl:call-template name="missing"/>"#);
        assert!(
            validate_references(&references, &BTreeMap::new(), &BTreeMap::new())
                .unwrap_err()
                .to_string()
                .contains("undefined template 'missing'")
        );

        let qnames = template_doc(r#"<foreign/><xsl:variable name="not valid"/>"#);
        assert!(
            validate_qname_names(&qnames)
                .unwrap_err()
                .to_string()
                .contains("xsl:variable name is not a valid QName")
        );

        let attrs =
            sheet_doc(r#"<xsl:template xmlns:f="urn:f" match="/" f:allowed="yes" bogus="no"/>"#);
        assert!(
            validate_element_attributes(&attrs)
                .unwrap_err()
                .to_string()
                .contains("unexpected attribute 'bogus' on xsl:template")
        );

        let bindings = template_doc(r#"<foreign/><xsl:variable name="v"/><xsl:param name="v"/>"#);
        assert!(
            validate_variable_bindings(&bindings)
                .unwrap_err()
                .to_string()
                .contains("duplicate variable/param binding")
        );

        let required = template_doc(r"<foreign/><xsl:value-of/>");
        assert!(
            validate_required_attributes(&required)
                .unwrap_err()
                .to_string()
                .contains("xsl:value-of requires a select attribute")
        );

        let content =
            template_doc(r"<foreign/><xsl:apply-templates><foreign/></xsl:apply-templates>");
        assert!(
            validate_content_models(&content)
                .unwrap_err()
                .to_string()
                .contains("disallowed child of xsl:apply-templates")
        );

        let prefixes = template_doc(
            r##"<foreign/><out xmlns="urn:out" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xsl:exclude-result-prefixes="#default missing"/>"##,
        );
        assert!(
            validate_prefix_lists(&prefixes)
                .unwrap_err()
                .to_string()
                .contains("undeclared namespace prefix 'missing'")
        );
    }

    #[test]
    fn stylesheet_compilation_populates_observable_caches_and_defaults() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}">
                <xsl:template match="/" priority="2">
                    <literal><xsl:value-of select="."/></literal>
                </xsl:template>
            </xsl:stylesheet>"#
        ))
        .unwrap();
        assert!(sheet.decimal_formats.contains_key(&None));
        assert_eq!(sheet.templates.len(), 1);
        assert_eq!(sheet.templates[0].priority, 2.0);
        assert_eq!(sheet.templates[0].import_precedence, 1);
        assert_eq!(sheet.templates[0].import_low, 1);
        let unflattened = sheet_doc(r#"<xsl:template match="/"/>"#);
        let template = unflattened
            .cursor_descendants(unflattened.root_handle())
            .find(|&node| unflattened.local_name(node) == Some("template"))
            .unwrap();
        assert_eq!(
            template_precedence(crate::dom::NodeRef::new(&unflattened, template)),
            1_000
        );
        let mut templates = Vec::new();
        parse_template(
            crate::dom::NodeRef::new(&unflattened, template),
            &mut templates,
            &mut BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(templates[0].import_precedence, 1_000);
        assert_eq!(templates[0].import_low, i32::MIN);

        let value_of = sheet
            .doc
            .cursor_descendants(sheet.doc.root_handle())
            .find(|&node| sheet.doc.local_name(node) == Some("value-of"))
            .unwrap();
        let literal = sheet
            .doc
            .cursor_descendants(sheet.doc.root_handle())
            .find(|&node| sheet.doc.local_name(node) == Some("literal"))
            .unwrap();
        assert!(
            sheet
                .instr_cache
                .get(sheet.doc.node_ordinal(value_of))
                .is_some()
        );
        assert!(
            sheet
                .instr_cache
                .get(sheet.doc.node_ordinal(literal))
                .is_none()
        );
    }

    #[test]
    fn template_parameter_collection_ignores_same_named_foreign_elements() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}" xmlns:f="urn:f">
                <xsl:template name="t"><xsl:param name="actual"/><f:param name="foreign"/></xsl:template>
            </xsl:stylesheet>"#
        ))
        .unwrap();
        let body = *sheet.named.get("t").unwrap();
        assert_eq!(
            sheet.template_params.get(&body).unwrap().as_ref(),
            ["actual"]
        );
    }

    #[test]
    fn document_self_and_secondary_whitespace_are_prepared_before_evaluation() {
        let self_sheet = crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}">
                <xsl:output omit-xml-declaration="yes"/>
                <xsl:template match="/"><out><xsl:value-of select="name(document('')/*)"/></out></xsl:template>
            </xsl:stylesheet>"#
        ))
        .unwrap();
        assert_eq!(
            self_sheet
                .collect_transform(&test_doc("<doc/>"))
                .unwrap()
                .output,
            "<out>xsl:stylesheet</out>"
        );

        let resolver =
            |uri: &str| (uri == "secondary.xml").then(|| "<root>  <item/>  </root>".to_string());
        let options = TransformationOptions::new();
        let secondary_sheet = crate::xslt::test_support::compile_with_options(
            format!(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}">
                    <xsl:strip-space elements="*"/>
                    <xsl:output omit-xml-declaration="yes"/>
                    <xsl:template match="/"><out><xsl:value-of select="count(document('secondary.xml')/root/text())"/></out></xsl:template>
                </xsl:stylesheet>"#
            ),
            &StylesheetOptions::new(),
        )
        .unwrap();
        assert_eq!(
            secondary_sheet
                .collect_transform_with_documents(&test_doc("<doc/>"), &options, &resolver)
                .unwrap()
                .output,
            "<out>0</out>"
        );
    }

    #[test]
    fn root_and_default_namespace_alias_diagnostics_and_values_are_exact() {
        let bad_root = test_doc("<not-a-stylesheet/>");
        assert!(
            validate_stylesheet_root(crate::dom::NodeRef::new(
                &bad_root,
                bad_root.document_element_handle().unwrap()
            ))
            .unwrap_err()
            .to_string()
            .contains("root is not xsl:stylesheet")
        );

        let sheet = crate::xslt::test_support::compile(format!(
            r##"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}" xmlns="urn:style" xmlns:r="urn:result">
                <xsl:namespace-alias stylesheet-prefix="#default" result-prefix="r"/>
                <xsl:template match="/"/>
            </xsl:stylesheet>"##
        ))
        .unwrap();
        assert_eq!(
            sheet.namespace_aliases.get("urn:style"),
            Some(&(
                Some(CompactString::from("r")),
                CompactString::from("urn:result")
            ))
        );
    }

    #[test]
    fn isolated_priority_and_forward_compatibility_boundaries() {
        assert_eq!(parse_priority("1.5"), Some(1.5));
        crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="2.0" xmlns:xsl="{TEST_XSL}">
                <xsl:future-instruction/>
                <xsl:template match="/">
                    <xsl:value-of select="." disable-output-escaping="future-value"/>
                    <xsl:variable name="not valid" future-attribute="value"/>
                </xsl:template>
            </xsl:stylesheet>"#
        ))
        .unwrap();
    }

    #[test]
    fn isolated_number_and_message_enumeration_boundaries() {
        assert_parse_error(
            r#"<xsl:template match="/"><xsl:number from="["/></xsl:template>"#,
            "xsl:number count/from is not a valid pattern",
        );
        assert_parse_error(
            r#"<xsl:template match="/"><xsl:number count="item|["/></xsl:template>"#,
            "xsl:number count/from is not a valid pattern",
        );
        crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}">
                <xsl:template match="/"><xsl:message terminate="no"/></xsl:template>
            </xsl:stylesheet>"#
        ))
        .unwrap();
    }

    #[test]
    fn isolated_avt_namespace_and_quote_boundaries() {
        crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}">
                <xsl:template match="/">
                    <xsl:value-of select="'{{'"/>
                    <out xsl:version="1.0"/>
                </xsl:template>
            </xsl:stylesheet>"#
        ))
        .unwrap();

        let bad_literal = template_doc(r#"<out xsl:version="1.0" bad="{"/>"#);
        assert!(
            validate_avt_attributes(&bad_literal)
                .unwrap_err()
                .to_string()
                .contains("unterminated")
        );
        assert!(
            validate_avt("{1}}")
                .unwrap_err()
                .to_string()
                .contains("unbalanced")
        );

        let ignored_xsl_attribute = template_doc(r#"<out xsl:not-an-avt="{"/>"#);
        validate_avt_attributes(&ignored_xsl_attribute).unwrap();
    }

    #[test]
    fn isolated_validation_walks_continue_after_comments_and_foreign_attributes() {
        let references = template_doc(r#"<!--before--><xsl:call-template name="missing"/>"#);
        assert!(validate_references(&references, &BTreeMap::new(), &BTreeMap::new()).is_err());

        let attrs =
            sheet_doc(r#"<!--before--><xsl:template match="/" definitely-invalid="value"/>"#);
        assert!(validate_element_attributes(&attrs).is_err());

        let avt = template_doc(r#"<!--before--><out bad="{"/>"#);
        assert!(validate_avt_attributes(&avt).is_err());

        let prefixes = sheet_doc(
            r#"<xsl:template xmlns:f="urn:f" match="/" f:exclude-result-prefixes="missing" f:noop="x" exclude-result-prefixes="missing"/>"#,
        );
        assert!(validate_prefix_lists(&prefixes).is_err());

        let foreign_prefix_attribute = sheet_doc(
            r#"<xsl:template xmlns:f="urn:f" match="/" f:exclude-result-prefixes="missing"/>"#,
        );
        validate_prefix_lists(&foreign_prefix_attribute).unwrap();

        let prefix_after_comment = sheet_doc(
            r#"<!--before--><xsl:template match="/" exclude-result-prefixes="missing"/>"#,
        );
        assert!(validate_prefix_lists(&prefix_after_comment).is_err());
    }

    #[test]
    fn key_templates_do_not_stop_indexing_later_non_key_templates() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}">
                <xsl:key name="k" match="item" use="@id"/>
                <xsl:output omit-xml-declaration="yes"/>
                <xsl:template match="key('k', 'x')"><hit/></xsl:template>
                <xsl:template match="/"><wrapper><xsl:apply-templates select="//item"/></wrapper></xsl:template>
            </xsl:stylesheet>"#
        ))
        .unwrap();
        assert_eq!(
            sheet
                .collect_transform(&test_doc(r#"<root><item id="x"/></root>"#))
                .unwrap()
                .output,
            "<wrapper><hit></hit></wrapper>"
        );
    }

    #[test]
    fn result_default_namespace_alias_records_no_prefix() {
        let sheet = crate::xslt::test_support::compile(format!(
            r##"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}" xmlns:s="urn:style" xmlns="urn:result">
                <xsl:namespace-alias stylesheet-prefix="s" result-prefix="#default"/>
                <xsl:template match="/"/>
            </xsl:stylesheet>"##
        ))
        .unwrap();
        assert_eq!(
            sheet.namespace_aliases.get("urn:style"),
            Some(&(None, CompactString::from("urn:result")))
        );
    }

    #[test]
    fn lower_precedence_named_template_does_not_replace_higher_precedence() {
        let mut doc = test_doc(&format!(
            r#"<xsl:stylesheet xmlns:xsl="{TEST_XSL}" xmlns:i="{INTERNAL_NS}">
                <xsl:template name="t" i:{PREC_ATTR}="10"/>
                <xsl:template name="t" i:{PREC_ATTR}="5"/>
            </xsl:stylesheet>"#
        ));
        let nodes: Vec<NodeHandle> = doc
            .node(doc.document_element_handle().unwrap())
            .expect("retained source position")
            .child_elements()
            .map(|element| element.as_node().handle())
            .collect();
        doc.set_precedence(nodes[0], 10);
        doc.set_precedence(nodes[1], 5);
        let mut named = BTreeMap::new();
        parse_template(
            crate::dom::NodeRef::new(&doc, nodes[0]),
            &mut Vec::new(),
            &mut named,
        )
        .unwrap();
        parse_template(
            crate::dom::NodeRef::new(&doc, nodes[1]),
            &mut Vec::new(),
            &mut named,
        )
        .unwrap();
        assert_eq!(named.get("t"), Some(&nodes[0]));
    }

    #[test]
    fn rooted_matchers_and_contexts_use_the_requested_document_root() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}">
                <xsl:template match="/"/>
            </xsl:stylesheet>"#
        ))
        .unwrap();
        let mut doc =
            crate::dom::Document::parse(StringEventReader::from_str("<primary/>")).unwrap();
        let secondary = crate::dom::Document::parse(StringEventReader::from_str(
            "<secondary><item/></secondary>",
        ))
        .unwrap();
        let secondary_root = doc
            .append_document(&secondary)
            .map(crate::dom::DocumentHandle::as_node)
            .unwrap();
        let globals = Vars::new();

        assert_eq!(
            sheet
                .eval_pattern_rooted(
                    &doc,
                    "/secondary/item",
                    None,
                    &globals,
                    Some(secondary_root)
                )
                .unwrap()
                .len(),
            1
        );
        let matcher = [PatternAlt::Path(Arc::new(
            XPath::compile("/secondary/item").unwrap(),
        ))];
        assert_eq!(
            sheet
                .eval_matcher_budgeted(
                    NodeRef::new(&doc, secondary_root),
                    &matcher,
                    None,
                    &globals,
                    true,
                    &MaterializationBudget::default(),
                    None,
                )
                .unwrap()
                .len(),
            1,
        );
        assert_eq!(
            sheet
                .eval_matcher_rooted(&doc, &matcher, None, &globals, Some(secondary_root))
                .unwrap()
                .len(),
            1
        );

        let mut globals = Vars::new();
        globals.insert("answer".into(), Value::Num(42.0));
        let value = XPath::compile("$answer")
            .unwrap()
            .evaluate_with(
                crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
                &sheet.xpath_context_with(&globals, &Vars::new()),
            )
            .unwrap();
        assert!(matches!(value, Value::Num(42.0)));
    }

    #[test]
    fn matcher_evaluation_uses_template_local_namespaces_on_primary_and_secondary_roots() {
        let resolver = |uri: &str| {
            (uri == "secondary.xml")
                .then(|| r#"<root><item><p:child xmlns:p="urn:p"/></item></root>"#.to_string())
        };
        let options = TransformationOptions::new();
        let sheet = crate::xslt::test_support::compile_with_options(
            format!(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}">
                    <xsl:output omit-xml-declaration="yes"/>
                    <xsl:template xmlns:p="urn:p" match="item[p:child]"><hit/></xsl:template>
                    <xsl:template match="/">
                        <out>
                            <xsl:apply-templates select="//item"/>
                            <xsl:apply-templates select="document('secondary.xml')//item"/>
                        </out>
                    </xsl:template>
                </xsl:stylesheet>"#
            ),
            &StylesheetOptions::new(),
        )
        .unwrap();
        let result = sheet
            .collect_transform_with_documents(
                &test_doc(r#"<root><item><p:child xmlns:p="urn:p"/></item></root>"#),
                &options,
                &resolver,
            )
            .unwrap();
        assert_eq!(
            result.output,
            r#"<out><hit xmlns:p="urn:p"></hit><hit xmlns:p="urn:p"></hit></out>"#
        );
    }

    #[test]
    fn global_context_position_and_size_are_one() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}">
                <xsl:output omit-xml-declaration="yes"/>
                <xsl:variable name="position" select="position()"/>
                <xsl:variable name="size" select="last()"/>
                <xsl:template match="/">
                    <out><xsl:value-of select="$position"/>,<xsl:value-of select="$size"/></out>
                </xsl:template>
            </xsl:stylesheet>"#
        ))
        .unwrap();
        assert_eq!(
            sheet.collect_transform(&test_doc("<doc/>")).unwrap().output,
            "<out>1,1</out>"
        );
    }

    #[test]
    #[expect(clippy::panic, reason = "synchronous preparation fixture")]
    fn matcher_policies_execute_both_real_walks_and_propagate_group_retention_failure() {
        use crate::xpath::MaterializationBudget;
        use core::fmt::Write as _;
        use core::future::Future as _;
        use core::pin::pin;
        use core::task::{Context as TaskContext, Poll, Waker};

        for count in [0, 1, 7, 8, 9] {
            for enabled in [false, true] {
                assert_eq!(legacy_matcher_policy(count, enabled), count >= 8 && enabled);
            }
        }
        let mut body = String::new();
        for i in 0..8 {
            write!(&mut body, "<xsl:template match=\"i[@kind='{i}']\"/>").unwrap();
        }
        let sheet = crate::xslt::test_support::compile(format!(
            "<xsl:stylesheet version='1.0' xmlns:xsl='{TEST_XSL}'>{body}</xsl:stylesheet>"
        ))
        .unwrap();
        let source = test_doc(
            "<r><i kind='0'/><i kind='1'/><i kind='2'/><i kind='3'/><i kind='4'/><i kind='5'/><i kind='6'/><i kind='7'/></r>",
        );
        let options = TransformationOptions::new().without_work_limit();
        let mut charges = Vec::new();
        for enabled in [false, true] {
            let work = atomic::AtomicU64::new(0);
            let meter = |units| {
                work.fetch_add(units, atomic::Ordering::Relaxed);
                Ok(())
            };
            let options = options.clone().with_work_meter(&meter);
            let budget = MaterializationBudget::new(usize::MAX);
            let workspace =
                Workspace::Borrowed(Box::new(CompositeNavigator::new(&source, false).unwrap()));
            let mut future = pin!(sheet.prepare_transform_with_policy(
                workspace,
                &options,
                BTreeMap::new(),
                SharedExchange::default(),
                budget.clone(),
                enabled,
            ));
            let Poll::Ready(result) = future
                .as_mut()
                .poll(&mut TaskContext::from_waker(Waker::noop()))
            else {
                panic!("fixture must not suspend")
            };
            let mut tx = result.unwrap();
            for node in source
                .root()
                .descendants()
                .filter(|node| node.local_name().is_some_and(|name| name.starts_with('i')))
            {
                assert_eq!(
                    tx.node_index
                        .entry(source.node_ordinal(node.handle()))
                        .len(),
                    1
                );
            }
            charges.push(work.load(atomic::Ordering::Relaxed));
            if !enabled {
                let used = usize::MAX - budget.remaining();
                assert!(used > 0);
                let workspace =
                    Workspace::Borrowed(Box::new(CompositeNavigator::new(&source, false).unwrap()));
                let mut failed = pin!(sheet.prepare_transform_with_policy(
                    workspace,
                    &options,
                    BTreeMap::new(),
                    SharedExchange::default(),
                    MaterializationBudget::new(used - 1),
                    false,
                ));
                let Poll::Ready(result) = failed
                    .as_mut()
                    .poll(&mut TaskContext::from_waker(Waker::noop()))
                else {
                    panic!("fixture must not suspend")
                };
                assert_eq!(
                    result.err().unwrap().context(),
                    Some("XPath materialization budget exceeded")
                );
            }
        }
        assert!(
            charges[0] < charges[1],
            "grouped preparation must avoid the legacy walk's repeated work: {charges:?}"
        );
    }

    #[test]
    fn default_work_meter_charges_cumulatively_and_fails_closed() {
        let remaining = crate::U64Cell::new(DEFAULT_WORK_LIMIT);
        charge_default_work(&remaining, DEFAULT_WORK_LIMIT - 1).unwrap();
        assert_eq!(remaining.get(), 1);
        let err = charge_default_work(&remaining, 2).unwrap_err();
        assert!(err.to_string().contains("XSLT default work limit exceeded"));
        assert_eq!(remaining.get(), 1);
        charge_default_work(&remaining, 1).unwrap();
        assert_eq!(remaining.get(), 0);
    }

    #[test]
    #[expect(clippy::panic, reason = "preparation of this fixture must not suspend")]
    fn prepared_transforms_activate_and_share_the_default_work_limit() {
        use core::future::Future as _;
        use core::pin::pin;
        use core::task::{Context, Poll, Waker};

        let sheet = crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}">
                <xsl:output method="text"/><xsl:template match="/">ok</xsl:template>
            </xsl:stylesheet>"#
        ))
        .unwrap();
        for options in [
            TransformationOptions::new(),
            TransformationOptions::default(),
        ] {
            let source = crate::dom::Document::parse(StringEventReader::from_str("<r/>")).unwrap();
            let mut preparation = pin!(sheet.prepare_transform(
                Workspace::Owned(source),
                &options,
                BTreeMap::new(),
                SharedExchange::default(),
            ));
            let mut tx = match preparation
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
            {
                Poll::Ready(result) => result.unwrap(),
                Poll::Pending => panic!("simple transform preparation suspended"),
            };
            let remaining = Arc::clone(tx.default_remaining.as_ref().unwrap());
            let initial = remaining.get();
            assert!(initial > 1 && initial <= DEFAULT_WORK_LIMIT);
            let error = tx.charge_work(DEFAULT_WORK_LIMIT).unwrap_err();
            assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
            assert_eq!(error.context(), Some("XSLT default work limit exceeded"));
            assert_eq!(remaining.get(), initial);
            tx.charge_work(initial - 1).unwrap();
            assert_eq!(remaining.get(), 1);
            tx.materialization.charge_work(1).unwrap();
            assert_eq!(remaining.get(), 0);
            let xpath_error = tx.materialization.charge_work(1).unwrap_err();
            assert_eq!(xpath_error.category(), crate::ErrorCategory::ResourceLimit);
            assert_eq!(xpath_error.context(), error.context());
            assert_eq!(tx.charge_work(1).unwrap_err(), error);
            tx.out.text("x");
            assert_eq!(tx.out.finish_checked().unwrap_err(), error);
        }
        assert_eq!(
            sheet.collect_transform(&test_doc("<r/>")).unwrap().output,
            "ok"
        );
    }

    #[test]
    #[expect(clippy::panic, reason = "preparation of this fixture must not suspend")]
    fn prepared_transform_caller_and_trusted_meters_replace_the_default_limit() {
        use core::future::Future as _;
        use core::pin::pin;
        use core::task::{Context, Poll, Waker};

        let sheet = crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}">
                <xsl:output method="text"/><xsl:template match="/">ok</xsl:template>
            </xsl:stylesheet>"#
        ))
        .unwrap();
        let charged = U64Cell::new(0);
        let meter = |units| {
            charged.set(charged.get() + units);
            Ok(())
        };
        for (options, caller_meter) in [
            (TransformationOptions::new().with_work_meter(&meter), true),
            (TransformationOptions::new().without_work_limit(), false),
        ] {
            let source = crate::dom::Document::parse(StringEventReader::from_str("<r/>")).unwrap();
            let mut preparation = pin!(sheet.prepare_transform(
                Workspace::Owned(source),
                &options,
                BTreeMap::new(),
                SharedExchange::default(),
            ));
            let tx = match preparation
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
            {
                Poll::Ready(result) => result.unwrap(),
                Poll::Pending => panic!("simple transform preparation suspended"),
            };
            assert!(tx.default_remaining.is_none());
            let before = charged.get();
            tx.charge_work(DEFAULT_WORK_LIMIT + 1).unwrap();
            assert_eq!(
                charged.get() - before,
                if caller_meter {
                    DEFAULT_WORK_LIMIT + 1
                } else {
                    0
                },
            );
            tx.materialization
                .charge_work(usize::try_from(DEFAULT_WORK_LIMIT + 1).unwrap())
                .unwrap();
        }
    }

    #[test]
    fn forward_compatible_element_does_not_suppress_later_invalid_xslt10_attributes() {
        let error = crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{TEST_XSL}">
                <xsl:template match="/">
                    <xsl:future xsl:version="2.0"/>
                    <xsl:processing-instruction name="xml"/>
                </xsl:template>
            </xsl:stylesheet>"#
        ))
        .expect_err("invalid xsl:processing-instruction after forward-compatible element");
        assert!(error.to_string().contains("non-'xml' NCName"), "{error}");
    }

    struct InvalidPrefixProvider {
        identity: crate::dom::DocumentIdentity,
    }

    impl InvalidPrefixProvider {
        fn handle(&self, index: u32) -> crate::dom::NodeHandle {
            self.identity.handle(index).expect("handle")
        }
        fn index(
            &self,
            node: crate::dom::NodeHandle,
        ) -> core::result::Result<usize, crate::dom::NodeAccessError> {
            self.identity.resolve(node, 5)
        }
    }

    impl crate::dom::NodeProvider for InvalidPrefixProvider {
        fn visit_nodes(&self, visitor: &mut dyn FnMut(crate::dom::NodeHandle)) {
            for index in 0..5 {
                visitor(self.handle(index));
            }
        }
        fn root_handle(&self) -> crate::dom::NodeHandle {
            self.handle(0)
        }
        fn kind(
            &self,
            node: crate::dom::NodeHandle,
        ) -> core::result::Result<crate::model::NodeKind, crate::dom::NodeAccessError> {
            Ok(match self.index(node)? {
                0 => crate::model::NodeKind::Document,
                1 => crate::model::NodeKind::Element,
                2 => crate::model::NodeKind::Attribute,
                _ => crate::model::NodeKind::Namespace,
            })
        }
        fn parent(
            &self,
            node: crate::dom::NodeHandle,
        ) -> core::result::Result<Option<crate::dom::NodeHandle>, crate::dom::NodeAccessError>
        {
            Ok(match self.index(node)? {
                0 => None,
                1 => Some(self.handle(0)),
                _ => Some(self.handle(1)),
            })
        }
        fn first_child(
            &self,
            node: crate::dom::NodeHandle,
        ) -> core::result::Result<Option<crate::dom::NodeHandle>, crate::dom::NodeAccessError>
        {
            Ok((self.index(node)? == 0).then(|| self.handle(1)))
        }
        fn next_sibling(
            &self,
            node: crate::dom::NodeHandle,
        ) -> core::result::Result<Option<crate::dom::NodeHandle>, crate::dom::NodeAccessError>
        {
            self.index(node)?;
            Ok(None)
        }
        fn prev_sibling(
            &self,
            node: crate::dom::NodeHandle,
        ) -> core::result::Result<Option<crate::dom::NodeHandle>, crate::dom::NodeAccessError>
        {
            self.index(node)?;
            Ok(None)
        }
        fn first_attribute(
            &self,
            node: crate::dom::NodeHandle,
        ) -> core::result::Result<Option<crate::dom::NodeHandle>, crate::dom::NodeAccessError>
        {
            Ok((self.index(node)? == 1).then(|| self.handle(2)))
        }
        fn next_attribute(
            &self,
            node: crate::dom::NodeHandle,
        ) -> core::result::Result<Option<crate::dom::NodeHandle>, crate::dom::NodeAccessError>
        {
            self.index(node)?;
            Ok(None)
        }
        fn first_namespace(
            &self,
            node: crate::dom::NodeHandle,
        ) -> core::result::Result<Option<crate::dom::NodeHandle>, crate::dom::NodeAccessError>
        {
            Ok((self.index(node)? == 1).then(|| self.handle(3)))
        }
        fn next_namespace(
            &self,
            node: crate::dom::NodeHandle,
        ) -> core::result::Result<Option<crate::dom::NodeHandle>, crate::dom::NodeAccessError>
        {
            Ok((self.index(node)? == 3).then(|| self.handle(4)))
        }
        fn qname(
            &self,
            node: crate::dom::NodeHandle,
        ) -> core::result::Result<Option<crate::model::QName<'_>>, crate::dom::NodeAccessError>
        {
            Ok(match self.index(node)? {
                1 => Some(crate::model::QName::prefixed("xsl", "stylesheet")),
                2 => Some(crate::model::QName::local("version")),
                _ => None,
            })
        }
        fn expanded_name(
            &self,
            node: crate::dom::NodeHandle,
        ) -> core::result::Result<Option<crate::model::ExpandedName<'_>>, crate::dom::NodeAccessError>
        {
            Ok(match self.index(node)? {
                1 => Some(crate::model::ExpandedName::new(
                    Some(TEST_XSL),
                    "stylesheet",
                )),
                2 => Some(crate::model::ExpandedName::new(None, "version")),
                _ => None,
            })
        }
        fn string_value(
            &self,
            node: crate::dom::NodeHandle,
        ) -> core::result::Result<alloc::borrow::Cow<'_, str>, crate::dom::NodeAccessError>
        {
            Ok(match self.index(node)? {
                2 => alloc::borrow::Cow::Borrowed("1.0"),
                3 => alloc::borrow::Cow::Borrowed(TEST_XSL),
                4 => alloc::borrow::Cow::Borrowed("urn:bad-prefix"),
                _ => alloc::borrow::Cow::Borrowed(""),
            })
        }
        fn pi_target(
            &self,
            node: crate::dom::NodeHandle,
        ) -> core::result::Result<Option<&str>, crate::dom::NodeAccessError> {
            self.index(node)?;
            Ok(None)
        }
        fn namespace_node_name(
            &self,
            node: crate::dom::NodeHandle,
        ) -> core::result::Result<Option<&str>, crate::dom::NodeAccessError> {
            Ok(match self.index(node)? {
                3 => Some("xsl"),
                4 => Some("1bad"),
                _ => None,
            })
        }
        fn namespace_binding(
            &self,
            node: crate::dom::NodeHandle,
        ) -> core::result::Result<Option<(Option<&str>, &str)>, crate::dom::NodeAccessError>
        {
            Ok(match self.index(node)? {
                3 => Some((Some("xsl"), TEST_XSL)),
                4 => Some((Some("1bad"), "urn:bad-prefix")),
                _ => None,
            })
        }
    }

    #[test]
    fn invalid_namespace_prefix_from_provider_fails_declared_function_registration() {
        let doc = crate::dom::SourceDocument::new(InvalidPrefixProvider {
            identity: crate::dom::DocumentIdentity::new().expect("identity"),
        })
        .expect("source document");
        let error = Stylesheet::compile(doc)
            .expect_err("invalid namespace prefix must fail declared function registration");
        assert_ne!(error.to_string(), "");
    }

    #[test]
    fn key_decl_caches_and_reuses_precompiled_use_expressions() {
        let doc = sheet_doc(
            r#"<xsl:key name="k1" match="a" use="@id"/><xsl:key name="k2" match="b" use="["/>"#,
        );
        let key_nodes: Vec<_> = doc
            .root()
            .descendants()
            .filter(|n| n.local_name() == Some("key"))
            .collect();
        let mut keys = Vec::new();
        let mut expressions = BTreeMap::new();
        parse_key(key_nodes[0], &mut keys, &mut expressions).unwrap();
        assert!(expressions.contains_key("@id"));

        // Pre-seed invalid use expression "[" as already compiled; parse_key must skip recompiling it.
        expressions.insert(Box::<str>::from("["), PreparedXPath::compile("@id"));
        parse_key(key_nodes[1], &mut keys, &mut expressions).unwrap();
        assert_eq!(keys.len(), 2);
    }

    #[test]
    fn output_header_validators_and_forward_compatible_validation_are_exact() {
        assert!(is_valid_system_id("a\"b"));
        assert!(is_valid_system_id("a'b"));
        assert!(!is_valid_system_id("a\"'b"));

        assert!(!is_valid_media_type("bad type/xml"));
        assert!(!is_valid_media_type("text/xml; charset=utf-8; badparam"));

        for (attr, expected) in [
            (
                r#"encoding="1bad""#,
                "xsl:output encoding must be a valid XML EncName",
            ),
            (
                r#"doctype-public="bad~pub""#,
                "xsl:output doctype-public must contain only XML PubidChar characters",
            ),
            (
                r#"doctype-system="bad>sys""#,
                "xsl:output doctype-system must not contain control characters, '>', or both quote types",
            ),
            (
                r#"media-type="bad""#,
                "xsl:output media-type must be a valid MIME type/subtype",
            ),
        ] {
            let doc = test_doc(&format!(
                r#"<xsl:stylesheet version="2.0" xmlns:xsl="{TEST_XSL}"><xsl:output {attr}/></xsl:stylesheet>"#
            ));
            let err = validate_enumerated_attributes(&doc).unwrap_err();
            assert_eq!(err.context(), Some(expected), "{attr}");
        }

        // Forward-compatible XSLT element must continue (not break) so later strict elements are validated.
        let doc = sheet_doc(r#"<xsl:if xsl:version="2.0" test="true()"/><xsl:template/>"#);
        let err = validate_enumerated_attributes(&doc).unwrap_err();
        assert_eq!(
            err.context(),
            Some("xsl:template requires a match or name attribute")
        );
    }
}
