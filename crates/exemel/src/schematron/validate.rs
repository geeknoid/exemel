//! Match patterns and yield findings in reporting order.
//! For `@documents` patterns, use the referenced external document.

#[cfg(all(test, feature = "std"))]
#[path = "shared_rule_contexts.rs"]
mod shared_rule_contexts;

use crate::dom::LegacyNavigator;

use crate::dom::NodeSource;
use crate::dom::{NativeStore, Navigator, NodeHandle};
use crate::reader::secure_collections::Set as SecureSet;
use crate::xpath::{Context, MaterializationBudget, Value, XPath};
use crate::{Error, Position};
use alloc::borrow::Cow;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use compact_str::format_compact;
use core::ops::Deref;

#[cfg(all(test, feature = "readwrite-dom"))]
use crate::schematron::combined_navigator::CombinedNavigator;
use crate::schematron::compiler::DocRefOwner;
use crate::schematron::location_cache::LocationCache;
use crate::schematron::message_text::MessageText;
use crate::schematron::model::{
    ActivePhase, AssertKind, FragmentDocument, LetValue, MsgPart, Pattern, Rule, RuleEnv, SchLet,
};
use crate::schematron::report::{Diagnostic, MessageKind, Property, ValidationMessage};
use crate::schematron::schematron::Schematron;
use core::mem;

#[derive(Debug)]
pub(super) enum ValidationFailure {
    Detail(String),
    Error(Error),
}

impl From<String> for ValidationFailure {
    fn from(detail: String) -> Self {
        Self::Detail(detail)
    }
}

impl From<&str> for ValidationFailure {
    fn from(detail: &str) -> Self {
        Self::Detail(detail.to_string())
    }
}

impl From<Error> for ValidationFailure {
    fn from(error: Error) -> Self {
        Self::Error(error)
    }
}

impl ValidationFailure {
    pub(super) fn into_error(self) -> Error {
        match self {
            Self::Detail(detail) => Error::well_formedness(Position::START).with_context(detail),
            Self::Error(error) => error,
        }
    }
}

pub(super) type ValidationResult<T> = Result<T, ValidationFailure>;

pub(super) enum ValidationSource {
    Shared(super::include::SharedNavigator),
    Navigator {
        document: super::include::SharedNavigator,
        base_uri: Option<String>,
    },
}

impl Deref for ValidationSource {
    type Target = dyn Navigator + Send + Sync;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Shared(doc) | Self::Navigator { document: doc, .. } => doc.as_ref(),
        }
    }
}

fn xpath_error(where_: &str, error: &Error) -> ValidationFailure {
    if error.category() == crate::ErrorCategory::ResourceLimit {
        return ValidationFailure::Error(error.clone());
    }
    ValidationFailure::Detail(format!("XPath {where_}: {error}"))
}

struct BorrowedWorkspace<'a, N: Navigator + ?Sized>(&'a N);

pub(super) trait ValidationWorkspace {
    type Nav: Navigator + ?Sized;

    fn nav(&self) -> &Self::Nav;
    fn append_document(&mut self, doc: &ValidationSource) -> ValidationResult<NodeHandle>;
    fn tree_base_uri(&self, _handle: NodeHandle) -> Option<&str> {
        self.nav().base_uri()
    }
}

impl<N: Navigator + ?Sized> ValidationWorkspace for BorrowedWorkspace<'_, N> {
    type Nav = N;

    fn nav(&self) -> &N {
        self.0
    }

    fn append_document(&mut self, _: &ValidationSource) -> ValidationResult<NodeHandle> {
        Err("auxiliary document requires a workspace".into())
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
impl<N: Navigator + ?Sized> ValidationWorkspace for CombinedNavigator<'_, N> {
    type Nav = Self;

    fn nav(&self) -> &Self {
        self
    }

    fn append_document(&mut self, doc: &ValidationSource) -> ValidationResult<NodeHandle> {
        match doc {
            ValidationSource::Shared(doc) => {
                let document = crate::dom::Document::from_document(doc.as_ref())
                    .map_err(crate::Error::from)?;
                CombinedNavigator::append_document(self, &document).map_err(ValidationFailure::from)
            }
            ValidationSource::Navigator { .. } => {
                Err("owned auxiliary navigator requires an owning workspace".into())
            }
        }
    }
}

/// Add each source-backed element-content `<let>` fragment to the evaluation workspace `ws`.
/// Record the workspace `NodeHandle` that becomes the fragment's node-set root.
fn append_fragment_roots<W: ValidationWorkspace>(
    ws: &mut W,
    fragments: &[FragmentDocument],
    frag_roots: &mut Vec<NodeHandle>,
    budget: &MaterializationBudget,
) -> ValidationResult<()> {
    for fragment in fragments {
        let document = fragment.materialize_with_budget(budget)?;
        let appended = ws.append_document(&ValidationSource::Shared(Arc::new(document)))?;
        let appended = crate::dom::NodeRef::new(ws.nav(), appended);
        frag_roots.push(appended.first_child().unwrap_or(appended).handle());
    }
    Ok(())
}

/// Render an assertion message against the matched node, collapsing internal whitespace runs.
fn render_message(
    node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    parts: &[MsgPart],
    ctx: &Context,
    budget: &MaterializationBudget,
) -> ValidationResult<String> {
    let doc = node.document();
    let mut out = MessageText::default();
    for part in parts {
        match part {
            MsgPart::Literal { text, charges } => {
                return Ok(MsgPart::render_literal(text, charges, budget)?);
            }
            MsgPart::Text(text) => out.push_str(text, budget)?,
            MsgPart::ValueOf(xp) => {
                let value = xp
                    .evaluate_with(node, ctx)
                    .map_err(|e| xpath_error("message <value-of>", &e))?;
                out.push_str(&budget.consume_string(value, doc)?, budget)?;
            }
            MsgPart::Name(path) => {
                // §5.4.6: <name> is the name of the context node; <name path="X"/> is the name of
                // the first node selected by X (evaluated at the context node).
                let target = match path {
                    Some(xp) => match xp
                        .evaluate_with(node, ctx)
                        .map_err(|e| xpath_error("message <name path>", &e))?
                    {
                        Value::Nodes(ns) => ns
                            .first()
                            .copied()
                            .map(|handle| crate::dom::NodeRef::new(doc, handle)),
                        _ => None,
                    },
                    None => Some(node),
                };
                if let Some(t) = target
                    && let Some(name) = t.raw_qname()
                {
                    if let Some(prefix) = name.prefix {
                        out.push_str(doc.interner().resolve(prefix), budget)?;
                        out.push_str(":", budget)?;
                    }
                    out.push_str(doc.interner().resolve(name.local), budget)?;
                }
            }
        }
    }
    Ok(out.finish(budget)?)
}

impl Schematron {
    /// Validate over the concrete store behind `main` when it is a native one, so storage
    /// calls can inline, and over `dyn Navigator` otherwise.
    pub(super) async fn validate_navigator_result(
        &self,
        main: &dyn Navigator,
        phase_name: &str,
        resolver: &mut super::doc_validator::Documents,
        output: &super::validation_messages::MessageOutput,
        budget: &MaterializationBudget,
    ) -> ValidationResult<()> {
        match main.storage_native_store() {
            #[cfg(feature = "readwrite-dom")]
            Some(NativeStore::Document(doc)) => {
                self.validate_main(doc, phase_name, resolver, output, budget)
                    .await
            }
            Some(NativeStore::ReadOnly(doc)) => {
                self.validate_main(doc, phase_name, resolver, output, budget)
                    .await
            }
            None => {
                self.validate_main(main, phase_name, resolver, output, budget)
                    .await
            }
        }
    }

    async fn validate_main<N: Navigator + ?Sized>(
        &self,
        main: &N,
        phase_name: &str,
        resolver: &mut super::doc_validator::Documents,
        output: &super::validation_messages::MessageOutput,
        budget: &MaterializationBudget,
    ) -> ValidationResult<()> {
        let phase = self.resolve_phase(phase_name).ok_or_else(|| {
            ValidationFailure::from(format!("unknown validation phase '{phase_name}'"))
        })?;
        let selected_phase = if phase_name == "#DEFAULT" {
            self.default_phase.as_deref().unwrap_or("#ALL")
        } else {
            phase_name
        };
        let needs_workspace = !self.fragments.is_empty()
            || !self.doc_refs.is_empty()
            || self.patterns.iter().any(|p| p.documents.is_some());
        if needs_workspace {
            let workspace = super::validation_navigator::ValidationNavigator::new(
                super::validation_document::ValidationDocument::Borrowed(main.as_navigator()),
                budget,
            )?;
            self.validate_workspace(workspace, &phase, selected_phase, resolver, output, budget)
                .await
        } else {
            self.validate_workspace(
                BorrowedWorkspace(main),
                &phase,
                selected_phase,
                resolver,
                output,
                budget,
            )
            .await
        }
    }

    /// Returns a validator for `doc` in the default phase.
    ///
    /// Yields findings and document requests without changing the document. It accepts any [`Navigator`], also a trait
    /// object or a read-only document. To select a phase or other limits, use
    /// [`Self::validate_with_options`]. The validator performs no I/O. Answer each document
    /// request before you call `next` again. An unanswered request ends the validation with an
    /// error at the next call.
    ///
    /// A failed `assert` or a triggered `report` is a finding, not an error. The findings are
    /// provisional until the iterator returns `None`. The validator keeps the findings of the
    /// main document until all patterns run, so that they come in document order. An
    /// operational error comes once, and then the iterator returns only `None`.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::schematron::{Schematron, ValidationItem, ValidationReport};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let schema = Schematron::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
    ///     r#"<schema><pattern><rule context="item"><assert test="@id">No id.</assert></rule></pattern></schema>"#,
    /// ))?)?
    /// .into_result()?;
    /// let instance = ReadOnlyDocument::parse(StringEventReader::from_str("<list><item/><item id='2'/></list>"))?;
    ///
    /// let mut report = ValidationReport::default();
    /// for item in schema.validate(&instance) {
    ///     match item? {
    ///         ValidationItem::Message(message) => report.extend([message]),
    ///         ValidationItem::Document(request) => request.unavailable()?,
    ///     }
    /// }
    /// assert!(!report.is_valid());
    /// assert_eq!(report.messages().count(), 1);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn validate<'a>(&'a self, doc: &'a dyn Navigator) -> super::DocValidator<'a> {
        self.validate_with_options(doc, super::ValidationOptions::default())
    }

    /// Returns a validator for `doc` configured with `options`.
    ///
    /// Yields findings and document requests using the phase and limits in `options`.
    /// `#DEFAULT` selects the default phase of the schema, or all patterns if it has none.
    /// `#ALL` selects all patterns. Another name selects the phase with that `id`. The limits
    /// count distinct auxiliary URIs and the total bytes of their XML, written as UTF-8. They
    /// do not count `doc`. The validator takes the options by value.
    ///
    /// This method does no evaluation. An unknown phase, an exceeded limit, and an evaluation
    /// error come once from the iterator. Failed assertions stay findings. The
    /// [module documentation](super#select-a-phase) shows an example, and
    /// [`ValidationOptions`](super::ValidationOptions) shows a work limit.
    pub fn validate_with_options<'a>(
        &'a self,
        doc: &'a dyn Navigator,
        options: super::ValidationOptions,
    ) -> super::DocValidator<'a> {
        super::DocValidator::new(self, doc, options)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "keeps requests and ordered finding delivery in one resumable operation"
    )]
    async fn validate_workspace<W: ValidationWorkspace>(
        &self,
        mut workspace: W,
        phase: &ActivePhase<'_>,
        selected_phase: &str,
        resolver: &mut super::doc_validator::Documents,
        output: &super::validation_messages::MessageOutput,
        budget: &MaterializationBudget,
    ) -> ValidationResult<()> {
        let mut frag_roots: Vec<NodeHandle> = Vec::new();
        let mut schema_ctx = self.namespace_context(budget)?;
        {
            budget.charge(self.fragments.len().saturating_mul(size_of::<NodeHandle>()))?;
            // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Fragment slots are charged separately and Vec grows on push; this call only changes initial capacity.")]
            frag_roots.reserve(self.fragments.len());
            append_fragment_roots(&mut workspace, &self.fragments, &mut frag_roots, budget)?;
            for (i, uri) in self.doc_refs.iter().enumerate() {
                let active = match self.doc_ref_owners[i] {
                    DocRefOwner::Global => true,
                    DocRefOwner::Phase(index) => self.phases[index].id == selected_phase,
                    DocRefOwner::Pattern(index) => phase.contains(index),
                };
                if !active {
                    continue;
                }
                let (resolved_uri, base_uri): (Cow<'_, str>, Option<String>) =
                    if let Some(base) = self.doc_ref_base_uris[i].as_deref() {
                        (Cow::Borrowed(uri.as_ref()), Some(base.to_string()))
                    } else if let Some(main_base) = workspace.nav().base_uri() {
                        let target = crate::schema_loading::resolve_location(Some(main_base), uri);
                        (Cow::Owned(target), Some(main_base.to_string()))
                    } else {
                        (Cow::Borrowed(uri.as_ref()), None)
                    };
                let loaded = resolver.resolve(&resolved_uri, base_uri.as_deref()).await?;
                budget.charge(mem::size_of::<NodeHandle>().saturating_add(32))?;
                let value = Value::Nodes(vec![workspace.append_document(&loaded)?]);
                schema_ctx = schema_ctx.with_variable(format_compact!("__sch_doc{i}"), value);
            }
        }
        let root = workspace.nav().root_handle();
        let doc = workspace.nav();
        schema_ctx = self.bind_global_lets(
            crate::dom::NodeRef::new(doc, root),
            phase.lets,
            schema_ctx,
            &frag_roots,
            budget,
        )?;
        let mut global_let_names: SecureSet<&str> = SecureSet::default();
        for (name, _) in self.lets.iter() {
            global_let_names.insert(name.as_str());
        }
        for (name, _) in phase.lets {
            global_let_names.insert(name.as_str());
        }
        let mut inherited_ctx = schema_ctx;

        let mut fired = Vec::new();
        let mut locations = LocationCache::new();
        let mut claimed = ClaimedNodes::default();
        let mut external = Vec::new();
        let mut shared = self.shared_rule_matches(
            crate::dom::NodeRef::new(doc, root),
            phase,
            &frag_roots,
            budget,
        )?;
        for (index, pattern) in self.patterns.iter().enumerate() {
            if !phase.contains(index) {
                continue;
            }
            let doc = workspace.nav();
            // Evaluate each pattern's <let>s once against the unshadowed schema/phase bindings
            // plus any non-shadowing <let>s from earlier patterns. Shadowing a schema/phase
            // binding stays local to this pattern and does not leak to later patterns.
            let pattern_ctx_owned;
            let pattern_ctx = if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "With no pattern lets, the alternate branch clones the immutable Context and executes zero let iterations, then evaluates the same rules.")]
            pattern.lets.is_empty() {
                &inherited_ctx
            } else {
                let mut ctx = inherited_ctx.clone();
                for (name, letval) in &pattern.lets {
                    budget.charge(name.len().saturating_add(mem::size_of::<Value>()))?;
                    let value = Self::eval_let(
                        letval,
                        crate::dom::NodeRef::new(doc, root),
                        &ctx,
                        &frag_roots,
                    )?;
                    if !global_let_names.contains(name.as_str()) {
                        inherited_ctx = inherited_ctx.with_variable(name, value.clone());
                    }
                    ctx = ctx.with_variable(name, value);
                }
                pattern_ctx_owned = ctx;
                &pattern_ctx_owned
            };
            if let Some(docs_xp) = &pattern.documents {
                let uris = Self::document_uri_requests(
                    &workspace,
                    root,
                    docs_xp,
                    pattern.documents_base_uri.as_deref(),
                    pattern_ctx,
                    budget,
                )?;
                external.push((pattern, uris, pattern_ctx.clone()));
            } else {
                let precomputed = shared.as_mut().map(|matches| {
                    &mut matches[self.rule_offsets[index]..self.rule_offsets[index + 1]]
                });
                self.run_pattern_rules(
                    crate::dom::NodeRef::new(doc, root),
                    (pattern, precomputed),
                    &RuleEnv {
                        base_ctx: pattern_ctx,
                        frag_roots: &frag_roots,
                        budget,
                    },
                    &mut fired,
                    &mut locations,
                    &mut claimed,
                )?;
            }
        }
        let doc = workspace.nav();
        fired.sort_by(|(a, _), (b, _)| doc.document_order(*a, *b));
        for (_, message) in fired {
            output.deliver(message).await;
        }
        // Auxiliary checks follow main findings. Resume in-place after each request:
        // previously evaluated rules and emitted messages are never replayed.
        for (pattern, uris, pattern_ctx) in external {
            for (uri, base_uri) in uris {
                let ext = resolver.resolve(&uri, base_uri.as_deref()).await?;
                let ext_root = workspace.append_document(&ext)?;
                let ext_ctx = pattern_ctx.clone().with_context_root(ext_root);
                let mut ext_fired = Vec::new();
                let ws = workspace.nav();
                self.run_pattern_rules(
                    crate::dom::NodeRef::new(ws, ext_root),
                    (pattern, None),
                    &RuleEnv {
                        base_ctx: &ext_ctx,
                        frag_roots: &frag_roots,
                        budget,
                    },
                    &mut ext_fired,
                    &mut locations,
                    &mut claimed,
                )?;
                ext_fired.sort_by(|(a, _), (b, _)| ws.document_order(*a, *b));
                for (_, message) in ext_fired {
                    output.deliver(message).await;
                }
            }
        }
        Ok(())
    }

    fn bind_global_lets(
        &self,
        root: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        phase_lets: &[SchLet],
        mut ctx: Context,
        frag_roots: &[NodeHandle],
        budget: &MaterializationBudget,
    ) -> ValidationResult<Context> {
        // The pre-loaded `document()` node-sets are in scope for schema and phase bindings.
        for (name, letval) in self.lets.iter() {
            budget.charge(name.len().saturating_add(mem::size_of::<Value>()))?;
            let value = Self::eval_let(letval, root, &ctx, frag_roots)?;
            ctx = ctx.with_variable(name, value);
        }
        for (name, letval) in phase_lets {
            budget.charge(name.len().saturating_add(mem::size_of::<Value>()))?;
            let value = Self::eval_let(letval, root, &ctx, frag_roots)?;
            ctx = ctx.with_variable(name, value);
        }
        Ok(ctx)
    }

    fn namespace_context(&self, budget: &MaterializationBudget) -> ValidationResult<Context> {
        for (prefix, uri) in self.namespaces.iter() {
            budget.charge(prefix.len().saturating_add(uri.len()))?;
        }
        let context = Context::new()
            .with_shared_namespaces(&self.namespace_environment)
            .with_materialization_budget(budget);
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Pure unmetered XPath step-resolution memoization cache; disabling it preserves all evaluation results and budget charges.")]
        context.enable_resolved_test_cache();
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Pure unmetered XPath name-test memoization cache; disabling it preserves all evaluation results and budget charges.")]
        context.enable_name_test_cache();
        Ok(context)
    }

    /// The URIs and active base URIs named by a pattern's `@documents` expression.
    /// A node-set resolves each node's string value against that node's base URI (falling back to
    /// the pattern's schema base URI). A scalar value resolves against the pattern's schema base
    /// URI (falling back to the main document's base URI).
    fn document_uri_requests<W: ValidationWorkspace>(
        workspace: &W,
        root: NodeHandle,
        docs_xp: &XPath,
        schema_base_uri: Option<&str>,
        ctx: &Context,
        budget: &MaterializationBudget,
    ) -> ValidationResult<Vec<(String, Option<String>)>> {
        let doc = workspace.nav();
        let root_ref = crate::dom::NodeRef::new(doc, root);
        match docs_xp
            .evaluate_with(root_ref, ctx)
            .map_err(|e| xpath_error("pattern @documents", &e))?
        {
            Value::Nodes(ns) => {
                budget.charge(
                    ns.len()
                        .saturating_mul(mem::size_of::<(String, Option<String>)>()),
                )?;
                let mut out = Vec::with_capacity(ns.len());
                for &n in &ns {
                    let node_ref = crate::dom::NodeRef::new(doc, n);
                    let mut uri = budget.node_string(node_ref)?;
                    let active_base =
                        crate::schema_loading::node_base_uri(node_ref, workspace.tree_base_uri(n))
                            .or_else(|| schema_base_uri.map(ToString::to_string));
                    if let Some(base) = active_base.as_deref() {
                        budget.charge(base.len().saturating_add(uri.len()).saturating_mul(2))?;
                        uri = crate::schema_loading::resolve_location(Some(base), &uri);
                    }
                    out.push((uri, active_base));
                }
                Ok(out)
            }
            v => {
                let mut uri = budget.consume_string(v, doc)?;
                let active_base = schema_base_uri
                    .or_else(|| workspace.tree_base_uri(root))
                    .map(ToString::to_string);
                if let Some(base) = active_base.as_deref() {
                    budget.charge(base.len().saturating_add(uri.len()).saturating_mul(2))?;
                    uri = crate::schema_loading::resolve_location(Some(base), &uri);
                }
                Ok(vec![(uri, active_base)])
            }
        }
    }

    /// The URIs named by a pattern's `@documents` expression, evaluated against the source root.
    /// A node-set yields each node's string value. Any other value yields its string value.
    #[cfg(test)]
    fn document_uris(
        root: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        docs_xp: &XPath,
        base_uri: Option<&str>,
        ctx: &Context,
        budget: &MaterializationBudget,
    ) -> ValidationResult<Vec<String>> {
        let doc = root.document();
        let mut uris = match docs_xp
            .evaluate_with(root, ctx)
            .map_err(|e| xpath_error("pattern @documents", &e))?
        {
            Value::Nodes(ns) => {
                budget.charge(ns.len().saturating_mul(mem::size_of::<String>()))?;
                ns.iter()
                    .map(|&n| {
                        budget
                            .node_string(crate::dom::NodeRef::new(doc, n))
                            .map_err(ValidationFailure::from)
                    })
                    .collect::<ValidationResult<Vec<_>>>()?
            }
            v => vec![budget.consume_string(v, doc)?],
        };
        if let Some(base) = base_uri {
            for uri in &mut uris {
                budget.charge(base.len().saturating_add(uri.len()).saturating_mul(2))?;
                *uri = crate::schema_loading::resolve_location(Some(base), uri);
            }
        }
        Ok(uris)
    }

    /// Match the shared rule contexts of every active pattern in one walk of the source document.
    /// Returns `None` when the patterns must evaluate their contexts instead: with fragments,
    /// or below the storage root.
    fn shared_rule_matches(
        &self,
        root: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        phase: &ActivePhase<'_>,
        frag_roots: &[NodeHandle],
        budget: &MaterializationBudget,
    ) -> ValidationResult<Option<Vec<Option<Vec<NodeHandle>>>>> {
        let doc = root.document();
        if !frag_roots.is_empty()
            || root != crate::dom::NodeRef::from_position(doc, doc.storage_root())
        {
            return Ok(None);
        }

        Ok(self
            .shared_contexts
            .collect_rules(root, budget, |pattern| phase.contains(pattern))?)
    }

    /// Apply a pattern's rules to `doc` (rooted at `root`): each node is handled by the first rule
    /// whose context matches it. `precomputed` holds the shared matches of the pattern's rules.
    fn run_pattern_rules(
        &self,
        root: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        (pattern, mut precomputed): (&Pattern, Option<&mut [Option<Vec<NodeHandle>>]>),
        env: &RuleEnv<'_>,
        fired: &mut Vec<(NodeHandle, ValidationMessage)>,
        locations: &mut LocationCache,
        claimed: &mut ClaimedNodes,
    ) -> ValidationResult<()> {
        let doc = root.document();
        let rules = &pattern.rules;
        let ctx = env.base_ctx;
        // A set, not a `Vec` scan: "first matching rule wins" has to test every matched node
        // against every previously claimed one, which is Θ(nodes²) with a linear scan and is
        // reachable from document size alone.
        claimed.clear();
        for (index, rule) in rules.iter().enumerate() {
            let matched = if let Some(nodes) = precomputed
                .as_deref_mut()
                .and_then(|matches| matches[index].take())
            {
                nodes
            } else {
                let value = rule
                    .context
                    .evaluate_with(root, ctx)
                    .map_err(|e| xpath_error("rule @context", &e))?;
                let Value::Nodes(nodes) = value else {
                    continue;
                };
                nodes
            };
            for node in matched {
                if !claimed.insert(node) {
                    continue;
                }
                self.check_rule(
                    crate::dom::NodeRef::new(doc, node),
                    rule,
                    env,
                    fired,
                    locations,
                )?;
            }
        }
        Ok(())
    }

    /// Resolves a phase name (`#DEFAULT`, `#ALL`, or a declared phase ID) to an [`ActivePhase`].
    ///
    /// - Returns `None` for an unknown phase name, which callers report as a validation error.
    /// - Returns `Some(ActivePhase { active: None, .. })` for `#ALL` (or `#DEFAULT` when the
    ///   schema declares no `defaultPhase`), selecting every pattern.
    /// - Returns `Some(ActivePhase { active: Some(ids), .. })` for a declared phase. An empty
    ///   `ids` slice represents a known phase with no active patterns, which runs zero patterns
    ///   and produces an empty (valid) report.
    pub(super) fn resolve_phase(&self, phase: &str) -> Option<ActivePhase<'_>> {
        let phase = if phase == "#DEFAULT" {
            self.default_phase.as_deref().unwrap_or("#ALL")
        } else {
            phase
        };
        if phase == "#ALL" {
            return Some(ActivePhase {
                active: None,
                patterns: &self.patterns,
                lets: &[],
            });
        }
        self.phases
            .iter()
            .find(|p| p.id == phase)
            .map(|p| ActivePhase {
                active: Some(&p.active),
                patterns: &self.patterns,
                lets: &p.lets,
            })
    }

    /// Evaluate a rule's assertions against one matched `node`.
    /// `env.base_ctx` contains schema-level variables and namespaces, identical for every matched node.
    /// If the rule declares no `<let>`, reuse this context without copying variables or rebuilding it for each node.
    fn check_rule(
        &self,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        rule: &Rule,
        env: &RuleEnv<'_>,
        out: &mut Vec<(NodeHandle, ValidationMessage)>,
        locations: &mut LocationCache,
    ) -> ValidationResult<()> {
        // Rule-level variables extend the schema-level ones, evaluated at the matched node. Without
        // any, the schema-level context is reused as-is.
        let extended_ctx;
        let ctx: &Context = if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "With no rule lets the alternate branch only clones the shared context and binds nothing.")]
        rule.lets.is_empty() {
            env.base_ctx
        } else {
            let mut ctx = env.base_ctx.clone();
            for (name, letval) in &rule.lets {
                env.budget
                    .charge(name.len().saturating_add(mem::size_of::<Value>()))?;
                let value = Self::eval_let(letval, node, &ctx, env.frag_roots)?;
                ctx = ctx.with_variable(name, value);
            }
            extended_ctx = ctx;
            &extended_ctx
        };
        for a in &rule.assertions {
            env.budget.charge_work(1)?;
            let holds = a
                .test
                .evaluate_boolean_with(node, ctx)
                .map_err(|e| xpath_error("assertion/report @test", &e))?;
            let fired = match a.kind {
                // An assert *fires* (is reported) when its test is false.
                AssertKind::Assert => !holds,
                // A report fires when its test is true.
                AssertKind::Report => holds,
            };
            if fired {
                let budget = env.budget;
                budget.charge(
                    mem::size_of::<NodeHandle>()
                        .saturating_add(ValidationMessage::MATERIALIZATION_BYTES)
                        .saturating_add(a.test_src.len())
                        .saturating_add(a.id.as_deref().map_or(0, str::len))
                        .saturating_add(a.role.as_deref().map_or(0, str::len)),
                )?;
                // Render referenced fragments in reference order, including repeated IDs.
                let diagnostics = a
                    .diagnostics
                    .slots()
                    .iter()
                    .map(|&index| self.diagnostic(index))
                    .map(|(id, lang, parts)| {
                        budget.charge(
                            Diagnostic::MATERIALIZATION_BYTES
                                .saturating_add(id.len())
                                .saturating_add(lang.as_deref().map_or(0, str::len)),
                        )?;
                        Ok(Diagnostic::new(
                            Arc::clone(id),
                            render_message(node, parts, ctx, budget)?,
                            lang.as_ref().map(Arc::clone),
                        ))
                    })
                    .collect::<ValidationResult<Vec<_>>>()?;
                let properties = a
                    .properties
                    .slots()
                    .iter()
                    .map(|&index| self.property(index))
                    .map(|(id, parts)| {
                        budget.charge(Property::MATERIALIZATION_BYTES.saturating_add(id.len()))?;
                        Ok(Property::new(
                            Arc::clone(id),
                            render_message(node, parts, ctx, budget)?,
                        ))
                    })
                    .collect::<ValidationResult<Vec<_>>>()?;
                if
                // #[gamma::skip(cond.always_true, cond.always_false, cond.negate, relational.eq_to_ne, literal.int_increment, tag="equivalent", reason="This condition only preallocates an output Vec; the following push always stores the same fired assertion.")]
                out.capacity() == 0 {
                    // Size for one finding per pattern so typical runs never regrow.
                    // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="The following push grows the output Vec when needed; reservation does not affect findings or their order.")]
                    out.reserve(self.patterns.len());
                }
                out.push((
                    node.handle(),
                    ValidationMessage::new(
                        match a.kind {
                            AssertKind::Assert => MessageKind::Assert,
                            AssertKind::Report => MessageKind::Report,
                        },
                        a.id.as_ref().map(Arc::clone),
                        a.role.as_ref().map(Arc::clone),
                        Arc::clone(&a.test_src),
                        locations.render(node, budget)?,
                        render_message(node, &a.message, ctx, budget)?,
                        diagnostics,
                        properties,
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Evaluate a `<let>` binding to its value: an `@value` expression against `node`, or an
    /// element-content fragment (§5.4.5 clause 2) as the node-set of its folded workspace root.
    fn eval_let(
        letval: &LetValue,
        node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        ctx: &Context,
        frag_roots: &[NodeHandle],
    ) -> ValidationResult<Value> {
        match letval {
            LetValue::Expr(xp) => xp
                .evaluate_with(node, ctx)
                .map_err(|e| xpath_error("<let> @value", &e)),
            LetValue::Fragment(id) => frag_roots
                .get(*id as usize)
                .map(|&root| Value::Nodes(vec![root]))
                .ok_or_else(|| format!("missing <let> fragment with id {id}").into()),
        }
    }
}

/// Nodes that an earlier rule of a pattern already handled.
///
/// Nodes of the first node's document live in a bitset over their arena index. Nodes of any
/// other document fall back to an ordered set.
#[derive(Default)]
struct ClaimedNodes {
    owner: Option<NodeHandle>,
    bits: Vec<u64>,
    foreign: BTreeSet<NodeHandle>,
}

impl ClaimedNodes {
    /// Forget every claim but keep the bitset's allocation for the next pattern.
    fn clear(&mut self) {
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Both claim sets are cleared; retaining the old provenance changes only whether the next document uses the bitset or the full-handle ordered set, which answer identical membership queries.")]
        self.owner = None;
        self.bits.clear();
        self.foreign.clear();
    }

    /// Claim `node`, returning whether no earlier rule claimed it.
    fn insert(&mut self, node: NodeHandle) -> bool {
        let owner = *self.owner.get_or_insert(node);
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "The ordered set keys full provenance-qualified handles and preserves all claim results when used for every document instead of the first document's bitset.")]
        !node.same_provenance(owner) {
            return self.foreign.insert(node);
        }
        let index = node.index();
        let word = index / 64;
        if word >= self.bits.len() {
            self.bits.resize(
                word +
                // #[gamma::skip(literal.int_increment, tag="equivalent", reason="One extra zero word changes only private spare bitset storage. Claiming still tests and sets the identical word/bit; unused bits stay zero, resize preserves them, and clear discards them. NodeHandle indices are u32, so index/64+2 cannot overflow usize on supported 32/64-bit targets.")]
                1,
                0,
            );
        }
        let bit = 1_u64 << (index % 64);
        let fresh = self.bits[word] & bit == 0;
        self.bits[word] |= bit;
        fresh
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test fixtures must compile and parse")]

    use crate::schematron::ValidationOptions;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;
    use core::mem;

    #[test]
    #[cfg(feature = "std")]
    fn dec12_shared_rule_matches_declines_fragments_and_subtree_roots() {
        use crate::dom::{Document, NodeSource};
        use crate::stream::adapters::StringEventReader;
        use crate::xpath::MaterializationBudget;
        let source = format!(
            "<schema>{}</schema>",
            "<pattern><rule context='item'><report test='true()'>hit</report></rule></pattern>"
                .repeat(16)
        );
        let schema = crate::schematron::test_compile::compile_schema(source, |_| None).unwrap();
        let document = Document::parse(StringEventReader::from_str("<r><item/></r>")).unwrap();
        let phase = schema.resolve_phase("#ALL").unwrap();
        let root = document.root().as_node();
        let subtree = document.document_element().unwrap().as_node();
        assert!(
            schema
                .shared_rule_matches(root, &phase, &[], &MaterializationBudget::default())
                .unwrap()
                .is_some()
        );
        assert!(
            schema
                .shared_rule_matches(subtree, &phase, &[], &MaterializationBudget::new(0))
                .unwrap()
                .is_none()
        );
        assert!(
            schema
                .shared_rule_matches(
                    root,
                    &phase,
                    &[document.storage_handle(document.storage_root())],
                    &MaterializationBudget::new(0)
                )
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn dec10_late_phase_let_returns_its_exact_materialization_limit_before_binding() {
        let schema = crate::schematron::test_compile::compile_schema(
            "<schema><phase id='selected'><let name='phasebound' value='42'/><active pattern='p'/></phase><pattern id='p'/></schema>",
            |_| None,
        )
        .unwrap();
        let document = crate::dom::Document::parse(
            crate::stream::adapters::StringEventReader::from_str("<r/>"),
        )
        .unwrap();
        assert!(schema.lets.is_empty());
        assert_eq!(schema.phases[0].lets.len(), 1);
        let required = "phasebound".len() + mem::size_of::<crate::xpath::Value>();
        for allowance in [required - 1, required] {
            let budget = super::MaterializationBudget::new(allowance);
            let result = schema.bind_global_lets(
                document.root().as_node(),
                &schema.phases[0].lets,
                crate::xpath::Context::new(),
                &[],
                &budget,
            );
            if allowance == required {
                let context = result.expect("the phase binding fits exactly");
                assert_eq!(
                    crate::xpath::XPath::compile("$phasebound")
                        .unwrap()
                        .evaluate_with(document.root().as_node(), &context)
                        .unwrap(),
                    crate::xpath::Value::Num(42.0)
                );
            } else {
                assert!(matches!(
                    result,
                    Err(super::ValidationFailure::Error(error))
                        if error.category() == crate::ErrorCategory::ResourceLimit
                ));
            }
        }
    }

    #[test]
    fn a_referenced_diagnostic_without_language_uses_only_its_actual_materialization_bytes() {
        let schema = crate::schematron::test_compile::compile_schema(
            "<schema><pattern><rule context='r'><report test='true()' diagnostics='d'>value</report></rule></pattern><diagnostics><diagnostic id='d'>detail</diagnostic></diagnostics></schema>",
            |_| None,
        ).unwrap();
        let document = crate::dom::Document::parse(
            crate::stream::adapters::StringEventReader::from_str("<r/>"),
        )
        .unwrap();
        let node = document.document_element().unwrap().as_node();
        let required = mem::size_of::<crate::dom::NodeHandle>()
            + super::ValidationMessage::MATERIALIZATION_BYTES
            + "true()".len()
            + 2 * "value".len()
            + "/*[local-name()='r'][namespace-uri()=''][1]".len()
            + super::Diagnostic::MATERIALIZATION_BYTES
            + "d".len()
            + 2 * "detail".len();
        for allowance in [required - 1, required] {
            let budget = super::MaterializationBudget::new(allowance);
            let context = crate::xpath::Context::new();
            let environment = super::RuleEnv {
                base_ctx: &context,
                frag_roots: &[],
                budget: &budget,
            };
            let mut locations = super::LocationCache::default();
            locations
                .get(node, &super::MaterializationBudget::default())
                .unwrap();
            let mut output = Vec::new();
            let result = schema.check_rule(
                node,
                &schema.patterns[0].rules[0],
                &environment,
                &mut output,
                &mut locations,
            );
            if allowance == required {
                result.expect("the complete diagnostic fits exactly");
                assert_eq!(output[0].1.text(), "value");
                assert_eq!(output[0].1.diagnostics()[0].text(), "detail");
            } else {
                assert!(
                    matches!(result, Err(super::ValidationFailure::Error(error)) if error.category() == crate::ErrorCategory::ResourceLimit)
                );
            }
        }
    }

    #[test]
    fn a_global_let_returns_its_name_and_value_materialization_limit_before_binding() {
        let schema = crate::schematron::test_compile::compile_schema(
            "<schema><let name='bound' value='42'/><pattern/></schema>",
            |_| None,
        )
        .unwrap();
        let document = crate::dom::Document::parse(
            crate::stream::adapters::StringEventReader::from_str("<r/>"),
        )
        .unwrap();
        let budget = super::MaterializationBudget::new(
            "bound".len() + mem::size_of::<crate::xpath::Value>() - 1,
        );
        let result = schema.bind_global_lets(
            document.root().as_node(),
            &[],
            crate::xpath::Context::new(),
            &[],
            &budget,
        );
        assert!(matches!(
            result,
            Err(super::ValidationFailure::Error(error)) if error.category() == crate::ErrorCategory::ResourceLimit
        ));
    }

    #[test]
    fn overlapping_rule_claims_and_pattern_resets_work_across_bitset_words_and_documents() {
        let xml = format!("<r>{}</r>", "<item/>".repeat(140));
        let first =
            crate::dom::Document::parse(crate::stream::adapters::StringEventReader::from_str(&xml))
                .unwrap();
        let second =
            crate::dom::Document::parse(crate::stream::adapters::StringEventReader::from_str(&xml))
                .unwrap();
        let mut claimed = super::ClaimedNodes::default();
        for _ in 0..2 {
            for document in [&first, &second] {
                for item in document
                    .document_element()
                    .unwrap()
                    .as_node()
                    .child_elements()
                {
                    let handle = item.as_node().handle();
                    assert!(claimed.insert(handle), "first rule must claim each item");
                    assert!(!claimed.insert(handle), "later rules must not reclaim it");
                }
            }
            claimed.clear();
        }
    }

    #[test]
    fn unnamed_assertion_metadata_does_not_invent_identifier_or_role_byte_charges() {
        let schema = crate::schematron::test_compile::compile_schema("<schema><pattern><rule context='r'><report test='true()'>value</report></rule></pattern></schema>", |_| None).expect("schema");
        let document = crate::dom::Document::parse(
            crate::stream::adapters::StringEventReader::from_str("<r/>"),
        )
        .expect("instance");
        let node = document.document_element().expect("root").as_node();
        let required = mem::size_of::<crate::dom::NodeHandle>()
            + super::ValidationMessage::MATERIALIZATION_BYTES
            + "true()".len()
            + 2 * "value".len()
            + "/*[local-name()='r'][namespace-uri()=''][1]".len();
        for allowance in [required - 1, required] {
            let budget = super::MaterializationBudget::new(allowance);
            let context = crate::xpath::Context::new();
            let environment = super::RuleEnv {
                base_ctx: &context,
                frag_roots: &[],
                budget: &budget,
            };
            let mut locations = super::LocationCache::default();
            locations
                .get(node, &super::MaterializationBudget::default())
                .expect("precomputed location");
            let mut output = Vec::new();
            let result = schema.check_rule(
                node,
                &schema.patterns[0].rules[0],
                &environment,
                &mut output,
                &mut locations,
            );
            if allowance == required {
                result.expect("exact assertion admission");
                assert_eq!(output[0].1.text(), "value");
                assert_eq!(budget.remaining(), 0);
            } else {
                assert!(
                    matches!(result, Err(super::ValidationFailure::Error(error)) if error.category() == crate::ErrorCategory::ResourceLimit)
                );
            }
        }
    }

    #[cfg(feature = "std")]
    #[test]
    fn eligible_shared_rule_contexts_materialize_each_rules_exact_source_matches() {
        let source = format!(
            "<schema>{}</schema>",
            "<pattern><rule context='n'/></pattern>".repeat(16)
        );
        let schema =
            crate::schematron::test_compile::compile_schema(source, |_| None).expect("schema");
        let document = crate::dom::Document::parse(
            crate::stream::adapters::StringEventReader::from_str("<r><n/><n/></r>"),
        )
        .expect("instance");
        let root = document.root().as_node();
        let phase = schema.resolve_phase("#ALL").expect("all phase");
        let result = schema
            .shared_rule_matches(root, &phase, &[], &super::MaterializationBudget::default())
            .expect("shared matches");
        {
            let expected: Vec<_> = document
                .document_element()
                .expect("element")
                .as_node()
                .child_elements()
                .map(|element| element.as_node().handle())
                .collect();
            let matches = result.expect("eligible shared matcher");
            assert_eq!(matches.len(), 16);
            for matched in matches {
                assert_eq!(matched.expect("indexed rule"), expected);
            }
            schema
                .shared_rule_matches(root, &phase, &[], &super::MaterializationBudget::new(0))
                .expect_err("shared-context allocation is unfunded");
        }
    }
    #[test]
    fn dense_claims_keep_one_bit_per_source_position_across_machine_word_boundaries() {
        let xml = format!("<r>{}</r>", "<n/>".repeat(16_381));
        let document =
            crate::dom::Document::parse(crate::stream::adapters::StringEventReader::from_str(&xml))
                .expect("dense source");
        let mut claimed = super::ClaimedNodes::default();
        for position in 0..crate::dom::NodeSource::storage_len(&document) {
            assert!(claimed.insert(crate::dom::NodeSource::storage_handle(&document, position)));
        }
        for position in [0, 62, 63, 64, 126, 127, 128, 16_383] {
            assert!(
                !claimed.insert(crate::dom::NodeSource::storage_handle(&document, position)),
                "duplicate position {position}"
            );
        }
        assert!(claimed.bits.capacity() * mem::size_of::<u64>() <= 2048);
    }

    #[test]
    fn qualified_message_names_charge_prefix_separator_and_joined_text_exactly() {
        let document =
            crate::dom::Document::parse(crate::stream::adapters::StringEventReader::from_str(
                "<prefix:root xmlns:prefix='urn:p'/>",
            ))
            .expect("qualified document");
        let node = document.document_element().expect("root").as_node();
        let required = 2 * "prefix:root".len();
        for allowance in 0..=required {
            let result = super::render_message(
                node,
                &[super::MsgPart::Name(None)],
                &crate::xpath::Context::new(),
                &crate::xpath::MaterializationBudget::new(allowance),
            );
            if allowance == required {
                assert_eq!(
                    result.expect("exact qualified name admission"),
                    "prefix:root"
                );
            } else {
                assert!(
                    matches!(result, Err(super::ValidationFailure::Error(error)) if error.category() == crate::ErrorCategory::ResourceLimit)
                );
            }
        }
    }

    #[test]
    fn pattern_document_uris_charge_node_slots_and_both_base_uri_copies_exactly() {
        let document = crate::dom::Document::parse(
            crate::stream::adapters::StringEventReader::from_str("<r href='aux.xml'/>"),
        )
        .expect("source");
        let root = document.root().as_node();
        for (expression, base, expected, required) in [
            (
                "'aux.xml'",
                Some("https://example.test/a/main.xml"),
                "https://example.test/a/aux.xml",
                2 * ("https://example.test/a/main.xml".len() + "aux.xml".len()),
            ),
            (
                "/r/@href",
                None,
                "aux.xml",
                mem::size_of::<String>() + "aux.xml".len(),
            ),
        ] {
            let expression = crate::xpath::XPath::compile(expression).expect("expression");
            for allowance in [0, required - 1, required] {
                let result = super::Schematron::document_uris(
                    root,
                    &expression,
                    base,
                    &crate::xpath::Context::new(),
                    &crate::xpath::MaterializationBudget::new(allowance),
                );
                if allowance == required {
                    assert_eq!(result.expect("exact URI admission"), [expected]);
                } else {
                    assert!(
                        matches!(result, Err(super::ValidationFailure::Error(error)) if error.category() == crate::ErrorCategory::ResourceLimit)
                    );
                }
            }
        }
    }

    #[test]
    fn document_uri_requests_charge_exact_node_and_scalar_budgets_and_preserve_doc_ref_base_uri() {
        let document = crate::dom::Document::parse(
            crate::stream::adapters::StringEventReader::from_str("<r href='aux.xml'/>"),
        )
        .expect("source");
        let base = "https://example.test/dir/schema.sch";

        // Value::Nodes branch with schema_base_uri: charges slot + node_string + 2 * (base + uri).
        let node_expr = crate::xpath::XPath::compile("/r/@href").expect("node expr");
        let node_required = mem::size_of::<(String, Option<String>)>()
            + "aux.xml".len()
            + 2 * (base.len() + "aux.xml".len());
        let workspace = CombinedNavigator::new(&document).expect("workspace");
        let root = workspace.root_handle();
        for allowance in [0, node_required - 1, node_required] {
            let budget = super::MaterializationBudget::new(allowance);
            let result = super::Schematron::document_uri_requests(
                &workspace,
                root,
                &node_expr,
                Some(base),
                &crate::xpath::Context::new(),
                &budget,
            );
            if allowance == node_required {
                let uris = result.expect("exact node request admission");
                assert_eq!(
                    uris,
                    [(
                        String::from("https://example.test/dir/aux.xml"),
                        Some(String::from(base))
                    )]
                );
                assert_eq!(budget.remaining(), 0);
            } else {
                assert!(
                    matches!(result, Err(super::ValidationFailure::Error(error)) if error.category() == crate::ErrorCategory::ResourceLimit)
                );
            }
        }

        // Scalar non-string branch (Value::Bool(true)) charges consume_string("true") + 2 * (base + "true").
        let scalar_expr = crate::xpath::XPath::compile("true()").expect("scalar expr");
        let scalar_required = "true".len() + 2 * (base.len() + "true".len());
        for allowance in [0, "true".len() - 1, scalar_required - 1, scalar_required] {
            let budget = super::MaterializationBudget::new(allowance);
            let result = super::Schematron::document_uri_requests(
                &workspace,
                root,
                &scalar_expr,
                Some(base),
                &crate::xpath::Context::new(),
                &budget,
            );
            if allowance == scalar_required {
                let uris = result.expect("exact scalar request admission");
                assert_eq!(
                    uris,
                    [(
                        String::from("https://example.test/dir/true"),
                        Some(String::from(base))
                    )]
                );
                assert_eq!(budget.remaining(), 0);
            } else {
                assert!(
                    matches!(result, Err(super::ValidationFailure::Error(error)) if error.category() == crate::ErrorCategory::ResourceLimit)
                );
            }
        }

        // Static document() call with xml:base on schema propagates Some(base_uri) on the request.
        let schema_doc = crate::dom::ReadOnlyDocument::parse(
            StringEventReader::from_str(
                "<schema xml:base='https://example.test/rules/main.sch'>\
                 <pattern><rule context='r'><report test=\"document('aux.xml')/aux\">ok</report></rule></pattern>\
                 </schema>",
            ),
        )
        .expect("schema");
        let schema = Schematron::compile(schema_doc)
            .expect("compile")
            .into_result()
            .expect("compiled");
        let mut driver = schema.validate(&document);
        let item = driver.next().expect("document request").expect("ok item");
        let base_seen = match item {
            crate::schematron::ValidationItem::Document(req) => {
                assert_eq!(req.location(), "https://example.test/rules/aux.xml");
                req.base_uri().map(ToString::to_string)
            }
            crate::schematron::ValidationItem::Message(_) => None,
        };
        assert_eq!(
            base_seen.as_deref(),
            Some("https://example.test/rules/main.sch")
        );
    }

    #[test]
    fn phase_let_bindings_survive_shadowing_by_an_earlier_pattern() {
        let schema = crate::schematron::test_compile::compile_schema(
            "<schema>\
                <phase id='p'>\
                    <let name='x' value=\"'phase'\"/>\
                    <active pattern='p1'/>\
                    <active pattern='p2'/>\
                </phase>\
                <pattern id='p1'>\
                    <let name='x' value=\"'pattern1'\"/>\
                    <rule context='r'><assert test=\"$x = 'pattern1'\">p1 sees shadow</assert></rule>\
                </pattern>\
                <pattern id='p2'>\
                    <rule context='r'><assert test=\"$x = 'phase'\">p2 must see phase let</assert></rule>\
                </pattern>\
            </schema>",
            |_| None,
        )
        .expect("schema compiles");
        let document =
            Document::parse(StringEventReader::from_str("<r/>")).expect("instance parses");
        let items = schema
            .validate_with_options(&document, ValidationOptions::default().with_phase("p"))
            .collect::<crate::Result<Vec<_>>>()
            .expect("validation succeeds");
        assert!(items.is_empty(), "unexpected findings: {items:?}");
    }
    use super::{
        CombinedNavigator, FragmentDocument, LetValue, MaterializationBudget, MsgPart, Rule,
        Schematron, ValidationMessage, ValidationWorkspace, XPath, append_fragment_roots,
        render_message,
    };
    use crate::dom::Document;
    use crate::dom::LegacyNavigator;
    use crate::schematron::test_support::CollectValidation as _;
    use alloc::string::String;
    use alloc::string::ToString;
    use alloc::sync::Arc;
    use alloc::vec;
    use alloc::vec::Vec;

    #[test]
    #[expect(
        clippy::panic,
        reason = "unexpected validation items fail this protocol test"
    )]
    fn inactive_document_reference_does_not_skip_later_active_references() {
        let schema = crate::schematron::test_compile::compile_schema(
            "<schema><phase id='off'><let name='unused' value=\"document('skip.xml')\"/></phase><phase id='on'><let name='used' value=\"document('needed.xml')\"/><active pattern='p'/></phase><pattern id='p'><rule context='item'><assert test=\"$used/root/@flag = 'ok'\">missing active document</assert></rule></pattern></schema>",
            |_| None,
        ).unwrap();
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<item/>",
        ))
        .unwrap();
        let mut validation = schema.validate_with_options(
            &document,
            crate::schematron::ValidationOptions::new().with_phase("on"),
        );
        let request = match validation.next().expect("active document request").unwrap() {
            crate::schematron::ValidationItem::Document(request) => request,
            crate::schematron::ValidationItem::Message(_) => {
                panic!("the active reference must be loaded before validation")
            }
        };
        assert_eq!(request.location(), "needed.xml");
        request
            .provide(
                Document::parse(crate::stream::adapters::StringEventReader::from_str(
                    "<root flag='ok'/>",
                ))
                .unwrap(),
            )
            .unwrap();
        assert!(validation.next().is_none());
    }

    #[test]
    fn validation_returns_namespace_and_rule_variable_budget_failures() {
        let document = Document::parse(StringEventReader::from_str("<item/>")).unwrap();
        let schema = crate::schematron::test_compile::compile_schema(
            "<schema><ns prefix='p' uri='urn:p'/><pattern><rule context='item'><assert test='true()'>ok</assert></rule></pattern></schema>", |_| None,
        ).unwrap();
        let mut validation = schema.validate_with_options(
            &document,
            crate::schematron::ValidationOptions::new().with_max_work(0),
        );
        assert_eq!(
            validation
                .next()
                .expect("budget failure")
                .unwrap_err()
                .category(),
            crate::ErrorCategory::ResourceLimit
        );
        assert!(validation.next().is_none());

        let schema = crate::schematron::test_compile::compile_schema(
            "<schema><pattern><rule context='item'><let name='variable' value='1'/><assert test='true()'>ok</assert></rule></pattern></schema>", |_| None,
        ).unwrap();
        let budget = MaterializationBudget::new(0);
        let context = crate::xpath::Context::new().with_materialization_budget(&budget);
        let environment = super::RuleEnv {
            base_ctx: &context,
            frag_roots: &[],
            budget: &budget,
        };
        let error = schema
            .check_rule(
                document.document_element().unwrap().as_node(),
                &schema.patterns[0].rules[0],
                &environment,
                &mut Vec::new(),
                &mut super::LocationCache::default(),
            )
            .unwrap_err();
        assert!(
            matches!(error, super::ValidationFailure::Error(error) if error.category() == crate::ErrorCategory::ResourceLimit)
        );
    }

    #[test]
    fn rule_assertion_work_errors_are_returned_before_evaluating_the_test() {
        let document = Document::parse(StringEventReader::from_str("<item/>")).unwrap();
        let schema = crate::schematron::test_compile::compile_schema(
            "<schema><pattern><rule context='item'><assert test='true()'>ok</assert></rule></pattern></schema>", |_| None,
        ).unwrap();
        let budget = MaterializationBudget::default().with_operation_work_budget(
            Arc::new(crate::U64Cell::new(0)),
            "compact rule work limit",
        );
        let context = crate::xpath::Context::new().with_materialization_budget(&budget);
        let environment = super::RuleEnv {
            base_ctx: &context,
            frag_roots: &[],
            budget: &budget,
        };
        let error = schema
            .check_rule(
                document.document_element().unwrap().as_node(),
                &schema.patterns[0].rules[0],
                &environment,
                &mut Vec::new(),
                &mut super::LocationCache::default(),
            )
            .unwrap_err();
        assert!(
            matches!(error, super::ValidationFailure::Error(error) if error.context() == Some("compact rule work limit"))
        );
    }

    #[test]
    fn validation_sources_preserve_shared_and_dynamic_document_identity() {
        let document = Arc::new(Document::parse(StringEventReader::from_str("<root/>")).unwrap());
        let expected = document.root_handle();
        for source in [
            super::ValidationSource::Shared(
                Arc::clone(&document) as crate::schematron::include::SharedNavigator
            ),
            super::ValidationSource::Navigator {
                document,
                base_uri: None,
            },
        ] {
            assert_eq!(source.root().handle(), expected.as_node());
            assert_eq!(
                source.root().child_elements().next().unwrap().local_name(),
                "root"
            );
        }
    }

    #[test]
    fn claimed_nodes_claim_each_node_once_per_document() {
        let first = crate::dom::NodeHandle::fresh_owner().unwrap();
        let other = crate::dom::NodeHandle::fresh_owner().unwrap();
        let mut claimed = super::ClaimedNodes::default();
        assert!(claimed.insert(first.with_index(130)));
        assert!(claimed.insert(first.with_index(2)));
        assert!(claimed.insert(first.with_index(66)));
        assert!(!claimed.insert(first.with_index(130)));
        assert!(claimed.insert(other.with_index(130)));
        assert!(!claimed.insert(other.with_index(130)));
        let third = crate::dom::NodeHandle::fresh_owner().unwrap();
        assert!(claimed.insert(third.with_index(130)));
        assert!(!claimed.insert(third.with_index(130)));
        assert!(!claimed.insert(first.with_index(2)));
        assert!(!claimed.insert(first.with_index(66)));
        claimed.clear();
        assert!(claimed.insert(other.with_index(130)));
        assert!(claimed.insert(first.with_index(2)));
        assert!(!claimed.insert(first.with_index(2)));
    }

    #[test]
    fn append_fragment_roots_folds_preparsed_documents() {
        let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let mut ws = CombinedNavigator::new(&doc).unwrap();
        let root = ws.nav().root_handle();
        let mut roots = Vec::new();
        let frags = vec![
            FragmentDocument::new(
                Document::parse(StringEventReader::from_str("<sch-frag><item/></sch-frag>"))
                    .unwrap(),
            ),
            FragmentDocument::new(
                Document::parse(StringEventReader::from_str("<sch-frag>text</sch-frag>")).unwrap(),
            ),
        ];
        append_fragment_roots(
            &mut ws,
            &frags,
            &mut roots,
            &crate::xpath::MaterializationBudget::default(),
        )
        .unwrap();
        let ws = ws.nav();
        assert_eq!(roots.len(), 2);
        assert_ne!(roots[0], root);
        assert_ne!(roots[1], root);
        assert_eq!(ws.local_name(roots[0]), Some("sch-frag"));
        assert_eq!(ws.string_value(roots[1]), "text");
    }

    #[test]
    fn unknown_phase_is_an_error() {
        let schema = crate::schematron::test_compile::compile_schema(
            r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron"/>"#,
            |_| None,
        )
        .unwrap();
        let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        assert!(
            schema
                .collect_validation_with_options(
                    &doc,
                    &ValidationOptions::new().with_phase("missing")
                )
                .unwrap_err()
                .to_string()
                .contains("unknown validation phase 'missing'")
        );
    }

    #[test]
    fn rendered_name_uses_the_first_selected_node() {
        let doc = Document::parse(StringEventReader::from_str("<r><first/><last/></r>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let parts = vec![MsgPart::Name(Some(XPath::compile("*").unwrap()))];
        assert_eq!(
            render_message(
                crate::dom::NodeRef::new(&doc, root),
                &parts,
                &crate::xpath::Context::new(),
                &crate::xpath::MaterializationBudget::default()
            )
            .unwrap(),
            "first"
        );
    }

    #[test]
    fn message_parts_are_charged_before_concatenation_and_normalization() {
        let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let parts = vec![MsgPart::Text("abc".into()), MsgPart::Text("def".into())];
        let ctx = crate::xpath::Context::new();
        render_message(
            crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
            &parts,
            &ctx,
            &crate::xpath::MaterializationBudget::new(5),
        )
        .expect_err("concatenation exceeds budget");
        render_message(
            crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
            &parts,
            &ctx,
            &crate::xpath::MaterializationBudget::new(11),
        )
        .expect_err("normalization exceeds budget");
        assert_eq!(
            render_message(
                crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
                &parts,
                &ctx,
                &crate::xpath::MaterializationBudget::new(12)
            )
            .unwrap(),
            "abcdef"
        );
    }

    #[test]
    fn failed_expression_and_missing_fragment_lets_are_errors() {
        let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let context = crate::xpath::Context::new();
        let bad_expr = LetValue::Expr(XPath::compile("$missing").unwrap());
        Schematron::eval_let(
            &bad_expr,
            crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
            &context,
            &[],
        )
        .expect_err("unknown variable must fail");
        Schematron::eval_let(
            &LetValue::Fragment(7),
            crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
            &context,
            &[],
        )
        .expect_err("missing fragment must fail");
    }

    #[test]
    fn validation_skips_inactive_patterns_but_reports_failing_rules() {
        let phase_schema = concat!(
            r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">"#,
            r#"<phase id="chosen"><active pattern="second"/></phase>"#,
            r#"<pattern id="first"><rule context="x"><assert test="false()">first</assert></rule></pattern>"#,
            r#"<pattern id="second"><rule context="x"><assert test="false()">second</assert></rule></pattern>"#,
            r#"</schema>"#,
        );
        let compiled =
            crate::schematron::test_compile::compile_schema(phase_schema, |_| None).unwrap();
        let doc = Document::parse(StringEventReader::from_str("<x/>")).unwrap();
        let report = compiled
            .collect_validation_with_options(&doc, &ValidationOptions::new().with_phase("chosen"))
            .unwrap();
        assert_eq!(report.messages().len(), 1);
        assert_eq!(report.messages().next().unwrap().text(), "second");

        let failing_rule_schema = concat!(
            r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron"><pattern>"#,
            r#"<rule context="x"><assert test="false()">reachable</assert></rule>"#,
            r#"</pattern></schema>"#,
        );
        let mut compiled =
            crate::schematron::test_compile::compile_schema(failing_rule_schema, |_| None).unwrap();
        Arc::get_mut(&mut compiled.patterns).unwrap()[0]
            .rules
            .insert(
                0,
                Rule {
                    context: XPath::compile("$missing").unwrap(),
                    context_src: "$missing".into(),
                    lets: Vec::new(),
                    assertions: Vec::new(),
                },
            );
        let error = compiled.collect_validation(&doc).unwrap_err();
        assert!(error.to_string().contains("rule @context"));
    }

    #[test]
    fn claimed_node_does_not_stop_a_rule_from_checking_later_nodes() {
        let schema = concat!(
            r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron"><pattern>"#,
            r#"<rule context="a"><assert test="true()">first</assert></rule>"#,
            r#"<rule context="a | b"><assert test="false()">later</assert></rule>"#,
            r#"</pattern></schema>"#,
        );
        let compiled = crate::schematron::test_compile::compile_schema(schema, |_| None).unwrap();
        let doc = Document::parse(StringEventReader::from_str("<r><a/><b/></r>")).unwrap();
        let report = compiled.collect_validation(&doc).unwrap();
        assert_eq!(
            report
                .messages()
                .map(ValidationMessage::text)
                .collect::<Vec<_>>(),
            ["later"]
        );
    }

    #[test]
    fn external_documents_report_missing_uris_and_sort_messages_in_document_order() {
        let schema = concat!(
            r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">"#,
            r#"<pattern documents="/source/ref">"#,
            r#"<rule context="b"><assert test="false()">b</assert></rule>"#,
            r#"<rule context="a"><assert test="false()">a</assert></rule>"#,
            r#"</pattern></schema>"#,
        );
        let compiled = crate::schematron::test_compile::compile_schema(schema, |_| None).unwrap();
        let source = Document::parse(StringEventReader::from_str(
            "<source><ref>missing.xml</ref><ref>ok.xml</ref></source>",
        ))
        .unwrap();
        let error =
            crate::schematron::test_compile::validate_documents(&compiled, &source, |uri| {
                (uri == "ok.xml").then(|| String::from("<r><a/><b/></r>"))
            })
            .unwrap_err();
        assert!(error.to_string().contains("missing.xml"));

        let report =
            crate::schematron::test_compile::validate_documents(&compiled, &source, |_| {
                Some(String::from("<r><a/><b/></r>"))
            })
            .unwrap();
        assert_eq!(
            report
                .messages()
                .map(ValidationMessage::text)
                .collect::<Vec<_>>(),
            ["a", "b", "a", "b"]
        );
    }

    #[test]
    fn external_pattern_sorts_multiple_fired_nodes_in_document_order() {
        let schema = concat!(
            r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">"#,
            r#"<pattern documents="'external.xml'">"#,
            r#"<rule context="b"><assert test="false()">b</assert></rule>"#,
            r#"<rule context="a"><assert test="false()">a</assert></rule>"#,
            r#"</pattern></schema>"#,
        );
        let compiled = crate::schematron::test_compile::compile_schema(schema, |_| None).unwrap();
        let source = Document::parse(StringEventReader::from_str("<source/>")).unwrap();
        let report =
            crate::schematron::test_compile::validate_documents(&compiled, &source, |uri| {
                (uri == "external.xml").then(|| String::from("<root><a/><b/><a/></root>"))
            })
            .unwrap();
        assert_eq!(
            report
                .messages()
                .map(ValidationMessage::text)
                .collect::<Vec<_>>(),
            ["a", "b", "a"]
        );
    }

    #[test]
    fn external_pattern_reports_dynamic_rule_errors() {
        let schema = concat!(
            r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">"#,
            r#"<pattern documents="'external.xml'">"#,
            r#"<rule context="a"><assert test="false()">a</assert></rule>"#,
            r#"</pattern></schema>"#,
        );
        let mut compiled =
            crate::schematron::test_compile::compile_schema(schema, |_| None).unwrap();
        Arc::get_mut(&mut compiled.patterns).unwrap()[0]
            .rules
            .insert(
                0,
                Rule {
                    context: XPath::compile("$missing").unwrap(),
                    context_src: "$missing".into(),
                    lets: Vec::new(),
                    assertions: Vec::new(),
                },
            );
        let source = Document::parse(StringEventReader::from_str("<source/>")).unwrap();
        let error =
            crate::schematron::test_compile::validate_documents(&compiled, &source, |uri| {
                (uri == "external.xml").then(|| String::from("<root><a/></root>"))
            })
            .unwrap_err();
        assert!(error.to_string().contains("rule @context"));
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod test_validate {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::*;
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;

    #[test]
    fn prepared_namespaces_replay_duplicate_prefix_budget_in_order() {
        let schema = crate::schematron::test_compile::compile_schema(
            "<schema><ns prefix='p' uri='urn:first'/><ns prefix='p' uri='urn:last'/></schema>",
            |_| None,
        )
        .unwrap();
        let exact = "p".len() + "urn:first".len() + "p".len() + "urn:last".len();
        schema
            .namespace_context(&MaterializationBudget::new(exact - 1))
            .unwrap_err();
        for _ in 0..2 {
            let context = schema
                .namespace_context(&MaterializationBudget::new(exact))
                .unwrap();
            assert_eq!(context.namespace("p"), Some("urn:last"));
        }
    }

    #[test]
    fn borrowed_workspace_rejects_auxiliary_documents() {
        use crate::dom::DocumentLoadOptions;

        let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let workspace = BorrowedWorkspace(&doc);
        assert_eq!(workspace.tree_base_uri(doc.root().as_node().handle()), None);
        let with_base = Document::parse_with_options(
            StringEventReader::from_str("<r/>"),
            &DocumentLoadOptions::default().with_base_uri("https://example.test/doc.xml"),
            None,
        )
        .unwrap();
        let mut workspace = BorrowedWorkspace(&with_base);
        assert_eq!(
            workspace.tree_base_uri(with_base.root().as_node().handle()),
            Some("https://example.test/doc.xml")
        );
        assert_eq!(
            workspace
                .append_document(&ValidationSource::Shared(Arc::new(
                    doc.clone_deep().unwrap()
                )))
                .unwrap_err()
                .into_error()
                .context(),
            Some("auxiliary document requires a workspace")
        );
    }
}
