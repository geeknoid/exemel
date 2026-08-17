//! Parse one or more XSD documents (as DOMs) into the validator's [`Schema`] model.
//!
//! Named components (`element`, `attribute`, `group`, `attributeGroup`, `complexType`,
//! `simpleType`, `notation`) across the main document and every `include`/`import`/`redefine`d
//! document are indexed by name (with the document they live in) so forward and cross-document
//! references resolve; parsing then flattens `ref`s and named groups/attributeGroups into the
//! recursive particle tree that the checker walks. Referenced documents are fetched through a
//! caller-supplied resolver keyed by `schemaLocation`.
//!
//! XSD 1.1 support is intentionally pragmatic: `xs:assert`/`xs:assertion` and
//! `xs:alternative` are stored as `XPath` 1.0 expressions for the checker, open content and
//! `xs:override` are compiled into the same model as their XSD 1.0 counterparts, and wildcard
//! `notNamespace` and `notQName` exclusions are preserved and enforced by the checker.
//! `##defined` and `##definedSibling` remain part of the compiled wildcard model.

mod attribute_closure;
mod attribute_resolution;
mod compile;
mod complex_type;
mod complex_type_derivation;
mod cycles;
mod document_loading;
mod element_checks;
mod facets;
mod identity_constraints;
mod model_pool;
mod model_storage;
mod redefine;
mod reference_checks;
mod schema_builder;
mod schema_checks;
mod simple_type;
mod versioning;

#[cfg(test)]
use crate::dom::{LegacyNavigator, NavigatorExt};
use attribute_closure::AttributeClosures;
use attribute_resolution::*;
#[cfg(test)]
pub(crate) use compile::compile;
pub(crate) use compile::compile_loaded;
#[cfg(test)]
pub(crate) use compile::compile_with_options;
#[cfg(test)]
pub(super) use compile::compile_with_options_and_hints;
#[cfg(test)]
use compile::id_attribute_count;
use compile::{
    attribute_expanded_name, check_duplicate_attributes, collect_attribute_names,
    declared_expanded_name,
};
use complex_type::*;
use complex_type_derivation::*;
use cycles::*;
pub(crate) use document_loading::DocumentLoading;
use document_loading::*;
use element_checks::*;
use facets::*;
use identity_constraints::*;
use model_pool::ModelPool;
use redefine::*;
use reference_checks::*;
use schema_builder::*;
use schema_checks::*;
use simple_type::*;
use versioning::*;

use super::built_in::BuiltIn;
use super::model::ConstraintKind;
use super::model::{
    Assertion, AttributeDecl, ComplexType, Compositor, Content, Derivation, DerivationMethod,
    DerivationSet, ElementDecl, ExplicitTimezone, Facets, Group, IdKind, IdentityConstraint,
    MaxOccurs, NotQName, OpenContent, OpenContentMode, Particle, ProcessContents, SimpleRef,
    SimpleType, SimpleVariety, Term, TypeAlternative, TypeDef, TypeRef, WhiteSpace, Wildcard,
    WildcardNs,
};
use super::schema::Schema;
use super::schema::{expanded_key, key_local, key_ns};
#[cfg(test)]
use crate::dom::ReadOnlyDocument as Document;
use crate::dom::{Navigator, NodeHandle, NodeRef};
type SchemaRef<'a> = NodeRef<'a, dyn Navigator + 'a>;
type OwnedDocument = Box<dyn Navigator + Send + Sync>;
use crate::xsd::validate::secure_collections::Map as SecureMap;
use crate::xsd::{XSD_NS, XSI_NS};
use crate::{XML_NS_URI, local_name, split_qname};
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;

#[test]
fn campaign_default_component_limit_accepts_boundary_then_sticks_at_failure() {
    let ctx = test_support::empty_ctx(Vec::new());
    assert!(ctx.charge_expansions(999_999));
    assert!(ctx.charge_expansions(1));
    assert!(!ctx.charge_expansions(1));
    assert!(ctx.resource_exhausted());
    assert!(!ctx.charge_expansions(0));
}
use alloc::string::{String, ToString};
use alloc::sync::Arc as Rc;
use alloc::vec;
use alloc::vec::Vec;
use compact_str::CompactString;
use core::cell::{Cell, OnceCell, RefCell};
use core::cmp::Ordering;
use core::ptr;
mod schema_source;

/// A component location: which loaded document, and the node within it.
type Loc = (usize, NodeHandle);
type DiagnosticContext = (Option<String>, Option<String>);
/// A document's named top-level components by kind, then name. See [`top_level_definition`].
type TopLevelIndex = BTreeMap<CompactString, BTreeMap<CompactString, NodeHandle>>;

/// How a referenced schema document was pulled in, which decides the effective target namespace of
/// a document that declares no `targetNamespace` of its own: a chameleon `include`/`redefine`/
/// `override` adopts the *including* document's namespace, whereas an `import` (or an instance
/// `xsi:(noNamespace)SchemaLocation` hint) keeps the document's own (absent) namespace.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LoadKind {
    /// `include`/`redefine`/`override`: a no-namespace document adopts the includer's namespace.
    Chameleon,
    /// `import` or an instance hint: a no-namespace document stays in the absent namespace.
    Import,
}

/// The result of resolving and parsing one unique `schemaLocation`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoadedSchema {
    Missing,
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "legacy text-loading tests exercise malformed documents"
        )
    )]
    Malformed,
    NotSchema,
    Document(usize),
}

/// The registry + loaded documents threaded through parsing.
struct Ctx {
    docs: Vec<OwnedDocument>,
    regex_scratch: RefCell<super::regex::MatchScratch>,
    /// Work left for checking `default` and `fixed` values against their types while compiling.
    value_work: Cell<u64>,
    enumeration_namespace_pool:
        RefCell<super::secure_collections::Set<crate::xpath::SharedNamespaces>>,
    /// Resolution result for every unique `schemaLocation`. Successful entries point into
    /// `docs`; failed and missing entries remain indexed so the resolver is never called twice.
    loaded_schemas: SecureMap<CompactString, LoadedSchema>,
    /// The extra registrations of a no-namespace document, keyed by location and the effective
    /// namespace they place it in, beyond the one in `loaded_schemas`.
    namespace_copies: BTreeMap<(CompactString, Option<CompactString>), usize>,
    /// The effective target namespace of each loaded document, resolving the chameleon rule: a
    /// document with its own `targetNamespace` keeps it; a no-namespace document adopts the
    /// including document's namespace only when pulled in by `include`/`redefine`/`override` (not by
    /// `import` or an instance hint) (XSTS `IdentityConstraint_w3c`/idZ010, `ComplexType_w3c`/ctL020).
    doc_effective_ns: Vec<Option<CompactString>>,
    target_ns: Option<CompactString>,
    attribute_form_qualified: bool,
    elements: BTreeMap<CompactString, Loc>,
    /// Every global element declaration keyed by `expanded_key(defining-doc-targetNamespace, name)`
    /// so same-local-name globals across imported documents do not collide (unlike the local-name
    /// keyed `elements`, which is kept for compile-time reference resolution). Used to compile the
    /// full, namespace-correct `schema.elements` (XSTS `Schema_w3c/schG*`, `Wildcards_w3c/wildG*`).
    elements_ns: BTreeMap<String, Loc>,
    attributes: BTreeMap<CompactString, Loc>,
    /// Every global attribute declaration keyed by `expanded_key(defining-doc-effective-namespace,
    /// name)` so same-local-name globals across imported documents do not collide (unlike the
    /// local-name keyed `attributes`, kept for compile-time reference resolution). Used to compile
    /// the namespace-correct `schema.global_attributes`, which a strict attribute wildcard consults
    /// (XSTS suntest/xsd021, `ComplexType_w3c`/ctL020).
    attributes_ns: BTreeMap<String, Loc>,
    /// Named model groups keyed by `expanded_key(defining-doc-effective-namespace, name)`, so a
    /// reference resolves to the group with its own namespace and local name (XSD src-resolve).
    groups: BTreeMap<String, Loc>,
    /// Named attribute groups, keyed like [`Ctx::groups`].
    attribute_groups: BTreeMap<String, Loc>,
    complex_types: BTreeMap<CompactString, Loc>,
    simple_types: BTreeMap<CompactString, Loc>,
    /// Named complex/simple types keyed by expanded `(namespace, local)` name, so two same-local-name
    /// types in different (imported) namespaces both survive registration instead of one shadowing
    /// the other in the local-name tables above (W1; XSD Structures §3.15.2).
    complex_types_ns: BTreeMap<String, Loc>,
    simple_types_ns: BTreeMap<String, Loc>,
    notations: BTreeSet<CompactString>,
    notations_ns: BTreeSet<String>,
    /// Whether any loaded document imports another namespace. When false, every type/element/group
    /// reference must resolve within the loaded set, so reference-existence can be checked without
    /// risking false positives on unresolvable imported components.
    imports_present: bool,
    /// Memoizes [`Ctx::type_locals_unambiguous`].
    type_locals_unambiguous: OnceCell<bool>,
    /// Whether some `xs:import` omits the `namespace` attribute (importing the absent namespace or,
    /// in practice, an unknowable one) — in which case the imported-namespace set is incomplete and
    /// the namespace-declaredness check is disabled.
    namespaceless_import: bool,
    /// Interior-mutable recursion counter guarding schema-compile descent (type derivation,
    /// group/attribute-group references) against self-referential/redefine cycles that would
    /// otherwise overflow the stack. See [`Ctx::enter`].
    depth: Cell<usize>,
    /// Set once [`MAX_COMPILE_DEPTH`] has been exceeded on an *acyclic* descent, so the resulting
    /// schema error is reported exactly once instead of once per bail-out.
    depth_exhausted: Cell<bool>,
    group_depth_exhausted: Cell<bool>,
    /// The named type definitions currently being parsed, innermost last. Consulted when the depth
    /// budget runs out, to tell a self-referential definition (a cycle, which the dedicated cycle
    /// checks report — or deliberately exempt) apart from a merely over-deep acyclic descent (a
    /// resource limit, which must fail closed). See [`Ctx::enter_type`].
    parsing: RefCell<Vec<Loc>>,
    /// Compile options: the XSD version whose Schema-Component-Constraints are enforced and the
    /// `pattern`-facet regex strictness. Defaults preserve the standard behavior.
    options: crate::xsd::schema_options::SchemaOptions,
    /// Accumulated schema-validity errors (XSD Schema Representation / Component Constraints)
    /// discovered while parsing; a non-empty list makes [`compile`] reject the schema.
    errors: RefCell<Vec<String>>,
    error_context: RefCell<BTreeMap<usize, DiagnosticContext>>,
    /// Lazily built index of every identity constraint in the schema, so `refer`/`ref` resolution is
    /// a map lookup instead of a fresh walk over every descendant of every document per reference
    /// (which made a schema with *n* keyrefs cost O(n * schema size)). See [`Ctx::ic_index`].
    ic_index: RefCell<Option<Rc<IcIndex>>>,
    /// Each attribute group's reachable attribute declarations, built on first use so the duplicate
    /// attribute checks share one walk of the reference graph. See [`AttributeClosures`].
    attribute_closures: RefCell<Option<AttributeClosures>>,
    /// Closures tracking every attribute name, built on first use so the attribute group
    /// redefinition checks share one walk of the reference graph. See
    /// [`AttributeClosures::of_all_names`].
    redefine_attribute_closures: RefCell<Option<AttributeClosures>>,
    /// Memoizes each loaded document's `xs:defaultOpenContent` element (keyed by index into `docs`),
    /// so the schema's top-level children are scanned for it once per document instead of once per
    /// complex type. See [`Ctx::default_open_content_node`].
    default_open_content: RefCell<BTreeMap<usize, Option<NodeHandle>>>,
    /// Each loaded document's named top-level components by kind and name, keyed by index into
    /// `docs` and built on first use, so finding the original of each of n redefinitions does not
    /// rescan the document. See [`top_level_definition`].
    top_level_definitions: RefCell<BTreeMap<usize, TopLevelIndex>>,
    /// The local-name `substitutionGroup` graph as an interval index when it is a forest, built on
    /// first use. See [`substitution_group_reaches`].
    substitution_forest: OnceCell<Option<super::substitution_index::SubstitutionIndex>>,
    /// Each element's transitive `substitutionGroup` heads by local name, built on first use when
    /// the graph is not a forest. See [`substitution_group_reaches`].
    substitution_ancestry: RefCell<BTreeMap<CompactString, Rc<BTreeSet<CompactString>>>>,
    /// Memoizes complex types parsed from their defining node, so a derivation chain is walked once
    /// rather than re-derived from scratch at every level. See [`Ctx::cached_complex_type`].
    complex_type_cache: RefCell<BTreeMap<(usize, NodeHandle), Rc<ComplexType>>>,
    simple_type_cache: RefCell<BTreeMap<Loc, (Rc<SimpleType>, usize)>>,
    model_pool: ModelPool,
    type_peak_depth: Cell<usize>,
    type_cycle_failures: Cell<usize>,
    component_expansions: Cell<usize>,
    regex_instructions: Cell<usize>,
    /// The work spent on pattern transition tables, against
    /// [`super::regex::TABLE_WORK_PER_INSTRUCTION`] times the regex instruction limit.
    regex_table_work: Cell<u64>,
    regex_cache: RefCell<BTreeMap<CompactString, super::regex::Regex>>,
    resource_failure: Cell<Option<(crate::xsd::CompilationResource, usize)>>,
}

/// A one-pass index of the schema's `xs:key`/`xs:unique`/`xs:keyref` declarations, built on first
/// use and shared thereafter. See [`Ctx::ic_index`].
#[derive(Default)]
struct IcIndex {
    /// Number of `xs:field` children of the first `key`/`unique` with each expanded name.
    key_fields: BTreeMap<String, usize>,
    /// Every explicit `key`/`unique`/`keyref` declaration by expanded name, in document order.
    named: BTreeMap<String, Vec<Loc>>,
    /// The `(effective target namespace, name)` of every `key`/`unique` across all documents.
    key_names_ns: BTreeSet<(Option<CompactString>, CompactString)>,
}

/// Maximum schema-compile recursion depth. Real schemas nest types far shallower than this; the
/// bound only stops pathological self-referential/`redefine` cycles from exhausting the stack.
///
/// Exceeding it is a **schema error**, never a lenient result: silently substituting
/// `xs:anyType`/`xs:string` and recording nothing for an over-deep chain would let a
/// long-but-acyclic derivation lose every facet and content model, so the schema would then accept
/// arbitrary instances. The bound is set well above any plausible real chain so that failing closed
/// cannot reject a realistic schema.
const MAX_COMPILE_DEPTH: usize = 200;

/// The depth budget applied *after* [`MAX_COMPILE_DEPTH`] has already been exceeded once. The schema
/// is guaranteed to be rejected at that point, so the rest of the compile only collects further
/// diagnostics; keeping the remaining descents shallow turns what is otherwise a quadratic
/// re-descent (every named type re-walking the same over-deep chain) into a linear one.
const POST_FAILURE_COMPILE_DEPTH: usize = 8;

/// RAII decrement + in-progress-definition pop for [`Ctx::enter_type`].
struct TypeGuard<'a>(&'a Ctx);
impl Drop for TypeGuard<'_> {
    fn drop(&mut self) {
        self.0.depth.set(self.0.depth.get().saturating_sub(1));
        self.0.parsing.borrow_mut().pop();
    }
}

impl Ctx {
    // #[gamma::skip(fn_value.bool_true, tag = "timeout", reason = "The campaign observed runaway cyclic derivation when every depth is admitted.")]
    fn admit_derivation_depth(&self, depth: usize) -> bool {
        if depth > MAX_COMPILE_DEPTH {
            self.depth_exhausted.set(true);
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
            false;
        }
        self.charge_expansions(1)
    }

    fn resource_exhausted(&self) -> bool {
        self.depth_exhausted.get()
            || self.group_depth_exhausted.get()
            || self.resource_failure.get().is_some()
    }

    fn charge_expansions(&self, count: usize) -> bool {
        if self.resource_exhausted() {
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
            false;
        }
        let limit = self.options.max_component_expansions();
        let used = self.component_expansions.get();
        if count > limit.saturating_sub(used) {
            self.resource_failure.set(Some((
                crate::xsd::CompilationResource::ComponentExpansions,
                limit,
            )));
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
            false;
        }
        self.component_expansions.set(used + count);
        true
    }

    /// Admit a deep model copy before cloning its owned groups, attributes and assertions.
    fn charge_complex_type_copy(&self, ct: &ComplexType) -> bool {
        if !self.charge_expansions(1)
            || !self.charge_expansions(ct.attributes.len())
            || !self.charge_expansions(ct.assertions.len())
        {
            return
                // #[gamma::skip(return_value.default, tag="equivalent", reason="The default bool is exactly false.")]
                false;
        }
        let mut pending = Vec::new();
        if let Content::Elements(group) = &ct.content {
            pending.push(group);
        }
        while let Some(group) = pending.pop() {
            if !self.charge_expansions(1) || !self.charge_expansions(group.particles.len()) {
                return
                    // #[gamma::skip(return_value.default, tag="equivalent", reason="The default bool is exactly false.")]
                    false;
            }
            for particle in &group.particles {
                if let Term::Group(group) = &particle.term {
                    pending.push(group);
                }
            }
        }
        true
    }

    fn charge_simple_type_copy(&self, st: &SimpleType) -> bool {
        self.charge_expansions(1)
            && self.charge_expansions(st.facets.enumeration.len())
            && self.charge_expansions(st.facets.assertions.len())
            && self.charge_expansions(st.facets.patterns.len())
            && st
                .facets
                .patterns
                .iter()
                .all(|group| self.charge_expansions(group.len()))
            && match &st.variety {
                SimpleVariety::Union(members) => self.charge_expansions(members.len()),
                SimpleVariety::List(_) => self.charge_expansions(1),
                SimpleVariety::Atomic(_) => true,
            }
    }

    fn reject_type_depth(&self) {
        self.depth_exhausted.set(true);
        self.error(format!(
            "schema is nested too deeply to compile (more than \
             {MAX_COMPILE_DEPTH} levels of type derivation); it is rejected rather than \
             compiled with a placeholder type"
        ));
    }

    fn admit_cached_type_depth(&self, span: usize) -> bool {
        let exhausted = self.depth_exhausted.get();
        let budget = if exhausted {
            POST_FAILURE_COMPILE_DEPTH
        } else {
            MAX_COMPILE_DEPTH
        };
        let deepest = self.depth.get() + span - 1;
        if deepest > budget {
            if !exhausted {
                self.reject_type_depth();
            }
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
            false;
        }
        self.type_peak_depth
            .set(self.type_peak_depth.get().max(deepest));
        true
    }

    fn doc(&self, i: usize) -> &dyn Navigator {
        self.docs[i].as_ref()
    }

    /// The loaded document that a `kind` reference to `location` from document `from` denotes,
    /// which for a no-namespace document is its registration in the namespace the reference gives.
    fn loaded_doc(&self, from: usize, location: &str, kind: LoadKind) -> Option<usize> {
        let Some(&LoadedSchema::Document(index)) = self.loaded_schemas.get(location) else {
            return None;
        };
        let ns = match kind {
            LoadKind::Chameleon => self.effective_ns(from),
            LoadKind::Import => None,
        };
        Some(
            self.namespace_copies
                .get(&(CompactString::from(location), ns))
                .copied()
                .unwrap_or(index),
        )
    }

    /// Enter one recursion level for the named type definition at `node` of `doc`, returning `None`
    /// once [`MAX_COMPILE_DEPTH`] is exceeded so the caller can bail out with a placeholder type.
    ///
    /// A bail-out on a descent that is **not** re-entering a definition already in progress is a
    /// resource limit rather than a cycle, and is recorded as a schema error (once): silently
    /// falling back to `xs:string` / lenient `xs:anyType` for a long acyclic derivation chain
    /// would drop every facet and content model, letting the schema accept arbitrary instances.
    /// Dedicated cycle checks attribute cyclic definitions to their actual members and exempt
    /// `xs:redefine` self-derivation. Complex bailouts remain inert rather than accepting content.
    fn enter_type(&self, node: SchemaRef<'_>) -> Option<TypeGuard<'_>> {
        if !self.depth_exhausted.get() && !self.charge_expansions(1) {
            return None;
        }
        let doc = node.document();
        let idx = self
            .docs
            .iter()
            .position(|d| ptr::addr_eq(d.as_ref(), doc))
            .unwrap_or(
                // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "The absent-document index is only a consistent parsing-stack identity sentinel; MAX minus one is also outside every feasible document vector and preserves every equality")]
                usize::MAX,
            );
        let exhausted = self.depth_exhausted.get();
        let budget = if exhausted {
            POST_FAILURE_COMPILE_DEPTH
        } else {
            MAX_COMPILE_DEPTH
        };
        let next = self.depth.get() + 1;
        self.depth.set(next);
        if next > budget {
            self.depth.set(self.depth.get().saturating_sub(1));
            // Dedicated checks report cycles without treating a dependent type as a cycle member.
            // Anything else is a genuine resource limit and must fail closed.
            let cyclic = self.parsing.borrow().contains(&(idx, node.handle()));
            if cyclic {
                self.type_cycle_failures
                    .set(self.type_cycle_failures.get().saturating_add(1));
            }
            if !exhausted && !cyclic {
                self.reject_type_depth();
            }
            return None;
        }
        self.parsing.borrow_mut().push((idx, node.handle()));
        self.type_peak_depth
            .set(self.type_peak_depth.get().max(next));
        Some(TypeGuard(self))
    }

    /// Record a schema-validity error (a Schema Representation / Component Constraint violation).
    fn error(&self, msg: impl Into<String>) {
        self.errors.borrow_mut().push(msg.into());
    }

    fn error_at(&self, node: SchemaRef<'_>, msg: impl Into<String>) {
        let doc = node.document();
        let index = self.errors.borrow().len();
        let location = self
            .docs
            .iter()
            .position(|loaded| ptr::addr_eq(loaded.as_ref(), doc))
            .and_then(|index| {
                self.loaded_schemas
                    .iter()
                    .find_map(|(location, schema)| {
                        (*schema == LoadedSchema::Document(index)).then(|| location.to_string())
                    })
                    .or_else(|| {
                        self.namespace_copies
                            .iter()
                            .find_map(|((location, _), &copy)| {
                                (copy == index).then(|| location.to_string())
                            })
                    })
            });
        self.error_context.borrow_mut().insert(
            index,
            (
                location,
                Some(crate::xsd::compilation_error::element_path(node)),
            ),
        );
        self.error(msg);
    }

    /// The XSD version whose Schema-Component-Constraints are being enforced.
    fn version(&self) -> crate::xsd::schema_options::SchemaVersion {
        self.options.version()
    }

    /// Whether a `QName` reference written at `at` in `doc` names a namespace whose components are
    /// fully known to this compile, so a "no such component" diagnostic cannot be a false positive.
    ///
    /// `imports_present` is a *global* flag set by any `<xs:import>` anywhere in the schema set.
    /// Consulting it directly disabled every reference-existence check in the whole schema, so a
    /// single no-op `<xs:import namespace="urn:unrelated"/>` silently turned a dangling `ref=` into
    /// a *dropped particle* — changing the content model instead of reporting an error. A reference
    /// is knowable when it names the XSD namespace or a namespace we actually loaded a document for.
    fn ref_is_knowable(&self, at: SchemaRef<'_>, qname: &str) -> bool {
        if !self.imports_present {
            return true;
        }
        self.ns_is_knowable(reference_namespace(at, qname))
    }

    /// As [`Self::ref_is_knowable`], for a reference whose namespace is already resolved — the
    /// parsed model types carry theirs, so checks running over them need no declaring node.
    fn ns_is_knowable(&self, ns: Option<&str>) -> bool {
        if !self.imports_present {
            return true;
        }
        if ns == Some(XSD_NS) {
            return true;
        }
        if ns.is_none() {
            // An unprefixed reference denotes the absent namespace, which a namespace-less
            // `<xs:import>` may have populated with components we cannot see.
            return !self.namespaceless_import;
        }
        self.doc_effective_ns.iter().any(|n| n.as_deref() == ns)
    }

    /// Whether every registered global type's local name is unique across the loaded namespaces.
    ///
    /// The `complex_types`/`simple_types` tables are keyed by local name only, so with imports two
    /// same-local-name types in different namespaces collapse onto one key and a derivation-chain
    /// walk over those tables can follow the wrong type. When no such collision exists the tables
    /// are alias-free and those walks stay sound, which is a far narrower condition than "no imports
    /// anywhere". Computed by comparing the local-name tables against their expanded-name twins.
    fn type_locals_unambiguous(&self) -> bool {
        *self.type_locals_unambiguous.get_or_init(|| {
            self.complex_types.len() == self.complex_types_ns.len()
                && self.simple_types.len() == self.simple_types_ns.len()
                && self
                    .complex_types
                    .keys()
                    .all(|name| !self.simple_types.contains_key(name))
        })
    }

    /// The schema's identity-constraint index, built on first use and cached.
    ///
    /// Resolving a keyref's `refer` (or an XSD 1.1 `ref`) would otherwise mean walking every
    /// descendant of every loaded document, costing O(n * schema size) to compile for a schema with
    /// *n* identity constraints. One shared pass makes that linear.
    fn ic_index(&self) -> Rc<IcIndex> {
        if let Some(idx) = self.ic_index.borrow().as_ref() {
            return Rc::clone(idx);
        }
        let mut idx = IcIndex::default();
        for (i, doc) in self.docs.iter().map(Box::as_ref).enumerate() {
            let ns = self.effective_ns(i);
            let Some(root) = doc
                .root()
                .child_elements()
                .next()
                .map(crate::dom::ElementRef::as_node)
            else {
                continue;
            };
            let mut pending = vec![root];
            while let Some(n) = pending.pop() {
                if is_xsd(n, "annotation") {
                    continue;
                }
                let start = pending.len();
                pending.extend(xsd_children(n));
                pending[start..].reverse();
                let Some(local @ ("key" | "unique" | "keyref")) = n.local_name() else {
                    continue;
                };
                if (
                    // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Descendants already come from xsd_children; the initial document element is independently rejected because its parent is a Document.")]
                    n.namespace_uri() != Some(XSD_NS)
                        || !n.parent().is_some_and(|parent| is_xsd(parent, "element"))
                ) || attr(n, "ref").is_some()
                {
                    continue;
                }
                let Some(name) = attr(n, "name") else {
                    continue;
                };
                let key = expanded_key(ns.as_deref(), &name);
                idx.named
                    .entry(key.clone())
                    .or_default()
                    .push((i, n.handle()));
                if local != "keyref" {
                    idx.key_names_ns
                        .insert((ns.clone(), CompactString::from(name.as_str())));
                    idx.key_fields.entry(key).or_insert_with(|| {
                        xsd_children(n)
                            .filter(|&c| c.local_name() == Some("field"))
                            .count()
                    });
                }
            }
        }
        let idx = Rc::new(idx);
        *self.ic_index.borrow_mut() = Some(Rc::clone(&idx));
        idx
    }

    /// The effective target namespace of loaded document `idx` (resolving the chameleon rule).
    fn effective_ns(&self, idx: usize) -> Option<CompactString> {
        self.doc_effective_ns.get(idx).cloned().flatten()
    }

    /// The effective target namespace of a loaded document identified by reference (resolving the
    /// chameleon rule). Falls back to the document's own/`ctx` namespace if it is not one of the
    /// loaded documents (which should not happen during a normal compile).
    fn effective_ns_of_doc(&self, doc: &dyn Navigator) -> Option<CompactString> {
        if let Some(idx) = self.doc_index(doc) {
            self.effective_ns(idx)
        } else {
            doc.root()
                .child_elements()
                .next()
                .map(crate::dom::ElementRef::as_node)
                .and_then(|r| attr(r, "targetNamespace"))
                .or_else(|| self.target_ns.clone())
        }
    }

    /// The index into `docs` of a loaded document identified by reference.
    fn doc_index(&self, doc: &dyn Navigator) -> Option<usize> {
        self.docs.iter().position(|d| ptr::addr_eq(d.as_ref(), doc))
    }

    /// The document's `xs:defaultOpenContent` element, if any, found once per document and cached.
    ///
    /// Locating it means scanning the schema's top-level children and it is consulted once per
    /// complex type, so caching keeps compilation linear rather than O(n^2) in the number of
    /// top-level components — which matters most in the common case of a schema with no
    /// `xs:defaultOpenContent` at all, where every rescan finds nothing.
    fn default_open_content_node<'a>(&self, doc: &'a dyn Navigator) -> Option<SchemaRef<'a>> {
        let Some(idx) = self.doc_index(doc) else {
            // Not one of the loaded documents (should not happen during a normal compile), so there
            // is no stable cache key; fall back to the uncached scan.
            return find_default_open_content(doc);
        };
        if let Some(&cached) = self.default_open_content.borrow().get(&idx) {
            return cached.map(|handle| NodeRef::new(doc, handle));
        }
        let found = find_default_open_content(doc);
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Loaded schema documents are immutable; omitting this lookup memo repeats the same uncharged default-open-content scan and returns the identical node handle.")]
        self.default_open_content
            .borrow_mut()
            .insert(idx, found.map(NodeRef::handle));
        found
    }

    /// A previously parsed complex type, or `None` if it has not been parsed (or is not cacheable).
    ///
    /// Without this cache, an *n*-level derivation chain is parsed beneath each level, producing
    /// cubic work and repeating each derivation check per `(level, ancestor)` pair.
    fn cached_complex_type(&self, key: (usize, NodeHandle)) -> Option<Rc<ComplexType>> {
        self.complex_type_cache.borrow().get(&key).cloned()
    }

    /// Records a parsed complex type for reuse. See [`Ctx::cached_complex_type`].
    fn cache_complex_type(&self, key: (usize, NodeHandle), ct: &ComplexType) {
        if !self.charge_complex_type_copy(ct) {
            return;
        }
        self.complex_type_cache
            .borrow_mut()
            .insert(key, Rc::new(ct.clone()));
    }

    /// The `pattern`-facet regex strictness profile.
    fn regex_profile(&self) -> crate::xsd::schema_options::RegexProfile {
        self.options.regex_profile()
    }

    fn enumeration_namespaces(&self, node: SchemaRef<'_>) -> crate::xpath::SharedNamespaces {
        let mut namespaces = namespaces_in_scope_of(node);
        if let Some(default) = node.namespace_for_prefix(None) {
            Rc::make_mut(&mut namespaces).insert(CompactString::default(), default.into());
        }
        let mut pool = self.enumeration_namespace_pool.borrow_mut();
        if let Some(existing) = pool.get(&namespaces) {
            return Rc::clone(existing);
        }
        pool.insert(Rc::clone(&namespaces));
        namespaces
    }

    fn value_constraint(
        &self,
        node: SchemaRef<'_>,
        name: &str,
    ) -> Option<super::model::EnumerationValue> {
        Some(super::model::EnumerationValue {
            lexical: attr(node, name)?,
            namespaces: self.enumeration_namespaces(node),
        })
    }
}

#[cfg(test)]
mod test_support {
    use super::*;

    /// A [`Ctx`] over `docs`, with no registered components and no imports.
    pub(super) fn empty_ctx(docs: Vec<Document>) -> Ctx {
        let len = docs.len();
        Ctx {
            docs: docs
                .into_iter()
                .map(|d| Box::new(d) as OwnedDocument)
                .collect(),
            regex_scratch: RefCell::new(crate::xsd::validate::regex::MatchScratch::default()),
            value_work: Cell::new(crate::xsd::validate::schema::DEFAULT_VALIDATION_WORK_LIMIT),
            enumeration_namespace_pool: RefCell::default(),
            loaded_schemas: SecureMap::new(),
            namespace_copies: BTreeMap::new(),
            doc_effective_ns: vec![None; len],
            target_ns: None,
            attribute_form_qualified: false,
            elements: BTreeMap::new(),
            elements_ns: BTreeMap::new(),
            attributes: BTreeMap::new(),
            attributes_ns: BTreeMap::new(),
            groups: BTreeMap::new(),
            attribute_groups: BTreeMap::new(),
            complex_types: BTreeMap::new(),
            simple_types: BTreeMap::new(),
            complex_types_ns: BTreeMap::new(),
            simple_types_ns: BTreeMap::new(),
            notations: BTreeSet::new(),
            notations_ns: BTreeSet::new(),
            imports_present: false,
            type_locals_unambiguous: OnceCell::new(),
            namespaceless_import: false,
            depth: Cell::new(0),
            depth_exhausted: Cell::new(false),
            group_depth_exhausted: Cell::new(false),
            parsing: RefCell::new(Vec::new()),
            options: crate::xsd::schema_options::SchemaOptions::default(),
            errors: RefCell::new(Vec::new()),
            error_context: RefCell::new(BTreeMap::new()),
            ic_index: RefCell::new(None),
            attribute_closures: RefCell::new(None),
            redefine_attribute_closures: RefCell::new(None),
            default_open_content: RefCell::new(BTreeMap::new()),
            top_level_definitions: RefCell::new(BTreeMap::new()),
            substitution_forest: OnceCell::new(),
            substitution_ancestry: RefCell::new(BTreeMap::new()),
            complex_type_cache: RefCell::new(BTreeMap::new()),
            simple_type_cache: RefCell::new(BTreeMap::new()),
            model_pool: ModelPool::default(),
            type_peak_depth: Cell::new(0),
            type_cycle_failures: Cell::new(0),
            component_expansions: Cell::new(0),
            regex_instructions: Cell::new(0),
            regex_table_work: Cell::new(0),
            regex_cache: RefCell::new(BTreeMap::new()),
            resource_failure: Cell::new(None),
        }
    }
}

#[cfg(test)]
mod ctx_tests {
    #![expect(clippy::unwrap_used, reason = "test code")]
    use crate::dom::ElementRef;
    use crate::stream::adapters::StringEventReader;
    #[test]
    fn dec10_namespace_snapshots_share_equal_bindings_but_not_shadowed_bindings() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' xmlns:p='urn:a'><xs:element name='a' fixed='p:v'/><xs:element name='b' fixed='p:v'/><xs:element name='c' xmlns:p='urn:b' fixed='p:v'/></xs:schema>",
        )).expect("schema document");
        let ctx = ctx_for(vec![document]);
        let nodes = ctx
            .doc(0)
            .root()
            .child_elements()
            .next()
            .expect("schema")
            .as_node()
            .child_elements()
            .map(ElementRef::as_node);
        let values: Vec<_> = nodes
            .map(|node| ctx.value_constraint(node, "fixed").expect("value"))
            .collect();
        assert!(Rc::ptr_eq(&values[0].namespaces, &values[1].namespaces));
        assert!(!Rc::ptr_eq(&values[0].namespaces, &values[2].namespaces));
        assert_eq!(
            values[0].namespaces.get("p").map(CompactString::as_str),
            Some("urn:a")
        );
        assert_eq!(
            values[2].namespaces.get("p").map(CompactString::as_str),
            Some("urn:b")
        );
    }

    use super::test_support::empty_ctx as ctx_for;
    use super::*;
    use core::fmt::Write as _;

    fn campaign_representation_context(xml: &str) -> Ctx {
        let doc =
            Document::parse(crate::stream::adapters::StringEventReader::from_str(xml)).unwrap();
        let mut ctx = ctx_for(vec![doc]);
        let target_ns = ctx
            .doc(0)
            .root()
            .child_elements()
            .next()
            .and_then(|root| root.attribute("targetNamespace"))
            .map(|value| value.as_ref().into());
        ctx.target_ns = target_ns;
        ctx.doc_effective_ns = vec![ctx.target_ns.clone()];
        register_top_level(&mut ctx, 0);
        ctx
    }

    #[test]
    fn campaign_import_free_knowability_does_not_resolve_or_scan_reference_spellings() {
        let ctx = campaign_representation_context(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
        );
        let root = ctx.doc(0).root().child_elements().next().unwrap().as_node();
        let name = "long_reference_spelling".repeat(256);
        complex_type::REFERENCE_NAMESPACE_BYTES.with(|count| count.set(0));
        assert!(ctx.ref_is_knowable(root, &name));
        assert_eq!(complex_type::REFERENCE_NAMESPACE_BYTES.with(Cell::get), 0);
    }

    #[test]
    fn campaign_representation_checks_keep_form_conflicts_and_foreign_parent_namespaces() {
        let ctx = campaign_representation_context(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:own"><xs:complexType name="C"><xs:sequence><xs:element name="e" form="qualified" targetNamespace="urn:own"/></xs:sequence></xs:complexType></xs:schema>"#,
        );
        let node = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| is_xsd(node, "element"))
            .unwrap();
        check_local_target_namespace(node, &ctx, "element");
        assert_eq!(ctx.errors.borrow().len(), 1);
        assert!(ctx.errors.borrow()[0].contains("both 'form' and 'targetNamespace'"));
        let ctx = campaign_representation_context(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:f="urn:foreign"><f:schema><xs:element name="e" form="qualified"/></f:schema></xs:schema>"#,
        );
        let node = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| is_xsd(node, "element"))
            .unwrap();
        check_element_representation(node, &ctx);
        assert!(ctx.errors.borrow().is_empty());
    }

    #[test]
    fn campaign_id_and_builtin_reference_checks_keep_user_namespaces_and_missing_inline_bases() {
        let ctx = campaign_representation_context(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:f="urn:foreign" targetNamespace="urn:foreign"><xs:simpleType name="ID"><xs:restriction base="xs:string"/></xs:simpleType><xs:simpleType name="T"><xs:restriction><xs:simpleType><xs:restriction base="xs:ID"/></xs:simpleType></xs:restriction></xs:simpleType></xs:schema>"#,
        );
        let root = ctx.doc(0).root().child_elements().next().unwrap().as_node();
        assert_eq!(
            simple_ref_id_kind(
                &SimpleRef::Named(expanded_key(Some("urn:foreign"), "ID").into()),
                &ctx
            ),
            IdKind::None
        );
        assert_eq!(
            simple_ref_id_kind(
                &SimpleRef::Named(expanded_key(Some(XSD_NS), "ID").into()),
                &ctx
            ),
            IdKind::Id
        );
        assert!(!type_derived_from_id(&ctx, root, "f:T"));
        assert!(type_exists(&ctx, root, "xs:string"));
        assert!(!type_exists(&ctx, root, "f:string"));
        assert!(!type_exists(&ctx, root, "xs:notAType"));
        let ctx = campaign_representation_context(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e" type="xs:badType" base="xs:badBase" itemType="xs:badItem"/></xs:schema>"#,
        );
        let node = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| is_xsd(node, "element"))
            .unwrap();
        check_xsd_namespace_type_refs(node, &ctx);
        let errors = ctx.errors.borrow();
        assert_eq!(errors.len(), 3);
        assert!(errors[0].contains("badType"));
        assert!(errors[1].contains("badBase"));
        assert!(errors[2].contains("badItem"));
    }

    #[test]
    fn campaign_keyref_visibility_and_language_checks_require_the_matching_namespace() {
        let ctx = campaign_representation_context(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:f="urn:foreign" targetNamespace="urn:own"><xs:element name="e"><xs:keyref name="R" refer="f:K"/></xs:element></xs:schema>"#,
        );
        let node = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| is_xsd(node, "keyref"))
            .unwrap();
        let mut keys: SecureMap<String, Vec<Option<CompactString>>> = SecureMap::new();
        keys.insert(
            expanded_key(Some("urn:foreign"), "K"),
            vec![Some(CompactString::from("urn:foreign"))],
        );
        let own_ns = ctx.effective_ns_of_doc(ctx.doc(0));
        let mut imported_ns = None;
        check_node_uniqueness(
            node,
            &ctx,
            "urn:own",
            own_ns.as_deref(),
            &mut imported_ns,
            &mut BTreeSet::new(),
            &mut BTreeSet::new(),
            &keys,
        );
        assert_eq!(ctx.errors.borrow().len(), 1);
        assert!(ctx.errors.borrow()[0].contains("visible key/unique"));
        for (attribute, errors) in [("f:lang", 0), ("xml:lang", 1)] {
            let xml = format!(
                "<xs:schema xmlns:xs='{XSD_NS}' xmlns:f='urn:foreign' {attribute}='bad language'/>"
            );
            let ctx = campaign_representation_context(&xml);
            let root = ctx.doc(0).root().child_elements().next().unwrap().as_node();
            check_xml_lang(root, &ctx);
            assert_eq!(ctx.errors.borrow().len(), errors);
        }
    }

    #[test]
    fn campaign_local_type_uniqueness_checks_both_namespace_tables_and_every_cross_kind_name() {
        for (first, second) in [
            (
                "<xs:complexType name='T'/><xs:simpleType name='S'/>",
                "<xs:complexType name='T'/>",
            ),
            (
                "<xs:simpleType name='T'/><xs:complexType name='C'/>",
                "<xs:simpleType name='T'/>",
            ),
            (
                "<xs:complexType name='D'/><xs:complexType name='U'/>",
                "<xs:simpleType name='D'/>",
            ),
        ] {
            let docs = [("urn:a", first), ("urn:b", second)]
                .into_iter()
                .map(|(ns, body)| {
                    Document::parse(StringEventReader::from_str(&format!(
                    r#"<xs:schema xmlns:xs="{XSD_NS}" targetNamespace="{ns}">{body}</xs:schema>"#
                ))).unwrap()
                })
                .collect();
            let mut ctx = ctx_for(docs);
            ctx.doc_effective_ns = vec![Some("urn:a".into()), Some("urn:b".into())];
            register_top_level(&mut ctx, 0);
            register_top_level(&mut ctx, 1);
            assert!(!ctx.type_locals_unambiguous(), "{first}; {second}");
        }
    }

    #[test]
    fn campaign_identity_indexes_skip_nameless_constraints_and_keep_first_declaration_order() {
        let doc = Document::parse(StringEventReader::from_str(&format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}"><xs:element name="r"><xs:key><xs:field xpath="@ignored"/></xs:key><xs:key name="K"><xs:field xpath="@first"/></xs:key><xs:key name="K"><xs:field xpath="@second"/><xs:field xpath="@extra"/></xs:key></xs:element></xs:schema>"#
        ))).unwrap();
        let ctx = ctx_for(vec![doc]);
        let index = ctx.ic_index();
        assert_eq!(index.key_fields[&expanded_key(None, "K")], 1);
        let definitions = &index.named[&expanded_key(None, "K")];
        assert_eq!(definitions.len(), 2);
        let first = NodeRef::new(ctx.doc(definitions[0].0), definitions[0].1);
        let field = xsd_children(first).next().unwrap();
        assert_eq!(attr(field, "xpath").as_deref(), Some("@first"));
    }

    #[test]
    fn campaign_schema_error_locations_select_the_matching_namespace_copy() {
        let mut ctx = ctx_for(vec![
            doc_with_children(1),
            doc_with_children(1),
            doc_with_children(1),
        ]);
        ctx.namespace_copies
            .insert(("a.xsd".into(), Some("urn:a".into())), 1);
        ctx.namespace_copies
            .insert(("b.xsd".into(), Some("urn:b".into())), 2);
        ctx.error_at(
            ctx.doc(1).root().child_elements().next().unwrap().as_node(),
            "bad",
        );
        assert_eq!(ctx.error_context.borrow()[&0].0.as_deref(), Some("a.xsd"));
    }

    /// A document whose root has `n` distinct child elements, so each descent level can name a
    /// different definition (as a real derivation chain does).
    fn doc_with_children(n: usize) -> Document {
        let mut xml = String::from("<r>");
        for _ in 0..n {
            xml.push_str("<e/>");
        }
        xml.push_str("</r>");
        Document::parse(StringEventReader::from_str(&xml)).unwrap()
    }

    #[test]
    fn latest_type_entry_preserves_work_peak_and_cycle_failure_accounting() {
        let ctx = ctx_for(vec![doc_with_children(3)]);
        let handles: Vec<_> = ctx
            .doc(0)
            .root()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .child_elements()
            .map(|node| node.as_node().handle())
            .collect();
        let first = ctx
            .enter_type(NodeRef::new(ctx.doc(0), handles[0]))
            .unwrap();
        let second = ctx
            .enter_type(NodeRef::new(ctx.doc(0), handles[1]))
            .unwrap();
        let third = ctx
            .enter_type(NodeRef::new(ctx.doc(0), handles[2]))
            .unwrap();
        assert_eq!(ctx.type_peak_depth.get(), 3);
        drop(third);
        drop(second);
        assert_eq!(ctx.depth.get(), 1);
        assert_eq!(ctx.type_peak_depth.get(), 3);
        drop(first);
        assert_eq!(ctx.parsing.borrow().as_slice(), &[]);
        for cyclic in [false, true] {
            let ctx = ctx_for(vec![doc_with_children(1)]);
            let handle = ctx
                .doc(0)
                .root()
                .child_elements()
                .next()
                .unwrap()
                .as_node()
                .handle();
            ctx.depth.set(MAX_COMPILE_DEPTH);
            if cyclic {
                ctx.parsing.borrow_mut().push((0, handle));
            }
            assert!(ctx.enter_type(NodeRef::new(ctx.doc(0), handle)).is_none());
            assert_eq!(ctx.type_cycle_failures.get(), usize::from(cyclic));
            assert_eq!(ctx.depth_exhausted.get(), !cyclic);
            assert_eq!(ctx.depth.get(), MAX_COMPILE_DEPTH);
        }
        let mut ctx = ctx_for(vec![doc_with_children(1)]);
        ctx.options = ctx.options.with_max_component_expansions(1);
        let handle = ctx
            .doc(0)
            .root()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .handle();
        assert!(ctx.enter_type(NodeRef::new(ctx.doc(0), handle)).is_some());
        assert_eq!(ctx.component_expansions.get(), 1);
    }

    #[test]
    fn campaign_model_copy_budget_counts_owned_vectors_before_caching() {
        let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="C"><xs:sequence><xs:element name="a"/></xs:sequence><xs:attribute name="x"/></xs:complexType></xs:schema>"#;
        let schema = compile(xml, &|_| None).unwrap();
        let model = &schema.complex_types["C"];
        for limit in [0, 3, 4] {
            let document = Document::parse(StringEventReader::from_str(xml)).unwrap();
            let mut ctx = ctx_for(vec![document]);
            ctx.options = ctx.options.with_max_component_expansions(limit);
            let handle = ctx
                .doc(0)
                .root()
                .descendants()
                .find(|&node| is_xsd(node, "complexType"))
                .unwrap()
                .handle();
            ctx.cache_complex_type((0, handle), model);
            assert_eq!(ctx.cached_complex_type((0, handle)).is_some(), limit == 4);
            assert_eq!(ctx.component_expansions.get(), limit);
            assert_eq!(ctx.resource_exhausted(), limit < 4);
            if limit < 4 {
                assert!(!ctx.charge_expansions(0));
            }
        }
        let mut scalar = SimpleType::atomic(BuiltIn::String);
        scalar.facets.enumeration = vec!["a".into(), "aa".into()];
        scalar.facets.patterns = vec![vec![crate::xsd::validate::regex::Regex::compile("a")]];
        for limit in [4, 5] {
            let mut ctx = ctx_for(vec![Document::new().unwrap()]);
            ctx.options = ctx.options.with_max_component_expansions(limit);
            assert_eq!(ctx.charge_simple_type_copy(&scalar), limit == 5);
            assert_eq!(ctx.component_expansions.get(), limit);
            assert_eq!(ctx.resource_exhausted(), limit < 5);
        }
        let document = Document::parse(StringEventReader::from_str(xml)).unwrap();
        let ctx = ctx_for(vec![document]);
        let sequence = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| is_xsd(node, "sequence"))
            .unwrap();
        complex_type::parse_group(
            sequence,
            &ctx,
            &mut Vec::new(),
            complex_type::MAX_GROUP_DEPTH + 1,
        );
        assert!(ctx.resource_exhausted());
        assert!(!ctx.charge_expansions(0));
    }

    #[test]
    fn dec10_model_copy_charges_assertions_nested_groups_and_list_edges() {
        let assertion = Assertion {
            test: "true()".into(),
            namespaces: Rc::default(),
            default_ns: None,
        };
        let mut simple = SimpleType::atomic(BuiltIn::String);
        simple.facets.enumeration = vec!["a".into(), "b".into()];
        simple.facets.assertions = vec![assertion.clone(); 3];
        simple.facets.patterns = vec![
            vec![crate::xsd::validate::regex::Regex::compile("a")],
            vec![crate::xsd::validate::regex::Regex::compile("b"); 2],
        ];
        simple.variety = SimpleVariety::List(Box::new(SimpleRef::Named("string".into())));
        for limit in [11, 12, 13] {
            let mut ctx = ctx_for(vec![Document::new().unwrap()]);
            ctx.options = ctx.options.with_max_component_expansions(limit);
            assert_eq!(ctx.charge_simple_type_copy(&simple), limit >= 12);
            if limit >= 12 {
                assert_eq!(ctx.component_expansions.get(), 12);
            } else {
                assert!(ctx.resource_exhausted());
            }
        }
        let complex = ComplexType {
            attributes: Vec::new(),
            attribute_wildcard: None,
            content: Content::Elements(Group {
                compositor: Compositor::Sequence,
                particles: vec![Particle {
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                    term: Term::Group(Group {
                        compositor: Compositor::Sequence,
                        particles: Vec::new(),
                    }),
                }],
            }),
            mixed: false,
            is_abstract: false,
            derivation: None,
            final_: DerivationSet::default(),
            block: DerivationSet::default(),
            assertions: vec![assertion; 2],
            open_content: None,
        };
        for limit in [5, 6, 7] {
            let mut ctx = ctx_for(vec![Document::new().unwrap()]);
            ctx.options = ctx.options.with_max_component_expansions(limit);
            assert_eq!(ctx.charge_complex_type_copy(&complex), limit >= 6);
            if limit >= 6 {
                assert_eq!(ctx.component_expansions.get(), 6);
            } else {
                assert!(ctx.resource_exhausted());
            }
        }
    }

    #[test]
    fn latest_identity_index_skips_an_empty_document_without_losing_later_keys() {
        let doc = Document::parse(StringEventReader::from_str(&format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}"><xs:element name="r"><xs:key name="k"><xs:selector xpath="."/><xs:field xpath="@a"/></xs:key></xs:element></xs:schema>"#
        ))).unwrap();
        let ctx = ctx_for(vec![Document::new().unwrap(), doc]);
        assert_eq!(
            ctx.ic_index().key_fields.get(&expanded_key(None, "k")),
            Some(&1)
        );
    }

    fn named_ctx(xml: &str) -> Ctx {
        let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
        let mut ctx = ctx_for(vec![doc]);
        let doc = ctx.doc(0);
        let names: Vec<_> = doc
            .node(doc.document_element_handle().unwrap())
            .unwrap()
            .child_elements()
            .filter_map(|element| {
                let node = element.as_node();
                attr(node, "name").map(|name| (name, node.handle()))
            })
            .collect();
        for (name, handle) in names {
            ctx.simple_types.insert(name.clone(), (0, handle));
            ctx.simple_types_ns
                .insert(expanded_key(None, &name), (0, handle));
        }
        ctx
    }

    #[test]
    fn shared_simple_types_reuse_definitions_without_aliasing_loaded_documents() {
        let definition = |value| {
            Document::parse(StringEventReader::from_str(
            &format!("<xs:schema xmlns:xs='{XSD_NS}'><xs:simpleType name='Same'><xs:restriction base='xs:string'><xs:enumeration value='{value}'/></xs:restriction></xs:simpleType></xs:schema>")
        )).unwrap()
        };
        let ctx = ctx_for(vec![definition("first"), definition("second")]);
        let first_node = ctx
            .doc(0)
            .node(ctx.doc(0).document_element_handle().unwrap())
            .unwrap()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let second_node = ctx
            .doc(1)
            .node(ctx.doc(1).document_element_handle().unwrap())
            .unwrap()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let first = parse_shared_simple_type(first_node, &ctx);
        let first_again = parse_shared_simple_type(first_node, &ctx);
        let second = parse_shared_simple_type(second_node, &ctx);
        assert!(Rc::ptr_eq(&first, &first_again));
        assert!(!Rc::ptr_eq(&first, &second));
        assert_eq!(first.facets.enumeration[0].lexical, "first");
        assert_eq!(second.facets.enumeration[0].lexical, "second");
    }

    #[test]
    fn warm_simple_type_cache_preserves_combined_derivation_depth_admission() {
        let mut xml = format!(
            "<xs:schema xmlns:xs='{XSD_NS}'><xs:simpleType name='Base'><xs:restriction base='xs:string'/></xs:simpleType><xs:simpleType name='Derived'><xs:restriction base='Base'/></xs:simpleType>"
        );
        for _ in 0..MAX_COMPILE_DEPTH {
            xml.push_str("<xs:annotation/>");
        }
        xml.push_str("</xs:schema>");
        let ctx = named_ctx(&xml);
        let doc = ctx.doc(0);
        let nodes: Vec<_> = doc
            .node(doc.document_element_handle().unwrap())
            .unwrap()
            .child_elements()
            .map(|element| element.as_node().handle())
            .collect();
        let derived = NodeRef::new(doc, nodes[1]);
        parse_shared_simple_type(derived, &ctx);
        assert!(!ctx.resource_exhausted());
        let guards: Vec<_> = nodes[2..]
            .iter()
            .take(MAX_COMPILE_DEPTH - 1)
            .map(|&node| ctx.enter_type(NodeRef::new(doc, node)).unwrap())
            .collect();
        parse_shared_simple_type(derived, &ctx);
        assert!(
            ctx.depth_exhausted.get(),
            "a warm two-level type cannot fit beneath 199 active levels"
        );
        assert!(
            ctx.errors
                .borrow()
                .iter()
                .any(|error| error.contains("nested too deeply"))
        );
        drop(guards);
        assert_eq!(ctx.depth.get(), 0);
    }

    #[test]
    fn cycle_bailout_simple_types_are_not_published_in_the_parse_cache() {
        let ctx = named_ctx(&format!(
            "<xs:schema xmlns:xs='{XSD_NS}'><xs:simpleType name='Cycle'><xs:restriction base='Cycle'/></xs:simpleType></xs:schema>"
        ));
        let node = NodeRef::new(ctx.doc(0), ctx.simple_types["Cycle"].1);
        parse_shared_simple_type(node, &ctx);
        assert!(
            !ctx.depth_exhausted.get(),
            "cycle admission remains distinct from acyclic depth exhaustion"
        );
        assert!(ctx.simple_type_cache.borrow().is_empty());
        assert_eq!(ctx.depth.get(), 0);
    }

    /// The budget is a maximum, not an exclusive bound: exactly [`MAX_COMPILE_DEPTH`] levels are
    /// admitted, the refusal restores the counter it speculatively raised, the failure is recorded
    /// once, and every later descent is held to the much smaller post-failure budget.
    #[test]
    fn the_compile_depth_budget_is_exact_and_restores_the_counter_when_it_refuses() {
        let ctx = ctx_for(vec![doc_with_children(MAX_COMPILE_DEPTH + 4)]);
        let doc = ctx.doc(0);
        let nodes: Vec<NodeHandle> = doc
            .node(doc.document_element_handle().unwrap())
            .expect("source node")
            .child_elements()
            .map(|element| element.as_node().handle())
            .collect();

        let mut guards = Vec::new();
        for (level, &node) in nodes.iter().take(MAX_COMPILE_DEPTH).enumerate() {
            let guard = ctx.enter_type(NodeRef::new(doc as &dyn Navigator, node));
            assert!(guard.is_some(), "level {level} is within the budget");
            guards.push(guard);
        }
        assert_eq!(ctx.depth.get(), MAX_COMPILE_DEPTH);

        assert!(
            ctx.enter_type(NodeRef::new(
                doc as &dyn Navigator,
                nodes[MAX_COMPILE_DEPTH]
            ))
            .is_none(),
            "one level past the budget must be refused"
        );
        assert_eq!(
            ctx.depth.get(),
            MAX_COMPILE_DEPTH,
            "a refused entry must not leave the depth counter raised"
        );
        assert!(ctx.depth_exhausted.get());
        assert_eq!(ctx.errors.borrow().len(), 1);
        assert!(ctx.errors.borrow()[0].contains("nested too deeply"));

        assert!(
            ctx.enter_type(NodeRef::new(
                doc as &dyn Navigator,
                nodes[MAX_COMPILE_DEPTH + 1]
            ))
            .is_none()
        );
        assert_eq!(
            ctx.errors.borrow().len(),
            1,
            "the resource limit is reported once, not once per bail-out"
        );

        drop(guards);
        assert_eq!(ctx.depth.get(), 0, "every guard releases its level");

        // Once exhausted, the remaining descents only collect diagnostics, so they are held to the
        // much shallower post-failure budget.
        let mut guards = Vec::new();
        for (level, &node) in nodes.iter().take(POST_FAILURE_COMPILE_DEPTH).enumerate() {
            let guard = ctx.enter_type(NodeRef::new(doc as &dyn Navigator, node));
            assert!(
                guard.is_some(),
                "post-failure level {level} is within budget"
            );
            guards.push(guard);
        }
        assert!(
            ctx.enter_type(NodeRef::new(
                doc as &dyn Navigator,
                nodes[POST_FAILURE_COMPILE_DEPTH]
            ))
            .is_none(),
            "the post-failure budget is {POST_FAILURE_COMPILE_DEPTH}, not {MAX_COMPILE_DEPTH}"
        );
        drop(guards);
    }

    /// An expanded-name union lookup stops at the depth budget instead of reaching a union
    /// further down the restriction chain.
    #[test]
    fn expanded_union_member_lookup_stops_at_the_depth_budget() {
        let chain = |links: usize| {
            let mut body = format!("<xs:schema xmlns:xs='{XSD_NS}'>");
            for i in 0..links - 1 {
                write!(
                    body,
                    "<xs:simpleType name='T{i:03}'><xs:restriction base='T{:03}'/></xs:simpleType>",
                    i + 1
                )
                .unwrap();
            }
            write!(
                body,
                "<xs:simpleType name='T{:03}'><xs:union memberTypes='xs:int'/></xs:simpleType></xs:schema>",
                links - 1
            )
            .unwrap();
            named_ctx(&body)
        };

        let ctx = chain(MAX_COMPILE_DEPTH);
        assert_eq!(
            union_member_locals(&ctx, &expanded_key(None, "T000")),
            [expanded_key(Some(XSD_NS), "int")]
        );
        assert!(!ctx.depth_exhausted.get());

        let ctx = chain(MAX_COMPILE_DEPTH + 1);
        assert_eq!(
            union_member_locals(&ctx, &expanded_key(None, "T000")),
            Vec::<String>::new()
        );
        assert!(ctx.depth_exhausted.get());

        let ctx = chain(MAX_COMPILE_DEPTH + 1);
        assert!(!alt_type_derives_from(
            &ctx,
            &expanded_key(None, "T000"),
            &expanded_key(Some(XSD_NS), "string")
        ));
        assert!(ctx.depth_exhausted.get());

        let ctx = chain(MAX_COMPILE_DEPTH + 1);
        assert!(!alt_type_derives_from(&ctx, "T000", "string"));
        assert!(ctx.depth_exhausted.get());

        let ctx = chain(1);
        let only = expanded_key(None, "T000");
        assert!(!element_restriction_type_ok(
            &ctx,
            &only,
            &only,
            u32::try_from(MAX_COMPILE_DEPTH + 1).unwrap()
        ));
        assert!(ctx.depth_exhausted.get());
    }

    #[test]
    fn cached_type_spans_use_the_post_failure_budget_without_reporting_again() {
        let ctx = ctx_for(vec![doc_with_children(1)]);
        assert!(ctx.admit_cached_type_depth(MAX_COMPILE_DEPTH + 1));
        assert_eq!(ctx.type_peak_depth.get(), MAX_COMPILE_DEPTH);
        assert!(!ctx.depth_exhausted.get());
        assert!(!ctx.admit_cached_type_depth(MAX_COMPILE_DEPTH + 2));
        assert!(ctx.depth_exhausted.get());
        assert_eq!(ctx.errors.borrow().len(), 1);

        assert!(ctx.admit_cached_type_depth(POST_FAILURE_COMPILE_DEPTH + 1));
        assert!(!ctx.admit_cached_type_depth(POST_FAILURE_COMPILE_DEPTH + 2));
        assert_eq!(
            ctx.errors.borrow().len(),
            1,
            "the exhausted depth limit is reported once"
        );
    }

    /// Running out of budget while re-entering a definition already in progress is a *cycle*, which
    /// the dedicated cycle checks report (and sometimes exempt) — so it must not be recorded as a
    /// resource limit, and must not shrink the budget for the rest of the compile.
    #[test]
    fn re_entering_a_definition_in_progress_is_a_cycle_not_a_resource_limit() {
        let ctx = ctx_for(vec![doc_with_children(1)]);
        let doc = ctx.doc(0);
        let node = doc
            .node(doc.document_element_handle().unwrap())
            .expect("source node")
            .child_elements()
            .next()
            .unwrap();

        let guards: Vec<_> = (0..MAX_COMPILE_DEPTH)
            .map(|_| ctx.enter_type(node.as_node()))
            .collect();
        assert!(guards.iter().all(Option::is_some));

        assert!(ctx.enter_type(node.as_node()).is_none());
        assert!(
            ctx.errors.borrow().is_empty(),
            "a cycle is not a resource limit"
        );
        assert!(!ctx.depth_exhausted.get());
        drop(guards);
    }

    /// With imports in play, a reference is only checkable when its namespace is one this compile
    /// can see: the XSD namespace itself, the absent namespace (unless a namespace-less import may
    /// have populated it), or *any* loaded document's effective namespace.
    #[test]
    fn namespace_knowability_covers_xsd_the_absent_namespace_and_any_loaded_document() {
        let mut ctx = ctx_for(vec![Document::new().unwrap(), Document::new().unwrap()]);
        ctx.doc_effective_ns = vec![Some(CompactString::from("urn:a")), None];

        assert!(
            ctx.ns_is_knowable(Some("urn:zzz")),
            "without imports every namespace is fully loaded"
        );

        ctx.imports_present = true;
        assert!(
            ctx.ns_is_knowable(Some(XSD_NS)),
            "the XSD namespace is always knowable"
        );
        assert!(
            ctx.ns_is_knowable(Some("urn:a")),
            "one loaded document supplying the namespace is enough"
        );
        assert!(!ctx.ns_is_knowable(Some("urn:zzz")));
        assert!(ctx.ns_is_knowable(None), "the absent namespace is loaded");

        ctx.namespaceless_import = true;
        assert!(
            !ctx.ns_is_knowable(None),
            "a namespace-less import may have added components we cannot see"
        );
    }

    /// A `QName` reference is judged by the namespace its prefix resolves to where it is written.
    #[test]
    fn a_qname_reference_is_knowable_when_its_prefix_names_a_loaded_namespace() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:a="urn:a" xmlns:z="urn:zzz"><e/></r>"#,
        ))
        .unwrap();
        let mut ctx = ctx_for(vec![doc]);
        ctx.imports_present = true;
        ctx.doc_effective_ns = vec![Some(CompactString::from("urn:a"))];
        let doc = ctx.doc(0);
        let at = doc
            .node(doc.document_element_handle().unwrap())
            .expect("source node")
            .child_elements()
            .next()
            .unwrap();

        assert!(ctx.ref_is_knowable(at.as_node(), "a:Thing"));
        assert!(!ctx.ref_is_knowable(at.as_node(), "z:Thing"));
    }

    /// The identity-constraint index is a one-pass index over the *schema components*: an element
    /// merely named `key` in a foreign namespace (inside `xs:appinfo`, say) is not one. Building it
    /// is memoized, so `refer`/`ref` resolution stays a map lookup.
    #[test]
    fn the_constraint_index_records_only_xsd_declarations_and_is_built_once() {
        let doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:foo="urn:foo">
              <xs:annotation><xs:appinfo>
                <foo:key name="decoy"><xs:selector xpath="i"/><xs:field xpath="@a"/></foo:key>
              </xs:appinfo></xs:annotation>
              <xs:element name="e">
                <xs:key name="real"><xs:selector xpath="i"/><xs:field xpath="@a"/></xs:key>
                <xs:keyref name="pointer" refer="real"><xs:selector xpath="i"/><xs:field xpath="@b"/></xs:keyref>
                <xs:key name="impostor" ref="real"/>
              </xs:element>
            </xs:schema>"#))
        .unwrap();
        let ctx = ctx_for(vec![doc]);

        let index = ctx.ic_index();
        assert!(index.named.contains_key(&expanded_key(None, "real")));
        assert!(index.named.contains_key(&expanded_key(None, "pointer")));
        assert!(
            !index.named.contains_key(&expanded_key(None, "decoy")),
            "a foreign-namespace element named `key` is not an identity constraint"
        );
        assert_eq!(
            index.key_fields.get(&expanded_key(None, "real")).copied(),
            Some(1)
        );
        assert!(
            !index
                .key_fields
                .contains_key(&expanded_key(None, "pointer")),
            "a keyref declares no key fields of its own"
        );
        assert!(!index.key_fields.contains_key(&expanded_key(None, "decoy")));
        assert!(!index.key_names_ns.contains(&(None, "decoy".into())));
        assert!(!index.named.contains_key(&expanded_key(None, "impostor")));
        assert!(
            !index
                .key_fields
                .contains_key(&expanded_key(None, "impostor"))
        );
        assert!(!index.key_names_ns.contains(&(None, "impostor".into())));

        assert!(
            Rc::ptr_eq(&index, &ctx.ic_index()),
            "the index is built once and shared, not rebuilt per reference"
        );
    }

    /// A document that is not one of the loaded set has no cached effective namespace, so it falls
    /// back to its own `targetNamespace`, and only then to the compile's.
    #[test]
    fn an_unloaded_document_falls_back_to_its_own_target_namespace() {
        let mut ctx = ctx_for(vec![Document::new().unwrap()]);
        let named = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:outside"/>"#))
        .unwrap();
        let plain = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
        ))
        .unwrap();

        assert_eq!(
            ctx.effective_ns_of_doc(&named).as_deref(),
            Some("urn:outside")
        );
        assert_eq!(ctx.effective_ns_of_doc(&plain), None);

        ctx.target_ns = Some(CompactString::from("urn:ctx"));
        assert_eq!(
            ctx.effective_ns_of_doc(&plain).as_deref(),
            Some("urn:ctx"),
            "a no-namespace outsider adopts the compile's target namespace"
        );
        assert_eq!(
            ctx.effective_ns_of_doc(&named).as_deref(),
            Some("urn:outside"),
            "its own targetNamespace wins over the compile's"
        );
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        clippy::assertions_on_result_states,
        clippy::too_many_lines,
        clippy::redundant_clone,
        reason = "test code"
    )]

    use super::*;
    use crate::dom::LegacyNavigatorExt;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;

    fn no_resolve(_: &str) -> Option<String> {
        None
    }

    fn test_ctx(docs: Vec<Document>) -> Ctx {
        let len = docs.len();
        Ctx {
            docs: docs
                .into_iter()
                .map(|doc| Box::new(doc) as OwnedDocument)
                .collect(),
            regex_scratch: RefCell::new(crate::xsd::validate::regex::MatchScratch::default()),
            value_work: Cell::new(crate::xsd::validate::schema::DEFAULT_VALIDATION_WORK_LIMIT),
            enumeration_namespace_pool: RefCell::default(),
            loaded_schemas: SecureMap::new(),
            namespace_copies: BTreeMap::new(),
            doc_effective_ns: vec![None; len],
            target_ns: None,
            attribute_form_qualified: false,
            elements: BTreeMap::new(),
            elements_ns: BTreeMap::new(),
            attributes: BTreeMap::new(),
            attributes_ns: BTreeMap::new(),
            groups: BTreeMap::new(),
            attribute_groups: BTreeMap::new(),
            complex_types: BTreeMap::new(),
            simple_types: BTreeMap::new(),
            complex_types_ns: BTreeMap::new(),
            simple_types_ns: BTreeMap::new(),
            notations: BTreeSet::new(),
            notations_ns: BTreeSet::new(),
            imports_present: false,
            type_locals_unambiguous: OnceCell::new(),
            namespaceless_import: false,
            depth: Cell::new(0),
            depth_exhausted: Cell::new(false),
            group_depth_exhausted: Cell::new(false),
            parsing: RefCell::new(Vec::new()),
            options: crate::xsd::schema_options::SchemaOptions::default(),
            errors: RefCell::new(Vec::new()),
            error_context: RefCell::new(BTreeMap::new()),
            ic_index: RefCell::new(None),
            attribute_closures: RefCell::new(None),
            redefine_attribute_closures: RefCell::new(None),
            default_open_content: RefCell::new(BTreeMap::new()),
            top_level_definitions: RefCell::new(BTreeMap::new()),
            substitution_forest: OnceCell::new(),
            substitution_ancestry: RefCell::new(BTreeMap::new()),
            complex_type_cache: RefCell::new(BTreeMap::new()),
            simple_type_cache: RefCell::new(BTreeMap::new()),
            model_pool: ModelPool::default(),
            type_peak_depth: Cell::new(0),
            type_cycle_failures: Cell::new(0),
            component_expansions: Cell::new(0),
            regex_instructions: Cell::new(0),
            regex_table_work: Cell::new(0),
            regex_cache: RefCell::new(BTreeMap::new()),
            resource_failure: Cell::new(None),
        }
    }

    fn set_loaded_docs(ctx: &mut Ctx, locations: &[(&str, usize)]) {
        for &(location, index) in locations {
            ctx.loaded_schemas
                .insert(CompactString::from(location), LoadedSchema::Document(index));
        }
    }

    #[test]
    fn empty_document_schema_helpers_are_noops() {
        let mut ctx = test_ctx(vec![Document::new().unwrap()]);
        assert!(collect_key_names_ns(&ctx).is_empty());
        assert!(doc_imported_namespaces(ctx.doc(0)).is_empty());
        assert_eq!(document_signature(ctx.doc(0)), "");

        register_top_level(&mut ctx, 0);
        register_redefinitions(&mut ctx, 0);
        register_overrides(&mut ctx, 0);
        let schema = build_schema(&ctx, None);

        check_duplicate_top_level_names(&ctx);
        check_reserved_xsi_namespace(&ctx, None, false);
        check_schema_attribute_values(&ctx);
        check_value_constraints(&ctx, &schema);
        check_default_attributes(&ctx);
        check_open_content_schema(&ctx);
        check_redefine(&ctx);
        check_includes(&ctx);
        check_imports(&ctx);
        check_override_duplicates(&ctx);
        check_mutual_redefine_derivation_cycle(&ctx);
        assert!(resolve_named_constraint(&ctx, "missing").is_none());
        assert!(find_complex_type_in_ns(&ctx, None, "missing").is_none());
        assert!(ctx.simple_types_ns.values().all(|&loc| {
            simple_type_successors(&ctx, loc.0, NodeRef::new(ctx.doc(loc.0), loc.1)).is_empty()
        }));
        assert!(ctx.errors.borrow().is_empty());
    }

    #[test]
    fn simple_type_cycle_walk_expands_each_definition_once() {
        use core::fmt::Write as _;
        let chain = |links: usize, closed: bool| {
            let mut source =
                String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
            for i in 0..links {
                let next = if i + 1 < links {
                    format!("u{}", i + 1)
                } else if closed {
                    "u0".to_string()
                } else {
                    "xs:string".to_string()
                };
                let _ = write!(
                    source,
                    r#"<xs:simpleType name="u{i}"><xs:union memberTypes="{next}"/></xs:simpleType>"#
                );
            }
            source.push_str("</xs:schema>");
            let doc = Document::parse(StringEventReader::from_str(&source)).unwrap();
            let mut ctx = test_ctx(vec![doc]);
            register_top_level(&mut ctx, 0);
            check_simple_type_cycles(&ctx);
            let errors = ctx.errors.borrow().len();
            (ctx.component_expansions.get(), errors)
        };
        for links in [1_000, 2_000] {
            assert_eq!(chain(links, false), (2 * links - 1, 0));
            assert_eq!(chain(links, true), (2 * links, links));
        }
    }

    #[test]
    fn substitution_reach_queries_walk_each_graph_once() {
        use core::fmt::Write as _;
        let expansions = |links: usize, heads: usize, queries: usize| {
            let mut source = String::from(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e0"/><xs:element name="f0"/>"#,
            );
            for i in 1..=links {
                let group = ["e", "f"][..heads]
                    .iter()
                    .map(|head| format!("{head}{}", i - 1))
                    .collect::<Vec<_>>()
                    .join(" ");
                let _ = write!(
                    source,
                    r#"<xs:element name="e{i}" substitutionGroup="{group}"/><xs:element name="f{i}" substitutionGroup="{group}"/>"#
                );
            }
            source.push_str("</xs:schema>");
            let doc = Document::parse(StringEventReader::from_str(&source)).unwrap();
            let mut ctx = test_ctx(vec![doc]);
            register_top_level(&mut ctx, 0);
            let bottom = format!("e{links}");
            let middle = format!("e{}", links / 2);
            let heads = BaseHeads::new(&ctx, ["e0", bottom.as_str(), "e0", "x"]);
            for _ in 0..queries {
                assert_eq!(heads.substituted(&ctx, &bottom), (2, Some("e0")));
                assert_eq!(heads.own(&bottom), 1);
                assert_eq!(heads.substituted(&ctx, "e0"), (0, None));
                assert_eq!(heads.substituted(&ctx, &middle).0, 2);
            }
            ctx.component_expansions.get()
        };
        for links in [1_000, 2_000] {
            assert_eq!(expansions(links, 1, 1), 2 * links);
            assert_eq!(expansions(links, 1, 2_000), 2 * links);
            assert_eq!(expansions(links, 2, 1), 10 * links - 4 + 6);
            assert_eq!(expansions(links, 2, 2_000), 10 * links - 4 + 6 * 2_000);
        }
    }

    #[test]
    fn substitution_particles_charge_their_closure_once_per_particle() {
        use core::fmt::Write as _;
        for (members, particles) in [(10, 1), (10, 7), (300, 7)] {
            let mut source = String::from(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="h"/><xs:element name="b" block="substitution"/><xs:element name="n" substitutionGroup="b"/>"#,
            );
            for i in 0..members {
                let _ = write!(source, r#"<xs:element name="m{i}" substitutionGroup="h"/>"#);
            }
            source.push_str(
                r#"<xs:complexType name="t"><xs:sequence><xs:element name="h"/><xs:element ref="b"/>"#,
            );
            for _ in 0..particles {
                source.push_str(r#"<xs:element ref="h"/>"#);
            }
            source.push_str("</xs:sequence></xs:complexType></xs:schema>");
            let schema = compile::compile(&source, &|_| None).unwrap();
            let ctx = test_ctx(Vec::new());
            compile::charge_substitution_particles(&ctx, &schema);
            assert_eq!(ctx.component_expansions.get(), particles * (members + 1));
        }
    }

    #[test]
    fn private_schema_helpers_cover_remaining_value_branches() {
        assert_eq!(parse_nonneg_int("not-a-number"), None);
        assert!(restricted_name_test_ok("*"));

        let doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:attribute name="plain"/>
          <xs:simpleType name="Atomic"><xs:restriction base="xs:string"/></xs:simpleType>
          <xs:simpleType name="Listy"><xs:list itemType="xs:string"/></xs:simpleType>
          <xs:simpleType name="Uniony"><xs:union memberTypes="Atomic xs:int"/></xs:simpleType>
          <xs:simpleType name="AliasUnion"><xs:restriction base="Uniony"/></xs:simpleType>
          <xs:simpleType name="AnySimple"><xs:restriction base="xs:anySimpleType"/></xs:simpleType>
          <xs:simpleType name="NoRestriction"><xs:annotation/></xs:simpleType>
          <xs:simpleType name="CycleA"><xs:restriction base="CycleB"/></xs:simpleType>
          <xs:simpleType name="CycleB"><xs:restriction base="CycleA"/></xs:simpleType>
          <xs:simpleType name="IdAlias"><xs:restriction base="xs:ID"/></xs:simpleType>
          <xs:simpleType name="IdCycleA"><xs:restriction base="IdCycleB"/></xs:simpleType>
          <xs:simpleType name="IdCycleB"><xs:restriction base="IdCycleA"/></xs:simpleType>
          <xs:complexType name="PlainComplex"><xs:sequence/></xs:complexType>
          <xs:complexType name="SimpleComplex"><xs:simpleContent><xs:extension base="Atomic"/></xs:simpleContent></xs:complexType>
          <xs:complexType name="ChainComplex"><xs:simpleContent><xs:extension base="SimpleComplex"/></xs:simpleContent></xs:complexType>
          <xs:complexType name="AnySimpleComplex"><xs:simpleContent><xs:extension base="xs:anySimpleType"/></xs:simpleContent></xs:complexType>
          <xs:group name="seq"><xs:sequence/></xs:group>
          <xs:element name="elem"/>
        </xs:schema>"#))
    .unwrap();
        let mut ctx = test_ctx(vec![doc]);
        register_top_level(&mut ctx, 0);

        assert!(!complex_type_has_simple_content(&ctx, "missing"));
        assert!(!complex_type_has_simple_content(&ctx, "PlainComplex"));
        assert!(complex_type_has_simple_content(&ctx, "SimpleComplex"));
        assert!(simple_content_base_is_atomic(&ctx, "Atomic", 33));
        assert!(simple_content_base_is_atomic(&ctx, "Atomic", 0));
        assert!(simple_content_base_is_atomic(&ctx, "ChainComplex", 0));
        assert!(!simple_content_base_is_atomic(&ctx, "Listy", 0));
        assert!(!simple_content_base_is_atomic(&ctx, "missing", 0));
        assert!(!simple_content_base_is_atomic(&ctx, "AnySimpleComplex", 0));
        assert_eq!(
            simple_ref_builtin(
                &SimpleRef::Named(expanded_key(Some(XSD_NS), "int").into()),
                &ctx
            ),
            Some(BuiltIn::Int)
        );
        assert_eq!(
            simple_ref_builtin(&SimpleRef::Named(expanded_key(None, "Atomic").into()), &ctx),
            Some(BuiltIn::String)
        );
        assert_eq!(
            simple_ref_builtin(&SimpleRef::Named(expanded_key(None, "Listy").into()), &ctx),
            None
        );
        assert_eq!(
            simple_ref_builtin(
                &SimpleRef::Inline(Rc::new(SimpleType {
                    variety: SimpleVariety::List(Box::new(SimpleRef::Named(
                        expanded_key(Some(XSD_NS), "string").into()
                    ))),
                    facets: Facets::default(),
                    id_kind: IdKind::None,
                    base: None,
                })),
                &ctx
            ),
            None
        );
        assert!(declared_is_union(&ctx, &expanded_key(None, "Uniony")));
        assert!(declared_is_union(&ctx, &expanded_key(None, "AliasUnion")));
        assert!(!declared_is_union(&ctx, &expanded_key(None, "CycleA")));
        assert!(
            !ctx.depth_exhausted.get(),
            "a cycle is not an over-depth acyclic chain"
        );
        assert!(!declared_is_union(
            &ctx,
            &expanded_key(None, "NoRestriction")
        ));
        assert_eq!(
            union_member_locals(&ctx, &expanded_key(None, "Uniony")),
            vec![
                expanded_key(None, "Atomic"),
                expanded_key(Some(XSD_NS), "int")
            ]
        );
        assert_eq!(
            union_member_locals(&ctx, &expanded_key(None, "CycleA")).len(),
            0
        );
        assert_eq!(
            union_member_locals(&ctx, &expanded_key(None, "NoRestriction")).len(),
            0
        );
        assert!(element_restriction_type_ok(
            &ctx,
            &expanded_key(None, "Atomic"),
            &expanded_key(None, "Atomic"),
            u32::try_from(MAX_COMPILE_DEPTH).unwrap()
        ));
        assert!(!alt_type_derives_from(
            &ctx,
            &expanded_key(None, "CycleA"),
            &expanded_key(None, "Atomic")
        ));
        assert!(!ctx.depth_exhausted.get());
        let root = NodeRef::new(ctx.doc(0), ctx.doc(0).document_element_handle().unwrap());
        assert!(type_derived_from_id(&ctx, root, "IdAlias"));
        assert!(!type_derived_from_id(&ctx, root, "IdCycleA"));
        assert!(!alt_type_derives_from(&ctx, "Atomic", "NoRestriction"));
        assert!(!alt_type_derives_from(&ctx, "CycleA", "Atomic"));

        let group_ref_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:group ref="missing"/></xs:schema>"#))
    .unwrap();
        let group_ref_root = group_ref_doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let group_ref = group_ref_doc
            .child_elements(group_ref_root)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        assert!(!group_ref_is_non_all(
            crate::dom::NodeRef::new(&group_ref_doc, group_ref),
            &ctx
        ));

        assert!(simple_restriction_reaches(
            &ctx,
            "AnySimple",
            "anySimpleType",
            &mut BTreeSet::new()
        ));
        assert!(!simple_restriction_reaches(
            &ctx,
            "NoRestriction",
            "string",
            &mut BTreeSet::new()
        ));
        assert!(resolves_to_any_simple_type(
            &ctx,
            "AnySimple",
            &mut BTreeSet::new()
        ));
        assert!(!resolves_to_any_simple_type(
            &ctx,
            "NoRestriction",
            &mut BTreeSet::new()
        ));

        let no_base_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:restriction/><xs:element name="plain"/></xs:schema>"#))
    .unwrap();
        let no_base_root = no_base_doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let mut no_base_children = no_base_doc
            .child_elements(no_base_root)
            .map(|element| element.as_node().handle());
        check_simple_content_base(
            crate::dom::NodeRef::new(&no_base_doc, no_base_children.next().unwrap()),
            &ctx,
        );
        check_element_value_constraint(
            crate::dom::NodeRef::new(&no_base_doc, no_base_children.next().unwrap()),
            &ctx,
        );
        assert!(ctx.errors.borrow().is_empty());

        let attr_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:p="urn:p" block="nonsense" final="nonsense"/>"#))
    .unwrap();
        let attr_root = attr_doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let attr_ctx = test_ctx(vec![attr_doc]);
        for a in attr_ctx.doc(0).cursor_attributes(attr_root) {
            check_node_attribute_values(
                crate::dom::NodeRef::new(attr_ctx.doc(0), attr_root),
                crate::dom::NodeRef::new(attr_ctx.doc(0), a),
                &attr_ctx,
                &mut BTreeSet::new(),
            );
        }
        assert!(attr_ctx.errors.borrow().is_empty());
        assert!(!vc_qname_is(
            crate::dom::NodeRef::new(attr_ctx.doc(0), attr_root),
            "xs:anyAtomicType",
            false,
            1.0
        ));
    }

    #[test]
    fn resolver_and_registration_edge_paths_are_covered() {
        let empty = Document::new().unwrap();
        assert!(schema_locations(&empty).next().is_none());

        let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:include schemaLocation="missing.xsd"/>
      <xs:import namespace="urn:bad" schemaLocation="bad.xsd"/>
      <xs:redefine schemaLocation="redef.xsd">
        <xs:complexType name="RedefinedCt"><xs:complexContent><xs:restriction base="RedefinedCt"><xs:sequence/></xs:restriction></xs:complexContent></xs:complexType>
        <xs:simpleType name="RedefinedSt"><xs:restriction base="RedefinedSt"/></xs:simpleType>
        <xs:group name="RedefinedGroup"><xs:sequence/></xs:group>
        <xs:attributeGroup name="RedefinedAttrs"/>
        <xs:complexType name="RedefExtra"><xs:complexContent><xs:restriction base="RedefExtra"><xs:sequence/></xs:restriction></xs:complexContent></xs:complexType>
      </xs:redefine>
      <xs:override schemaLocation="ok.xsd">
        <xs:element name="overEl"/>
        <xs:complexType name="overCt"/>
        <xs:simpleType name="overSt"><xs:restriction base="xs:string"/></xs:simpleType>
        <xs:group name="overGroup"><xs:sequence/></xs:group>
        <xs:attributeGroup name="overAttrs"/>
        <xs:attribute name="ignored"/>
        <xs:element name="overEl2"/>
      </xs:override>
    </xs:schema>"#;
        let ok = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="fromOk"/>
        <xs:element name="overEl"/>
        <xs:complexType name="overCt"/>
        <xs:simpleType name="overSt"><xs:restriction base="xs:string"/></xs:simpleType>
        <xs:group name="overGroup"><xs:sequence/></xs:group>
        <xs:attributeGroup name="overAttrs"/>
        <xs:element name="overEl2"/>
    </xs:schema>"#;
        let schema = compile(main, &|loc| {
            match loc {
        "bad.xsd" => Some(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:bad"/>"#
                .to_string(),
        ),
        "not-schema.xsd" => Some("<notSchema/>".to_string()),
        "redef.xsd" => Some(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                <xs:complexType name="RedefinedCt"><xs:sequence/></xs:complexType>
                <xs:simpleType name="RedefinedSt"><xs:restriction base="xs:string"/></xs:simpleType>
                <xs:group name="RedefinedGroup"><xs:sequence/></xs:group>
                <xs:attributeGroup name="RedefinedAttrs"/>
                <xs:complexType name="RedefExtra"><xs:sequence/></xs:complexType>
            </xs:schema>"#
                .to_string(),
        ),
        "ok.xsd" => Some(ok.to_string()),
        _ => None,
    }
        })
        .unwrap();
        assert!(schema.element_by(None, "overEl").is_some());
        assert!(schema.element_by(None, "fromOk").is_some());
        assert!(schema.complex_types.contains_key("RedefinedCt"));
        assert!(schema.simple_types.contains_key("RedefinedSt"));
        assert!(schema.complex_types.contains_key("overCt"));
        assert!(schema.simple_types.contains_key("overSt"));
    }

    #[test]
    fn parser_component_edge_paths_are_covered() {
        let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="target" type="xs:string"/>
      <xs:element name="noSelector"><xs:unique name="u"><xs:selector xpath="."/><xs:field xpath="."/></xs:unique></xs:element>
      <xs:group name="self"><xs:sequence><xs:element name="s"/></xs:sequence></xs:group>
      <xs:attributeGroup name="attrs"><xs:attribute name="agAttr"/></xs:attributeGroup>
      <xs:simpleType name="emptyList"><xs:list itemType="xs:string"/></xs:simpleType>
      <xs:simpleType name="emptyUnion"><xs:union memberTypes="xs:string"/></xs:simpleType>
      <xs:simpleType name="badFacets"><xs:restriction base="xs:string">
        <xs:minLength value="1"/><xs:maxLength value="10"/>
        <xs:whiteSpace value="collapse"/><xs:pattern value=".*"/><xs:enumeration value="x"/>
        <xs:assertion test="true()"/>
      </xs:restriction></xs:simpleType>
      <xs:complexType name="BaseSimple"><xs:simpleContent><xs:extension base="xs:string">
        <xs:attribute name="baseAttr"/><xs:attribute name="derivedAttr"/><xs:assert test="true()"/>
      </xs:extension></xs:simpleContent></xs:complexType>
      <xs:complexType name="DerivedSimple"><xs:simpleContent><xs:restriction base="BaseSimple">
        <xs:minLength value="1"/><xs:attribute name="derivedAttr"/>
      </xs:restriction></xs:simpleContent></xs:complexType>
      <xs:complexType name="NoDer"><xs:complexContent mixed="true">
        <xs:restriction base="xs:anyType"><xs:openContent mode="none"/><xs:assert test="true()"/></xs:restriction>
      </xs:complexContent></xs:complexType>
      <xs:complexType name="RestrictedAnyBase"><xs:complexContent><xs:restriction base="xs:anyType">
        <xs:sequence><xs:element ref="target" minOccurs="0" maxOccurs="unbounded"/></xs:sequence>
      </xs:restriction></xs:complexContent></xs:complexType>
      <xs:complexType name="OddParticles"><xs:sequence>
        <xs:group ref="self"/><xs:element ref="target"/><xs:any notQName="xs:p"/>
      </xs:sequence><xs:attributeGroup ref="attrs"/></xs:complexType>
    </xs:schema>"#;
        let schema = compile(xsd, &no_resolve).unwrap();
        assert!(schema.simple_types.contains_key("emptyList"));
        assert!(schema.simple_types.contains_key("emptyUnion"));
        assert!(schema.simple_types.contains_key("badFacets"));
        assert!(schema.complex_types.contains_key("DerivedSimple"));
        assert!(schema.complex_types.contains_key("NoDer"));
        assert!(schema.complex_types.contains_key("RestrictedAnyBase"));
        assert!(schema.complex_types.contains_key("OddParticles"));
    }

    #[test]
    fn invalid_facet_values_make_compile_fail() {
        // A non-negative-integer facet with a bad value, and an unknown whiteSpace value, are
        // schema-validity errors (XSD Schema Representation Constraints).
        for bad in [
            r#"<xs:length value="nope"/>"#,
            r#"<xs:length value="-1"/>"#,
            r#"<xs:length value=""/>"#,
            r#"<xs:minLength value="x"/>"#,
            r#"<xs:maxLength value="1.5"/>"#,
            r#"<xs:totalDigits value="0"/>"#,
            r#"<xs:fractionDigits value="-2"/>"#,
            r#"<xs:whiteSpace value="unknown"/>"#,
        ] {
            let xsd = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="t"><xs:restriction base="xs:string">{bad}</xs:restriction></xs:simpleType></xs:schema>"#
            );
            assert!(compile(&xsd, &no_resolve).is_err(), "should reject: {bad}");
        }
        let ok = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="t"><xs:restriction base="xs:string"><xs:maxLength value="5"/></xs:restriction></xs:simpleType></xs:schema>"#;
        assert!(compile(ok, &no_resolve).is_ok());
    }

    #[test]
    fn direct_group_depth_and_content_combination_edges_are_covered() {
        let doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:sequence><xs:element name="a"/></xs:sequence></xs:schema>"#)).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let seq = xsd_children(crate::dom::NodeRef::new(&doc, root))
            .next()
            .unwrap()
            .handle();
        let ctx = Ctx {
            docs: vec![Box::new(doc)],
            regex_scratch: RefCell::new(crate::xsd::validate::regex::MatchScratch::default()),
            value_work: Cell::new(crate::xsd::validate::schema::DEFAULT_VALIDATION_WORK_LIMIT),
            enumeration_namespace_pool: RefCell::default(),
            loaded_schemas: SecureMap::new(),
            namespace_copies: BTreeMap::new(),
            doc_effective_ns: Vec::new(),
            target_ns: None,
            attribute_form_qualified: false,
            elements: BTreeMap::new(),
            elements_ns: BTreeMap::new(),
            attributes: BTreeMap::new(),
            attributes_ns: BTreeMap::new(),
            groups: BTreeMap::new(),
            attribute_groups: BTreeMap::new(),
            complex_types: BTreeMap::new(),
            simple_types: BTreeMap::new(),
            complex_types_ns: BTreeMap::new(),
            simple_types_ns: BTreeMap::new(),
            notations: BTreeSet::new(),
            notations_ns: BTreeSet::new(),
            imports_present: false,
            type_locals_unambiguous: OnceCell::new(),
            namespaceless_import: false,
            depth: Cell::new(0),
            depth_exhausted: Cell::new(false),
            group_depth_exhausted: Cell::new(false),
            parsing: RefCell::new(Vec::new()),
            options: crate::xsd::schema_options::SchemaOptions::default(),
            errors: RefCell::new(Vec::new()),
            error_context: RefCell::new(BTreeMap::new()),
            ic_index: RefCell::new(None),
            attribute_closures: RefCell::new(None),
            redefine_attribute_closures: RefCell::new(None),
            default_open_content: RefCell::new(BTreeMap::new()),
            top_level_definitions: RefCell::new(BTreeMap::new()),
            substitution_forest: OnceCell::new(),
            substitution_ancestry: RefCell::new(BTreeMap::new()),
            complex_type_cache: RefCell::new(BTreeMap::new()),
            simple_type_cache: RefCell::new(BTreeMap::new()),
            model_pool: ModelPool::default(),
            type_peak_depth: Cell::new(0),
            type_cycle_failures: Cell::new(0),
            component_expansions: Cell::new(0),
            regex_instructions: Cell::new(0),
            regex_table_work: Cell::new(0),
            regex_cache: RefCell::new(BTreeMap::new()),
            resource_failure: Cell::new(None),
        };
        let empty_group = parse_group(
            crate::dom::NodeRef::new(ctx.doc(0), seq),
            &ctx,
            &mut Vec::new(),
            MAX_GROUP_DEPTH + 1,
        );
        assert!(empty_group.particles.is_empty());
        assert!(ctx.group_depth_exhausted.get());

        let g = Group {
            compositor: Compositor::Sequence,
            particles: Vec::new(),
        };
        assert!(matches!(
            combine_content(Content::Empty, Content::Empty),
            Content::Empty
        ));
        assert!(matches!(
            combine_content(Content::Elements(g.clone()), Content::Empty),
            Content::Elements(_)
        ));
        assert!(matches!(
            combine_content(Content::Empty, Content::Elements(g)),
            Content::Elements(_)
        ));
    }

    #[test]
    fn direct_registration_and_fallback_edges_are_covered() {
        assert!(no_resolve("missing").is_none());
        let mut empty_ctx = Ctx {
            docs: vec![Box::new(Document::new().unwrap())],
            regex_scratch: RefCell::new(crate::xsd::validate::regex::MatchScratch::default()),
            value_work: Cell::new(crate::xsd::validate::schema::DEFAULT_VALIDATION_WORK_LIMIT),
            enumeration_namespace_pool: RefCell::default(),
            loaded_schemas: SecureMap::new(),
            namespace_copies: BTreeMap::new(),
            doc_effective_ns: Vec::new(),
            target_ns: None,
            attribute_form_qualified: false,
            elements: BTreeMap::new(),
            elements_ns: BTreeMap::new(),
            attributes: BTreeMap::new(),
            attributes_ns: BTreeMap::new(),
            groups: BTreeMap::new(),
            attribute_groups: BTreeMap::new(),
            complex_types: BTreeMap::new(),
            simple_types: BTreeMap::new(),
            complex_types_ns: BTreeMap::new(),
            simple_types_ns: BTreeMap::new(),
            notations: BTreeSet::new(),
            notations_ns: BTreeSet::new(),
            imports_present: false,
            type_locals_unambiguous: OnceCell::new(),
            namespaceless_import: false,
            depth: Cell::new(0),
            depth_exhausted: Cell::new(false),
            group_depth_exhausted: Cell::new(false),
            parsing: RefCell::new(Vec::new()),
            options: crate::xsd::schema_options::SchemaOptions::default(),
            errors: RefCell::new(Vec::new()),
            error_context: RefCell::new(BTreeMap::new()),
            ic_index: RefCell::new(None),
            attribute_closures: RefCell::new(None),
            redefine_attribute_closures: RefCell::new(None),
            default_open_content: RefCell::new(BTreeMap::new()),
            top_level_definitions: RefCell::new(BTreeMap::new()),
            substitution_forest: OnceCell::new(),
            substitution_ancestry: RefCell::new(BTreeMap::new()),
            complex_type_cache: RefCell::new(BTreeMap::new()),
            simple_type_cache: RefCell::new(BTreeMap::new()),
            model_pool: ModelPool::default(),
            type_peak_depth: Cell::new(0),
            type_cycle_failures: Cell::new(0),
            component_expansions: Cell::new(0),
            regex_instructions: Cell::new(0),
            regex_table_work: Cell::new(0),
            regex_cache: RefCell::new(BTreeMap::new()),
            resource_failure: Cell::new(None),
        };
        register_overrides(&mut empty_ctx, 0);
        register_top_level(&mut empty_ctx, 0);
        register_redefinitions(&mut empty_ctx, 0);
        let empty_set = parse_derivation_set(Some("unknown"));
        assert!(!empty_set.extension && !empty_set.restriction && !empty_set.substitution);

        let duplicate_locations = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:include schemaLocation="same.xsd"/>
      <xs:include schemaLocation="same.xsd"/>
    </xs:schema>"#;
        let schema = compile(duplicate_locations, &|loc| {
            (loc == "same.xsd").then(|| {
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="loaded"/>
            </xs:schema>"#
                    .to_string()
            })
        })
        .unwrap();
        assert!(schema.element_by(None, "loaded").is_some());

        let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="fallback"><xs:restriction base="xs:string"/></xs:simpleType>
      <xs:group name="emptyRef"><xs:sequence/></xs:group>
      <xs:simpleType name="base"><xs:restriction base="xs:string"/></xs:simpleType>
      <xs:complexType name="SimpleBase"><xs:simpleContent>
        <xs:extension base="base"><xs:attribute name="a"/></xs:extension>
      </xs:simpleContent></xs:complexType>
      <xs:complexType name="UsesGroup"><xs:group ref="emptyRef"/></xs:complexType>
      <xs:attributeGroup name="ag"><xs:attribute name="fromAg"/></xs:attributeGroup>
      <xs:complexType name="UsesAg"><xs:attributeGroup ref="ag"/></xs:complexType>
    </xs:schema>"#;
        let schema = compile(xsd, &no_resolve).unwrap();
        assert!(matches!(
            schema.simple_types.get("fallback").unwrap().variety,
            SimpleVariety::Atomic(BuiltIn::String)
        ));
        assert!(matches!(
            schema.complex_types.get("UsesGroup").unwrap().content,
            Content::Elements(_)
        ));
        assert_eq!(
            schema
                .complex_types
                .get("UsesAg")
                .unwrap()
                .attributes
                .first()
                .unwrap()
                .name,
            "fromAg"
        );
    }

    #[test]
    fn direct_parse_helpers_cover_remaining_redefine_and_wildcard_edges() {
        let doc = Document::parse(StringEventReader::from_str(
            r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:simpleType name="CycleA"><xs:restriction base="CycleB"/></xs:simpleType>
          <xs:simpleType name="CycleB"><xs:restriction base="CycleA"/></xs:simpleType>
          <xs:element name="declared"/>
          <xs:sequence>
            <xs:any notQName="##definedSibling"/>
            <xs:any notQName="##defined"/>
            <xs:any notQName="##defined"/>
            <xs:any notQName="declared"/>
            <xs:any notQName="other"/>
            <xs:element name="declared"/>
            <xs:element name="undeclared"/>
            <xs:element/>
          </xs:sequence>
        </xs:schema>"###,
        ))
        .unwrap();
        let mut ctx = test_ctx(vec![doc]);
        register_top_level(&mut ctx, 0);
        assert!(!simple_restriction_reaches(
            &ctx,
            "CycleA",
            "string",
            &mut BTreeSet::new()
        ));
        assert!(!resolves_to_any_simple_type(
            &ctx,
            "CycleA",
            &mut BTreeSet::new()
        ));

        let root = ctx.doc(0).document_element_handle().unwrap();
        let seq = xsd_children(crate::dom::NodeRef::new(ctx.doc(0), root))
            .find(|&n| n.local_name() == Some("sequence"))
            .unwrap();
        let nodes: Vec<_> = xsd_children(seq).collect();
        assert!(wildcard_notqname_excludes_sibling(nodes[0], nodes[5], &ctx));
        assert!(wildcard_notqname_excludes_sibling(nodes[1], nodes[5], &ctx));
        assert!(!wildcard_notqname_excludes_sibling(
            nodes[2], nodes[6], &ctx
        ));
        assert!(wildcard_notqname_excludes_sibling(nodes[3], nodes[5], &ctx));
        assert!(!wildcard_notqname_excludes_sibling(
            nodes[4], nodes[5], &ctx
        ));
        assert!(!wildcard_notqname_excludes_sibling(
            nodes[3], nodes[6], &ctx
        ));
        assert!(!sequence_boundary_ambiguous(nodes[0], nodes[5], &ctx, true));
        assert!(!sequence_boundary_ambiguous(nodes[5], nodes[6], &ctx, true));
        assert!(!sequence_boundary_ambiguous(nodes[5], nodes[7], &ctx, true));
        assert!(!wildcard_notqname_excludes_sibling(
            nodes[5], nodes[6], &ctx
        ));

        let redefine_err = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:redefine schemaLocation="base.xsd">
            <xs:attributeGroup name="ag">
              <xs:attribute name="req"/>
              <xs:attribute name="proh" use="optional"/>
              <xs:attribute name="fixed" fixed="changed"/>
            </xs:attributeGroup>
          </xs:redefine>
        </xs:schema>"#,
            &|loc| {
                (loc == "base.xsd").then(|| {
                    r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                  <xs:attributeGroup name="ag">
                    <xs:attribute name="req" use="required"/>
                    <xs:attribute name="proh" use="prohibited"/>
                    <xs:attribute name="fixed" fixed="base"/>
                  </xs:attributeGroup>
                </xs:schema>"#
                        .to_string()
                })
            },
        )
        .unwrap_err();
        assert!(redefine_err.contains("redefined attributeGroup"));

        let duplicate_self_ref = compile(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:redefine schemaLocation="base.xsd">
            <xs:attributeGroup name="ag">
              <xs:attributeGroup ref="ag"/>
              <xs:attribute name="dup"/>
            </xs:attributeGroup>
            <xs:group name="g"><xs:choice><xs:group ref="g"/><xs:element name="a"/></xs:choice></xs:group>
          </xs:redefine>
        </xs:schema>"#,
        &|loc| {
            (loc == "base.xsd").then(|| {
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                  <xs:attributeGroup name="ag"><xs:attribute name="dup"/></xs:attributeGroup>
                  <xs:group name="g"><xs:choice><xs:element name="a"/></xs:choice></xs:group>
                </xs:schema>"#
                    .to_string()
            })
        },
    )
    .unwrap_err();
        assert!(duplicate_self_ref.contains("more than once"));
        assert!(duplicate_self_ref.contains("duplicate element"));

        let base_doc = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:attributeGroup name="ag">
            <xs:attribute name="req" use="required"/>
            <xs:attribute name="proh" use="prohibited"/>
            <xs:attribute name="fixed" fixed="base"/>
            <xs:attribute/>
            <xs:annotation/>
          </xs:attributeGroup>
          <xs:group name="g"><xs:choice><xs:element name="a"/></xs:choice></xs:group>
          <xs:include schemaLocation="nested.xsd"/>
        </xs:schema>"#,
        ))
        .unwrap();
        let redef_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:attributeGroup name="ag">
            <xs:attributeGroup ref="nestedAg"/>
            <xs:attribute name="proh"/>
            <xs:attribute name="fixed" fixed="changed" type="xs:string"/>
            <xs:attribute name="extra" type="xs:string"/>
          </xs:attributeGroup>
          <xs:group name="g"><xs:choice><xs:group ref="g"/><xs:element name="a"/></xs:choice></xs:group>
        </xs:schema>"#))
    .unwrap();
        let nested_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:attributeGroup name="nestedAg"><xs:attribute name="nested" type="xs:int"/></xs:attributeGroup>
          <xs:group name="nestedGroup"><xs:sequence/></xs:group>
        </xs:schema>"#))
    .unwrap();
        let mut direct = test_ctx(vec![redef_doc, base_doc, nested_doc]);
        set_loaded_docs(&mut direct, &[("base.xsd", 1), ("nested.xsd", 2)]);
        register_top_level(&mut direct, 0);
        register_top_level(&mut direct, 1);
        register_top_level(&mut direct, 2);
        let redef_root = direct.doc(0).document_element_handle().unwrap();
        let redef_ag = xsd_children(crate::dom::NodeRef::new(direct.doc(0), redef_root))
            .find(|&n| n.local_name() == Some("attributeGroup"))
            .unwrap();
        check_redefine_attr_group_restriction(redef_ag, &direct, Some(1));
        check_redefine_attr_group_restriction(redef_ag, &direct, None);
        check_redefine_attr_group_self_ref_duplicates(redef_ag, &direct, Some(1));
        let anon_ag_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:attributeGroup/></xs:schema>"#))
    .unwrap();
        let anon_ag_ctx = test_ctx(vec![anon_ag_doc]);
        let anon_root = anon_ag_ctx.doc(0).document_element_handle().unwrap();
        let anon_ag = xsd_children(crate::dom::NodeRef::new(anon_ag_ctx.doc(0), anon_root))
            .next()
            .unwrap();
        check_redefine_attr_group_restriction(anon_ag, &anon_ag_ctx, Some(0));
        check_redefine_attr_group_self_ref_duplicates(anon_ag, &anon_ag_ctx, Some(0));
        let mut attr_types = BTreeMap::new();
        let mut guard = BTreeSet::new();
        collect_attribute_types(redef_ag, &direct, &mut attr_types, &mut guard);
        let no_ref_ag_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:attributeGroup><xs:attributeGroup/><xs:bogus/></xs:attributeGroup></xs:schema>"#))
    .unwrap();
        let no_ref_ctx = test_ctx(vec![no_ref_ag_doc]);
        let no_ref_root = no_ref_ctx.doc(0).document_element_handle().unwrap();
        let no_ref_ag = xsd_children(crate::dom::NodeRef::new(no_ref_ctx.doc(0), no_ref_root))
            .next()
            .unwrap();
        collect_attribute_types(no_ref_ag, &no_ref_ctx, &mut attr_types, &mut guard);
        assert_eq!(
            attr_types.get("fixed").map(String::as_str),
            Some("xs:string")
        );
        assert_eq!(attr_types.get("nested").map(String::as_str), Some("xs:int"));
        assert!(
            direct
                .errors
                .borrow()
                .iter()
                .any(|e| e.contains("extra") || e.contains("fixed"))
        );

        let redef_group = xsd_children(crate::dom::NodeRef::new(direct.doc(0), redef_root))
            .find(|&n| n.local_name() == Some("group"))
            .unwrap();
        check_redefine_group_self_ref_duplicates(redef_group, &direct, Some(1));
        check_redefine_group_self_ref_duplicates(redef_group, &direct, None);
        assert!(
            direct
                .errors
                .borrow()
                .iter()
                .any(|e| e.contains("duplicate element"))
        );
        assert!(find_group_definition(direct.doc(0), "g").is_some());
        assert!(find_original_group(&direct, 1, "nestedGroup", &mut BTreeSet::from([1])).is_none());
        assert!(find_original_group(&direct, 1, "nestedGroup", &mut BTreeSet::new()).is_some());
        assert!(find_original_group(&direct, 1, "missing", &mut BTreeSet::new()).is_none());
        let override_group_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:override schemaLocation="x"><xs:group name="og"><xs:sequence/></xs:group></xs:override></xs:schema>"#))
    .unwrap();
        assert!(find_group_definition(&override_group_doc, "og").is_some());

        let foreign_facet_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:restriction base="xs:string"><foreign/><xs:length value="1"/><xs:minLength value="2"/></xs:restriction></xs:schema>"#))
    .unwrap();
        let foreign_root = foreign_facet_doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let restriction = foreign_facet_doc
            .child_elements(foreign_root)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        check_facet_co_occurrence(
            crate::dom::NodeRef::new(&foreign_facet_doc, restriction),
            &ctx,
        );
        assert!(ctx.errors.borrow().iter().any(|e| e.contains("length")));
    }

    #[test]
    fn resolver_chains_and_override_errors_are_meaningful() {
        let chained_docs = BTreeMap::from([
            (
                "mid.xsd",
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                  <xs:include schemaLocation="leaf.xsd"/>
                </xs:schema>"#,
            ),
            (
                "leaf.xsd",
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                  <xs:element name="leaf" type="xs:string"/>
                </xs:schema>"#,
            ),
        ]);
        let chained = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:include schemaLocation="mid.xsd"/>
        </xs:schema>"#,
            &|loc| chained_docs.get(loc).map(|s| (*s).to_string()),
        )
        .unwrap();
        assert!(chained.element_by(None, "leaf").is_some());

        let override_err = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:override schemaLocation="base.xsd">
            <xs:element name="missing"/>
            <xs:element name="dupe"/>
            <xs:element name="dupe"/>
            <xs:annotation/>
            <xs:bogus name="ignored"/>
          </xs:override>
        </xs:schema>"#,
            &|loc| {
                (loc == "base.xsd").then(|| {
                    r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                  <xs:element name="dupe"/>
                </xs:schema>"#
                        .to_string()
                })
            },
        )
        .unwrap_err();
        assert!(override_err.contains("override"));

        let inline = compile(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="inlineComplex"><xs:complexType><xs:sequence/></xs:complexType></xs:element>
          <xs:element name="inlineSimple"><xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType></xs:element>
        </xs:schema>"#,
        &no_resolve,
    )
    .unwrap();
        assert!(inline.element_by(None, "inlineComplex").is_some());
        assert!(inline.element_by(None, "inlineSimple").is_some());
        let inline_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="c"><xs:complexType><xs:sequence/></xs:complexType></xs:element>
          <xs:element name="s"><xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType></xs:element>
        </xs:schema>"#))
    .unwrap();
        let inline_ctx = test_ctx(vec![inline_doc]);
        let inline_root = inline_ctx.doc(0).document_element_handle().unwrap();
        let inline_nodes: Vec<_> =
            xsd_children(crate::dom::NodeRef::new(inline_ctx.doc(0), inline_root)).collect();
        assert!(matches!(
            parse_alternative_type_ref(inline_nodes[0], &inline_ctx, &mut Vec::new()),
            Some(TypeRef::Inline(_))
        ));
        assert!(matches!(
            parse_alternative_type_ref(inline_nodes[1], &inline_ctx, &mut Vec::new()),
            Some(TypeRef::Inline(_))
        ));

        let empty_ctx = test_ctx(vec![Document::new().unwrap()]);
        assert!(!override_target_has_component(
            &empty_ctx,
            0,
            "element",
            "missing",
            &mut Vec::new()
        ));

        let hinted_docs = BTreeMap::from([
            (
                "hint.xsd",
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:h">
                  <xs:import namespace="urn:c" schemaLocation="child.xsd"/>
                </xs:schema>"#,
            ),
            (
                "child.xsd",
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:c">
                  <xs:element name="child" type="xs:string"/>
                </xs:schema>"#,
            ),
        ]);
        let hinted = compile_with_options_and_hints(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
            &|loc| hinted_docs.get(loc).map(|s| (*s).to_string()),
            crate::xsd::schema_options::SchemaOptions::default(),
            &[(Some("urn:h".to_string()), "hint.xsd".to_string())],
        )
        .unwrap();
        assert!(hinted.element_by(Some("urn:c"), "child").is_some());

        let mut ct = ComplexType {
            attributes: Vec::new(),
            attribute_wildcard: None,
            content: Content::Empty,
            mixed: false,
            is_abstract: false,
            derivation: None,
            final_: DerivationSet::default(),
            block: DerivationSet::default(),
            assertions: Vec::new(),
            open_content: None,
        };
        let no_root = Document::new().unwrap();
        apply_default_attributes(
            &mut ct,
            crate::dom::NodeRef::new(&no_root, no_root.root_handle().as_node()),
            &empty_ctx,
            &mut Vec::new(),
        );
        let no_default = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="T"/></xs:schema>"#))
    .unwrap();
        let no_default_ctx = test_ctx(vec![no_default]);
        let no_default_root = no_default_ctx.doc(0).document_element_handle().unwrap();
        let no_default_ct = xsd_children(crate::dom::NodeRef::new(
            no_default_ctx.doc(0),
            no_default_root,
        ))
        .next()
        .unwrap();
        apply_default_attributes(&mut ct, no_default_ct, &no_default_ctx, &mut Vec::new());
    }

    fn test_decl(name: &str) -> ElementDecl {
        ElementDecl {
            name: name.to_string().into(),
            namespace: None,
            type_ref: TypeRef::named_local("xs:string"),
            implicit_any_type: false,
            nillable: false,
            is_abstract: false,
            fixed: None,
            default: None,
            substitution_group: Vec::new(),
            block: DerivationSet::default(),
            constraints: Vec::new(),
            alternatives: Vec::new(),
            reference: false,
            recursive: false,
        }
    }

    fn test_particle(name: &str, min_occurs: u32, max_occurs: MaxOccurs) -> Particle {
        Particle {
            term: Term::Element(test_decl(name)),
            min_occurs,
            max_occurs,
        }
    }

    #[test]
    fn direct_particle_restriction_helpers_cover_edge_semantics() {
        let ctx_doc = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="head" block="substitution"/>
          <xs:element name="member" substitutionGroup="head"/>
        </xs:schema>"#,
        ))
        .unwrap();
        let mut ctx = test_ctx(vec![ctx_doc]);
        register_top_level(&mut ctx, 0);

        let alt_a = crate::xsd::validate::model::TypeAlternative {
            test: Some(" @kind = 'a' ".to_string().into()),
            type_ref: TypeRef::named_local("xs:string"),
            namespaces: Rc::default(),
            default_ns: None,
        };
        let alt_b = crate::xsd::validate::model::TypeAlternative {
            test: Some("@kind = 'b'".to_string().into()),
            type_ref: TypeRef::named_local("xs:int"),
            namespaces: Rc::default(),
            default_ns: None,
        };
        let mut a = test_decl("e");
        let mut b = test_decl("e");
        a.alternatives.push(alt_a.clone());
        b.alternatives.push(alt_b.clone());
        assert!(type_tables_differ(&a, &b));
        b.alternatives.clear();
        assert!(type_tables_differ(&a, &b));

        let empty_choice = Group {
            compositor: Compositor::Choice,
            particles: Vec::new(),
        };
        let frag = NameNfaBuilder::new().build_group(&empty_choice);
        assert!(!frag.nullable);
        assert_eq!(frag.first.len(), 0);
        assert!(content_language_subset(&Content::Empty, &Content::Empty, &ctx).is_none());

        let head = test_decl("head");
        assert!(!element_substitutes_for(
            &ctx,
            "member",
            &head,
            41,
            &mut BTreeSet::new()
        ));
        assert!(!element_substitutes_for(
            &ctx,
            "missing",
            &head,
            0,
            &mut BTreeSet::new()
        ));
        assert!(!element_substitutes_for(
            &ctx,
            "member",
            &head,
            0,
            &mut BTreeSet::new()
        ));

        let base_term = Term::Element(test_decl("base"));
        let base_occ = Occ {
            term: &base_term,
            min: 1,
            max: MaxOccurs::Bounded(1),
        };
        let wrapped = Group {
            compositor: Compositor::Sequence,
            particles: vec![test_particle("base", 1, MaxOccurs::Bounded(1))],
        };
        let wrap_term = Term::Group(wrapped);
        let wrap_occ = Occ {
            term: &wrap_term,
            min: 0,
            max: MaxOccurs::Bounded(2),
        };
        assert!(particle_restriction_invalid(wrap_occ, base_occ, &ctx, 0));
        assert!(particle_restriction_invalid(wrap_occ, base_occ, &ctx, 41));

        let any = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        let strict_any = Wildcard {
            process: ProcessContents::Strict,
            ..any.clone()
        };
        let any_term = Term::Any(any.clone());
        let strict_any_term = Term::Any(strict_any);
        assert!(particle_restriction_invalid(
            Occ {
                term: &any_term,
                min: 1,
                max: MaxOccurs::Bounded(1),
            },
            base_occ,
            &ctx,
            0,
        ));
        assert!(!particle_restriction_invalid(
            Occ {
                term: &strict_any_term,
                min: 1,
                max: MaxOccurs::Bounded(1),
            },
            Occ {
                term: &any_term,
                min: 1,
                max: MaxOccurs::Bounded(1),
            },
            &ctx,
            0,
        ));

        let choice = Group {
            compositor: Compositor::Choice,
            particles: vec![
                test_particle("base", 0, MaxOccurs::Bounded(1)),
                test_particle("base", 0, MaxOccurs::Bounded(2)),
            ],
        };
        let choice_term = Term::Group(choice);
        assert!(!particle_restriction_invalid(
            base_occ,
            Occ {
                term: &choice_term,
                min: 1,
                max: MaxOccurs::Bounded(1),
            },
            &ctx,
            0,
        ));

        let all_base = Group {
            compositor: Compositor::All,
            particles: vec![test_particle("a", 1, MaxOccurs::Bounded(1))],
        };
        let all_derived = Group {
            compositor: Compositor::Choice,
            particles: vec![test_particle("b", 1, MaxOccurs::Bounded(1))],
        };
        assert!(choice_restricts_all_invalid(&all_derived, &all_base));

        let mut branch = BTreeMap::new();
        let unbounded_particle = test_particle("a", 1, MaxOccurs::Unbounded);
        assert!(flatten_branch_elements(
            &unbounded_particle,
            1,
            Some(1),
            &mut branch
        ));
        assert_eq!(branch.get("a").map(|(_, max)| *max), Some(None));
    }

    #[test]
    fn facet_schema_rules_reject_meaningful_invalid_restrictions() {
        for (xsd, expected) in [
            (
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:simpleType name="Listy"><xs:list itemType="xs:int"/></xs:simpleType>
              <xs:simpleType name="Bad"><xs:restriction base="Listy"><xs:totalDigits value="2"/></xs:restriction></xs:simpleType>
            </xs:schema>"#,
                "does not apply to a list",
            ),
            (
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:simpleType name="Uniony"><xs:union memberTypes="xs:int xs:string"/></xs:simpleType>
              <xs:simpleType name="Bad"><xs:restriction base="Uniony"><xs:length value="1"/></xs:restriction></xs:simpleType>
            </xs:schema>"#,
                "does not apply to a union",
            ),
            (
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:simpleType name="Bad"><xs:restriction base="xs:boolean"><xs:minInclusive value="false"/></xs:restriction></xs:simpleType>
            </xs:schema>"#,
                "does not apply",
            ),
            (
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:simpleType name="Bad"><xs:restriction base="xs:NOTATION"><xs:enumeration value="missing"/></xs:restriction></xs:simpleType>
            </xs:schema>"#,
                "does not reference a declared notation",
            ),
            (
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:simpleType name="Base"><xs:restriction base="xs:string"><xs:length value="3" fixed="true"/></xs:restriction></xs:simpleType>
              <xs:simpleType name="Bad"><xs:restriction base="Base"><xs:length value="4"/></xs:restriction></xs:simpleType>
            </xs:schema>"#,
                "fixed in the base type",
            ),
        ] {
            let err = compile(xsd, &no_resolve).unwrap_err();
            assert!(err.contains(expected), "{err}");
        }
    }

    #[test]
    fn wildcard_namespace_algebra_and_builtin_derivation_edges() {
        for (derived, base) in [
            (BuiltIn::UnsignedInt, BuiltIn::NonNegativeInteger),
            (BuiltIn::UnsignedShort, BuiltIn::NonNegativeInteger),
            (BuiltIn::UnsignedByte, BuiltIn::NonNegativeInteger),
            (BuiltIn::NegativeInteger, BuiltIn::Integer),
            (BuiltIn::DateTimeStamp, BuiltIn::DateTime),
            (BuiltIn::YearMonthDuration, BuiltIn::Duration),
            (BuiltIn::DayTimeDuration, BuiltIn::Duration),
        ] {
            assert!(builtin_derived_from(derived, base));
        }
        assert!(!builtin_derived_from(BuiltIn::String, BuiltIn::Integer));

        let local = None;
        let target = Some("urn:t".to_string());
        let other = WildcardNs::Other;
        let list = WildcardNs::List(vec![local.clone(), Some("urn:x".to_string())]);
        let not_list = WildcardNs::NotList(vec![target.clone()]);
        assert!(matches!(
            intersect_ns(&other, &other, Some("urn:t")),
            WildcardNs::Other
        ));
        assert!(matches!(
            intersect_ns(&list, &other, Some("urn:t")),
            WildcardNs::List(v) if v == vec![Some("urn:x".to_string())]
        ));
        assert!(matches!(
            union_ns(&WildcardNs::List(vec![local.clone()]), &other, Some("urn:t")),
            WildcardNs::NotList(v) if !v.contains(&None)
        ));
        assert!(matches!(
            union_ns(&WildcardNs::List(vec![Some("urn:x".to_string())]), &not_list, Some("urn:t")),
            WildcardNs::NotList(v) if v == vec![target.clone()]
        ));
        assert!(matches!(
            union_ns(
                &WildcardNs::NotList(vec![local.clone(), target.clone()]),
                &WildcardNs::NotList(vec![target.clone()]),
                Some("urn:t")
            ),
            WildcardNs::NotList(v) if v == vec![target.clone()]
        ));
        assert!(matches!(
            union_ns(&other, &not_list, Some("urn:t")),
            WildcardNs::NotList(v) if v == vec![target.clone()]
        ));

        let key = expanded_key(Some("urn:x"), "a");
        let any = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Strict,
            not_qnames: Vec::new(),
        };
        let other_w = Wildcard {
            namespace: WildcardNs::Other,
            process: ProcessContents::Strict,
            not_qnames: Vec::new(),
        };
        let list_w = Wildcard {
            namespace: WildcardNs::List(vec![Some("urn:x".to_string())]),
            process: ProcessContents::Strict,
            not_qnames: Vec::new(),
        };
        let not_w = Wildcard {
            namespace: WildcardNs::NotList(vec![Some("urn:y".to_string())]),
            process: ProcessContents::Strict,
            not_qnames: Vec::new(),
        };
        assert!(wildcard_admits_qname(&any, &key, Some("urn:t")));
        assert!(wildcard_admits_qname(&other_w, &key, Some("urn:t")));
        assert!(wildcard_admits_qname(&list_w, &key, Some("urn:t")));
        assert!(wildcard_admits_qname(&not_w, &key, Some("urn:t")));

        let excluded = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Strict,
            not_qnames: vec![NotQName::QName(key.clone())],
        };
        assert!(!wildcard_admits_qname(&excluded, &key, Some("urn:t")));
        assert!(base_wildcard_ns_union_is_any(&[&any]));
        let local_w = Wildcard {
            namespace: WildcardNs::List(vec![None]),
            process: ProcessContents::Strict,
            not_qnames: Vec::new(),
        };
        let not_local_w = Wildcard {
            namespace: WildcardNs::NotList(vec![None]),
            process: ProcessContents::Strict,
            not_qnames: Vec::new(),
        };
        assert!(base_wildcard_ns_union_is_any(&[&local_w, &not_local_w]));
        let base_with_defined = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Strict,
            not_qnames: vec![NotQName::Defined],
        };
        assert!(!wildcard_subset_of_union(
            &any,
            &[&base_with_defined],
            Some("urn:t")
        ));
        assert!(wildcard_is_valid_restriction(
            &Wildcard {
                process: ProcessContents::Skip,
                ..any.clone()
            },
            &any,
            Some("urn:t")
        ));
    }

    #[test]
    fn direct_final_parser_edges_have_meaningful_assertions() {
        let doc = Document::parse(StringEventReader::from_str(r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:p="urn:p" xmlns:t="urn:t" targetNamespace="urn:t" defaultAttributes="t:defs" xpathDefaultNamespace="##targetNamespace">
          <xs:import namespace="urn:foreign"/>
          <xs:element name="declared"/>
          <xs:element name="head"/>
          <xs:element name="other"/>
          <xs:element name="member" substitutionGroup="head other"/>
          <xs:element name="memberUnknown" substitutionGroup="unknownHead"/>
          <xs:attributeGroup name="defs"><xs:attribute name="a"/></xs:attributeGroup>
          <xs:simpleType name="Listy"><xs:list itemType="xs:string"/></xs:simpleType>
          <xs:simpleType name="Uniony"><xs:union memberTypes="xs:int"><xs:simpleType><xs:list itemType="xs:string"/></xs:simpleType></xs:union></xs:simpleType>
          <xs:simpleType name="FreshUnion"><xs:union memberTypes="xs:int"/></xs:simpleType>
          <xs:simpleType name="NoBase"><xs:list itemType="xs:string"/></xs:simpleType>
          <xs:simpleType name="CycleA"><xs:restriction base="CycleB"/></xs:simpleType>
          <xs:simpleType name="CycleB"><xs:restriction base="CycleA"/></xs:simpleType>
          <xs:complexType name="BareAny"><xs:simpleContent><xs:extension base="xs:anySimpleType"/></xs:simpleContent></xs:complexType>
          <xs:complexType name="BareChild"><xs:simpleContent><xs:extension base="BareAny"/></xs:simpleContent></xs:complexType>
          <xs:complexType name="Narrow"><xs:simpleContent><xs:restriction base="BareAny"><xs:minLength value="1"/></xs:restriction></xs:simpleContent></xs:complexType>
          <xs:complexType name="Loop"><xs:simpleContent><xs:extension base="Loop"/></xs:simpleContent></xs:complexType>
          <xs:complexType name="NoStep"><xs:simpleContent/></xs:complexType>
          <xs:complexType name="Ext"><xs:complexContent><xs:extension base="Base"/></xs:complexContent></xs:complexType>
          <xs:complexType name="NoBaseStep"><xs:complexContent><xs:extension/></xs:complexContent></xs:complexType>
          <xs:group name="g"><xs:sequence><xs:element name="gchild"/></xs:sequence></xs:group>
          <xs:unique name="u"><xs:selector xpath="."/><xs:field xpath="."/></xs:unique>
        </xs:schema>"###))
    .unwrap();
        let mut ctx = test_ctx(vec![doc]);
        ctx.target_ns = Some("urn:t".to_string().into());
        ctx.doc_effective_ns = vec![Some("urn:t".to_string().into())];
        register_top_level(&mut ctx, 0);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let children: Vec<_> = xsd_children(crate::dom::NodeRef::new(ctx.doc(0), root)).collect();
        let node_named = |name: &str| {
            xsd_children(crate::dom::NodeRef::new(ctx.doc(0), root))
                .find(|&n| attr(n, "name").as_deref() == Some(name))
                .unwrap()
        };

        check_xsd_namespace_type_refs(children[1], &ctx);
        assert!(ctx.errors.borrow().is_empty());
        assert!(parse_one_constraint(children[0], &ctx).is_none());
        let c = parse_one_constraint(children.last().copied().unwrap(), &ctx).unwrap();
        assert_eq!(c.selector_default_ns.as_deref(), Some("urn:t"));
        for (declaration, valid) in [
            (
                r#"<xs:element name="definition"><xs:unique name="u"><xs:selector xpath="."/><xs:field xpath="."/></xs:unique></xs:element>"#,
                true,
            ),
            (
                r#"<xs:unique name="u"><xs:selector xpath="."/><xs:field xpath="."/></xs:unique>"#,
                false,
            ),
            (
                r#"<xs:element name="definition"><xs:unique name="u" ref="missing"/></xs:element>"#,
                false,
            ),
        ] {
            let source = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e"><xs:unique ref="u"/></xs:element>{declaration}</xs:schema>"#
            );
            let ref_doc = Document::parse(StringEventReader::from_str(&source)).unwrap();
            let mut ref_ctx = test_ctx(vec![ref_doc]);
            register_top_level(&mut ref_ctx, 0);
            let ref_root = ref_ctx.doc(0).document_element_handle().unwrap();
            let ref_el = xsd_children(crate::dom::NodeRef::new(ref_ctx.doc(0), ref_root))
                .next()
                .unwrap();
            let ref_unique = xsd_children(ref_el).next().unwrap();
            check_identity_constraint(ref_unique, &ref_ctx, "unique", Some("element"));
            assert_eq!(ref_ctx.errors.borrow().is_empty(), valid, "{declaration}");
            assert_eq!(
                parse_constraints(ref_el, &ref_ctx).len(),
                usize::from(valid)
            );
            if !valid {
                assert!(
                    ref_ctx
                        .errors
                        .borrow()
                        .iter()
                        .any(|error| error.contains("does not resolve"))
                );
            }
        }
        assert!(find_group_definition(ctx.doc(0), "missing").is_none());
        assert!(
            referenced_key_field_count(&test_ctx(vec![Document::new().unwrap()]), "k").is_none()
        );
        assert!(parse_alternative_type_ref(children[1], &ctx, &mut Vec::new()).is_none());
        assert!(!override_target_has_component(
            &ctx,
            0,
            "element",
            "declared",
            &mut vec![0]
        ));
        let inc_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:include schemaLocation="inc.xsd"/></xs:schema>"#))
    .unwrap();
        let inc_target = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="fromInc"/></xs:schema>"#))
    .unwrap();
        let mut inc_ctx = test_ctx(vec![inc_doc, inc_target]);
        set_loaded_docs(&mut inc_ctx, &[("inc.xsd", 1)]);
        assert!(override_target_has_component(
            &inc_ctx,
            0,
            "element",
            "fromInc",
            &mut Vec::new()
        ));
        let override_misc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:override schemaLocation="x"><xs:bogus name="ignored"/></xs:override></xs:schema>"#))
    .unwrap();
        let mut override_misc_ctx = test_ctx(vec![override_misc]);
        register_overrides(&mut override_misc_ctx, 0);
        assert!(override_misc_ctx.elements.is_empty());

        let mut ct = ComplexType {
            attributes: Vec::new(),
            attribute_wildcard: None,
            content: Content::Empty,
            mixed: false,
            is_abstract: false,
            derivation: None,
            final_: DerivationSet::default(),
            block: DerivationSet::default(),
            assertions: Vec::new(),
            open_content: None,
        };
        apply_default_attributes(&mut ct, node_named("BareAny"), &ctx, &mut Vec::new());
        assert_eq!(ct.attributes.len(), 1);
        ct.attributes.clear();
        apply_default_attributes(
            &mut ct,
            node_named("BareAny"),
            &ctx,
            &mut vec![attribute_group_guard_key(&expanded_key(
                Some("urn:t"),
                "defs",
            ))],
        );
        assert!(ct.attributes.is_empty());
        assert!(simple_content_base_is_bare_anysimpletype(
            &ctx,
            "BareChild",
            &mut Vec::new()
        ));
        assert!(!simple_content_base_is_bare_anysimpletype(
            &ctx,
            "Loop",
            &mut Vec::new()
        ));
        assert!(!simple_content_base_is_bare_anysimpletype(
            &ctx,
            "Narrow",
            &mut Vec::new()
        ));
        assert!(!simple_content_base_is_bare_anysimpletype(
            &ctx,
            "NoStep",
            &mut Vec::new()
        ));
        assert!(!complex_derivation_uses_extension("Loop", "Base", &ctx));

        let ext_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexContent><xs:extension base="Base"><xs:openContent mode="suffix"/></xs:extension></xs:complexContent></xs:schema>"#))
    .unwrap();
        let empty_ctx = test_ctx(vec![ext_doc]);
        check_extension_open_content(None, None, &empty_ctx);
        assert!(empty_ctx.errors.borrow().is_empty());
        let open = OpenContent {
            mode: OpenContentMode::Interleave,
            wildcard: Wildcard {
                namespace: WildcardNs::Any,
                process: ProcessContents::Skip,
                not_qnames: Vec::new(),
            },
        };
        let suffix = OpenContent {
            mode: OpenContentMode::Suffix,
            ..open.clone()
        };
        check_extension_open_content(Some(&open), Some(&suffix), &empty_ctx);
        assert!(
            empty_ctx
                .errors
                .borrow()
                .iter()
                .any(|e| e.contains("open content"))
        );

        let mut a = test_decl("e");
        let mut b = test_decl("e");
        a.alternatives
            .push(crate::xsd::validate::model::TypeAlternative {
                test: Some("@x".to_string().into()),
                type_ref: TypeRef::named_local("A"),
                namespaces: Rc::default(),
                default_ns: None,
            });
        b.alternatives
            .push(crate::xsd::validate::model::TypeAlternative {
                test: Some("@x".to_string().into()),
                type_ref: TypeRef::named_local("B"),
                namespaces: Rc::default(),
                default_ns: None,
            });
        assert!(type_tables_differ(&a, &b));

        let mut member_decl = test_decl("memberUnknown");
        member_decl.substitution_group = vec![(None, "unknownHead".into())];
        assert!(!element_substitutes_for(
            &ctx,
            "memberUnknown",
            &test_decl("head"),
            0,
            &mut BTreeSet::new()
        ));
        let anon_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:sequence><xs:any notQName="x"/><xs:element/></xs:sequence></xs:schema>"#))
    .unwrap();
        let anon_root = anon_doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let anon_seq = xsd_children(crate::dom::NodeRef::new(&anon_doc, anon_root))
            .next()
            .unwrap();
        let anon_nodes: Vec<_> = xsd_children(anon_seq).collect();
        assert!(!wildcard_notqname_excludes_sibling(
            anon_nodes[0],
            anon_nodes[1],
            &ctx
        ));

        let any = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        let list_x = Wildcard {
            namespace: WildcardNs::List(vec![Some("urn:x".to_string())]),
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        let group_with_wild = Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                term: Term::Any(any.clone()),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        };
        let group_term = Term::Group(group_with_wild.clone());
        let any_term = Term::Any(list_x.clone());
        assert!(particle_restriction_invalid(
            Occ {
                term: &group_term,
                min: 1,
                max: MaxOccurs::Bounded(1)
            },
            Occ {
                term: &any_term,
                min: 1,
                max: MaxOccurs::Bounded(1)
            },
            &ctx,
            0,
        ));
        assert!(!particle_restriction_invalid(
            Occ {
                term: &any_term,
                min: 1,
                max: MaxOccurs::Bounded(1)
            },
            Occ {
                term: &group_term,
                min: 1,
                max: MaxOccurs::Bounded(1)
            },
            &ctx,
            0,
        ));
        let two_particle_group = Term::Group(Group {
            compositor: Compositor::Sequence,
            particles: vec![
                test_particle("a", 1, MaxOccurs::Bounded(1)),
                test_particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        });
        assert!(!particle_restriction_invalid(
            Occ {
                term: &any_term,
                min: 1,
                max: MaxOccurs::Bounded(1)
            },
            Occ {
                term: &two_particle_group,
                min: 1,
                max: MaxOccurs::Bounded(1)
            },
            &ctx,
            0,
        ));

        assert!(!element_restricts_sequence_invalid(
            &test_decl("a"),
            1,
            Occ {
                term: &Term::Element(test_decl("a")),
                min: 1,
                max: MaxOccurs::Bounded(1)
            },
            &ctx,
            true,
        ));
        let element_sequence = Term::Group(Group {
            compositor: Compositor::Sequence,
            particles: vec![
                test_particle("b", 1, MaxOccurs::Bounded(1)),
                test_particle("c", 1, MaxOccurs::Bounded(1)),
            ],
        });
        assert!(element_restricts_sequence_invalid(
            &test_decl("a"),
            1,
            Occ {
                term: &element_sequence,
                min: 1,
                max: MaxOccurs::Bounded(1),
            },
            &ctx,
            true,
        ));
        let base_seq = Group {
            compositor: Compositor::Sequence,
            particles: vec![
                test_particle("a", 1, MaxOccurs::Bounded(1)),
                Particle {
                    term: Term::Group(Group {
                        compositor: Compositor::Sequence,
                        particles: vec![test_particle("b", 1, MaxOccurs::Bounded(1))],
                    }),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                test_particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        };
        let base_seq_term = Term::Group(base_seq);
        assert!(element_restricts_sequence_invalid(
            &test_decl("a"),
            1,
            Occ {
                term: &base_seq_term,
                min: 1,
                max: MaxOccurs::Bounded(1)
            },
            &ctx,
            true,
        ));
        let mut re_bad = test_decl("typed");
        re_bad.type_ref = TypeRef::named_local("xs:string");
        let mut be_bad = test_decl("typed");
        be_bad.type_ref = TypeRef::named_local("xs:int");
        be_bad.fixed = Some("base".to_string().into());
        let bad_seq_term = Term::Group(Group {
            compositor: Compositor::Sequence,
            particles: vec![
                Particle {
                    term: Term::Element(be_bad),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                test_particle("optional", 0, MaxOccurs::Bounded(1)),
            ],
        });
        assert!(element_restricts_sequence_invalid(
            &re_bad,
            1,
            Occ {
                term: &bad_seq_term,
                min: 1,
                max: MaxOccurs::Bounded(1)
            },
            &ctx,
            true,
        ));

        let all_with_wild = Group {
            compositor: Compositor::All,
            particles: vec![Particle {
                term: Term::Any(any.clone()),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        };
        assert!(!base_all_required_uncovered(
            &group_with_wild,
            &all_with_wild
        ));
        assert!(!choice_restricts_all_invalid(
            &group_with_wild,
            &all_with_wild
        ));
        let all_a = Group {
            compositor: Compositor::All,
            particles: vec![test_particle("a", 1, MaxOccurs::Bounded(1))],
        };
        let choice_b = Group {
            compositor: Compositor::Choice,
            particles: vec![test_particle("b", 1, MaxOccurs::Bounded(1))],
        };
        assert!(choice_restricts_all_invalid(&choice_b, &all_a));
        let choice_a_optional = Group {
            compositor: Compositor::Choice,
            particles: vec![test_particle("a", 0, MaxOccurs::Bounded(1))],
        };
        assert!(choice_restricts_all_invalid(&choice_a_optional, &all_a));
        let choice_a_many = Group {
            compositor: Compositor::Choice,
            particles: vec![test_particle("a", 1, MaxOccurs::Bounded(2))],
        };
        assert!(choice_restricts_all_invalid(&choice_a_many, &all_a));
        assert!(!all_all_invalid(&all_with_wild, &all_a, &ctx, 0));
        assert!(all_all_invalid(
            &Group {
                compositor: Compositor::All,
                particles: vec![test_particle("b", 1, MaxOccurs::Bounded(1))]
            },
            &all_a,
            &ctx,
            0
        ));

        let sub_ctx = ctx;
        let all_heads = Group {
            compositor: Compositor::All,
            particles: vec![
                test_particle("head", 0, MaxOccurs::Bounded(1)),
                test_particle("other", 0, MaxOccurs::Bounded(1)),
            ],
        };
        let all_member = Group {
            compositor: Compositor::All,
            particles: vec![test_particle("member", 1, MaxOccurs::Bounded(1))],
        };
        assert!(!all_all_substitution_invalid(
            &all_member,
            &all_heads,
            &sub_ctx
        ));
        let non_element_all = Group {
            compositor: Compositor::All,
            particles: vec![Particle {
                term: two_particle_group,
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        };
        assert!(!all_all_substitution_invalid(
            &non_element_all,
            &all_heads,
            &sub_ctx
        ));
        assert!(all_all_substitution_invalid(
            &all_member,
            &non_element_all,
            &sub_ctx
        ));

        let mut flat = Vec::new();
        let deep = [test_particle("deep", 1, MaxOccurs::Bounded(1))];
        flatten_sequence_particles(&deep, &mut flat, 41);
        assert_eq!(flat.len(), 1);

        let uniony = xsd_children(crate::dom::NodeRef::new(sub_ctx.doc(0), root))
            .find(|&n| attr(n, "name").as_deref() == Some("Uniony"))
            .and_then(|n| xsd_children(n).next())
            .unwrap();
        assert!(union_has_composite_member(uniony, &sub_ctx, 0));
        assert!(union_has_composite_member(uniony, &sub_ctx, 17));
        assert!(!type_provably_not_derived("xs:string", "Uniony", &sub_ctx));
        assert!(type_provably_not_derived("Listy", "FreshUnion", &sub_ctx));
        assert!(type_provably_not_derived("NoBase", "xs:string", &sub_ctx));
        assert!(!type_provably_not_derived("CycleA", "xs:string", &sub_ctx));
        assert!(!type_provably_not_derived(
            "DefinitelyUnknown",
            "xs:string",
            &sub_ctx
        ));
        assert!(complex_derivation_uses_extension("Ext", "Base", &sub_ctx));
        assert!(!complex_derivation_uses_extension(
            "NoStep", "Base", &sub_ctx
        ));
        assert!(!complex_derivation_uses_extension(
            "NoBaseStep",
            "Base",
            &sub_ctx
        ));
        let ext_node = xsd_children(crate::dom::NodeRef::new(sub_ctx.doc(0), root))
            .find(|&n| attr(n, "name").as_deref() == Some("Ext"))
            .unwrap();
        assert_eq!(
            complex_chain_methods_to(ext_node, "Base", &sub_ctx),
            Some((true, false))
        );
        let loop_node = xsd_children(crate::dom::NodeRef::new(sub_ctx.doc(0), root))
            .find(|&n| attr(n, "name").as_deref() == Some("Loop"))
            .unwrap();
        assert_eq!(complex_chain_methods_to(loop_node, "Base", &sub_ctx), None);
        assert_eq!(
            redefine_self_base_original(&sub_ctx, NodeRef::new(sub_ctx.doc(0), loop_node.handle())),
            None
        );

        let excluded = expanded_key(Some("urn:x"), "blocked");
        let derived = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Strict,
            not_qnames: vec![NotQName::QName(excluded.clone())],
        };
        let base_a = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Strict,
            not_qnames: vec![NotQName::Defined],
        };
        assert!(!wildcard_subset_of_union(
            &derived,
            &[&base_a],
            Some("urn:t")
        ));
        let base_b = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Strict,
            not_qnames: vec![NotQName::QName(excluded)],
        };
        let base_c = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Strict,
            not_qnames: Vec::new(),
        };
        assert!(wildcard_subset_of_union(
            &derived,
            &[&base_b, &base_c],
            Some("urn:t")
        ));
        assert!(wildcard_is_valid_restriction(
            &derived,
            &Wildcard {
                namespace: WildcardNs::Any,
                process: ProcessContents::Strict,
                not_qnames: vec![NotQName::Defined],
            },
            Some("urn:t")
        ));
        assert!(matches!(
            union_ns(&WildcardNs::Other, &WildcardNs::Other, Some("urn:t")),
            WildcardNs::Other
        ));
        let mut resolved = BTreeMap::new();
        assert!(
            resolve_ct_attributes(
                "Missing",
                &Schema::new(),
                &mut resolved,
                &mut Vec::new(),
                &sub_ctx
            )
            .is_empty()
        );
        let facet_ctx = test_ctx(vec![Document::new().unwrap()]);
        check_facet_restriction(
            &Facets {
                min_length: Some(1),
                length: Some(3),
                ..Facets::default()
            },
            &Facets {
                min_length: Some(2),
                length: Some(4),
                ..Facets::default()
            },
            None,
            &facet_ctx,
        );
        assert!(
            facet_ctx
                .errors
                .borrow()
                .iter()
                .any(|e| e.contains("minLength"))
        );
        assert!(
            facet_ctx
                .errors
                .borrow()
                .iter()
                .any(|e| e.contains("length must"))
        );
        let fixed_no_value_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:simpleType name="Base"><xs:restriction base="xs:string"><xs:length fixed="true"/></xs:restriction></xs:simpleType>
          <xs:restriction base="Base"><xs:length value="2"/></xs:restriction>
        </xs:schema>"#))
    .unwrap();
        let mut fixed_ctx = test_ctx(vec![fixed_no_value_doc]);
        register_top_level(&mut fixed_ctx, 0);
        let fixed_root = fixed_ctx.doc(0).document_element_handle().unwrap();
        let fixed_restriction =
            xsd_children(crate::dom::NodeRef::new(fixed_ctx.doc(0), fixed_root))
                .find(|&n| n.local_name() == Some("restriction"))
                .unwrap();
        check_fixed_facet_override(fixed_restriction, Some("Base"), &fixed_ctx);
        assert!(fixed_ctx.errors.borrow().is_empty());
    }
    #[test]
    fn functional_gap_representation_matrix() {
        let doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
             xmlns:f="urn:f" xmlns:u="urn:u" targetNamespace="urn:self">
          <xs:import namespace="urn:self"/>
          <xs:annotation><xs:documentation source="%"/></xs:annotation>
          <xs:complexType><xs:sequence/></xs:complexType>
          <xs:simpleType><xs:restriction/></xs:simpleType>
          <xs:element default="x">text<f:x/></xs:element>
          <xs:attribute inheritable="bad"/>
          <xs:group><xs:sequence/></xs:group><xs:attributeGroup/>
          <xs:element name="ordered"><xs:unique name="u"><xs:field name="n"/></xs:unique>
            <xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType>
            <xs:alternative/><xs:alternative test="true()"/>
          </xs:element>
          <xs:selector name="n"/>
          <xs:simpleType name="L"><xs:list itemType="Missing"><xs:element/></xs:list></xs:simpleType>
          <xs:simpleType name="U"><xs:union memberTypes="Missing Also"><xs:complexType/></xs:union></xs:simpleType>
          <xs:complexType name="C"><xs:anyAttribute/><xs:attribute name="late"/>
            <xs:simpleContent/><xs:sequence/></xs:complexType>
          <xs:complexType name="B"><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType>
          <xs:complexType name="S"><xs:simpleContent><xs:restriction base="B">
            <xs:attribute name="a"/><xs:anyAttribute/><xs:attribute name="late"/>
          </xs:restriction></xs:simpleContent></xs:complexType>
          <xs:complexType name="F"><xs:simpleContent><xs:restriction base="B">
            <xs:attribute name="a"/><xs:length value="1"/>
          </xs:restriction></xs:simpleContent></xs:complexType>
          <xs:complexType name="W"><xs:complexContent/></xs:complexType>
          <xs:element name="refs" type="u:T" substitutionGroup="u:H Missing"/>
          <xs:attribute name="badType" type="Missing"/>
          <xs:any notNamespace="urn:x"/>
          <xs:restriction base="xs:string"><xs:maxInclusive value="1"/><xs:maxExclusive value="2"/></xs:restriction>
        </xs:schema>"#))
    .unwrap();
        let mut ctx = test_ctx(vec![doc]);
        ctx.target_ns = Some("urn:self".to_string().into());
        ctx.doc_effective_ns = vec![Some("urn:self".to_string().into())];
        ctx.options = crate::xsd::schema_options::SchemaOptions::default()
            .with_version(crate::xsd::schema_options::SchemaVersion::Xsd10);
        register_top_level(&mut ctx, 0);
        assert_eq!(
            doc_imported_namespaces(ctx.doc(0)),
            BTreeSet::from([Some(CompactString::from("urn:self"))])
        );
        check_schema_attribute_values(&ctx);
        check_imports(&ctx);
        let errors = ctx.errors.borrow().join("\n");
        for expected in [
            "source",
            "foreign-namespace",
            "character content",
            "global xs:complexType requires",
            "global xs:simpleType requires",
            "inheritable",
            "final xs:alternative",
            "requires an 'xpath'",
            "must not have a 'name'",
            "itemType",
            "member type",
            "exactly one restriction or extension",
            "anyAttribute must be the last",
            "facets must precede",
            "undeclared namespace",
            "schema's own namespace",
            "mutually exclusive",
        ] {
            assert!(errors.contains(expected), "{expected}: {errors}");
        }
        assert!(tokenize_xpath("a:b/c::*:$").contains(&XpTok::Error));
    }

    #[test]
    fn functional_gap_direct_helper_matrix() {
        use BuiltIn::*;
        for (bi, expected) in [
            (NegativeInteger, (None, Some("-1"))),
            (NonPositiveInteger, (None, Some("0"))),
            (UnsignedByte, (Some("0"), Some("255"))),
            (UnsignedShort, (Some("0"), Some("65535"))),
            (UnsignedInt, (Some("0"), Some("4294967295"))),
            (UnsignedLong, (Some("0"), Some("18446744073709551615"))),
            (Short, (Some("-32768"), Some("32767"))),
            (
                Long,
                (Some("-9223372036854775808"), Some("9223372036854775807")),
            ),
        ] {
            assert_eq!(builtin_integer_bounds(bi), expected);
        }
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        let own = Facets {
            total_digits: Some(9),
            fraction_digits: Some(8),
            white_space: Some(WhiteSpace::Preserve),
            min_inclusive: Some("25".into()),
            max_inclusive: Some("5".into()),
            min_exclusive: Some("25".into()),
            max_exclusive: Some("5".into()),
            ..Facets::default()
        };
        let base = Facets {
            total_digits: Some(4),
            fraction_digits: Some(2),
            white_space: Some(WhiteSpace::Collapse),
            min_inclusive: Some("10".into()),
            max_inclusive: Some("20".into()),
            min_exclusive: Some("10".into()),
            max_exclusive: Some("20".into()),
            ..Facets::default()
        };
        check_facet_restriction(&own, &base, Some(Int), &ctx);
        check_facet_consistency(&own, Some(Int), &ctx);
        assert!(ctx.errors.borrow().len() >= 12);

        let target = Some("urn:t");
        let list = WildcardNs::List(vec![None, Some("urn:x".into())]);
        let not = WildcardNs::NotList(vec![Some("urn:y".into())]);
        assert!(matches!(
            intersect_ns(&list, &not, target),
            WildcardNs::List(_)
        ));
        assert!(matches!(
            intersect_ns(
                &WildcardNs::NotList(vec![None]),
                &WildcardNs::NotList(vec![Some("urn:x".into())]),
                target
            ),
            WildcardNs::NotList(_)
        ));
        assert!(matches!(
            intersect_ns(&WildcardNs::Other, &not, target),
            WildcardNs::NotList(_)
        ));
        assert!(matches!(
            union_ns(&WildcardNs::Any, &list, target),
            WildcardNs::Any
        ));
        assert!(wildcard_ns_overlap(&WildcardNs::Any, &list, target));
        assert!(wildcard_ns_subset(&list, &WildcardNs::Any, target));
        assert!(wildcard_ns_expressible_xsd10(&WildcardNs::Any));
        assert!(wildcard_ns_expressible_xsd10(&WildcardNs::Other));
        assert!(wildcard_ns_expressible_xsd10(&list));
        assert!(same_not_qname(&NotQName::Defined, &NotQName::Defined));
        assert!(same_not_qname(
            &NotQName::DefinedSibling,
            &NotQName::DefinedSibling
        ));
        assert!(!same_not_qname(
            &NotQName::Defined,
            &NotQName::DefinedSibling
        ));
        assert!(matches!(
            mul_max(MaxOccurs::Bounded(0), MaxOccurs::Unbounded),
            MaxOccurs::Bounded(0)
        ));
        let group = lenient_any_group();
        assert_eq!(group.particles.len(), 1);

        let occurrence_doc = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="absent"/><xs:element name="bad" maxOccurs="bad"/>
        </xs:schema>"#,
        ))
        .unwrap();
        let root = occurrence_doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let nodes: Vec<_> = xsd_children(crate::dom::NodeRef::new(&occurrence_doc, root)).collect();
        assert!(matches!(occurs(nodes[0]).1, MaxOccurs::Bounded(1)));
        assert!(matches!(occurs(nodes[1]).1, MaxOccurs::Bounded(1)));

        let open_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="before"/>
          <xs:defaultOpenContent mode="none"><xs:any minOccurs="0"/></xs:defaultOpenContent>
          <xs:complexType name="MissingAny"><xs:openContent mode="suffix"/></xs:complexType>
          <xs:complexType name="NoneWithAny"><xs:openContent mode="none"><xs:any/></xs:openContent></xs:complexType>
        </xs:schema>"#))
    .unwrap();
        let open_ctx = test_ctx(vec![open_doc]);
        check_open_content_schema(&open_ctx);
        assert!(open_ctx.errors.borrow().len() >= 4);

        let list_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:simpleType name="Ids"><xs:list itemType="xs:ID"/></xs:simpleType>
          <xs:simpleType name="IdRefs"><xs:list itemType="xs:IDREF"/></xs:simpleType>
          <xs:simpleType name="Entities"><xs:list itemType="xs:ENTITY"/></xs:simpleType>
          <xs:simpleType name="Skip"><xs:restriction base="xs:string"><xs:annotation/></xs:restriction></xs:simpleType>
        </xs:schema>"#))
    .unwrap();
        let mut list_ctx = test_ctx(vec![list_doc]);
        register_top_level(&mut list_ctx, 0);
        for (name, kind) in [
            ("Ids", IdKind::Ids),
            ("IdRefs", IdKind::IdRefs),
            ("Entities", IdKind::Entities),
        ] {
            let &(idx, node) = list_ctx.simple_types.get(name).unwrap();
            assert_eq!(
                parse_simple_type(crate::dom::NodeRef::new(list_ctx.doc(idx), node), &list_ctx)
                    .id_kind,
                kind
            );
        }
        let &(idx, node) = list_ctx.simple_types.get("Skip").unwrap();
        let restriction = xsd_children(crate::dom::NodeRef::new(list_ctx.doc(idx), node))
            .next()
            .unwrap();
        validate_facet_values_against_base(BuiltIn::String, restriction, &list_ctx);
    }

    #[test]
    fn functional_gap_schema_construct_matrix() {
        for (body, expected) in [
            (
                r#"<xs:element name="e" default="x"><xs:complexType><xs:sequence><xs:element name="x"/></xs:sequence></xs:complexType></xs:element>"#,
                "an element with 'default'/'fixed' must have simple or mixed content",
            ),
            (
                r#"<xs:element name="e" type="xs:int" fixed="bad"/>"#,
                "value constraint",
            ),
            (
                r#"<xs:simpleType name="Digits"><xs:restriction base="xs:int"/></xs:simpleType><xs:element name="e" type="Digits" default="bad"/>"#,
                "value constraint",
            ),
            (
                r#"<xs:complexType name="Elements"><xs:sequence><xs:element name="x"/></xs:sequence></xs:complexType><xs:element name="e" type="Elements" default="x"/>"#,
                "an element with 'default'/'fixed' must have simple or mixed content",
            ),
            (
                r#"<xs:complexType name="Base"/><xs:element name="e" type="Base"><xs:alternative><xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType></xs:alternative></xs:element>"#,
                "not validly derived",
            ),
            (
                r#"<xs:element name="e"><xs:key name="k"><xs:selector xpath="."/><xs:field xpath="@x"/></xs:key><xs:key name="invalid" ref="k"/></xs:element>"#,
                "may not have both 'ref' and 'name'",
            ),
            (
                r#"<xs:element name="e"><xs:unique name="u"><xs:field xpath="@x"/><xs:selector xpath="."/></xs:unique></xs:element>"#,
                "selector",
            ),
            (
                r#"<xs:simpleType name="Bad"><xs:restriction base="xs:unsignedByte"><xs:minExclusive value="255"/></xs:restriction></xs:simpleType>"#,
                "range facets define an empty value space",
            ),
            (
                r#"<xs:group name="all"><xs:all><xs:element name="a"/></xs:all></xs:group><xs:complexType name="T"><xs:group ref="all" minOccurs="2" maxOccurs="2"/></xs:complexType>"#,
                "all-group must have minOccurs/maxOccurs 0 or 1",
            ),
            (
                r#"<xs:group name="all"><xs:all><xs:element name="a"/></xs:all></xs:group><xs:complexType name="T"><xs:all><xs:group ref="all" minOccurs="0"/></xs:all></xs:complexType>"#,
                "all-group nested in an all must have minOccurs = maxOccurs = 1",
            ),
        ] {
            let xsd = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#
            );
            let error = compile(&xsd, &no_resolve).unwrap_err();
            assert!(error.contains(expected), "{expected}: {error}");
        }
        for (base, derived, mixed, expected) in [
            ("", "", true, "may not make non-mixed base content mixed"),
            (
                r#"use="required""#,
                "",
                false,
                "relaxes or prohibits required attribute",
            ),
            (
                r#"fixed="v""#,
                r#"fixed="w""#,
                false,
                "changes the fixed value of attribute",
            ),
            (
                r#"inheritable="true""#,
                r#"inheritable="false""#,
                false,
                "inheritability",
            ),
        ] {
            let xsd = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                  <xs:complexType name="Base"><xs:attribute name="x" {base}/></xs:complexType>
                  <xs:complexType name="Derived"><xs:complexContent mixed="{mixed}"><xs:restriction base="Base">
                    <xs:attribute name="x" {derived}/>
                  </xs:restriction></xs:complexContent></xs:complexType>
                </xs:schema>"#
            );
            let error = compile(&xsd, &no_resolve).unwrap_err();
            assert!(error.contains(expected), "{expected}: {error}");
        }

        let redefine = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:redefine schemaLocation="base.xsd">
        <xs:complexType name="NoStep"/>
      </xs:redefine>
    </xs:schema>"#;
        let err = compile(redefine, &|loc| {
            (loc == "base.xsd").then(|| {
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:complexType name="NoStep"><xs:sequence/></xs:complexType>
            </xs:schema>"#
                    .to_string()
            })
        })
        .unwrap_err();
        assert!(
            err.contains(r#"redefined type "NoStep" must derive from itself"#),
            "{err}"
        );

        let override_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:override schemaLocation="base.xsd">
        <xs:attribute name="a"/><xs:notation name="n" public="p"/>
      </xs:override>
    </xs:schema>"#;
        let overridden = compile(override_xsd, &|loc| {
            (loc == "base.xsd").then(|| {
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:attribute name="a"/><xs:notation name="n" public="p"/>
            </xs:schema>"#
                    .to_string()
            })
        })
        .unwrap();
        assert!(!overridden.global_attributes.is_empty());
    }

    #[test]
    fn functional_gap_recursive_and_synthetic_helpers() {
        let doc = Document::parse(StringEventReader::from_str(r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
             xmlns:xml="http://www.w3.org/XML/1998/namespace"
             xmlns="urn:default" xpathDefaultNamespace="##defaultNamespace">
          <xs:group name="all"><xs:all><xs:element name="a"/></xs:all></xs:group>
          <xs:group name="cycle"><xs:sequence><xs:group ref="cycle"/></xs:sequence></xs:group>
          <xs:attributeGroup name="ids"><xs:attribute type="xs:ID"/><xs:attributeGroup ref="ids"/></xs:attributeGroup>
          <xs:complexType name="T"><xs:group ref="all"/><xs:attributeGroup ref="ids"/></xs:complexType>
          <xs:sequence minOccurs="0"><xs:element name="x"/></xs:sequence>
          <xs:attribute ref="xml:id" use="required"/>
          <xs:selector xpath="."/>
        </xs:schema>"###))
    .unwrap();
        let mut ctx = test_ctx(vec![doc]);
        // As if included into urn:default, so the default namespace qualifies the unprefixed
        // references into the document's own components.
        ctx.doc_effective_ns = vec![Some("urn:default".into())];
        register_top_level(&mut ctx, 0);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let named = |name: &str| {
            xsd_children(crate::dom::NodeRef::new(ctx.doc(0), root))
                .find(|&n| attr(n, "name").as_deref() == Some(name))
                .unwrap()
        };
        let t = named("T");
        assert!(model_group_is_all(t, &ctx));
        assert_eq!(
            simple_ref_id_kind(&SimpleRef::Named("xs:ID".into()), &ctx),
            IdKind::Id
        );
        assert_eq!(id_attribute_count(t, &ctx), 1);

        let seq = xsd_children(crate::dom::NodeRef::new(ctx.doc(0), root))
            .find(|&n| n.local_name() == Some("sequence"))
            .unwrap();
        assert!(leading_element_name(seq).is_none());
        let cycle = named("cycle");
        let cycle_seq = xsd_children(cycle).next().unwrap();
        let cycle_ref = xsd_children(cycle_seq).next().unwrap();
        assert!(
            parse_group_ref(
                cycle_ref,
                &ctx,
                &mut vec![expanded_key(Some("urn:default"), "cycle")],
                0
            )
            .is_none()
        );
        assert!(
            ctx.errors
                .borrow()
                .iter()
                .any(|message| message.contains("cyclic group reference"))
        );

        let attr_node = xsd_children(crate::dom::NodeRef::new(ctx.doc(0), root))
            .find(|&n| attr(n, "ref").as_deref() == Some("xml:id"))
            .unwrap();
        let parsed = parse_attribute(attr_node, &ctx).unwrap();
        assert!(parsed.required);
        assert_eq!(
            parsed.namespace.as_deref(),
            Some("http://www.w3.org/XML/1998/namespace")
        );
        let selector = xsd_children(crate::dom::NodeRef::new(ctx.doc(0), root))
            .find(|&n| n.local_name() == Some("selector"))
            .unwrap();
        assert_eq!(
            resolve_xpath_default_ns(selector, &ctx).as_deref(),
            Some("urn:default")
        );

        let empty_choice = Group {
            compositor: Compositor::Choice,
            particles: Vec::new(),
        };
        assert_eq!(group_occurrence_bounds(&empty_choice), (0, Some(0)));
        let open = OpenContent {
            mode: OpenContentMode::Suffix,
            wildcard: Wildcard {
                namespace: WildcardNs::Any,
                process: ProcessContents::Strict,
                not_qnames: Vec::new(),
            },
        };
        assert!(combine_extension_open_content(None, Some(open), None).is_some());

        let lhs = Wildcard {
            namespace: WildcardNs::List(vec![None]),
            process: ProcessContents::Strict,
            not_qnames: vec![NotQName::Defined, NotQName::DefinedSibling],
        };
        let rhs = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Strict,
            not_qnames: vec![NotQName::Defined, NotQName::DefinedSibling],
        };
        let union = union_wildcards(Some(lhs), Some(rhs), None).unwrap();
        assert_eq!(union.not_qnames.len(), 2);
    }

    #[test]
    fn functional_gap_early_return_and_validation_branches() {
        let doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
              xmlns:u="urn:undeclared"
              xmlns:t="urn:t"
              xmlns:vc="http://www.w3.org/2007/XMLSchema-versioning"
              targetNamespace="urn:t">
          <xs:complexType name="NoDerivation"><xs:simpleContent/></xs:complexType>
          <xs:simpleType name="NoRestriction"><xs:list itemType="xs:string"/></xs:simpleType>
          <xs:simpleType name="FinalUnion" final="union"><xs:restriction base="xs:string"/></xs:simpleType>
          <xs:simpleType name="UsesFinal"><xs:union memberTypes="t:FinalUnion"/></xs:simpleType>
          <xs:complexType name="NoSimple"><xs:sequence/></xs:complexType>
          <xs:complexType name="Mixed" mixed="true"><xs:sequence><xs:element name="a"/></xs:sequence></xs:complexType>
          <xs:extension><xs:bogus/></xs:extension>
          <xs:element name="inline" default="bad"><xs:complexType><xs:simpleContent><xs:extension base="xs:int"/></xs:simpleContent></xs:complexType></xs:element>
          <xs:element name="annotations"><xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType><xs:annotation/><xs:annotation/></xs:element>
          <xs:attribute ref="u:a"/>
          <xs:element name="badQnames" substitutionGroup=":bad good::bad"/>
          <xs:assert test="true()" vc:facetUnavailable="xs:assertion" vc:unknown="x"/>
          <xs:key ref="missing"/>
          <xs:all><xs:element/><xs:element name="a"/></xs:all>
          <xs:group name="g"><xs:sequence minOccurs="2"><xs:group/></xs:sequence></xs:group>
          <xs:restriction><xs:length value="3"/><xs:minLength value="2"/></xs:restriction>
        </xs:schema>"#))
    .unwrap();
        let mut ctx = test_ctx(vec![doc]);
        ctx.target_ns = Some("urn:t".into());
        ctx.doc_effective_ns = vec![Some("urn:t".into())];
        register_top_level(&mut ctx, 0);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let named = |name: &str| {
            xsd_children(crate::dom::NodeRef::new(ctx.doc(0), root))
                .find(|&n| attr(n, "name").as_deref() == Some(name))
                .unwrap()
        };
        assert!(!simple_content_base_is_atomic(&ctx, "NoDerivation", 0));
        assert!(!type_derived_from_id(
            &ctx,
            crate::dom::NodeRef::new(ctx.doc(0), root),
            "NoRestriction"
        ));
        assert!(!simple_restriction_reaches(
            &ctx,
            "Missing",
            "string",
            &mut BTreeSet::new()
        ));
        assert!(!simple_content_base_is_bare_anysimpletype(
            &ctx,
            "NoSimple",
            &mut Vec::new()
        ));

        let extension = xsd_children(crate::dom::NodeRef::new(ctx.doc(0), root))
            .find(|&n| n.local_name() == Some("extension"))
            .unwrap();
        check_extension(extension, &ctx, None);
        check_extension_all_limited(extension, &ctx);
        check_extension_mixed_consistency(extension, &ctx);

        let inline = named("inline");
        check_element_value_constraint(inline, &ctx);
        let inline_alt = xsd_children(inline)
            .find(|&n| n.local_name() == Some("complexType"))
            .unwrap();
        assert!(!inline_alt_derives_from(
            inline_alt,
            &ctx,
            &expanded_key(Some("urn:t"), "NoSimple")
        ));

        check_schema_attribute_values(&ctx);
        let errors = ctx.errors.borrow().join("\n");
        for expected in [
            "annotation",
            "undeclared namespace",
            "valid QName",
            "union member type",
            "value constraint",
        ] {
            assert!(errors.contains(expected), "{expected}: {errors}");
        }
        assert_eq!(tokenize_xpath("a:β").len(), 1);

        let xsd10_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:key ref="missing"/></xs:schema>"#))
    .unwrap();
        let mut xsd10 = test_ctx(vec![xsd10_doc]);
        xsd10.target_ns = Some("urn:t".into());
        xsd10.doc_effective_ns = vec![Some("urn:t".into())];
        xsd10.options = crate::xsd::schema_options::SchemaOptions::default()
            .with_version(crate::xsd::schema_options::SchemaVersion::Xsd10);
        register_top_level(&mut xsd10, 0);
        check_schema_attribute_values(&xsd10);
        assert!(xsd10.errors.borrow().iter().any(|e| e.contains("'ref'")));
        let key = xsd_children(crate::dom::NodeRef::new(
            xsd10.doc(0),
            xsd10.doc(0).document_element_handle().unwrap(),
        ))
        .next()
        .unwrap();
        let key = key.handle();
        xsd10.imports_present = true;
        check_identity_constraint(
            crate::dom::NodeRef::new(xsd10.doc(0), key),
            &xsd10,
            "key",
            Some("schema"),
        );

        let no_restriction = named("NoRestriction");
        let list = xsd_children(no_restriction).next().unwrap();
        check_list_or_union(list, &ctx, "list");
        let uses_final = named("UsesFinal");
        let union = xsd_children(uses_final).next().unwrap();
        check_list_or_union(union, &ctx, "union");

        let facet_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:restriction base="xs:IDREFS"><xs:length value="3"/><xs:minLength value="2"/></xs:restriction></xs:schema>"#))
    .unwrap();
        let facet_root = facet_doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        check_facet_co_occurrence(
            xsd_children(crate::dom::NodeRef::new(&facet_doc, facet_root))
                .next()
                .unwrap(),
            &ctx,
        );
    }

    #[test]
    fn functional_gap_facet_comparison_directions() {
        let ctx = test_ctx(vec![Document::new().unwrap()]);
        check_facet_restriction(
            &Facets {
                min_inclusive: Some("5".into()),
                max_exclusive: Some("25".into()),
                min_exclusive: Some("5".into()),
                ..Facets::default()
            },
            &Facets {
                min_inclusive: Some("10".into()),
                max_inclusive: Some("20".into()),
                min_exclusive: Some("10".into()),
                max_exclusive: Some("20".into()),
                ..Facets::default()
            },
            Some(BuiltIn::Int),
            &ctx,
        );
        let errors = ctx.errors.borrow().join("\n");
        for expected in [
            "minInclusive may not be smaller",
            "maxExclusive may not be larger",
            "minExclusive may not be smaller",
            "minInclusive must be above",
            "maxExclusive may not exceed",
            "minExclusive may not be below",
        ] {
            assert!(errors.contains(expected), "{expected}: {errors}");
        }

        let doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:restriction base="xs:int"><xs:enumeration value="bad"/></xs:restriction></xs:schema>"#))
    .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let restriction = xsd_children(crate::dom::NodeRef::new(&doc, root))
            .next()
            .unwrap();
        let facet_ctx = test_ctx(Vec::new());
        validate_facet_values_against_base(BuiltIn::Int, restriction, &facet_ctx);
        assert!(facet_ctx.errors.borrow().iter().any(|message| {
            message.contains("'enumeration' facet value")
                && message.contains("not a valid value of the base type")
        }));
    }

    #[test]
    fn functional_gap_registration_redefine_and_cycle_branches() {
        let main = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:include schemaLocation="mid.xsd"/>
          <xs:redefine schemaLocation="mid.xsd"><xs:group><xs:sequence/></xs:group><xs:annotation/></xs:redefine>
          <xs:override schemaLocation="mid.xsd"><xs:group name="nested"><xs:sequence/></xs:group><xs:element/><xs:annotation/></xs:override>
          <xs:group name="plain"><xs:sequence><xs:group/></xs:sequence></xs:group>
          <xs:attributeGroup name="a"><xs:attributeGroup/><xs:attributeGroup ref="b"/></xs:attributeGroup>
          <xs:attributeGroup name="b"><xs:attributeGroup ref="a"/></xs:attributeGroup>
          <xs:attributeGroup name="c"><xs:attributeGroup ref="missing"/></xs:attributeGroup>
          <xs:element name="loop" substitutionGroup="loop"/>
        </xs:schema>"#))
    .unwrap();
        let mid = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:include schemaLocation="leaf.xsd"/>
          <xs:redefine schemaLocation="leaf.xsd"><xs:group name="nested"><xs:sequence/></xs:group></xs:redefine>
        </xs:schema>"#))
    .unwrap();
        let leaf = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="deep"><xs:sequence/></xs:complexType>
          <xs:group name="nested"><xs:choice><xs:element name="a"/></xs:choice></xs:group>
        </xs:schema>"#,
        ))
        .unwrap();
        let mut ctx = test_ctx(vec![main, mid, leaf]);
        set_loaded_docs(&mut ctx, &[("mid.xsd", 1), ("leaf.xsd", 2)]);
        for idx in 0..3 {
            register_top_level(&mut ctx, idx);
        }
        assert!(redefine_counterpart_exists(
            &ctx,
            1,
            "group",
            "nested",
            &mut BTreeSet::new()
        ));
        assert!(find_original_complex_type(&ctx, 1, "deep", &mut BTreeSet::new()).is_some());
        assert!(override_target_has_component(
            &ctx,
            0,
            "group",
            "nested",
            &mut Vec::new()
        ));
        assert!(find_group_definition(ctx.doc(0), "nested").is_some());

        let root = ctx.doc(0).document_element_handle().unwrap();
        let redef = xsd_children(crate::dom::NodeRef::new(ctx.doc(0), root))
            .find(|&n| n.local_name() == Some("redefine"))
            .unwrap();
        let unnamed_group = xsd_children(redef)
            .find(|&n| n.local_name() == Some("group"))
            .unwrap();
        check_redefine_type(unnamed_group, &ctx);
        check_redefine_group_restriction(unnamed_group, &ctx, None);
        check_redefine_group_self_ref_duplicates(unnamed_group, &ctx, None);
        check_redefine_group(unnamed_group, &ctx);
        let leaf_group = find_group_definition(ctx.doc(2), "nested").unwrap();
        check_redefine_group_restriction(leaf_group, &ctx, None);
        check_redefine_group_self_ref_duplicates(leaf_group, &ctx, Some(1));

        let branch_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:group name="noSelf"><xs:choice><xs:element name="a"/></xs:choice></xs:group>
          <xs:group name="self"><xs:choice><xs:group ref="self"/><xs:element name="a"/></xs:choice></xs:group>
        </xs:schema>"#))
    .unwrap();
        let original_nonchoice = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:group name="self"><xs:sequence/></xs:group></xs:schema>"#))
    .unwrap();
        let branch_ctx = test_ctx(vec![
            branch_doc,
            original_nonchoice,
            Document::new().unwrap(),
        ]);
        let branch_root = branch_ctx.doc(0).document_element_handle().unwrap();
        let no_self = xsd_children(crate::dom::NodeRef::new(branch_ctx.doc(0), branch_root))
            .find(|&n| attr(n, "name").as_deref() == Some("noSelf"))
            .unwrap();
        let self_group = xsd_children(crate::dom::NodeRef::new(branch_ctx.doc(0), branch_root))
            .find(|&n| attr(n, "name").as_deref() == Some("self"))
            .unwrap();
        check_redefine_group_self_ref_duplicates(no_self, &branch_ctx, Some(1));
        check_redefine_group_self_ref_duplicates(self_group, &branch_ctx, None);
        check_redefine_group_self_ref_duplicates(self_group, &branch_ctx, Some(1));
        check_redefine_group_self_ref_duplicates(self_group, &branch_ctx, Some(2));

        check_group_cycles(&ctx);
        check_override_duplicates(&ctx);
        register_redefinitions(&mut ctx, 0);
        let mut xsd10_ctx = ctx;
        xsd10_ctx.options = crate::xsd::schema_options::SchemaOptions::default()
            .with_version(crate::xsd::schema_options::SchemaVersion::Xsd10);
        check_attribute_group_cycles(&xsd10_ctx);
        let attribute_group_errors: Vec<_> = xsd10_ctx
            .errors
            .borrow()
            .iter()
            .filter(|error| error.contains("xs:attributeGroup"))
            .cloned()
            .collect();
        assert_eq!(
            attribute_group_errors,
            [
                r#"circular xs:attributeGroup reference "a""#,
                r#"circular xs:attributeGroup reference "b""#
            ]
        );

        let mut cycle_ctx = test_ctx(vec![Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e" substitutionGroup="e"/></xs:schema>"#))
    .unwrap()]);
        register_top_level(&mut cycle_ctx, 0);
        let e_loc = *cycle_ctx.elements.get("e").unwrap();
        assert_eq!(
            substitution_member_effective_type(
                &cycle_ctx,
                crate::dom::NodeRef::new(cycle_ctx.doc(e_loc.0), e_loc.1),
                "e"
            ),
            None
        );
        let mut schema = Schema::new();
        let mut e = test_decl("e");
        e.implicit_any_type = true;
        e.substitution_group = vec![(None, "e".into())];
        schema.elements.insert(expanded_key(None, "e"), e);
        assert!(
            resolve_substitution_head_type(&schema, &expanded_key(None, "e"), &cycle_ctx).is_none()
        );

        let duplicate = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:include schemaLocation="same"/><xs:include schemaLocation="same"/></xs:schema>"#;
        assert!(
            compile(duplicate, &|_| Some(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#.into()
            ))
            .is_ok()
        );
    }

    #[test]
    fn functional_gap_particle_automata_and_mapping_branches() {
        let ctx_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="head"/>
          <xs:element name="middle" substitutionGroup="head"/>
          <xs:element name="leaf" substitutionGroup="middle"/>
          <xs:element name="plain"/>
          <xs:simpleType name="Composite"><xs:list itemType="xs:string"/></xs:simpleType>
          <xs:simpleType name="U"><xs:union memberTypes="Composite"><xs:simpleType><xs:list itemType="xs:string"/></xs:simpleType></xs:union></xs:simpleType>
          <xs:complexType name="Restriction"><xs:complexContent><xs:restriction base="xs:anyType"/></xs:complexContent></xs:complexType>
          <xs:complexType name="NoDerivation"/>
        </xs:schema>"#))
    .unwrap();
        let mut ctx = test_ctx(vec![ctx_doc]);
        register_top_level(&mut ctx, 0);

        let head = test_decl("head");
        assert!(element_substitutes_for(
            &ctx,
            "leaf",
            &head,
            0,
            &mut BTreeSet::new()
        ));
        assert!(!element_substitutes_for(
            &ctx,
            "plain",
            &head,
            0,
            &mut BTreeSet::new()
        ));

        let any = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Strict,
            not_qnames: Vec::new(),
        };
        let local = Wildcard {
            namespace: WildcardNs::List(vec![None]),
            process: ProcessContents::Strict,
            not_qnames: Vec::new(),
        };
        let group_with_element = Term::Group(Group {
            compositor: Compositor::Sequence,
            particles: vec![test_particle("a", 1, MaxOccurs::Bounded(1))],
        });
        let group_with_wildcard = Term::Group(Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                term: Term::Any(local.clone()),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        });
        let any_term = Term::Any(any.clone());
        for term in [&group_with_element, &group_with_wildcard] {
            assert!(!particle_restriction_invalid(
                Occ {
                    term,
                    min: 1,
                    max: MaxOccurs::Bounded(1),
                },
                Occ {
                    term: &any_term,
                    min: 1,
                    max: MaxOccurs::Bounded(1),
                },
                &ctx,
                0,
            ));
        }

        let nested_non_element = Particle {
            term: Term::Any(any.clone()),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let base_sequence = Term::Group(Group {
            compositor: Compositor::Sequence,
            particles: vec![
                nested_non_element,
                test_particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        });
        assert!(!element_restricts_sequence_invalid(
            &test_decl("a"),
            1,
            Occ {
                term: &base_sequence,
                min: 1,
                max: MaxOccurs::Bounded(1),
            },
            &ctx,
            true,
        ));

        let zero = Particle {
            term: Term::Any(any.clone()),
            min_occurs: 0,
            max_occurs: MaxOccurs::Bounded(0),
        };
        let seq_zero = Group {
            compositor: Compositor::Sequence,
            particles: vec![zero],
        };
        let all_a = Group {
            compositor: Compositor::All,
            particles: vec![test_particle("a", 1, MaxOccurs::Bounded(1))],
        };
        assert!(group_group_invalid(
            &seq_zero,
            &all_a,
            (0, MaxOccurs::Bounded(0)),
            (1, MaxOccurs::Bounded(1)),
            &ctx,
            0,
        ));
        assert!(!group_group_invalid(
            &seq_zero,
            &Group {
                compositor: Compositor::All,
                particles: Vec::new(),
            },
            (0, MaxOccurs::Bounded(0)),
            (0, MaxOccurs::Bounded(1)),
            &ctx,
            0,
        ));

        let mut xsd10_ctx = test_ctx(vec![Document::new().unwrap()]);
        xsd10_ctx.options = crate::xsd::schema_options::SchemaOptions::default()
            .with_version(crate::xsd::schema_options::SchemaVersion::Xsd10);
        let seq_one = Group {
            compositor: Compositor::Sequence,
            particles: vec![
                test_particle("a", 1, MaxOccurs::Bounded(1)),
                test_particle("ignored", 0, MaxOccurs::Bounded(0)),
            ],
        };
        let choice_one = Group {
            compositor: Compositor::Choice,
            particles: vec![test_particle("a", 1, MaxOccurs::Bounded(1))],
        };
        assert!(group_group_invalid(
            &seq_one,
            &choice_one,
            (1, MaxOccurs::Bounded(1)),
            (3, MaxOccurs::Bounded(3)),
            &xsd10_ctx,
            0,
        ));

        let wildcard_branch = Particle {
            term: Term::Any(any.clone()),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(!flatten_branch_elements(
            &wildcard_branch,
            1,
            Some(1),
            &mut BTreeMap::new()
        ));
        let choice_wild = Group {
            compositor: Compositor::Choice,
            particles: vec![wildcard_branch],
        };
        assert!(!choice_restricts_all_invalid(&choice_wild, &all_a));

        let all_non_element = Group {
            compositor: Compositor::All,
            particles: vec![Particle {
                term: Term::Any(any.clone()),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        };
        assert!(!all_all_invalid(&all_a, &all_non_element, &ctx, 0));
        assert!(all_all_invalid(
            &Group {
                compositor: Compositor::All,
                particles: vec![test_particle("b", 1, MaxOccurs::Bounded(1))],
            },
            &all_a,
            &ctx,
            0,
        ));
        let all_too_few = Group {
            compositor: Compositor::All,
            particles: vec![test_particle("a", 0, MaxOccurs::Bounded(1))],
        };
        assert!(all_all_substitution_invalid(&all_too_few, &all_a, &ctx));

        let choice_base = [
            Particle {
                term: base_sequence,
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            },
            test_particle("z", 1, MaxOccurs::Bounded(1)),
        ];
        let choice_derived = test_particle("a", 1, MaxOccurs::Bounded(1));
        assert!(choice_lax_from(
            &[&choice_derived],
            &choice_base,
            0,
            0,
            &ctx,
            0,
        ));
        let mut flat = Vec::new();
        let flatten_input = [
            Particle {
                term: Term::Any(any.clone()),
                min_occurs: 0,
                max_occurs: MaxOccurs::Bounded(0),
            },
            test_particle("a", 1, MaxOccurs::Bounded(1)),
        ];
        flatten_sequence_particles(&flatten_input, &mut flat, 0);
        assert_eq!(flat.len(), 1);

        let huge = Particle {
            term: Term::Element(test_decl("huge")),
            min_occurs: 0,
            max_occurs: MaxOccurs::Bounded(17),
        };
        let mut builder = NameNfaBuilder::new();
        let frag = builder.build_particle(&huge);
        assert!(!builder.ok && frag.nullable);
        let many_decls: Vec<ElementDecl> = (0..251).map(|i| test_decl(&format!("e{i}"))).collect();
        let many = Group {
            compositor: Compositor::Sequence,
            particles: many_decls
                .iter()
                .map(|e| Particle {
                    term: Term::Element(e.clone()),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                })
                .collect(),
        };
        let mut builder = NameNfaBuilder::new();
        builder.build_group(&many);
        assert!(!builder.ok);

        let n = 20_002usize;
        let symbols: Vec<String> = (0..n).map(|i| i.to_string()).collect();
        let mut follow = vec![Vec::new(); n];
        for (i, next) in follow.iter_mut().enumerate().take(n - 1) {
            next.push(i + 1);
        }
        let db = NameNfaBuilder {
            sym: symbols.clone(),
            follow: follow.clone(),
            decls: Vec::new(),
            ok: true,
        };
        let bb = NameNfaBuilder {
            sym: symbols,
            follow,
            decls: Vec::new(),
            ok: true,
        };
        let chain = NfaFrag {
            nullable: false,
            first: vec![0],
            last: vec![n - 1],
        };
        assert!(!nfa_language_subset(&db, &chain, &bb, &chain));

        assert!(!complex_derivation_uses_extension(
            "NoDerivation",
            "xs:anyType",
            &ctx
        ));
        let mut inline = test_decl("a");
        inline.type_ref = TypeRef::Inline(Box::new(TypeDef::Simple(Rc::new(SimpleType::atomic(
            BuiltIn::String,
        )))));
        assert!(!element_type_not_derived(&inline, &test_decl("a"), &ctx));

        let root = ctx.doc(0).document_element_handle().unwrap();
        let union = xsd_children(crate::dom::NodeRef::new(ctx.doc(0), root))
            .find(|&n| attr(n, "name").as_deref() == Some("U"))
            .and_then(|n| xsd_children(n).next())
            .unwrap();
        assert!(union_has_composite_member(union, &ctx, 0));
        let named_union_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="Composite"><xs:list itemType="xs:string"/></xs:simpleType><xs:union memberTypes="Composite"/></xs:schema>"#))
    .unwrap();
        let mut named_union_ctx = test_ctx(vec![named_union_doc]);
        register_top_level(&mut named_union_ctx, 0);
        let named_root = named_union_ctx.doc(0).document_element_handle().unwrap();
        let named_union =
            xsd_children(crate::dom::NodeRef::new(named_union_ctx.doc(0), named_root))
                .find(|&n| n.local_name() == Some("union"))
                .unwrap();
        assert!(union_has_composite_member(named_union, &named_union_ctx, 0));
        assert!(type_provably_not_derived("xs:int", "UnknownBase", &ctx));
        let restriction = xsd_children(crate::dom::NodeRef::new(ctx.doc(0), root))
            .find(|&n| attr(n, "name").as_deref() == Some("Restriction"))
            .unwrap();
        assert_eq!(
            complex_chain_methods_to(restriction, "anyType", &ctx),
            Some((false, true))
        );
        assert!(!wildcard_ns_overlap(
            &WildcardNs::List(vec![None]),
            &WildcardNs::Other,
            None
        ));
        assert!(wildcard_ns_subset(
            &WildcardNs::Other,
            &WildcardNs::Other,
            None
        ));
    }

    #[test]
    fn functional_gap_complex_content_and_redefine_expansion() {
        let doc = Document::parse(StringEventReader::from_str(r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
              xmlns:xml="http://www.w3.org/XML/1998/namespace">
          <xs:complexType name="NoDer"><xs:complexContent mixed="true"><xs:assert test="true()"/><xs:openContent mode="suffix"><xs:any/></xs:openContent></xs:complexContent></xs:complexType>
          <xs:complexType name="Simple"><xs:simpleContent><xs:restriction base="xs:string"><xs:anyAttribute namespace="##local"/></xs:restriction></xs:simpleContent></xs:complexType>
          <xs:attribute ref="xml:lang"/>
        </xs:schema>"###))
    .unwrap();
        let mut ctx = test_ctx(vec![doc]);
        register_top_level(&mut ctx, 0);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let no_der = xsd_children(crate::dom::NodeRef::new(ctx.doc(0), root))
            .find(|&n| attr(n, "name").as_deref() == Some("NoDer"))
            .unwrap();
        let cc = xsd_children(no_der).next().unwrap();
        let parsed = parse_complex_content(
            cc,
            &ctx,
            &mut Vec::new(),
            false,
            true,
            DerivationSet::default(),
        );
        assert!(parsed.mixed && parsed.is_abstract && parsed.derivation.is_none());
        assert!(!parsed.assertions.is_empty());
        assert!(parsed.open_content.is_some());

        let simple = xsd_children(crate::dom::NodeRef::new(ctx.doc(0), root))
            .find(|&n| attr(n, "name").as_deref() == Some("Simple"))
            .unwrap();
        let parsed_simple = parse_complex_type(simple, &ctx, &mut Vec::new());
        assert!(parsed_simple.attribute_wildcard.is_some());

        let attr_node = xsd_children(crate::dom::NodeRef::new(ctx.doc(0), root))
            .find(|&n| n.local_name() == Some("attribute"))
            .unwrap();
        let attr = parse_attribute(attr_node, &ctx).unwrap();
        assert!(matches!(attr.simple, SimpleRef::Inline(_)));

        let mut imports_ctx = test_ctx(vec![Document::new().unwrap()]);
        imports_ctx.imports_present = true;
        let base = ComplexType {
            attributes: Vec::new(),
            attribute_wildcard: None,
            content: Content::Empty,
            mixed: false,
            is_abstract: false,
            derivation: None,
            final_: DerivationSet::default(),
            block: DerivationSet::default(),
            assertions: Vec::new(),
            open_content: None,
        };
        check_complex_restriction(
            &base,
            "Base",
            &Content::Empty,
            false,
            &[],
            None,
            &imports_ctx,
        );

        let mut base_head = test_decl("head");
        base_head.substitution_group = vec![(None, "other".into())];
        let base_content = Content::Elements(Group {
            compositor: Compositor::All,
            particles: vec![Particle {
                term: Term::Element(base_head),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        });
        let derived_content = Content::Elements(Group {
            compositor: Compositor::All,
            particles: vec![Particle {
                term: Term::Any(Wildcard {
                    namespace: WildcardNs::Any,
                    process: ProcessContents::Skip,
                    not_qnames: Vec::new(),
                }),
                min_occurs: 0,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        });
        check_restriction_subsumption(&derived_content, &base_content, &imports_ctx);

        let zero_content = Content::Elements(Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                term: Term::Element(test_decl("x")),
                min_occurs: 0,
                max_occurs: MaxOccurs::Bounded(0),
            }],
        });
        check_restriction_structure(&zero_content, &base_content, &imports_ctx);

        let mut de = test_decl("e");
        de.alternatives.push(TypeAlternative {
            test: Some("@x".into()),
            type_ref: TypeRef::Inline(Box::new(TypeDef::Simple(Rc::new(SimpleType::atomic(
                BuiltIn::String,
            ))))),
            namespaces: Rc::default(),
            default_ns: None,
        });
        let mut be = test_decl("e");
        be.alternatives.push(TypeAlternative {
            test: Some("@other".into()),
            type_ref: TypeRef::named_local("xs:string"),
            namespaces: Rc::default(),
            default_ns: None,
        });
        check_alternative_type_restriction(&de, &be, &imports_ctx);

        let redef = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:redefine schemaLocation="base"><xs:group name="g"><xs:sequence><xs:group ref="g"/></xs:sequence></xs:group><xs:attributeGroup name="a"><xs:attributeGroup ref="a"/></xs:attributeGroup></xs:redefine></xs:schema>"#))
    .unwrap();
        let original = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:group name="g"><xs:sequence><xs:element name="x"/></xs:sequence></xs:group><xs:attributeGroup name="a"><xs:attribute name="x"/></xs:attributeGroup></xs:schema>"#))
    .unwrap();
        let mut redef_ctx = test_ctx(vec![redef, original]);
        set_loaded_docs(&mut redef_ctx, &[("base", 1)]);
        register_top_level(&mut redef_ctx, 0);
        register_top_level(&mut redef_ctx, 1);
        let redef_root = redef_ctx.doc(0).document_element_handle().unwrap();
        let redef_block = xsd_children(crate::dom::NodeRef::new(redef_ctx.doc(0), redef_root))
            .next()
            .unwrap();
        let group = xsd_children(redef_block)
            .find(|&n| n.local_name() == Some("group"))
            .unwrap();
        let seq = xsd_children(group).next().unwrap();
        let group_ref = xsd_children(seq).next().unwrap();
        assert!(parse_group_ref(group_ref, &redef_ctx, &mut Vec::new(), 0).is_some());
        let ag = xsd_children(redef_block)
            .find(|&n| n.local_name() == Some("attributeGroup"))
            .unwrap();
        let mut attrs = Vec::new();
        let mut wildcard = None;
        collect_attributes(ag, &redef_ctx, &mut Vec::new(), &mut attrs, &mut wildcard);
        assert!(attrs.iter().any(|a| a.name == "x"));
    }

    #[test]
    fn functional_gap_last_reported_lines() {
        let doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
              xmlns:vc="http://www.w3.org/2007/XMLSchema-versioning"
              xmlns:t="urn:t" targetNamespace="urn:t">
          <xs:group name="g"><xs:sequence minOccurs="2"><xs:element name="x"/></xs:sequence></xs:group>
          <xs:complexType name="Simple"><xs:simpleContent><xs:extension base="xs:string"><xs:attribute name="a"/></xs:extension></xs:simpleContent></xs:complexType>
          <xs:element name="inline" default="bad"><xs:complexType><xs:simpleContent><xs:extension base="xs:int"/></xs:simpleContent></xs:complexType></xs:element>
          <xs:element name="vc" vc:unknown="x"/>
          <xs:simpleType name="NoDer"><xs:annotation/></xs:simpleType>
          <xs:attributeGroup name="ids"><xs:attribute type="xs:ID"/></xs:attributeGroup>
          <xs:complexType name="UsesIds"><xs:attributeGroup ref="t:ids"/></xs:complexType>
          <xs:openContent mode="suffix"><xs:any maxOccurs="1"/></xs:openContent>
        </xs:schema>"#))
    .unwrap();
        let mut ctx = test_ctx(vec![doc]);
        ctx.target_ns = Some("urn:t".into());
        ctx.doc_effective_ns = vec![Some("urn:t".into())];
        register_top_level(&mut ctx, 0);
        let root = ctx.doc(0).document_element_handle().unwrap();

        let inline = xsd_children(crate::dom::NodeRef::new(ctx.doc(0), root))
            .find(|&n| attr(n, "name").as_deref() == Some("inline"))
            .unwrap();
        check_element_value_constraint(inline, &ctx);
        let empty_inline = xsd_children(crate::dom::NodeRef::new(ctx.doc(0), root))
            .find(|&n| attr(n, "name").as_deref() == Some("NoDer"))
            .unwrap();
        assert!(!inline_alt_derives_from(empty_inline, &ctx, "xs:string"));
        assert!(tokenize_xpath("prefix:local") == vec![XpTok::Name("prefix:local".into())]);

        let group = xsd_children(crate::dom::NodeRef::new(ctx.doc(0), root))
            .find(|&n| attr(n, "name").as_deref() == Some("g"))
            .unwrap();
        check_group_or_attribute_group(group, &ctx, "group", true);
        let vc = xsd_children(crate::dom::NodeRef::new(ctx.doc(0), root))
            .find(|&n| attr(n, "name").as_deref() == Some("vc"))
            .unwrap();
        check_vc_attributes(vc, &ctx);
        assert!(!vc_excluded_versioned(vc, 1.1));

        let uses_ids = xsd_children(crate::dom::NodeRef::new(ctx.doc(0), root))
            .find(|&n| attr(n, "name").as_deref() == Some("UsesIds"))
            .unwrap();
        assert_eq!(id_attribute_count(uses_ids, &ctx), 1);
        let no_der = xsd_children(crate::dom::NodeRef::new(ctx.doc(0), root))
            .find(|&n| attr(n, "name").as_deref() == Some("NoDer"))
            .unwrap();
        check_redefine_type(no_der, &ctx);

        let open = xsd_children(crate::dom::NodeRef::new(ctx.doc(0), root))
            .find(|&n| n.local_name() == Some("openContent"))
            .unwrap();
        let open_ctx = test_ctx(vec![Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType><xs:openContent mode="suffix"><xs:any maxOccurs="1"/></xs:openContent></xs:complexType></xs:schema>"#))
    .unwrap()]);
        check_open_content_schema(&open_ctx);
        assert!(open.local_name().is_some());

        let duplicate = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:include schemaLocation="same"/><xs:include schemaLocation="same"/></xs:schema>"#;
        assert!(
            compile(duplicate, &|_| Some(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#.into()
            ))
            .is_ok()
        );

        let override_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:override schemaLocation="target"><xs:element name="inside"/></xs:override><xs:include schemaLocation="nested"/></xs:schema>"#))
    .unwrap();
        let target_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:override schemaLocation="nested"><xs:element name="deep"/></xs:override></xs:schema>"#))
    .unwrap();
        let nested_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="included"/></xs:schema>"#))
    .unwrap();
        let mut override_ctx = test_ctx(vec![override_doc, target_doc, nested_doc]);
        set_loaded_docs(&mut override_ctx, &[("target", 1), ("nested", 2)]);
        assert!(override_target_has_component(
            &override_ctx,
            0,
            "element",
            "inside",
            &mut Vec::new()
        ));
        assert!(override_target_has_component(
            &override_ctx,
            1,
            "element",
            "included",
            &mut Vec::new()
        ));

        let base_any = Term::Any(Wildcard {
            namespace: WildcardNs::List(vec![None]),
            process: ProcessContents::Strict,
            not_qnames: Vec::new(),
        });
        let derived_group = Term::Group(Group {
            compositor: Compositor::Sequence,
            particles: vec![
                test_particle("a", 1, MaxOccurs::Bounded(1)),
                Particle {
                    term: Term::Any(Wildcard {
                        namespace: WildcardNs::Any,
                        process: ProcessContents::Strict,
                        not_qnames: Vec::new(),
                    }),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ],
        });
        assert!(particle_restriction_invalid(
            Occ {
                term: &derived_group,
                min: 1,
                max: MaxOccurs::Bounded(1)
            },
            Occ {
                term: &base_any,
                min: 1,
                max: MaxOccurs::Bounded(1)
            },
            &ctx,
            0,
        ));

        let mut xsd10 = test_ctx(vec![Document::new().unwrap()]);
        xsd10.options = crate::xsd::schema_options::SchemaOptions::default()
            .with_version(crate::xsd::schema_options::SchemaVersion::Xsd10);
        let seq = Group {
            compositor: Compositor::Sequence,
            particles: vec![
                test_particle("a", 1, MaxOccurs::Bounded(1)),
                test_particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        };
        let choice = Group {
            compositor: Compositor::Choice,
            particles: vec![
                test_particle("a", 1, MaxOccurs::Bounded(1)),
                test_particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        };
        assert!(!group_group_invalid(
            &seq,
            &choice,
            (1, MaxOccurs::Bounded(1)),
            (0, MaxOccurs::Unbounded),
            &xsd10,
            0
        ));

        let base_all = Group {
            compositor: Compositor::All,
            particles: vec![
                Particle {
                    term: Term::Any(Wildcard {
                        namespace: WildcardNs::Any,
                        process: ProcessContents::Strict,
                        not_qnames: Vec::new(),
                    }),
                    min_occurs: 0,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                test_particle("a", 1, MaxOccurs::Bounded(1)),
            ],
        };
        assert!(!base_all_required_uncovered(&base_all, &base_all));
        assert!(!all_all_invalid(
            &Group {
                compositor: Compositor::All,
                particles: vec![test_particle("z", 1, MaxOccurs::Bounded(1))]
            },
            &base_all,
            &ctx,
            0
        ));
        assert!(all_all_invalid(
            &Group {
                compositor: Compositor::All,
                particles: vec![test_particle("z", 1, MaxOccurs::Bounded(1))]
            },
            &Group {
                compositor: Compositor::All,
                particles: vec![test_particle("a", 1, MaxOccurs::Bounded(1))]
            },
            &ctx,
            0
        ));

        let plain_union_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:union><xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType></xs:union></xs:schema>"#))
    .unwrap();
        let plain_ctx = test_ctx(vec![plain_union_doc]);
        let plain_root = plain_ctx.doc(0).document_element_handle().unwrap();
        let union = xsd_children(crate::dom::NodeRef::new(plain_ctx.doc(0), plain_root))
            .next()
            .unwrap();
        assert!(!union_has_composite_member(union, &plain_ctx, 0));
        assert!(!wildcard_ns_overlap(
            &WildcardNs::NotList(vec![None]),
            &WildcardNs::Other,
            None
        ));

        let valid_inline_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e" default="1"><xs:complexType><xs:simpleContent><xs:extension base="xs:int"/></xs:simpleContent></xs:complexType></xs:element></xs:schema>"#))
    .unwrap();
        let valid_inline_ctx = test_ctx(vec![valid_inline_doc]);
        let valid_root = valid_inline_ctx.doc(0).document_element_handle().unwrap();
        let valid_inline = xsd_children(crate::dom::NodeRef::new(
            valid_inline_ctx.doc(0),
            valid_root,
        ))
        .next()
        .unwrap();
        check_element_value_constraint(valid_inline, &valid_inline_ctx);
        assert!(valid_inline_ctx.errors.borrow().is_empty());

        let untyped_default_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e" default="1"/></xs:schema>"#))
    .unwrap();
        let untyped_default_ctx = test_ctx(vec![untyped_default_doc]);
        let untyped_root = untyped_default_ctx
            .doc(0)
            .document_element_handle()
            .unwrap();
        let untyped_default = xsd_children(crate::dom::NodeRef::new(
            untyped_default_ctx.doc(0),
            untyped_root,
        ))
        .next()
        .unwrap();
        check_element_value_constraint(untyped_default, &untyped_default_ctx);
        let invalid_inline_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e" default="bad"><xs:complexType><xs:simpleContent><xs:extension base="xs:int"/></xs:simpleContent></xs:complexType></xs:element></xs:schema>"#))
    .unwrap();
        let invalid_inline_ctx = test_ctx(vec![invalid_inline_doc]);
        let invalid_root = invalid_inline_ctx.doc(0).document_element_handle().unwrap();
        let invalid_inline = xsd_children(crate::dom::NodeRef::new(
            invalid_inline_ctx.doc(0),
            invalid_root,
        ))
        .next()
        .unwrap();
        check_element_value_constraint(invalid_inline, &invalid_inline_ctx);
        assert!(!invalid_inline_ctx.errors.borrow().is_empty());
        let unsupported_inline_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e" default="value"><xs:complexType><xs:simpleContent><xs:extension base="localType"/></xs:simpleContent></xs:complexType></xs:element></xs:schema>"#))
    .unwrap();
        let unsupported_inline_ctx = test_ctx(vec![unsupported_inline_doc]);
        let unsupported_root = unsupported_inline_ctx
            .doc(0)
            .document_element_handle()
            .unwrap();
        let unsupported_inline = xsd_children(crate::dom::NodeRef::new(
            unsupported_inline_ctx.doc(0),
            unsupported_root,
        ))
        .next()
        .unwrap();
        check_element_value_constraint(unsupported_inline, &unsupported_inline_ctx);
        assert!(tokenize_xpath("prefix:1").contains(&XpTok::Error));

        let plain_group_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:group name="plain"><xs:annotation/><xs:choice minOccurs="0" maxOccurs="2"/></xs:group></xs:schema>"#))
    .unwrap();
        let plain_group_ctx = test_ctx(vec![plain_group_doc]);
        let plain_group_root = plain_group_ctx.doc(0).document_element_handle().unwrap();
        let plain_group = xsd_children(crate::dom::NodeRef::new(
            plain_group_ctx.doc(0),
            plain_group_root,
        ))
        .next()
        .unwrap();
        check_group_or_attribute_group(plain_group, &plain_group_ctx, "group", true);

        let hints = [(Some("urn:h".to_string()), "hint".to_string())];
        let resolver_docs = BTreeMap::from([
            (
                "hint",
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:h"><xs:include schemaLocation="same"/><xs:include schemaLocation="same"/></xs:schema>"#,
            ),
            (
                "same",
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:h"/>"#,
            ),
        ]);
        assert!(
            compile_with_options_and_hints(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
                &|loc| resolver_docs.get(loc).map(|doc| (*doc).to_string()),
                crate::xsd::schema_options::SchemaOptions::default(),
                &hints,
            )
            .is_ok()
        );

        let missing_ag_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:attributeGroup name="IDs"><xs:attribute name="id" type="xs:ID"/></xs:attributeGroup><xs:complexType name="T"><xs:attributeGroup ref="IDs"/><xs:attributeGroup ref="IDs"/><xs:attributeGroup ref="missing"/></xs:complexType><xs:complexType name="NoDer"><xs:simpleContent/></xs:complexType><xs:attributeGroup name="Container"><xs:attributeGroup/></xs:attributeGroup></xs:schema>"#))
    .unwrap();
        let mut missing_ag_ctx = test_ctx(vec![missing_ag_doc]);
        register_top_level(&mut missing_ag_ctx, 0);
        let missing_root = missing_ag_ctx.doc(0).document_element_handle().unwrap();
        let missing_t = xsd_children(crate::dom::NodeRef::new(
            missing_ag_ctx.doc(0),
            missing_root,
        ))
        .find(|&n| attr(n, "name").as_deref() == Some("T"))
        .unwrap();
        assert_eq!(id_attribute_count(missing_t, &missing_ag_ctx), 1);
        let no_der_sc = xsd_children(crate::dom::NodeRef::new(
            missing_ag_ctx.doc(0),
            missing_root,
        ))
        .find(|&n| attr(n, "name").as_deref() == Some("NoDer"))
        .unwrap();
        let parsed_no_der = parse_complex_type(no_der_sc, &missing_ag_ctx, &mut Vec::new());
        assert!(matches!(parsed_no_der.content, Content::Simple(_)));
        let container = xsd_children(crate::dom::NodeRef::new(
            missing_ag_ctx.doc(0),
            missing_root,
        ))
        .find(|&n| attr(n, "name").as_deref() == Some("Container"))
        .unwrap();
        assert_eq!(id_attribute_count(container, &missing_ag_ctx), 0);
        let mut collected = Vec::new();
        let mut collected_wildcard = None;
        collect_attributes(
            container,
            &missing_ag_ctx,
            &mut Vec::new(),
            &mut collected,
            &mut collected_wildcard,
        );

        let skipped_cycle_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:override schemaLocation="x"><xs:attributeGroup name="a"><xs:attributeGroup ref="a"/></xs:attributeGroup></xs:override></xs:schema>"#))
    .unwrap();
        let mut skipped_cycle_ctx = test_ctx(vec![skipped_cycle_doc]);
        skipped_cycle_ctx.options = crate::xsd::schema_options::SchemaOptions::default()
            .with_version(crate::xsd::schema_options::SchemaVersion::Xsd10);
        register_overrides(&mut skipped_cycle_ctx, 0);
        check_attribute_group_cycles(&skipped_cycle_ctx);

        assert!(!override_target_has_component(
            &override_ctx,
            0,
            "element",
            "absent",
            &mut Vec::new()
        ));

        let inner = Group {
            compositor: Compositor::Sequence,
            particles: vec![
                test_particle("a", 1, MaxOccurs::Bounded(1)),
                test_particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        };
        let zero_wrapped = Content::Elements(Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                term: Term::Group(inner),
                min_occurs: 0,
                max_occurs: MaxOccurs::Bounded(0),
            }],
        });
        let required_content = Content::Elements(Group {
            compositor: Compositor::Sequence,
            particles: vec![test_particle("required", 1, MaxOccurs::Bounded(1))],
        });
        check_restriction_structure(&zero_wrapped, &required_content, &ctx);
        assert!(all_all_invalid(
            &Group {
                compositor: Compositor::All,
                particles: Vec::new(),
            },
            &Group {
                compositor: Compositor::All,
                particles: vec![test_particle("required", 1, MaxOccurs::Bounded(1))],
            },
            &ctx,
            0,
        ));

        let no_inner_redef = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:redefine schemaLocation="base"><xs:group name="g"><xs:sequence><xs:group ref="g"/></xs:sequence></xs:group></xs:redefine></xs:schema>"#))
    .unwrap();
        let no_inner_base = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:group name="g"><xs:annotation/></xs:group></xs:schema>"#))
    .unwrap();
        let mut no_inner_ctx = test_ctx(vec![no_inner_redef, no_inner_base]);
        set_loaded_docs(&mut no_inner_ctx, &[("base", 1)]);
        register_top_level(&mut no_inner_ctx, 0);
        register_top_level(&mut no_inner_ctx, 1);
        let no_inner_root = no_inner_ctx.doc(0).document_element_handle().unwrap();
        let no_inner_block =
            xsd_children(crate::dom::NodeRef::new(no_inner_ctx.doc(0), no_inner_root))
                .next()
                .unwrap();
        let no_inner_group = xsd_children(no_inner_block).next().unwrap();
        let no_inner_seq = xsd_children(no_inner_group).next().unwrap();
        let no_inner_ref = xsd_children(no_inner_seq).next().unwrap();
        assert!(parse_group_ref(no_inner_ref, &no_inner_ctx, &mut Vec::new(), 0).is_none());
    }

    #[test]
    fn document_scoped_helpers_handle_fallbacks_and_explicit_unqualification() {
        let loaded = Document::parse(StringEventReader::from_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:loaded"/>"#,
    ))
    .unwrap();
        let mut ctx = test_ctx(vec![loaded]);
        ctx.target_ns = Some("urn:loaded".into());
        ctx.doc_effective_ns = vec![Some("urn:loaded".into())];

        let external = Document::parse(StringEventReader::from_str(r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:external" attributeFormDefault="qualified">
          <xs:defaultOpenContent mode="interleave"><xs:any namespace="##other"/></xs:defaultOpenContent>
          <xs:complexType name="T"><xs:attribute name="local" form="unqualified"/></xs:complexType>
        </xs:schema>"###))
    .unwrap();
        let open = ctx
            .default_open_content_node(&external)
            .expect("an unrelated document uses the uncached fallback scan");
        assert_eq!(open.local_name(), Some("defaultOpenContent"));

        let attribute = external
            .cursor_descendants(external.root_handle().as_node())
            .find(|&node| external.local_name(node) == Some("attribute"))
            .unwrap();
        assert_eq!(
            declared_expanded_name(
                crate::dom::NodeRef::new(&external, attribute),
                &ctx,
                "attributeFormDefault"
            ),
            (None, CompactString::from("local"))
        );

        let empty_ctx = test_ctx(vec![Document::new().unwrap()]);
        check_substitution_group_cycles(&empty_ctx);
        assert!(empty_ctx.errors.borrow().is_empty());
    }

    #[test]
    fn hint_imports_skip_missing_resources_and_reject_non_schemas() {
        let hints = [(Some("urn:hint".to_string()), "hint.xsd".to_string())];
        let error = compile_with_options_and_hints(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
        &|location| match location {
            "hint.xsd" => Some(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:hint">
                  <xs:import namespace="urn:missing" schemaLocation="missing.xsd"/>
                  <xs:import namespace="urn:not-schema" schemaLocation="not-schema.xml"/>
                  <xs:include schemaLocation="broken.xsd"/>
                  <xs:element name="hinted" type="xs:string"/>
                </xs:schema>"#
                    .to_string(),
            ),
            "not-schema.xml" => Some("<document/>".to_string()),
            "broken.xsd" => Some("<xs:schema".to_string()),
            _ => None,
        },
        crate::xsd::schema_options::SchemaOptions::default(),
        &hints,
    )
    .expect_err("a resolved import must still contain an xs:schema");

        assert!(
            error.contains("not an xs:schema") || error.contains("not well-formed"),
            "{error}"
        );
    }

    #[test]
    fn substitution_group_reachability_follows_transitive_heads() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="A" substitutionGroup="B"/>
          <xs:element name="B" substitutionGroup="C"/>
          <xs:element name="C"/>
        </xs:schema>"#,
        ))
        .unwrap();
        let mut ctx = test_ctx(vec![doc]);
        register_top_level(&mut ctx, 0);

        assert_eq!(
            BaseHeads::new(&ctx, ["C"]).substituted(&ctx, "A"),
            (1, Some("C"))
        );
        assert_eq!(
            BaseHeads::new(&ctx, ["missing"]).substituted(&ctx, "A"),
            (0, None)
        );

        let cyclic = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="a" substitutionGroup="b"/>
          <xs:element name="b" substitutionGroup="a"/>
          <xs:element name="c"/>
        </xs:schema>"#,
        ))
        .unwrap();
        let mut ctx = test_ctx(vec![cyclic]);
        register_top_level(&mut ctx, 0);
        assert_eq!(
            BaseHeads::new(&ctx, ["a", "b", "c"]).substituted(&ctx, "a"),
            (1, Some("b")),
            "an element never substitutes for itself through a cycle"
        );
        assert_eq!(
            BaseHeads::new(&ctx, ["a", "c", "d"]).substituted(&ctx, "a"),
            (0, None)
        );
        assert_eq!(
            BaseHeads::new(&ctx, ["a", "b"]).substituted(&ctx, "a"),
            (1, Some("b"))
        );
    }

    #[test]
    fn complex_derivation_helpers_cover_known_unknown_and_guarded_bases() {
        let doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:u="urn:unknown">
          <xs:import namespace="urn:unknown"/>
          <xs:simpleType name="Final" final="extension"><xs:restriction base="xs:string"/></xs:simpleType>
          <xs:complexType name="FinalUse"><xs:simpleContent><xs:extension base="Final"/></xs:simpleContent></xs:complexType>
          <xs:complexType name="Base"><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType>
          <xs:complexType name="Derived"><xs:simpleContent><xs:extension base="Base"/></xs:simpleContent></xs:complexType>
          <xs:complexType name="NoBase"><xs:simpleContent><xs:extension/></xs:simpleContent></xs:complexType>
          <xs:complexType name="Guarded"><xs:sequence><xs:element name="child"/></xs:sequence></xs:complexType>
          <xs:complexType name="Unknown"><xs:complexContent><xs:extension base="u:Missing"><xs:sequence><xs:element name="x"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType>
          <xs:complexType name="WildcardBase"><xs:sequence><xs:any/></xs:sequence></xs:complexType>
          <xs:complexType name="Restricted"><xs:complexContent><xs:restriction base="WildcardBase"><xs:sequence/></xs:restriction></xs:complexContent></xs:complexType>
          <xs:element name="owner"><xs:key ref="u:unknownKey"/></xs:element>
        </xs:schema>"#))
    .unwrap();
        let mut ctx = test_ctx(vec![doc]);
        ctx.imports_present = true;
        register_top_level(&mut ctx, 0);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let named = |name: &str| {
            xsd_children(crate::dom::NodeRef::new(ctx.doc(0), root))
                .find(|&node| attr(node, "name").as_deref() == Some(name))
                .unwrap()
        };
        let derivation = |name: &str, local: &str| {
            named(name)
                .descendants()
                .find(|&node| node.local_name() == Some(local))
                .unwrap()
        };

        let final_extension = derivation("FinalUse", "extension");
        check_extension(final_extension, &ctx, Some("simpleContent"));
        assert!(
            ctx.errors
                .borrow()
                .iter()
                .any(|error| error.contains("final") && error.contains("extension"))
        );

        let no_base_extension = derivation("NoBase", "extension");
        check_extension(no_base_extension, &ctx, Some("simpleContent"));

        let unknown_extension = derivation("Unknown", "extension");
        let errors_before_unknown_base = ctx.errors.borrow().len();
        check_extension_all_limited(unknown_extension, &ctx);
        check_extension_mixed_consistency(unknown_extension, &ctx);
        assert_eq!(
            ctx.errors.borrow().len(),
            errors_before_unknown_base,
            "an unavailable imported base must not cause a false derivation error"
        );

        let derived = parse_complex_type(named("Derived"), &ctx, &mut Vec::new());
        assert!(matches!(derived.content, Content::Simple(_)));

        let guarded_loc = *ctx.complex_types.get("Guarded").unwrap();
        let guarded = parse_base_complex_type(
            guarded_loc.0,
            NodeRef::new(ctx.doc(guarded_loc.0), guarded_loc.1),
            &ctx,
            &mut vec!["attribute-group".to_string()],
        );
        assert!(matches!(guarded.content, Content::Elements(_)));

        let restriction = derivation("Restricted", "restriction");
        let key = named("owner")
            .descendants()
            .find(|&node| node.local_name() == Some("key"))
            .unwrap();
        let restriction = restriction.handle();
        let key = key.handle();
        ctx.namespaceless_import = true;
        let restriction = crate::dom::NodeRef::new(ctx.doc(0), restriction);
        let key = crate::dom::NodeRef::new(ctx.doc(0), key);
        let errors_before_restriction = ctx.errors.borrow().len();
        check_restriction_derivation(
            restriction,
            &ctx,
            &mut Vec::new(),
            "WildcardBase",
            &Content::Empty,
            false,
            &[],
            None,
        );
        assert!(
            ctx.errors.borrow().len() > errors_before_restriction,
            "removing a required wildcard is not a valid restriction"
        );

        let errors_before_unknown_key = ctx.errors.borrow().len();
        check_identity_constraint(key, &ctx, "key", Some("element"));
        assert_eq!(
            ctx.errors.borrow().len(),
            errors_before_unknown_key,
            "an identity constraint in an unavailable namespace must not be falsely rejected"
        );

        let xsd_doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                       targetNamespace="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="Base"><xs:sequence><xs:element name="child"/></xs:sequence></xs:complexType>
          <xs:complexType name="Restricted"><xs:complexContent><xs:restriction base="Base"><xs:sequence/></xs:restriction></xs:complexContent></xs:complexType>
        </xs:schema>"#))
    .unwrap();
        let mut xsd_ctx = test_ctx(vec![xsd_doc]);
        xsd_ctx.doc_effective_ns[0] = Some(XSD_NS.into());
        xsd_ctx.target_ns = Some(XSD_NS.into());
        xsd_ctx.imports_present = true;
        xsd_ctx.namespaceless_import = true;
        register_top_level(&mut xsd_ctx, 0);
        let xsd_root = xsd_ctx.doc(0).document_element_handle().unwrap();
        let xsd_restriction = xsd_ctx
            .doc(0)
            .cursor_descendants(xsd_root)
            .find(|&node| xsd_ctx.doc(0).local_name(node) == Some("restriction"))
            .unwrap();
        check_restriction_derivation(
            crate::dom::NodeRef::new(xsd_ctx.doc(0), xsd_restriction),
            &xsd_ctx,
            &mut Vec::new(),
            "Base",
            &Content::Empty,
            false,
            &[],
            None,
        );
    }
}
