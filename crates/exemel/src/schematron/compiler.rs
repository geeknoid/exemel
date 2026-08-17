//! Compile owned schema navigators into the [`crate::schematron::Schematron`] pattern/rule/assertion model.
//! Compilation expands abstract patterns (`is-a`/`<param>`) and abstract rules (`<extends rule="…"/>`).

use super::CompilationResource;
use core::iter;

use super::compilation_error::CompilationResult as Result;
use crate::NodeKind;
use crate::reader::secure_collections::{Map as SecureMap, Set as SecureSet};
use crate::schematron::include::{SchemaNode, SchemaNodeRef, SchemaSources};
use crate::xpath::XPath;
use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::ToString;
use alloc::sync::Arc;
use alloc::vec::Vec;
use compact_str::CompactString;
use core::cell::RefCell;

use crate::schematron::model::{
    AssertKind, Assertion, FragmentDocument, LetValue, MsgPart, Pattern, Phase, Rule, SchLet,
};
use crate::schematron::schematron::is_schematron_ns;
use crate::schematron::xpath_rewrite::{
    rewrite_context, rewrite_document_calls, subst, undeclared_prefix,
};

/// The maximum nesting depth of `<extends rule="…"/>` references before compilation stops.
/// Expansion uses recursion, so an unbounded chain overflows the native stack.
/// The 64-level limit exceeds the depth needed by real schemas.
const MAX_EXTENDS_DEPTH: usize = 64;
type Document = Arc<SchemaSources>;

/// Whether `elem` has attribute `name` equal to `value`.
fn attr_eq(_doc: &Document, elem: SchemaNodeRef<'_>, name: &str, value: &str) -> bool {
    elem.attribute(name) == Some(value)
}

/// The id of a new `<let>` fragment after `count` others, while ids fit in `u32`.
fn fragment_id(doc: &Document, elem: SchemaNodeRef<'_>, count: usize) -> Result<u32> {
    u32::try_from(count).map_err(|_e| {
        doc.limit_at(
            elem,
            CompilationResource::LetFragments,
            (u32::MAX as usize).saturating_add(1),
        )
    })
}

/// Schema parts collected from the root `<schema>` and included fragments.
#[derive(Default)]
pub(super) struct Acc {
    pub(super) namespaces: Vec<(CompactString, Box<str>)>,
    pub(super) lets: Vec<SchLet>,
    pub(super) patterns: Vec<Pattern>,
    pub(super) phases: Vec<Phase>,
    pub(super) diagnostics: Vec<(CompactString, Option<CompactString>, Vec<MsgPart>)>,
    pub(super) properties: Vec<(CompactString, Vec<MsgPart>)>,
    pub(super) default_phase: Option<CompactString>,
    pub(super) fragments: Vec<FragmentDocument>,
    pub(super) doc_refs: Vec<Box<str>>,
    pub(super) doc_ref_base_uris: Vec<Option<Box<str>>>,
    pub(super) doc_ref_owners: Vec<DocRefOwner>,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum DocRefOwner {
    Global,
    Pattern(usize),
    Phase(usize),
}

/// Process every schema-level child of `root` (a `<schema>` or an included fragment) into `acc`.
pub(super) fn process_schema_root(
    doc: &Document,
    root: SchemaNodeRef<'_>,
    acc: &mut Acc,
) -> Result<()> {
    let compiler = Compiler::new(doc, root)?;
    for child in root.child_elements()? {
        process_schema_element(doc, &compiler, child, acc)?;
    }
    acc.fragments = compiler.fragments.into_inner();
    acc.doc_refs = compiler.doc_refs.into_inner();
    acc.doc_ref_base_uris = compiler.doc_ref_base_uris.into_inner();
    Ok(())
}

/// Dispatch one schema-level element (`<ns>`/`<let>`/`<pattern>`/`<phase>`/`<diagnostics>`) into
/// `acc`. `<include>` elements are expanded before this pass.
fn process_schema_element(
    doc: &Document,
    compiler: &Compiler,
    child: SchemaNodeRef<'_>,
    acc: &mut Acc,
) -> Result<()> {
    if !is_schematron_ns(child.namespace_uri()) {
        return Ok(());
    }
    let start = compiler.doc_refs.borrow().len();
    let mut split = start;
    let owner = match child.local_name() {
        Some("ns") => {
            if let (Some(prefix), Some(uri)) = (child.attribute("prefix"), child.attribute("uri")) {
                acc.namespaces
                    .push((CompactString::from(prefix), Box::from(uri)));
            }
            DocRefOwner::Global
        }
        Some("let") => {
            acc.lets
                .push(compiler.compile_let(child, &SecureMap::default())?);
            DocRefOwner::Global
        }
        Some("pattern") => {
            let index = acc.patterns.len();
            if let Some((pattern, rule_start)) = compiler.compile_pattern(child)? {
                split = rule_start;
                acc.patterns.push(pattern);
            }
            DocRefOwner::Pattern(index)
        }
        Some("phase") => {
            let index = acc.phases.len();
            acc.phases.push(compile_phase(doc, compiler, child)?);
            DocRefOwner::Phase(index)
        }
        Some("diagnostics") => {
            compiler.compile_diagnostics(child, &mut acc.diagnostics)?;
            DocRefOwner::Global
        }
        Some("properties") => {
            compiler.compile_properties(child, &mut acc.properties)?;
            DocRefOwner::Global
        }
        _ => DocRefOwner::Global,
    };
    let end = compiler.doc_refs.borrow().len();
    acc.doc_ref_owners
        .extend(iter::repeat_n(DocRefOwner::Global, split - start));
    acc.doc_ref_owners
        .extend(iter::repeat_n(owner, end - split));
    Ok(())
}

/// Compile a `<phase id="…">`, its `<active pattern="…"/>` references, and phase `<let>`s.
fn compile_phase(
    _doc: &Document,
    compiler: &Compiler<'_>,
    elem: SchemaNodeRef<'_>,
) -> Result<Phase> {
    let id = CompactString::from(elem.attribute("id").unwrap_or(""));
    let mut active = SecureSet::default();
    let mut lets = Vec::new();
    let empty_params = SecureMap::default();
    for child in elem.child_elements()? {
        if is_schematron_ns(child.namespace_uri())
            && child.local_name() == Some("active")
            && let Some(pattern) = child.attribute("pattern")
        {
            active.insert(CompactString::from(pattern));
        } else if is_schematron_ns(child.namespace_uri()) && child.local_name() == Some("let") {
            lets.push(compiler.compile_let(child, &empty_params)?);
        }
    }
    Ok(Phase { id, active, lets })
}

/// Compilation state carrying the abstract patterns and rules that concrete `is-a`/`<extends>`
/// definitions reference.
struct Compiler<'a> {
    doc: &'a Document,
    abstract_patterns: SecureMap<&'a str, SchemaNodeRef<'a>>,
    abstract_rules: SecureMap<&'a str, SchemaNodeRef<'a>>,
    /// Every prefix bound by a schema-level `<ns prefix="…"/>`. A rule `@context` naming any other
    /// prefix cannot select anything, so compilation rejects it.
    declared_prefixes: SecureSet<&'a str>,
    /// Source-backed element-content `<let>` fragments, in `LetValue::Fragment` id order.
    fragments: RefCell<Vec<FragmentDocument>>,
    /// The fragment id of each source `<let>`, shared by every instantiation of that element.
    fragment_ids: RefCell<BTreeMap<SchemaNode, u32>>,
    /// Base-URI-resolved `document('…')` hrefs, in `$__sch_docN` id order.
    doc_refs: RefCell<Vec<Box<str>>>,
    /// Base URIs for each `document('…')` reference in `doc_refs` order.
    doc_ref_base_uris: RefCell<Vec<Option<Box<str>>>>,
}

impl<'a> Compiler<'a> {
    /// Index every abstract `<pattern>`/`<rule>` (by id) reachable from the schema `root`.
    fn new(doc: &'a Document, root: SchemaNodeRef<'a>) -> Result<Self> {
        let mut abstract_patterns = SecureMap::default();
        let mut abstract_rules = SecureMap::default();
        let mut declared_prefixes = SecureSet::default();
        for p in root.child_elements()? {
            if !is_schematron_ns(p.namespace_uri()) {
                continue;
            }
            if p.local_name() == Some("ns")
                && let Some(prefix) = p.attribute("prefix")
            {
                declared_prefixes.insert(prefix);
            }
            if p.local_name() != Some("pattern") {
                continue;
            }
            if attr_eq(doc, p, "abstract", "true")
                && let Some(id) = p.attribute("id")
            {
                abstract_patterns.entry(id).or_insert(p);
            }
            for r in p.child_elements()? {
                if is_schematron_ns(r.namespace_uri())
                    && r.local_name() == Some("rule")
                    && attr_eq(doc, r, "abstract", "true")
                    && let Some(id) = r.attribute("id")
                {
                    abstract_rules.entry(id).or_insert(r);
                }
            }
        }
        Ok(Self {
            doc,
            abstract_patterns,
            abstract_rules,
            declared_prefixes,
            fragments: RefCell::new(Vec::new()),
            fragment_ids: RefCell::new(BTreeMap::new()),
            doc_refs: RefCell::new(Vec::new()),
            doc_ref_base_uris: RefCell::new(Vec::new()),
        })
    }

    fn subst_expr<'s>(
        &self,
        elem: SchemaNodeRef<'a>,
        src: &'s str,
        params: &SecureMap<&str, &str>,
    ) -> Result<Cow<'s, str>> {
        subst(src, params, self.doc.expansion_budget(), elem.location())
    }

    fn rewrite_docs<'s>(&self, elem: SchemaNodeRef<'a>, src: &'s str) -> Result<Cow<'s, str>> {
        rewrite_document_calls(
            src,
            &self.doc_refs,
            &self.doc_ref_base_uris,
            || elem.base_uri(),
            self.doc.expansion_budget(),
            elem.location(),
        )
    }

    fn compile_let(
        &self,
        elem: SchemaNodeRef<'a>,
        params: &SecureMap<&str, &str>,
    ) -> Result<SchLet> {
        let name = elem
            .attribute("name")
            .ok_or_else(|| self.doc.error_at(elem, "<let> without a name"))?;
        let name = CompactString::from(name);
        // §5.4.5: exactly one of `@value` or element content supplies the value.
        if let Some(value) = elem.attribute("value") {
            let value = self.subst_expr(elem, value, params)?;
            // #[gamma::skip(try.propagate_to_unwrap, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
            let value = self.rewrite_docs(elem, &value)?;
            return Ok((name, LetValue::Expr(self.compile_xpath(elem, value)?)));
        }
        // Parameters never reach element content, so every instantiation shares one fragment.
        let mut ids = self.fragment_ids.borrow_mut();
        if let Some(&id) = ids.get(&elem.retain()) {
            return Ok((name, LetValue::Fragment(id)));
        }
        // Element content retains the original source until a validation workspace needs it.
        let fragment = self.doc.fragment(elem)?;
        let mut frags = self.fragments.borrow_mut();
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Every distinct let is reached through SchemaSources::children_with_budget, which charges the shared 100000-step ExpansionBudget before yielding it. A fragment is retained at most once per source node, so frags.len() is below 100000 and its u32 conversion cannot fail in this caller.")]
        let id = fragment_id(self.doc, elem, frags.len())?;
        frags.push(fragment);
        ids.insert(elem.retain(), id);
        Ok((name, LetValue::Fragment(id)))
    }

    /// Compile a concrete `<pattern>`.
    /// Returns `None` for an abstract pattern, a template run only through `is-a`.
    /// An `is-a` pattern copies the referenced abstract pattern's rules and substitutes its `<param>` bindings into every `XPath`.
    fn compile_pattern(&self, elem: SchemaNodeRef<'a>) -> Result<Option<(Pattern, usize)>> {
        let doc = self.doc;
        if attr_eq(doc, elem, "abstract", "true") {
            return Ok(None);
        }
        let id = elem.attribute("id").map(CompactString::from);
        let documents_base_uri = if elem.attribute("documents").is_some() {
            elem.base_uri()?
        } else {
            None
        };
        if let Some(is_a) = elem.attribute("is-a") {
            let &abs = self.abstract_patterns.get(is_a).ok_or_else(|| {
                doc.error_at(
                    elem,
                    "<pattern is-a> references an unknown abstract pattern",
                )
            })?;
            let mut params = SecureMap::default();
            for c in elem.child_elements()? {
                if is_schematron_ns(c.namespace_uri())
                    && c.local_name() == Some("param")
                    && let (Some(name), Some(value)) = (c.attribute("name"), c.attribute("value"))
                {
                    params.entry(name).or_insert(value);
                }
            }
            let mut lets = self.compile_pattern_lets(abs, &params)?;
            lets.extend(self.compile_pattern_lets(elem, &params)?);
            let rule_start = self.doc_refs.borrow().len();
            let mut rules = Vec::new();
            for child in abs.child_elements()? {
                if is_schematron_ns(child.namespace_uri())
                    && child.local_name() == Some("rule")
                    && !attr_eq(doc, child, "abstract", "true")
                {
                    rules.push(self.compile_rule(child, &params)?);
                }
            }
            return Ok(Some((
                Pattern {
                    id,
                    lets,
                    rules,
                    documents: self.compile_documents(elem, &params)?,
                    documents_base_uri,
                },
                rule_start,
            )));
        }
        let empty_params = SecureMap::default();
        let lets = self.compile_pattern_lets(elem, &empty_params)?;
        let rule_start = self.doc_refs.borrow().len();
        let mut rules = Vec::new();
        for child in elem.child_elements()? {
            if is_schematron_ns(child.namespace_uri())
                && child.local_name() == Some("rule")
                && !attr_eq(doc, child, "abstract", "true")
            {
                rules.push(self.compile_rule(child, &empty_params)?);
            }
        }
        Ok(Some((
            Pattern {
                id,
                lets,
                rules,
                documents: self.compile_documents(elem, &empty_params)?,
                documents_base_uri,
            },
            rule_start,
        )))
    }

    /// Compile a pattern's `@documents` expression, if present.
    fn compile_documents(
        &self,
        elem: SchemaNodeRef<'a>,
        params: &SecureMap<&str, &str>,
    ) -> Result<Option<XPath>> {
        elem.attribute("documents")
            .map(|d| {
                let substituted = self.subst_expr(elem, d, params)?;
                let rewritten = self.rewrite_docs(elem, &substituted)?;
                self.compile_xpath(elem, rewritten)
            })
            .transpose()
    }

    fn compile_pattern_lets(
        &self,
        elem: SchemaNodeRef<'a>,
        params: &SecureMap<&str, &str>,
    ) -> Result<Vec<SchLet>> {
        let mut lets = Vec::new();
        for child in elem.child_elements()? {
            if is_schematron_ns(child.namespace_uri()) && child.local_name() == Some("let") {
                lets.push(self.compile_let(child, params)?);
            }
        }
        Ok(lets)
    }

    fn compile_rule(
        &self,
        elem: SchemaNodeRef<'a>,
        params: &SecureMap<&str, &str>,
    ) -> Result<Rule> {
        let doc = self.doc;
        let context_src = elem
            .attribute("context")
            .ok_or_else(|| doc.error_at(elem, "<rule> without a context"))?;
        let context_src = self.subst_expr(elem, context_src, params)?;
        // §6.3: prefixes in a rule's context must be bound by a schema-level `<ns>`. An unbound one
        // silently selects nothing, so every assertion in the rule is skipped and the document is
        // reported valid — a silent validation bypass. Refuse to compile instead (H29). Checked
        // after `subst` so an abstract pattern's `<param>` values are already substituted.
        if let Some(prefix) = undeclared_prefix(&context_src, &self.declared_prefixes) {
            return Err(doc.error_at(
                elem,
                format!("<rule> context uses undeclared namespace prefix '{prefix}'"),
            ));
        }
        // A Schematron context is a pattern; match it by selecting `//context` from the root (an
        // already-absolute context is used as-is).
        let selection = rewrite_context(&context_src);
        let rewritten = self.rewrite_docs(elem, &selection)?;
        let context = self.compile_xpath(elem, rewritten)?;
        let mut lets = Vec::new();
        let mut assertions = Vec::new();
        let mut chain = Vec::new();
        self.collect_rule_body(elem, params, &mut lets, &mut assertions, &mut chain)?;
        Ok(Rule {
            context,
            context_src: context_src.into_owned().into_boxed_str(),
            lets,
            assertions,
        })
    }

    /// Gather a rule's `<let>`/`<assert>`/`<report>` children.
    /// Recursively expand any `<extends rule="…"/>` abstract rule's body.
    ///
    /// `chain` holds the abstract rules currently being expanded.
    /// A rule that appears twice forms a direct or mutual cycle.
    /// Compilation rejects cycles and chains longer than [`MAX_EXTENDS_DEPTH`].
    /// Without these limits, recursion can overflow the native stack and abort the process during compilation.
    /// The href-based `<include>`/`<extends href>` expansion uses a similar guard.
    fn collect_rule_body(
        &self,
        elem: SchemaNodeRef<'a>,
        params: &SecureMap<&str, &str>,
        lets: &mut Vec<SchLet>,
        assertions: &mut Vec<Assertion>,
        chain: &mut Vec<SchemaNodeRef<'a>>,
    ) -> Result<()> {
        // The recursive entry checks before pushing, so a chain can never exceed this limit.
        if chain.len() == MAX_EXTENDS_DEPTH {
            return Err(self.doc.limit_at(
                elem,
                CompilationResource::AbstractRuleDepth,
                MAX_EXTENDS_DEPTH,
            ));
        }
        let doc = self.doc;
        for child in elem.child_elements()? {
            if !is_schematron_ns(child.namespace_uri()) {
                continue;
            }
            match child.local_name() {
                Some("let") => lets.push(self.compile_let(child, params)?),
                Some(kind @ ("assert" | "report")) => {
                    assertions.push(self.compile_assertion(child, kind, params)?);
                }
                Some("extends") => {
                    let rid = child
                        .attribute("rule")
                        .ok_or_else(|| doc.error_at(child, "<extends> without a rule"))?;
                    let &abs = self.abstract_rules.get(rid).ok_or_else(|| {
                        doc.error_at(child, "<extends> references an unknown abstract rule")
                    })?;
                    if chain.contains(&abs) {
                        return Err(
                            doc.error_at(child, "<extends> forms a cycle between abstract rules")
                        );
                    }
                    chain.push(abs);
                    let result = self.collect_rule_body(abs, params, lets, assertions, chain);
                    chain.pop();
                    result?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn compile_assertion(
        &self,
        elem: SchemaNodeRef<'a>,
        kind: &str,
        params: &SecureMap<&str, &str>,
    ) -> Result<Assertion> {
        let doc = self.doc;
        let test_raw = elem
            .attribute("test")
            .ok_or_else(|| doc.error_at(elem, "<assert>/<report> without a test"))?;
        let test_src = self.subst_expr(elem, test_raw, params)?.into_owned();
        let rewritten = self.rewrite_docs(elem, &test_src)?;
        let test = self.compile_xpath(elem, rewritten)?;
        let message = self.compile_message(elem, params)?;
        let diagnostics = elem
            .attribute("diagnostics")
            .map(|s| s.split_whitespace().map(CompactString::from).collect())
            .unwrap_or_default();
        let properties = elem
            .attribute("properties")
            .map(|s| s.split_whitespace().map(CompactString::from).collect())
            .unwrap_or_default();
        Ok(Assertion {
            kind: if kind == "assert" {
                AssertKind::Assert
            } else {
                AssertKind::Report
            },
            test,
            test_src: Arc::from(test_src),
            id: elem.attribute("id").map(Arc::from),
            role: elem.attribute("role").map(Arc::from),
            message,
            diagnostics: super::model::AttachmentRefs::unlinked(diagnostics),
            properties: super::model::AttachmentRefs::unlinked(properties),
        })
    }

    /// Compile mixed message content into parts (text, `<value-of>`, `<name/>`).
    fn compile_message(
        &self,
        elem: SchemaNodeRef<'a>,
        params: &SecureMap<&str, &str>,
    ) -> Result<Vec<MsgPart>> {
        let mut parts = Vec::new();
        for child in elem.children()? {
            match child.kind() {
                NodeKind::Text | NodeKind::CData => {
                    let text = child.node_text().unwrap_or_default();
                    parts.push(MsgPart::Text(text.into_boxed_str()));
                }
                NodeKind::Element if is_schematron_ns(child.namespace_uri()) => {
                    match child.local_name() {
                        Some("value-of") => {
                            if let Some(select) = child.attribute("select") {
                                let substituted = self.subst_expr(child, select, params)?;
                                let rewritten = self.rewrite_docs(child, &substituted)?;
                                parts.push(MsgPart::ValueOf(self.compile_xpath(child, rewritten)?));
                            }
                        }
                        Some("name") => {
                            let path = child
                                .attribute("path")
                                .map(|p| {
                                    let substituted = self.subst_expr(child, p, params)?;
                                    let rewritten = self.rewrite_docs(child, &substituted)?;
                                    self.compile_xpath(child, rewritten)
                                })
                                .transpose()?;
                            parts.push(MsgPart::Name(path));
                        }
                        // Other message elements (e.g. <emph>) contribute their text.
                        _ => parts.push(MsgPart::Text(child.string_value()?.into_boxed_str())),
                    }
                }
                _ => {}
            }
        }
        MsgPart::prepare_literal(&mut parts);
        Ok(parts)
    }

    fn compile_xpath(&self, elem: SchemaNodeRef<'a>, expression: impl AsRef<str>) -> Result<XPath> {
        XPath::compile(expression).map_err(|error| self.doc.error_at(elem, error.to_string()))
    }

    /// Compile a `<diagnostics>` block: each `<diagnostic id="…">` maps to its `xml:lang` and
    /// rendered message parts.
    fn compile_diagnostics(
        &self,
        elem: SchemaNodeRef<'a>,
        out: &mut Vec<(CompactString, Option<CompactString>, Vec<MsgPart>)>,
    ) -> Result<()> {
        let empty_params = SecureMap::default();
        for child in elem.child_elements()? {
            if is_schematron_ns(child.namespace_uri())
                && child.local_name() == Some("diagnostic")
                && let Some(id) = child.attribute("id")
            {
                let lang = child.xml_lang().map(CompactString::from);
                out.push((
                    CompactString::from(id),
                    lang,
                    self.compile_message(child, &empty_params)?,
                ));
            }
        }
        Ok(())
    }

    /// Compile a `<properties>` block: each `<property id="…">` maps to its rendered message parts.
    fn compile_properties(
        &self,
        elem: SchemaNodeRef<'a>,
        out: &mut Vec<(CompactString, Vec<MsgPart>)>,
    ) -> Result<()> {
        let empty_params = SecureMap::default();
        for child in elem.child_elements()? {
            if !is_schematron_ns(child.namespace_uri()) || child.local_name() != Some("property") {
                continue;
            }
            let Some(id) = child.attribute("id") else {
                continue;
            };
            out.push((
                CompactString::from(id),
                self.compile_message(child, &empty_params)?,
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::panic,
        clippy::format_push_string,
        clippy::needless_raw_string_hashes,
        clippy::unwrap_used,
        reason = "test code"
    )]

    use crate::stream::adapters::StringEventReader;
    use alloc::collections::BTreeMap;
    use alloc::format;
    use alloc::string::String;
    use alloc::sync::Arc;
    use alloc::vec::Vec;

    #[test]
    fn compiler_replays_every_nested_expansion_budget_error_and_retains_rule_metadata() {
        let navigator: crate::schematron::include::SharedNavigator = Arc::new(
            crate::dom::ReadOnlyDocument::parse(crate::stream::adapters::StringEventReader::from_str(
                "<schema>\
                 <let name='global' value=\"document('global.xml')\"/>\
                 <phase id='selected'><active pattern='p'/><let name='phase' value=\"document('phase.xml')\"/></phase>\
                 <pattern id='p'><let name='pattern' value=\"document('pattern.xml')\"/>\
                 <rule context='r'><report test=\"document('rule.xml')\" diagnostics='d' properties='p'><emph>A<b>B</b>C</emph></report></rule></pattern>\
                 <diagnostics><diagnostic id='d'><emph>detail</emph></diagnostic></diagnostics>\
                 <properties><property id='p'><emph>property</emph></property></properties>\
                 </schema>"
            )).expect("source")
        );
        let mut completed = false;
        for allowance in 0..16_384 {
            let budget = crate::schematron::expansion_budget::ExpansionBudget::default();
            budget
                .charge(crate::schematron::expansion_budget::MAX_EXPANSION_BYTES - allowance)
                .expect("reserve allowance");
            let result = crate::schematron::include::SchemaSources::new(
                Arc::clone(&navigator),
                BTreeMap::new(),
                budget,
                None,
            )
            .and_then(crate::schematron::Schematron::compile_sources);
            match result {
                Ok(schema) => {
                    assert!(matches!(
                        schema.doc_ref_owners.as_ref(),
                        [
                            super::DocRefOwner::Global,
                            super::DocRefOwner::Phase(0),
                            super::DocRefOwner::Global,
                            super::DocRefOwner::Pattern(0)
                        ]
                    ));
                    assert_eq!(schema.doc_refs.len(), 4);
                    assert_eq!(
                        schema.patterns[0].lets.capacity(),
                        schema.patterns[0].lets.len()
                    );
                    assert_eq!(
                        schema.patterns[0].rules.capacity(),
                        schema.patterns[0].rules.len()
                    );
                    assert_eq!(
                        schema.patterns[0].rules[0].assertions.capacity(),
                        schema.patterns[0].rules[0].assertions.len()
                    );
                    assert!(
                        matches!(schema.patterns[0].rules[0].assertions[0].message.as_slice(), [super::MsgPart::Literal { text, .. }] if &**text == "ABC")
                    );
                    assert_eq!(schema.diagnostics.len(), 1);
                    assert_eq!(schema.properties.len(), 1);
                    completed = true;
                    break;
                }
                Err(error) => assert!(
                    matches!(
                        error,
                        crate::schematron::CompilationError::ResourceLimit {
                            resource: crate::schematron::CompilationResource::ExpansionBytes,
                            ..
                        }
                    ),
                    "allowance {allowance}: {error}"
                ),
            }
        }
        assert!(completed, "a bounded schema must fit the full allowance");
    }

    #[test]
    fn abstract_rule_indexes_never_admit_other_element_kinds_or_concrete_rules() {
        for source in [
            "<schema><pattern><let id='ghost' abstract='true' name='a' value='1'/><rule context='r'><extends rule='ghost'/></rule></pattern></schema>",
            "<schema><pattern><rule id='ghost' context='r'/><rule context='r'><extends rule='ghost'/></rule></pattern></schema>",
        ] {
            let error = crate::schematron::test_compile::compile_schema(source, |_| None)
                .expect_err("only abstract rule elements are indexed");
            assert_eq!(
                error.schema_message().as_deref(),
                Some("<extends> references an unknown abstract rule")
            );
        }
    }

    #[test]
    fn same_namespace_metadata_containers_still_filter_their_expected_child_local_names() {
        let schema = crate::schematron::test_compile::compile_schema(
            "<schema xmlns:f='urn:foreign'><phase id='chosen'><active pattern='p'/><other pattern='q'/></phase>\
             <pattern id='p'><f:let name='ignored' value='$missing'/><rule context='r'/></pattern><pattern id='q'/>\
             <diagnostics><other id='poison'><value-of select='bad('/></other><diagnostic id='d'>valid</diagnostic></diagnostics>\
             <properties><other id='poison'><value-of select='bad('/></other><property id='p'>valid</property></properties></schema>", |_| None
        ).expect("unrecognized metadata children are ignored");
        assert_eq!(schema.phases[0].active.len(), 1);
        assert!(schema.phases[0].active.contains("p"));
        assert!(schema.patterns[0].lets.is_empty());
        assert_eq!(schema.diagnostics.len(), 1);
        assert_eq!(schema.properties.len(), 1);
    }
    use crate::dom::ReadOnlyDocument as Document;
    use crate::schematron::Schematron;

    fn sources(schema: &str) -> super::Document {
        let main: crate::schematron::include::SharedNavigator = Arc::new(
            Document::parse(crate::stream::adapters::StringEventReader::from_str(schema)).unwrap(),
        );
        Arc::new(
            crate::schematron::include::SchemaSources::new(
                main,
                BTreeMap::new(),
                crate::schematron::expansion_budget::ExpansionBudget::default(),
                None,
            )
            .unwrap(),
        )
    }

    fn remaining_bytes(budget: &crate::schematron::expansion_budget::ExpansionBudget) -> usize {
        let mut remaining = 0;
        for bit in (0..usize::BITS).rev() {
            let bytes = 1_usize << bit;
            if budget.charge(bytes).is_ok() {
                remaining += bytes;
            }
        }
        remaining
    }

    #[test]
    fn compiler_index_and_rule_body_return_expansion_errors() {
        let schema = "<schema><pattern><rule context='item'><assert test='true()'>ok</assert></rule></pattern></schema>";
        let document = sources(schema);
        let root = document.document_element().unwrap();
        remaining_bytes(document.expansion_budget());
        assert!(matches!(
            super::Compiler::new(&document, root),
            Err(crate::schematron::CompilationError::ResourceLimit { .. })
        ));

        let document = sources(schema);
        let root = document.document_element().unwrap();
        let compiler = super::Compiler::new(&document, root).unwrap();
        let pattern = root.child_elements().unwrap().next().unwrap();
        let rule = pattern.child_elements().unwrap().next().unwrap();
        remaining_bytes(document.expansion_budget());
        assert!(matches!(
            compiler.collect_rule_body(
                rule,
                &super::SecureMap::default(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new()
            ),
            Err(crate::schematron::CompilationError::ResourceLimit { .. })
        ));
    }

    #[test]
    fn compiler_replays_abstract_substitution_and_document_rewrite_budget_errors() {
        let source = "\
            <schema>\
                <pattern abstract='true' id='abs'>\
                    <let name='v' value='$p'/>\
                    <rule context=\"$p[document('ctx.xml')]\">\
                        <assert test='true()'>\
                            <value-of select=\"document('$p')\"/>\
                            <name path=\"document('$p')\"/>\
                        </assert>\
                    </rule>\
                </pattern>\
                <pattern is-a='abs' documents=\"document('$p')\">\
                    <param name='p' value='item'/>\
                </pattern>\
            </schema>";
        let document =
            Document::parse(crate::stream::adapters::StringEventReader::from_str(source))
                .expect("schema parses");
        let main: crate::schematron::include::SharedNavigator = Arc::new(document);
        let mut completed = false;
        for allowance in 0..4096 {
            let budget = crate::schematron::expansion_budget::ExpansionBudget::default();
            budget
                .charge(crate::schematron::expansion_budget::MAX_EXPANSION_BYTES - allowance)
                .expect("reserve allowance");
            let result = crate::schematron::include::SchemaSources::new(
                Arc::clone(&main),
                BTreeMap::new(),
                budget,
                None,
            )
            .and_then(crate::schematron::Schematron::compile_sources);
            match result {
                Ok(schema) => {
                    assert_eq!(schema.patterns.len(), 1);
                    assert_eq!(schema.patterns[0].lets.len(), 1);
                    assert!(schema.patterns[0].documents.is_some());
                    assert_eq!(schema.patterns[0].rules.len(), 1);
                    completed = true;
                    break;
                }
                Err(error) => assert!(
                    matches!(
                        error,
                        crate::schematron::CompilationError::ResourceLimit {
                            resource: crate::schematron::CompilationResource::ExpansionBytes,
                            ..
                        }
                    ),
                    "allowance {allowance}: {error}"
                ),
            }
        }
        assert!(completed, "schema must fit within the tested allowance");
    }

    #[test]
    fn rule_local_let_xpath_errors_are_returned() {
        let document = sources(
            "<schema><pattern><rule context='item'><let name='broken' value='('/></rule></pattern></schema>",
        );
        let root = document.document_element().unwrap();
        let compiler = super::Compiler::new(&document, root).unwrap();
        let pattern = root.child_elements().unwrap().next().unwrap();
        let rule = pattern.child_elements().unwrap().next().unwrap();
        assert!(matches!(
            compiler.collect_rule_body(
                rule,
                &super::SecureMap::default(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new()
            ),
            Err(crate::schematron::CompilationError::Schema(_))
        ));
    }

    #[derive(Clone, Copy)]
    enum Prefix {
        None,
        Parameters,
        AbstractLets,
        InstanceLets,
        PlainLets,
    }

    fn bytes_after_prefix(schema: &str, prefix: Prefix) -> usize {
        let sources = sources(schema);
        let root = sources.document_element().unwrap();
        let compiler = super::Compiler::new(&sources, root).unwrap();
        let pattern = root.child_elements().unwrap().last().unwrap();
        let empty = super::SecureMap::default();
        if matches!(
            prefix,
            Prefix::Parameters | Prefix::AbstractLets | Prefix::InstanceLets
        ) {
            let _ = pattern.child_elements().unwrap().count();
        }
        if matches!(prefix, Prefix::AbstractLets | Prefix::InstanceLets) {
            let &abs = compiler.abstract_patterns.get("base").unwrap();
            compiler.compile_pattern_lets(abs, &empty).unwrap();
        }
        if matches!(prefix, Prefix::InstanceLets | Prefix::PlainLets) {
            compiler.compile_pattern_lets(pattern, &empty).unwrap();
        }
        remaining_bytes(sources.expansion_budget())
    }

    #[test]
    fn pattern_compilation_propagates_each_inner_expansion_failure() {
        const ABSTRACT: &str = "<schema xmlns='http://purl.oclc.org/dsdl/schematron'>\
             <pattern abstract='true' id='base'><rule context='r'/></pattern>\
             <pattern is-a='base'><param name='p' value='1'/><let name='local' value='2'/></pattern>\
             </schema>";
        const PLAIN: &str = "<schema xmlns='http://purl.oclc.org/dsdl/schematron'>\
             <pattern><rule context='r'/></pattern></schema>";
        const BASE: &str = "<schema xmlns='http://purl.oclc.org/dsdl/schematron'>\
             <pattern documents='1' xml:base='https://example.test/schema.sch'/></schema>";
        for (schema, prefixes) in [
            (
                ABSTRACT,
                &[
                    Prefix::None,
                    Prefix::Parameters,
                    Prefix::AbstractLets,
                    Prefix::InstanceLets,
                ][..],
            ),
            (PLAIN, &[Prefix::None, Prefix::PlainLets][..]),
            (BASE, &[Prefix::None][..]),
        ] {
            let initial = bytes_after_prefix(schema, Prefix::None);
            for &prefix in prefixes {
                let allowance = initial - bytes_after_prefix(schema, prefix);
                let sources = sources(schema);
                let root = sources.document_element().unwrap();
                let compiler = super::Compiler::new(&sources, root).unwrap();
                let pattern = root.child_elements().unwrap().last().unwrap();
                sources
                    .expansion_budget()
                    .charge(initial - allowance)
                    .unwrap();
                let error = compiler.compile_pattern(pattern).unwrap_err();
                assert!(
                    matches!(
                        error,
                        crate::schematron::CompilationError::ResourceLimit {
                            resource: crate::schematron::CompilationResource::ExpansionBytes,
                            ..
                        }
                    ),
                    "{error:?}"
                );
            }
        }
    }

    #[test]
    fn abstract_pattern_parameters_ignore_other_children_and_incomplete_bindings() {
        let compiled = crate::schematron::test_compile::compile_schema(
            "<schema xmlns='http://purl.oclc.org/dsdl/schematron' xmlns:f='urn:foreign'>\
             <pattern abstract='true' id='base'><f:rule/>\
             <rule context='r'><assert test='$flag'>checked</assert></rule></pattern>\
             <pattern is-a='base'><title name='flag' value='false()'/>\
             <param name='flag' value='true()'/><param value='ignored'/><param name='ignored'/>\
             </pattern></schema>",
            |_| None,
        )
        .unwrap();
        assert_eq!(compiled.patterns.len(), 1);
        assert_eq!(compiled.patterns[0].rules.len(), 1);
        assert_eq!(
            compiled.patterns[0].rules[0].assertions[0]
                .test_src
                .as_ref(),
            "true()"
        );
    }

    #[test]
    fn each_pattern_let_and_documents_expression_retains_xpath_errors() {
        for body in [
            "<pattern abstract='true' id='base'><let name='bad' value='['/></pattern><pattern is-a='base'/>",
            "<pattern abstract='true' id='base'/><pattern is-a='base'><let name='bad' value='['/></pattern>",
            "<pattern><let name='bad' value='['/></pattern>",
            "<pattern abstract='true' id='base'/><pattern is-a='base' documents='['/>",
        ] {
            let schema =
                format!("<schema xmlns='http://purl.oclc.org/dsdl/schematron'>{body}</schema>");
            crate::schematron::test_compile::compile_schema(schema, |_| None)
                .expect_err("invalid pattern XPath must remain a compilation error");
        }
    }

    #[test]
    fn a_pattern_without_documents_does_not_retain_a_documents_base() {
        let compiled = crate::schematron::test_compile::compile_schema(
            "<schema xmlns='http://purl.oclc.org/dsdl/schematron'>\
             <pattern xml:base='https://example.test/schema.sch'/></schema>",
            |_| None,
        )
        .unwrap();
        assert!(compiled.patterns[0].documents.is_none());
        assert!(compiled.patterns[0].documents_base_uri.is_none());
    }

    #[test]
    fn let_fragment_retains_prefixes_and_text() {
        let doc = Document::parse(StringEventReader::from_str(concat!(
            "<schema xmlns=\"http://purl.oclc.org/dsdl/schematron\" xmlns:foo=\"urn:foo\">",
            "<let name=\"v\">a &lt; b</let></schema>",
        )))
        .unwrap();
        let crate::CompilationStep::Complete(compiled) = Schematron::compile(doc).unwrap() else {
            panic!("unexpected schema reference");
        };
        let frag = compiled.fragments[0]
            .materialize()
            .unwrap()
            .to_xml_string()
            .unwrap();
        assert!(frag.contains("xmlns:foo=\"urn:foo\""), "frag: {frag}");
        assert!(frag.contains("a &lt; b"), "frag: {frag}");
        assert!(!frag.contains("xmlns:xml="), "frag: {frag}");
        assert!(!frag.contains("xmlns:=\""), "frag: {frag}");
    }

    #[test]
    fn let_fragment_ids_stop_at_the_u32_limit() {
        let main: crate::schematron::include::SharedNavigator =
            Arc::new(Document::parse(StringEventReader::from_str("<schema/>")).unwrap());
        let sources = Arc::new(
            crate::schematron::include::SchemaSources::new(
                main,
                BTreeMap::new(),
                crate::schematron::expansion_budget::ExpansionBudget::default(),
                None,
            )
            .unwrap(),
        );
        let root = sources.document_element().unwrap();
        let last = u32::MAX as usize;

        assert_eq!(super::fragment_id(&sources, root, 0).unwrap(), 0);
        assert_eq!(super::fragment_id(&sources, root, last).unwrap(), u32::MAX);
        let error = super::fragment_id(&sources, root, last + 1).unwrap_err();
        assert!(
            matches!(
                error,
                crate::schematron::CompilationError::ResourceLimit {
                    resource: crate::schematron::CompilationResource::LetFragments,
                    limit,
                    location: None,
                } if limit == last + 1
            ),
            "{error:?}"
        );
    }

    #[test]
    fn abstract_instantiations_share_one_let_fragment() {
        let mut schema = String::from(concat!(
            r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">"#,
            r#"<pattern abstract="true" id="base"><let name="big"><payload>"#,
        ));
        schema.push_str(&"x".repeat(1 << 20));
        schema.push_str(concat!(
            r#"</payload></let><rule context="item"><assert test="$p">base</assert></rule>"#,
            r#"</pattern>"#,
        ));
        for index in 0..100 {
            schema.push_str(&format!(
                r#"<pattern id="p{index}" is-a="base"><param name="p" value="@a{index}"/></pattern>"#
            ));
        }
        schema.push_str("</schema>");
        let compiled = crate::schematron::test_compile::compile_schema(schema, |_| None).unwrap();

        assert_eq!(compiled.patterns.len(), 100);
        assert_eq!(compiled.fragments.len(), 1);
        assert!(compiled.patterns.iter().all(|pattern| matches!(
            pattern.lets.as_slice(),
            [(_, crate::schematron::model::LetValue::Fragment(0))]
        )));
    }

    #[test]
    fn compiler_filters_foreign_elements_and_preserves_phase_and_pattern_lets() {
        let schema = concat!(
            r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron" xmlns:x="urn:foreign">"#,
            r#"<x:pattern id="foreign"><x:rule context="x"/></x:pattern>"#,
            r#"<phase><x:active pattern="foreign"/><active pattern="real"/>"#,
            r#"<x:let name="bad" value="1"/><let name="phase" value="1"/></phase>"#,
            r#"<pattern abstract="true" id="base"><let name="base" value="1"/>"#,
            r#"<rule context="item"><assert test="$p">base</assert></rule></pattern>"#,
            r#"<pattern id="real" is-a="base"><param name="p" value="@ok"/>"#,
            r#"<let name="local" value="2"/></pattern></schema>"#,
        );
        let compiled = crate::schematron::test_compile::compile_schema(schema, |_| None).unwrap();

        assert_eq!(compiled.patterns.len(), 1);
        assert_eq!(compiled.patterns[0].id.as_deref(), Some("real"));
        assert_eq!(compiled.patterns[0].lets.len(), 2);
        assert_eq!(compiled.phases.len(), 1);
        assert_eq!(compiled.phases[0].id.as_str(), "");
        assert_eq!(compiled.phases[0].active.len(), 1);
        assert!(compiled.phases[0].active.contains("real"));
        assert_eq!(compiled.phases[0].lets.len(), 1);
    }

    #[test]
    fn compiler_reports_specific_schema_errors() {
        let compile_error = |body: &str| {
            let schema =
                format!(r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">{body}</schema>"#);
            crate::schematron::test_compile::compile_schema(schema, |_| None)
                .unwrap_err()
                .schema_message()
        };

        assert_eq!(
            compile_error(r#"<let value="1"/>"#).as_deref(),
            Some("<let> without a name")
        );
        assert_eq!(
            compile_error(r#"<pattern is-a="missing"/>"#).as_deref(),
            Some("<pattern is-a> references an unknown abstract pattern")
        );
        assert_eq!(
            compile_error(r#"<pattern><rule/></pattern>"#).as_deref(),
            Some("<rule> without a context")
        );
        assert_eq!(
            compile_error(r#"<pattern><rule context="x"><extends/></rule></pattern>"#).as_deref(),
            Some("<extends> without a rule")
        );
        assert_eq!(
            compile_error(
                r#"<pattern><rule context="x"><extends rule="missing"/></rule></pattern>"#
            )
            .as_deref(),
            Some("<extends> references an unknown abstract rule")
        );
        assert_eq!(
            compile_error(r#"<pattern><rule context="x"><assert/></rule></pattern>"#).as_deref(),
            Some("<assert>/<report> without a test")
        );

        let foreign_abstract = concat!(
            r#"<x:pattern xmlns:x="urn:foreign" id="base" abstract="true">"#,
            r#"<x:rule id="rule" abstract="true"/></x:pattern>"#,
            r#"<pattern is-a="base"/>"#,
        );
        assert_eq!(
            compile_error(foreign_abstract).as_deref(),
            Some("<pattern is-a> references an unknown abstract pattern")
        );

        let foreign_rule = concat!(
            r#"<pattern><x:rule xmlns:x="urn:foreign" id="hidden" abstract="true"/></pattern>"#,
            r#"<pattern><rule context="x"><extends rule="hidden"/></rule></pattern>"#,
        );
        assert_eq!(
            compile_error(foreign_rule).as_deref(),
            Some("<extends> references an unknown abstract rule")
        );

        let nested_non_pattern = concat!(
            r#"<wrapper><rule id="hidden" abstract="true"/></wrapper>"#,
            r#"<pattern><rule context="x"><extends rule="hidden"/></rule></pattern>"#,
        );
        assert_eq!(
            compile_error(nested_non_pattern).as_deref(),
            Some("<extends> references an unknown abstract rule")
        );
    }

    #[test]
    fn abstract_rules_are_not_copied_into_an_is_a_pattern() {
        let schema = concat!(
            r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">"#,
            r#"<pattern id="base" abstract="true">"#,
            r#"<rule context="a"><assert test="false()">concrete</assert></rule>"#,
            r#"<rule abstract="true" context="b"><assert test="false()">template</assert></rule>"#,
            r#"</pattern><pattern is-a="base" id="derived"/></schema>"#,
        );
        let compiled = crate::schematron::test_compile::compile_schema(schema, |_| None).unwrap();
        assert_eq!(compiled.patterns.len(), 1);
        assert_eq!(compiled.patterns[0].rules.len(), 1);
    }

    #[test]
    fn foreign_rule_body_and_metadata_elements_are_ignored() {
        let schema = concat!(
            r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron" xmlns:x="urn:foreign">"#,
            r#"<diagnostics><x:diagnostic id="bad">bad</x:diagnostic>"#,
            r#"<diagnostic id="good">good</diagnostic></diagnostics>"#,
            r#"<properties><x:property id="bad">bad</x:property>"#,
            r#"<property id="good">good</property></properties>"#,
            r#"<pattern><rule context="item">"#,
            r#"<x:assert test="false()">foreign</x:assert>"#,
            r#"<assert test="false()">real</assert></rule></pattern></schema>"#,
        );
        let compiled = crate::schematron::test_compile::compile_schema(schema, |_| None).unwrap();
        assert_eq!(compiled.diagnostics.len(), 1);
        assert_eq!(compiled.diagnostics[0].0.as_ref(), "good");
        assert_eq!(compiled.properties.len(), 1);
        assert_eq!(compiled.properties[0].0.as_ref(), "good");
        assert_eq!(compiled.patterns[0].rules[0].assertions.len(), 1);
    }

    #[test]
    fn repeated_abstract_rule_extension_is_not_mistaken_for_a_cycle() {
        let schema = concat!(
            r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">"#,
            r#"<pattern><rule id="base" abstract="true">"#,
            r#"<assert test="@ok">required</assert></rule>"#,
            r#"<rule context="item"><extends rule="base"/><extends rule="base"/></rule>"#,
            r#"</pattern></schema>"#,
        );
        let compiled = crate::schematron::test_compile::compile_schema(schema, |_| None).unwrap();
        assert_eq!(compiled.patterns[0].rules[0].assertions.len(), 2);
    }

    #[test]
    fn abstract_rule_cycle_and_depth_guards_report_exact_errors() {
        let cycle = concat!(
            r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron"><pattern>"#,
            r#"<rule id="a" abstract="true"><extends rule="b"/></rule>"#,
            r#"<rule id="b" abstract="true"><extends rule="a"/></rule>"#,
            r#"<rule context="x"><extends rule="a"/></rule></pattern></schema>"#,
        );
        assert_eq!(
            crate::schematron::test_compile::compile_schema(cycle, |_| None)
                .unwrap_err()
                .schema_message()
                .as_deref(),
            Some("<extends> forms a cycle between abstract rules")
        );

        let mut deep =
            String::from(r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron"><pattern>"#);
        for i in 0..=super::MAX_EXTENDS_DEPTH {
            let next = i + 1;
            deep.push_str(&format!(
                r#"<rule id="r{i}" abstract="true"><extends rule="r{next}"/></rule>"#
            ));
        }
        deep.push_str(&format!(
            r#"<rule id="r{}" abstract="true"/><rule context="x"><extends rule="r0"/></rule></pattern></schema>"#,
            super::MAX_EXTENDS_DEPTH + 1
        ));
        assert!(matches!(
            crate::schematron::test_compile::compile_schema(deep, |_| None).unwrap_err(),
            crate::schematron::CompilationError::ResourceLimit {
                resource: crate::schematron::CompilationResource::AbstractRuleDepth,
                limit: super::MAX_EXTENDS_DEPTH,
                ..
            }
        ));
    }

    /// A concrete rule that extends a chain of `abstract_rules` abstract rules, the last of which
    /// holds one assertion.
    fn extends_chain(abstract_rules: usize) -> String {
        let mut schema =
            String::from(r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron"><pattern>"#);
        for i in 1..abstract_rules {
            schema.push_str(&format!(
                r#"<rule id="r{i}" abstract="true"><extends rule="r{}"/></rule>"#,
                i + 1
            ));
        }
        schema.push_str(&format!(
            r#"<rule id="r{abstract_rules}" abstract="true"><assert test="@ok">deep</assert></rule>"#
        ));
        schema.push_str(r#"<rule context="x"><extends rule="r1"/></rule></pattern></schema>"#);
        schema
    }

    #[test]
    fn a_chain_of_sixty_three_abstract_rules_compiles_and_sixty_four_is_refused() {
        let compiled =
            crate::schematron::test_compile::compile_schema(extends_chain(63), |_| None).unwrap();
        assert_eq!(compiled.patterns[0].rules[0].assertions.len(), 1);
        assert!(matches!(
            crate::schematron::test_compile::compile_schema(extends_chain(64), |_| None)
                .unwrap_err(),
            crate::schematron::CompilationError::ResourceLimit {
                resource: crate::schematron::CompilationResource::AbstractRuleDepth,
                limit: 64,
                ..
            }
        ));
    }
}
