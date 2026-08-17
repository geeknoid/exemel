//! Bounded-state validation for the deliberately checked streaming schema subset.

mod captured_attributes;
mod identity;

use super::built_in::BuiltIn;
use core::mem;
use core::ptr;

use super::check::{
    PATTERN_STEP_LIMIT, PatternFailure, RangeFailure, VALIDATION_WORK_LIMIT, apply_white_space,
    builtin_white_space, check_digits, check_length, check_patterns_with, check_range_with_work,
    effective_white_space, value_length,
};
use super::model::{
    ComplexType, Compositor, Content, ElementDecl, Facets, Group, IdKind, MaxOccurs, SimpleRef,
    SimpleType, SimpleVariety, Term, TypeDef, TypeRef,
};
use super::regex::MatchScratch;
use super::schema::Schema;
use super::secure_collections::Map;
use super::{ValidationErrorCategory, ValidationErrors};
use crate::dom::event_structure::EventStructure;
use crate::xsd::XSD_NS;
use crate::{Interner, XmlEvent};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use captured_attributes::CapturedAttributes;
use compact_str::CompactString;
use core::cmp::Ordering;
use core::fmt;
use identity::{BubbledKeyTable, IdentityState, Target};

enum Assessment<'a> {
    Simple(SimpleValue<'a>),
    Complex(&'a ComplexType),
}

impl<'a> Assessment<'a> {
    const fn simple(&self) -> Option<&SimpleValue<'a>> {
        match self {
            Self::Simple(value) => Some(value),
            Self::Complex(_) => None,
        }
    }

    const fn complex(&self) -> Option<&'a ComplexType> {
        match self {
            Self::Complex(ct) => Some(*ct),
            Self::Simple(_) => None,
        }
    }
}

enum SimpleValue<'a> {
    Stored(&'a SimpleType),
    BuiltIn(BuiltIn),
}

#[derive(Debug)]
enum SimplePlan {
    Stored(Arc<SimpleType>),
    BuiltIn(BuiltIn),
}

impl SimplePlan {
    fn value(&self) -> SimpleValue<'_> {
        match self {
            Self::Stored(st) => SimpleValue::Stored(st),
            Self::BuiltIn(base) => SimpleValue::BuiltIn(*base),
        }
    }
}

#[derive(Debug)]
enum AssessmentPlan {
    Type(TypeDef),
    BuiltIn(BuiltIn),
}

impl AssessmentPlan {
    fn assessment(&self) -> Assessment<'_> {
        match self {
            Self::Type(TypeDef::Simple(st)) => Assessment::Simple(SimpleValue::Stored(st)),
            Self::Type(TypeDef::Complex(ct)) => Assessment::Complex(ct),
            Self::BuiltIn(base) => Assessment::Simple(SimpleValue::BuiltIn(*base)),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct GroupPlan {
    all_zero_max_occurs: bool,
    last_required_index: Option<usize>,
}

impl GroupPlan {
    fn from_group(group: &Group) -> Self {
        let all_zero_max_occurs = group
            .particles
            .iter()
            .all(|p| matches!(p.max_occurs, MaxOccurs::Bounded(0)));
        let last_required_index = group.particles.iter().rposition(|p| p.min_occurs > 0);
        Self {
            all_zero_max_occurs,
            last_required_index,
        }
    }
}

#[derive(Debug)]
struct ElementPlan {
    assessment: AssessmentPlan,
    group_plan: Option<GroupPlan>,
    attributes: Vec<SimplePlan>,
}

#[derive(Debug, Default)]
pub(in crate::xsd) struct Plans {
    elements: Vec<(usize, ElementPlan)>,
    identities: Map<usize, Arc<identity::Plan>>,
    #[cfg(test)]
    attributes: Map<usize, Vec<SimplePlan>>,
}

impl Plans {
    #[inline]
    fn element(&self, decl: &ElementDecl) -> Option<&ElementPlan> {
        let key = ptr::from_ref(decl) as usize;
        let idx = self.elements.binary_search_by_key(&key, |&(k, _)| k).ok()?;
        Some(&self.elements[idx].1)
    }

    fn compile_attributes(schema: &Schema, ct: &ComplexType) -> Vec<SimplePlan> {
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Collecting an empty attributes iterator produces the same empty Vec::new() with zero allocation")]
        if ct.attributes.is_empty() {
            return Vec::new();
        }
        ct.attributes
            .iter()
            .map(|attribute| {
                resolve_simple(
                    schema,
                    &attribute.simple,
                    attribute.simple_namespace.as_deref(),
                    |st| SimplePlan::Stored(Arc::clone(st)),
                    SimplePlan::BuiltIn,
                )
                .expect("streaming preflight resolved the attribute")
            })
            .collect()
    }

    #[cfg(test)]
    fn record_attributes(&mut self, schema: &Schema, ct: &ComplexType) {
        if ct.attributes.is_empty() {
            return;
        }
        self.attributes
            .entry(ptr::from_ref(ct) as usize)
            .or_insert_with(|| Self::compile_attributes(schema, ct));
    }

    pub(in crate::xsd) fn new(schema: &Schema) -> Self {
        let mut plans = Self::default();
        let mut seen = BTreeSet::new();
        let mut pending: Vec<_> = schema.elements.values().collect();
        for ct in schema
            .complex_types
            .values()
            .chain(schema.complex_types_ns.values())
        {
            #[cfg(test)]
            plans.record_attributes(schema, ct);
            if let Content::Elements(group) = &ct.content {
                // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="The root-declaration walk below enqueues every reachable complex type's children too. This preliminary seeding adds only redundant or unreachable cached plans.")]
                pending.extend(group.particles.iter().filter_map(|p| p.term.as_element()));
            }
        }
        while let Some(decl) = pending.pop() {
            let key = ptr::from_ref(decl) as usize;
            if
            // #[gamma::skip(cond.always_false, tag="equivalent", reason="Streaming preflight excludes recursive declarations, so revisiting this finite immutable DAG only overwrites identical plans under their original declaration keys.")]
            !seen.insert(
                // #[gamma::skip(expr.increment, expr.decrement, tag="equivalent", reason="These nonzero aligned live declaration addresses are used only as seen-set identities; uniform neighboring offsets remain injective and are never dereferenced.")]
                key,
            ) {
                // #[gamma::skip(loop.delete_continue, tag="equivalent", reason="Streaming preflight excludes recursive declarations, so revisiting this finite immutable DAG only overwrites identical plans under their original declaration keys.")]
                continue;
            }
            let assessment = match &decl.type_ref {
                TypeRef::Inline(def) => AssessmentPlan::Type(def.as_ref().clone()),
                TypeRef::Named { ns, local, .. } if ns.as_deref() == Some(XSD_NS) => {
                    AssessmentPlan::BuiltIn(BuiltIn::resolve(local))
                }
                TypeRef::Named { ns, local, .. } => {
                    if let Some(st) = schema.simple_type_by(ns.as_deref(), local) {
                        AssessmentPlan::Type(TypeDef::Simple(Arc::clone(st)))
                    } else {
                        AssessmentPlan::Type(TypeDef::Complex(Arc::clone(
                            schema
                                .complex_type_by(ns.as_deref(), local)
                                .expect("streaming preflight resolved the declaration"),
                        )))
                    }
                }
            };
            let mut group_plan = None;
            let mut attributes = Vec::new();
            if let Assessment::Complex(ct) = assess(schema, &decl.type_ref)
                .expect("streaming preflight assessed the declaration")
            {
                #[cfg(test)]
                plans.record_attributes(schema, ct);
                attributes = Self::compile_attributes(schema, ct);
                if let Content::Elements(group) = &ct.content {
                    group_plan = Some(GroupPlan::from_group(group));
                    pending.extend(group.particles.iter().filter_map(|p| p.term.as_element()));
                }
            }
            for constraint in &decl.constraints {
                let mut identity = identity::Plan::new(constraint)
                    .expect("streaming preflight prepared the identity declaration");
                identity.prepare_attributes(schema, decl);
                plans
                    .identities
                    .insert(ptr::from_ref(constraint) as usize, Arc::new(identity));
            }
            plans.elements.push((
                key,
                ElementPlan {
                    assessment,
                    group_plan,
                    attributes,
                },
            ));
        }
        plans.elements.sort_unstable_by_key(|&(key, _)| key);
        plans
    }
}

fn unsupported(reason: impl fmt::Display) -> ValidationErrors {
    ValidationErrors::from_schema_message(
        ValidationErrorCategory::UnsupportedFeature,
        format!("streaming XSD validation does not support {reason}"),
    )
}

fn atomic(st: &SimpleType) -> Result<BuiltIn, ValidationErrors> {
    if st.id_kind != IdKind::None || !st.facets.assertions.is_empty() {
        return Err(unsupported("ID/IDREF/ENTITY types or assertions"));
    }
    let SimpleVariety::Atomic(base) = st.variety else {
        return Err(unsupported("list or union simple types"));
    };
    if !matches!(
        base,
        BuiltIn::String
            | BuiltIn::Token
            | BuiltIn::Boolean
            | BuiltIn::Integer
            | BuiltIn::Int
            | BuiltIn::Decimal
    ) || st.facets.explicit_timezone.is_some()
    {
        return Err(unsupported(format!("simple type {}", base.xsd_name())));
    }
    Ok(base)
}

// #[gamma::skip(parameter.default_shadow, tag="equivalent", reason="The only defaultable parameter is the fallback namespace. Compiled named SimpleRefs already carry their expanded namespace, and a no-namespace reference has no fallback namespace.")]
fn simple<'a>(
    schema: &'a Schema,
    reference: &'a SimpleRef,
    namespace: Option<&str>,
) -> Result<SimpleValue<'a>, ValidationErrors> {
    resolve_simple(
        schema,
        reference,
        namespace,
        |st| SimpleValue::Stored(st),
        SimpleValue::BuiltIn,
    )
}

fn resolve_simple<'a, T>(
    schema: &'a Schema,
    reference: &'a SimpleRef,
    namespace: Option<&str>,
    stored_value: impl FnOnce(&'a Arc<SimpleType>) -> T,
    builtin_value: impl FnOnce(BuiltIn) -> T,
) -> Result<T, ValidationErrors> {
    #[cfg(test)]
    tests::RUNTIME_ATTRIBUTE_RESOLUTIONS.with(|count| count.set(count.get() + 1));
    if !schema.simple_reference_resolves(reference) {
        return Err(unsupported("unresolved attribute type"));
    }
    match reference {
        SimpleRef::Inline(st) => {
            atomic(st)?;
            Ok(stored_value(st))
        }
        SimpleRef::Named(name) => {
            let (reference_ns, local) = super::schema::reference_parts(name);
            let namespace = reference_ns.or(namespace);
            let builtin = namespace == Some(XSD_NS);
            let stored = (!builtin)
                .then(|| schema.simple_type_by(namespace, local))
                .flatten();
            if let Some(st) = stored {
                // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="Streaming preflight checks every global named simple type with atomic before it checks any complex type or element attribute; this same immutable named type is already admitted.")]
                atomic(st)?;
                return Ok(stored_value(st));
            }
            match builtin.then(|| BuiltIn::resolve(local)) {
                Some(
                    base @ (BuiltIn::String
                    | BuiltIn::Token
                    | BuiltIn::Boolean
                    | BuiltIn::Integer
                    | BuiltIn::Int
                    | BuiltIn::Decimal),
                ) => Ok(builtin_value(base)),
                _ => Err(unsupported(format!(
                    "unresolved or unsupported attribute type {name}"
                ))),
            }
        }
    }
}

fn assess<'a>(
    schema: &'a Schema,
    reference: &'a TypeRef,
) -> Result<Assessment<'a>, ValidationErrors> {
    #[cfg(test)]
    tests::RUNTIME_ASSESSMENTS.with(|count| count.set(count.get() + 1));
    if !schema.type_reference_resolves(reference) {
        return Err(unsupported("unresolved type"));
    }
    match reference {
        TypeRef::Inline(def) => match def.as_ref() {
            TypeDef::Simple(st) => {
                atomic(st)?;
                Ok(Assessment::Simple(SimpleValue::Stored(st)))
            }
            TypeDef::Complex(ct) => Ok(Assessment::Complex(ct)),
        },
        TypeRef::Named { ns, local, .. } => {
            if ns.as_deref() == Some(XSD_NS) {
                let base = BuiltIn::resolve(local);
                return if matches!(
                    base,
                    BuiltIn::String
                        | BuiltIn::Token
                        | BuiltIn::Boolean
                        | BuiltIn::Integer
                        | BuiltIn::Int
                        | BuiltIn::Decimal
                ) {
                    Ok(Assessment::Simple(SimpleValue::BuiltIn(base)))
                } else {
                    Err(unsupported(format!("built-in type {local}")))
                };
            }
            if let Some(st) = schema.simple_type_by(ns.as_deref(), local) {
                atomic(st)?;
                Ok(Assessment::Simple(SimpleValue::Stored(st)))
            } else {
                // Compilation reports every unknown type name unless it marks the schema as having
                // unresolved types, and then `type_reference_resolves` found this one.
                Ok(Assessment::Complex(
                    schema
                        .complex_type_by(ns.as_deref(), local)
                        .expect("a resolved type name that is not simple names a complex type"),
                ))
            }
        }
    }
}

enum PreflightWork<'a> {
    Decl(&'a ElementDecl),
    Complex(&'a ComplexType),
}

#[derive(Default)]
struct PreflightState<'a> {
    seen_complex: BTreeSet<usize>,
    stack: Vec<PreflightWork<'a>>,
}

impl<'a> PreflightState<'a> {
    fn drain(&mut self, schema: &'a Schema) -> Result<(), ValidationErrors> {
        while let Some(item) = self.stack.pop() {
            match item {
                PreflightWork::Decl(decl) => {
                    // #[gamma::skip(logical.or_remove_right, tag = "timeout", reason = "Skipping the abstract-declaration streaming preflight guard timed out during mutation testing.")]
                    let any_or_abstract = decl.implicit_any_type || decl.is_abstract;
                    if any_or_abstract
                        || decl.nillable
                        || decl.fixed.is_some()
                        || decl.default.is_some()
                        || !decl.substitution_group.is_empty()
                        || decl.reference
                        || decl.recursive
                        || !decl.alternatives.is_empty()
                    {
                        return Err(unsupported(format!("element declaration '{}'", decl.name)));
                    }
                    if let Assessment::Complex(ct) = assess(schema, &decl.type_ref)? {
                        self.stack.push(PreflightWork::Complex(ct));
                    }
                    identity::preflight(schema, decl)?;
                }
                PreflightWork::Complex(ct) => {
                    if !self.seen_complex.insert(ptr::from_ref(ct) as usize) {
                        continue;
                    }
                    if ct.mixed
                        || ct.is_abstract
                        || ct.derivation.is_some()
                        || matches!(ct.content, Content::Simple(_))
                        || !ct.assertions.is_empty()
                        || ct.open_content.is_some()
                        || ct.attribute_wildcard.is_some()
                    {
                        return Err(unsupported(
                            "mixed, derived, abstract, asserted, open or wildcard complex types",
                        ));
                    }
                    for attr in &ct.attributes {
                        if attr.prohibited
                            || attr.fixed.is_some()
                            || attr.default.is_some()
                            || attr.inheritable
                        {
                            return Err(unsupported(format!(
                                "attribute declaration '{}'",
                                attr.name
                            )));
                        }
                        simple(schema, &attr.simple, attr.simple_namespace.as_deref())?;
                    }
                    match &ct.content {
                        Content::Empty | Content::Simple(_) => {}
                        Content::Elements(group) => {
                            if group.compositor != Compositor::Sequence {
                                return Err(unsupported("choice, all, or nested model groups"));
                            }
                            let mut names = BTreeSet::new();
                            let start = self.stack.len();
                            for particle in &group.particles {
                                let Term::Element(child) = &particle.term else {
                                    return Err(unsupported("wildcards or nested model groups"));
                                };
                                if !names.insert((child.namespace.as_deref(), child.name.as_str()))
                                {
                                    return Err(unsupported(
                                        "repeated element names in one sequence",
                                    ));
                                }
                                self.stack.push(PreflightWork::Decl(child));
                            }
                            self.stack[start..].reverse();
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

pub(in crate::xsd) fn preflight(
    schema: &Schema,
    schema_errors: &[String],
) -> Result<(), ValidationErrors> {
    if !schema_errors.is_empty() {
        return Err(ValidationErrors::from_checker(schema_errors, Vec::new()));
    }
    if !schema.substitutions.is_empty() {
        return Err(unsupported("substitution groups"));
    }
    for st in schema.simple_types.values() {
        atomic(st)?;
    }
    let mut simple_types_ns: Vec<_> = schema.simple_types_ns.iter().collect();
    simple_types_ns.sort_unstable_by(|a, b| a.0.cmp(b.0));
    for (_, st) in simple_types_ns {
        atomic(st)?;
    }
    let mut state = PreflightState::default();
    for ct in schema.complex_types.values() {
        state.stack.push(PreflightWork::Complex(ct));
        state.drain(schema)?;
    }
    check_namespace_complex_types_with(
        schema,
        schema.complex_types_ns.iter().collect(),
        &mut state,
    )?;
    for decl in schema.elements.values() {
        state.stack.push(PreflightWork::Decl(decl));
        state.drain(schema)?;
    }
    if !schema.global_attribute_decls.is_empty() {
        return Err(unsupported("global attributes"));
    }
    Ok(())
}

#[cfg(test)]
fn check_decl(schema: &Schema, decl: &ElementDecl) -> Result<(), ValidationErrors> {
    let mut state = PreflightState::default();
    state.stack.push(PreflightWork::Decl(decl));
    state.drain(schema)
}

#[cfg(test)]
fn check_complex(schema: &Schema, ct: &ComplexType) -> Result<(), ValidationErrors> {
    let mut state = PreflightState::default();
    state.stack.push(PreflightWork::Complex(ct));
    state.drain(schema)
}

#[cfg(test)]
fn check_namespace_complex_types(
    schema: &Schema,
    complex_types_ns: Vec<(&String, &Arc<ComplexType>)>,
) -> Result<(), ValidationErrors> {
    let mut state = PreflightState::default();
    check_namespace_complex_types_with(schema, complex_types_ns, &mut state)
}

fn check_namespace_complex_types_with<'a>(
    schema: &'a Schema,
    mut complex_types_ns: Vec<(&'a String, &'a Arc<ComplexType>)>,
    state: &mut PreflightState<'a>,
) -> Result<(), ValidationErrors> {
    complex_types_ns.sort_unstable_by(|a, b| a.0.cmp(b.0));
    for (_, ct) in complex_types_ns {
        state.stack.push(PreflightWork::Complex(ct));
        state.drain(schema)?;
    }
    Ok(())
}

/// Validate `raw` against `simple`, charging pattern matching to `work`. An exhausted allowance is
/// a [`ValidationErrorCategory::ResourceLimit`] failure; every other failure is a value error.
fn value(
    schema: &Schema,
    simple: &SimpleValue<'_>,
    raw: &str,
    scratch: &mut MatchScratch,
    work: &mut u64,
) -> Result<(), (ValidationErrorCategory, String)> {
    let invalid = |message: String| (ValidationErrorCategory::Value, message);
    let st = match simple {
        SimpleValue::Stored(st) => st,
        // A bare built-in carries no facets, so its lexical space is its only constraint.
        SimpleValue::BuiltIn(base) => {
            return base
                .validate_lexical(&apply_white_space(builtin_white_space(*base), raw))
                .map_err(invalid);
        }
    };
    let base = st
        .atomic_base()
        .expect("preflight accepts only atomic simple types");
    let normalized = apply_white_space(effective_white_space(st), raw);
    base.validate_lexical(&normalized).map_err(invalid)?;
    let facets: &Facets = &st.facets;
    if !facets.enumeration.is_empty() {
        let lookup_cost = 1 + (normalized.len() as u64) / 64;
        if *work < lookup_cost {
            // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "u64::default() is 0, identical to assigning 0")]
            *work = 0;
            return Err((
                ValidationErrorCategory::ResourceLimit,
                VALIDATION_WORK_LIMIT.to_string(),
            ));
        }
        *work -= lookup_cost;
        let matched = if let Some(hit) =
            schema
                .preparation
                .atomic_enumeration_contains(st, base, &normalized)
        {
            hit
        } else {
            let ws = effective_white_space(st);
            let mut found = false;
            for member in &facets.enumeration {
                if *work == 0 {
                    return Err((
                        ValidationErrorCategory::ResourceLimit,
                        VALIDATION_WORK_LIMIT.to_string(),
                    ));
                }
                *work -= 1;
                let member = apply_white_space(ws, member);
                let eq = if base == BuiltIn::Boolean {
                    matches!(
                        (normalized.as_ref(), member.as_ref()),
                        ("true" | "1", "true" | "1") | ("false" | "0", "false" | "0")
                    )
                } else if matches!(base, BuiltIn::Integer | BuiltIn::Int | BuiltIn::Decimal) {
                    super::check::compare_ordered(base, &normalized, &member)
                        == Some(Ordering::Equal)
                } else {
                    normalized == member
                };
                if eq {
                    found = true;
                    break;
                }
            }
            found
        };
        if !matched {
            return Err(invalid(format!(
                "{normalized:?} is not one of the enumerated values"
            )));
        }
    }
    check_length(facets, value_length(base, &normalized)).map_err(invalid)?;
    check_patterns_with(facets, &normalized, scratch, work).map_err(|failure| match failure {
        PatternFailure::Mismatch(message) => invalid(message),
        PatternFailure::Exhausted => (
            ValidationErrorCategory::ResourceLimit,
            if *work == 0 {
                VALIDATION_WORK_LIMIT
            } else {
                PATTERN_STEP_LIMIT
            }
            .to_string(),
        ),
    })?;
    check_range_with_work(base, &normalized, facets, work).map_err(|failure| match failure {
        RangeFailure::Violation(message) => invalid(message),
        RangeFailure::Exhausted => (
            ValidationErrorCategory::ResourceLimit,
            VALIDATION_WORK_LIMIT.to_string(),
        ),
    })?;
    check_digits(facets, &normalized).map_err(invalid)?;
    Ok(())
}

/// Largest text buffer a released frame keeps for the next element at its depth.
const RETAINED_TEXT_CAPACITY: usize = 4096;

/// The frames of the open elements. Slots past `depth` are released frames whose buffers the
/// next element at that depth reuses, so steady-state validation does not rebuild them.
#[derive(Default)]
struct FrameStack<'a> {
    slots: Vec<Frame<'a>>,
    depth: usize,
    identity_budget: super::identity_budget::IdentityBudget,
}

impl<'a> FrameStack<'a> {
    fn open(&self) -> &[Frame<'a>] {
        &self.slots[..self.depth]
    }

    fn open_mut(&mut self) -> &mut [Frame<'a>] {
        &mut self.slots[..self.depth]
    }

    fn last_mut(&mut self) -> Option<&mut Frame<'a>> {
        self.open_mut().last_mut()
    }

    fn push(
        &mut self,
        schema: &'a Schema,
        decl: &'a ElementDecl,
        plans: Option<&'a Plans>,
    ) -> Result<(), ValidationErrors> {
        let (assessment, group_plan, attribute_types) = if let Some(plans) = plans {
            let plan = plans
                .element(decl)
                .expect("streaming declaration has a compiled assessment");
            let attribute_types =
                (!plan.attributes.is_empty()).then_some(plan.attributes.as_slice());
            (
                plan.assessment.assessment(),
                plan.group_plan,
                attribute_types,
            )
        } else {
            (assess(schema, &decl.type_ref)?, None, None)
        };
        if self.depth == self.slots.len() {
            self.slots
                .push(Frame::new(decl, assessment, group_plan, attribute_types));
        } else {
            self.slots[self.depth].reuse(decl, assessment, group_plan, attribute_types);
        }
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "New and released frame identity vectors are empty. add_identities on an empty constraint iterator neither allocates nor changes the vector: refill either collects an empty Vec or extends by no items.")]
        !decl.constraints.is_empty() {
            self.slots[self.depth].add_identities(plans);
        }
        self.depth += 1;
        Ok(())
    }

    fn pop(&mut self) {
        self.depth -= 1;
        self.slots[self.depth].release();
    }

    fn clear(&mut self) {
        self.slots.clear();
        self.depth = 0;
    }
}

/// Fill an empty buffer from `items`, allocating exactly when it has no capacity yet.
fn refill<T>(buffer: &mut Vec<T>, items: impl ExactSizeIterator<Item = T>) {
    if buffer.capacity() == 0 {
        *buffer = items.collect();
    } else {
        buffer.extend(items);
    }
}

struct Frame<'a> {
    decl: &'a ElementDecl,
    assessment: Assessment<'a>,
    group_plan: Option<GroupPlan>,
    attribute_types: Option<&'a [SimplePlan]>,
    index: usize,
    count: u32,
    character_content: bool,
    text: String,
    identities: Vec<IdentityState<'a>>,
    bubbled_keys: BTreeMap<CompactString, BubbledKeyTable>,
    selected_by: Vec<Target>,
    selected_attrs: CapturedAttributes,
}

impl<'a> Frame<'a> {
    const fn new(
        decl: &'a ElementDecl,
        assessment: Assessment<'a>,
        group_plan: Option<GroupPlan>,
        attribute_types: Option<&'a [SimplePlan]>,
    ) -> Self {
        Self {
            decl,
            assessment,
            group_plan,
            attribute_types,
            index: 0,
            count: 0,
            character_content: false,
            text: String::new(),
            identities: Vec::new(),
            bubbled_keys: BTreeMap::new(),
            selected_by: Vec::new(),
            selected_attrs: CapturedAttributes::new(),
        }
    }

    /// Reinitialize a released slot for `decl`, keeping its buffers.
    fn reuse(
        &mut self,
        decl: &'a ElementDecl,
        assessment: Assessment<'a>,
        group_plan: Option<GroupPlan>,
        attribute_types: Option<&'a [SimplePlan]>,
    ) {
        self.decl = decl;
        self.assessment = assessment;
        self.group_plan = group_plan;
        self.attribute_types = attribute_types;
        self.index = 0;
        self.count = 0;
        self.character_content = false;
    }

    /// Drop the closed element's state. Buffers stay for the next element at this depth, except
    /// text buffers above [`RETAINED_TEXT_CAPACITY`], which are freed.
    fn release(&mut self) {
        if self.text.capacity() > RETAINED_TEXT_CAPACITY {
            self.text = String::new();
        } else {
            self.text.clear();
        }
        self.identities.clear();
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "BTreeMap::clear on an already-empty map is a pure no-op")]
        if !self.bubbled_keys.is_empty() {
            self.bubbled_keys.clear();
        }
        self.selected_by.clear();
        self.selected_attrs.clear(
            // #[gamma::skip(expr.increment, expr.decrement, tag="equivalent", reason="This changes only whether an empty reusable scratch String retains one neighboring capacity; captured fields are cleared in either case and no admission budget reads this threshold.")]
            RETAINED_TEXT_CAPACITY,
        );
    }

    fn add_identities(&mut self, plans: Option<&'a Plans>) {
        let decl = self.decl;
        refill(
            &mut self.identities,
            decl.constraints.iter().map(|constraint| {
                let plan = if let Some(plans) = plans {
                    Arc::clone(
                        plans
                            .identities
                            .get(&(ptr::from_ref(constraint) as usize))
                            .expect("streaming identity declaration has a compiled plan"),
                    )
                } else {
                    Arc::new(
                        identity::Plan::new(constraint)
                            .expect("streaming preflight prepared the identity declaration"),
                    )
                };
                IdentityState::new(constraint, plan)
            }),
        );
    }

    fn child(
        &mut self,
        ns: Option<&str>,
        local: &str,
        work: &mut u64,
    ) -> Result<&'a ElementDecl, (ValidationErrorCategory, String)> {
        let Some(ct) = self.assessment.complex() else {
            return Err((
                ValidationErrorCategory::ContentModel,
                "simple-typed element must not have child elements".to_string(),
            ));
        };
        let Content::Elements(group) = &ct.content else {
            return Err((
                ValidationErrorCategory::ContentModel,
                "element declared empty or simple but has child elements".to_string(),
            ));
        };
        let mut step = 0_usize;
        while let Some(particle) = group.particles.get(self.index) {
            if step > 0 {
                super::identity_budget::charge(work, 1)
                    .map_err(|e| (ValidationErrorCategory::ResourceLimit, e.to_string()))?;
            }
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "step is only tested via step > 0, so incrementing by 2 from 0 preserves step == 0 on iteration 0 and step > 0 thereafter")]
            step += 1;
            let decl = particle
                .term
                .as_element()
                .expect("preflight accepts only element particles");
            if decl.name == local && decl.namespace.as_deref() == ns {
                if
                // #[gamma::skip(cond.always_false, tag = "timeout", reason = "Falling through from unbounded maxOccurs into bounded increment checks timed out during mutation testing.")]
                matches!(particle.max_occurs, MaxOccurs::Unbounded) {
                    self.count = self.count.saturating_add(1);
                    return Ok(decl);
                }
                if let Some(next) = self.count.checked_add(1)
                    && particle.max_occurs.allows(next)
                {
                    if next
                        .checked_add(1)
                        .is_some_and(|after| particle.max_occurs.allows(after))
                    {
                        self.count = next;
                    } else {
                        self.index += 1;
                        self.count = 0;
                    }
                    return Ok(decl);
                }
            }
            if self.count < particle.min_occurs {
                return Err((
                    ValidationErrorCategory::ContentModel,
                    format!(
                        "expected at least {} '{}' element(s)",
                        particle.min_occurs, decl.name
                    ),
                ));
            }
            self.index += 1;
            self.count = 0;
        }
        Err((
            ValidationErrorCategory::ContentModel,
            format!("unexpected child element '{local}'"),
        ))
    }

    fn finish(
        &self,
        schema: &Schema,
        scratch: &mut MatchScratch,
        work: &mut u64,
    ) -> Result<(), (ValidationErrorCategory, String)> {
        match &self.assessment {
            Assessment::Simple(st) => value(schema, st, &self.text, scratch, work),
            Assessment::Complex(ct) => match &ct.content {
                Content::Empty if self.character_content => Err((
                    ValidationErrorCategory::ContentModel,
                    "element declared empty but has character content".to_string(),
                )),
                Content::Elements(group) => {
                    if let Some(plan) = self.group_plan {
                        if plan.all_zero_max_occurs && self.character_content {
                            return Err((
                                ValidationErrorCategory::ContentModel,
                                "element declared empty but has character content".to_string(),
                            ));
                        }
                        if let Some(particle) = group.particles.get(self.index)
                            && self.count < particle.min_occurs
                        {
                            return Err((
                                ValidationErrorCategory::ContentModel,
                                format!(
                                    "expected at least {} occurrence(s) of particle {}",
                                    particle.min_occurs,
                                    self.index + 1
                                ),
                            ));
                        }
                        if let Some(last_required) = plan.last_required_index
                            && last_required > self.index
                        {
                            for (i, particle) in
                                group.particles.iter().enumerate().skip(self.index + 1)
                            {
                                super::identity_budget::charge(work, 1).map_err(|e| {
                                    (ValidationErrorCategory::ResourceLimit, e.to_string())
                                })?;
                                if particle.min_occurs > 0 {
                                    return Err((
                                        ValidationErrorCategory::ContentModel,
                                        format!(
                                            "expected at least {} occurrence(s) of particle {}",
                                            particle.min_occurs,
                                            i + 1
                                        ),
                                    ));
                                }
                            }
                        }
                        return Ok(());
                    }
                    if self.character_content {
                        let mut all_zero = true;
                        for p in &group.particles {
                            super::identity_budget::charge(work, 1).map_err(|e| {
                                (ValidationErrorCategory::ResourceLimit, e.to_string())
                            })?;
                            if !matches!(p.max_occurs, MaxOccurs::Bounded(0)) {
                                // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "bool::default() is false, identical to assigning false")]
                                all_zero = false;
                                break;
                            }
                        }
                        if all_zero {
                            return Err((
                                ValidationErrorCategory::ContentModel,
                                "element declared empty but has character content".to_string(),
                            ));
                        }
                    }
                    for (i, particle) in group.particles.iter().enumerate().skip(self.index) {
                        super::identity_budget::charge(
                            work,
                            // #[gamma::skip(literal.int_increment, tag = "timeout", reason = "Doubling the trailing-particle validation work charge timed out during mutation testing.")]
                            1,
                        )
                        .map_err(|e| (ValidationErrorCategory::ResourceLimit, e.to_string()))?;
                        let count = if i == self.index { self.count } else { 0 };
                        if count < particle.min_occurs {
                            return Err((
                                ValidationErrorCategory::ContentModel,
                                format!(
                                    "expected at least {} occurrence(s) of particle {}",
                                    particle.min_occurs,
                                    i + 1
                                ),
                            ));
                        }
                    }
                    Ok(())
                }
                // Preflight rejects complex types with simple content.
                Content::Empty | Content::Simple(_) => Ok(()),
            },
        }
    }
}

fn error(
    category: ValidationErrorCategory,
    stack: &[Frame<'_>],
    message: impl fmt::Display,
) -> ValidationErrors {
    let mut path = String::new();
    for frame in stack {
        path.push('/');
        path.push_str(&frame.decl.name);
    }
    ValidationErrors::from_instance(category, path, format!("{message}"))
}

#[expect(
    clippy::too_many_arguments,
    reason = "the per-event validator state is split into disjoint borrows"
)]
#[expect(
    clippy::too_many_lines,
    reason = "element selection and bounded identity-attribute capture share the open frame borrows"
)]
fn begin_element<'a>(
    schema: &'a Schema,
    plans: Option<&'a Plans>,
    stack: &mut FrameStack<'a>,
    interner: &crate::Interner,
    expanded: crate::ExpandedName,
    attributes: &[crate::Attribute<'_>],
    scratch: &mut MatchScratch,
    work: &mut u64,
) -> Result<(), ValidationErrors> {
    let local = interner.resolve(expanded.local);
    let ns = expanded.namespace.map(|atom| interner.resolve(atom));
    let decl = if let Some(parent) = stack.last_mut() {
        parent
            .child(ns, local, work)
            .map_err(|(category, msg)| error(category, stack.open(), msg))?
    } else {
        schema.element_by(ns, local).ok_or_else(|| {
            ValidationErrors::from_instance(
                ValidationErrorCategory::MissingDeclaration,
                format!("/{local}"),
                format!("no global declaration for '{local}'"),
            )
        })?
    };
    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "When decl.constraints is empty, fields is 0 and charge(0) / reserve(0, 0) are pure no-ops")]
    if !decl.constraints.is_empty() {
        let fields = decl.constraints.iter().fold(0usize, |cost, constraint| {
            cost.saturating_add(constraint.fields.len())
                .saturating_add(1)
        });
        super::identity_budget::charge(work, fields)
            .and_then(|()| {
                stack
                    .identity_budget
                    .reserve(fields.saturating_mul(64), fields)
            })
            .map_err(|e| error(ValidationErrorCategory::ResourceLimit, stack.open(), e))?;
    }
    stack.push(schema, decl, plans)?;
    let identity_budget = &stack.identity_budget;
    let (frame, ancestors) = stack.slots[..stack.depth]
        .split_last_mut()
        .expect("just pushed");
    let depth = ancestors.len();
    let slots = ancestors
        .last()
        .map_or(0, |parent| parent.identities.len())
        .saturating_add(frame.identities.len());
    if
    // #[gamma::skip(relational.ne_to_eq, tag = "timeout", reason = "Inverting the active identity-slot check disables streaming identity budgeting and times out.")]
    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "When slots is 0, both multiplied costs are 0 and charge(0) / reserve(0, 0) are pure no-ops")]
    slots != 0 {
        super::identity_budget::charge(
            work,
            slots.saturating_mul(
                local
                    .len()
                    .saturating_add(ns.map_or(0, str::len))
                    .saturating_add(1),
            ),
        )
        .and_then(|()| {
            identity_budget.reserve(
                slots
                    .saturating_mul(mem::size_of::<Target>())
                    .saturating_mul(2),
                slots,
            )
        })
        .map_err(|e| error(ValidationErrorCategory::ResourceLimit, ancestors, e))?;
    }
    if let Some(parent) = ancestors.last() {
        frame
            .selected_by
            .extend(
                parent
                    .identities
                    .iter()
                    .enumerate()
                    .filter_map(|(index, state)| {
                        state.matches_child(ns, local).then_some(Target {
                            scope_depth: depth - 1,
                            index,
                        })
                    }),
            );
    }
    frame.selected_by.extend(
        frame
            .identities
            .iter()
            .enumerate()
            .filter_map(|(index, state)| {
                state.selects_self().then_some(Target {
                    scope_depth: depth,
                    index,
                })
            }),
    );
    if !frame.selected_by.is_empty() {
        let identities = &frame.identities;
        let selected_by = &frame.selected_by;
        for attr in attributes {
            #[cfg(test)]
            tests::CAPTURE_ATTRIBUTE_PROBES.with(|count| count.set(count.get() + 1));
            let namespace = attr.expanded.namespace.map(|name| interner.resolve(name));
            let local = interner.resolve(attr.expanded.local);
            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "selected_by is guaranteed non-empty by the enclosing if, so the first loop iteration unconditionally overwrites needed before it is read")]
            let mut needed = false;
            for target in selected_by {
                let state = if target.scope_depth == depth {
                    &identities[target.index]
                } else {
                    &ancestors[target.scope_depth].identities[target.index]
                };
                needed = state
                    .needs_attribute(namespace, local, work)
                    .map_err(|e| error(ValidationErrorCategory::ResourceLimit, ancestors, e))?;
                if needed {
                    break;
                }
            }
            if needed {
                let bytes = namespace
                    .map_or(0, str::len)
                    .saturating_add(local.len())
                    .saturating_add(attr.value.as_str().len())
                    .saturating_mul(2)
                    .saturating_add(64);
                super::identity_budget::charge(work, bytes)
                    .and_then(|()| identity_budget.reserve(bytes, 1))
                    .map_err(|e| error(ValidationErrorCategory::ResourceLimit, ancestors, e))?;
                frame
                    .selected_attrs
                    .push(namespace, local, attr.value.as_str());
            }
        }
    }
    let has_declared_attrs = stack
        .open()
        .last()
        .expect("just pushed")
        .assessment
        .complex()
        .is_some_and(|ct| !ct.attributes.is_empty());
    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "When attributes is empty and there are no declared attributes, check_attributes executes zero loop iterations and returns Ok(()) with zero work or state change")]
    if !attributes.is_empty() || has_declared_attrs {
        check_attributes(schema, stack.open(), interner, attributes, scratch, work)?;
    }
    Ok(())
}

#[expect(
    clippy::too_many_lines,
    reason = "streaming declaration presence and XSI metadata policy share one attribute pass"
)]
fn check_attributes<'a>(
    schema: &'a Schema,
    stack: &[Frame<'a>],
    interner: &crate::Interner,
    attributes: &[crate::Attribute<'_>],
    scratch: &mut MatchScratch,
    work: &mut u64,
) -> Result<(), ValidationErrors> {
    let complex = stack.last().expect("just pushed").assessment.complex();
    let lookup = complex.and_then(|ct| schema.attribute_index(ct));
    let summary = complex.and_then(|ct| schema.attribute_summary(ct));
    // #[gamma::skip(logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "The presence bitset is only written after complex is unwrapped to Some(ct) and only read when absent attributes exist, so setting track_present = true changes no observable output or budget")]
    let track_present = complex.is_some() && summary.is_none_or(|s| !s.absent.is_empty());
    let mut present = 0_u128;
    let mut high_present: Option<super::secure_collections::Set<usize>> = None;
    for attr in attributes {
        let name = interner.resolve(attr.expanded.local);
        let ns = attr.expanded.namespace.map(|atom| interner.resolve(atom));
        let Some(ct) = complex else {
            if super::is_xsi_attribute(ns, name) {
                continue;
            }
            return Err(error(
                ValidationErrorCategory::Attribute,
                stack,
                format!("undeclared attribute '{name}'"),
            ));
        };
        let found = if let Some(lookup) = lookup {
            lookup.find(&ct.attributes, ns, name)
        } else {
            ct.attributes
                .iter()
                .position(|a| a.namespace.as_deref() == ns && a.name == name)
        };
        let Some(slot) = found else {
            if super::is_xsi_attribute(ns, name) {
                continue;
            }
            return Err(error(
                ValidationErrorCategory::Attribute,
                stack,
                format!("undeclared attribute '{name}'"),
            ));
        };
        let decl = &ct.attributes[slot];
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Recording presence in the local bitset when no required attributes exist has no observable effect on diagnostics or budgets")]
        track_present {
            if slot < 128 {
                present |= 1_u128 << slot;
            } else {
                high_present
                    .get_or_insert_with(super::secure_collections::Set::new)
                    .insert(slot);
            }
        }
        let st = if let Some(types) = stack.last().expect("just pushed").attribute_types {
            types[slot].value()
        } else {
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Streaming preflight calls simple with this same attribute declaration, namespace and immutable schema; runtime attribute resolution cannot newly fail.")]
            simple(schema, &decl.simple, decl.simple_namespace.as_deref())?
        };
        value(schema, &st, attr.value.as_str(), scratch, work).map_err(|(category, e)| {
            if category == ValidationErrorCategory::ResourceLimit {
                error(category, stack, e)
            } else {
                error(
                    ValidationErrorCategory::Attribute,
                    stack,
                    format!("attribute '{name}': {e}"),
                )
            }
        })?;
    }
    if let Assessment::Complex(ct) = &stack.last().expect("just pushed").assessment {
        let is_present = |slot: usize| {
            if slot < 128 {
                present & (1_u128 << slot) != 0
            } else {
                high_present
                    .as_ref()
                    .is_some_and(|slots| slots.contains(&slot))
            }
        };
        if let Some(summary) = summary {
            for &slot in &summary.absent {
                let decl = &ct.attributes[slot];
                if *work == 0 {
                    return Err(error(
                        ValidationErrorCategory::ResourceLimit,
                        stack,
                        VALIDATION_WORK_LIMIT.to_string(),
                    ));
                }
                *work -= 1;
                if !is_present(slot) {
                    return Err(error(
                        ValidationErrorCategory::Attribute,
                        stack,
                        format!("missing required attribute '{}'", decl.name),
                    ));
                }
            }
        } else {
            let charge_per_decl = ct.attributes.len() >= 8;
            for (slot, decl) in ct.attributes.iter().enumerate() {
                if charge_per_decl {
                    if *work == 0 {
                        return Err(error(
                            ValidationErrorCategory::ResourceLimit,
                            stack,
                            VALIDATION_WORK_LIMIT.to_string(),
                        ));
                    }
                    *work -= 1;
                }
                if decl.required && !is_present(slot) {
                    return Err(error(
                        ValidationErrorCategory::Attribute,
                        stack,
                        format!("missing required attribute '{}'", decl.name),
                    ));
                }
            }
        }
    }
    Ok(())
}

fn end_element(
    schema: &Schema,
    stack: &mut FrameStack<'_>,
    scratch: &mut MatchScratch,
    work: &mut u64,
) -> Result<(), ValidationErrors> {
    let identity_budget = &stack.identity_budget;
    let open = &mut stack.slots[..stack.depth];
    open.last()
        .expect("end tag follows a start tag")
        .finish(schema, scratch, work)
        .map_err(|(category, message)| error(category, open, message))?;
    let (frame, ancestors) = open.split_last_mut().expect("end tag follows a start tag");
    let result = close_identities(schema, frame, ancestors, identity_budget, work);
    stack.pop();
    result
}

fn close_identities<'a>(
    schema: &Schema,
    frame: &mut Frame<'a>,
    ancestors: &mut [Frame<'a>],
    budget: &super::identity_budget::IdentityBudget,
    work: &mut u64,
) -> Result<(), ValidationErrors> {
    let depth = ancestors.len();
    for target in &frame.selected_by {
        let state = if target.scope_depth == depth {
            &frame.identities[target.index]
        } else {
            &ancestors[target.scope_depth].identities[target.index]
        };
        let tuple = identity::collect(schema, frame, state, budget, work)
            .map_err(|e| error(ValidationErrorCategory::ResourceLimit, ancestors, e))?;
        let state = if target.scope_depth == depth {
            &mut frame.identities[target.index]
        } else {
            &mut ancestors[target.scope_depth].identities[target.index]
        };
        if let Err(e) = state.record(tuple, budget, work) {
            return Err(match e {
                identity::Failure::Invalid(message) => {
                    identity::scope_error(ancestors, frame, target.scope_depth, &message)
                }
                identity::Failure::Resource(error_value) => error(
                    ValidationErrorCategory::ResourceLimit,
                    ancestors,
                    error_value,
                ),
            });
        }
    }
    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "When both identities and bubbled_keys are empty, resolve and bubble_to_parent loop zero times and return Ok(()) with zero work or budget changes")]
    if !frame.identities.is_empty() || !frame.bubbled_keys.is_empty() {
        if let Err(e) = identity::resolve(&frame.identities, &frame.bubbled_keys, budget, work) {
            return Err(match e {
                identity::Failure::Invalid(message) => {
                    identity::scope_error(ancestors, frame, depth, &message)
                }
                identity::Failure::Resource(error_value) => error(
                    ValidationErrorCategory::ResourceLimit,
                    ancestors,
                    error_value,
                ),
            });
        }
        let bubbled = mem::take(&mut frame.bubbled_keys);
        identity::bubble_to_parent(&frame.identities, bubbled, ancestors, budget, work)
            .map_err(|e| error(ValidationErrorCategory::ResourceLimit, ancestors, e))?;
    }
    Ok(())
}

/// Per-instance state shared by pull and caller-fed validation. The schema has already passed
/// streaming preflight; no document tree or sibling nodes are retained.
pub(in crate::xsd) struct EventValidator<'a> {
    schema: &'a Schema,
    plans: Option<&'a Plans>,
    stack: FrameStack<'a>,
    scratch: MatchScratch,
    workspace: Option<&'a mut crate::xsd::ValidationWorkspace>,
    structure: Option<EventStructure>,
    invalid: Option<ValidationErrors>,
    work_remaining: u64,
}

impl<'a> EventValidator<'a> {
    pub(in crate::xsd) fn new(schema: &'a Schema) -> Self {
        Self::with_structure(schema, Some(EventStructure::default()))
    }

    fn with_structure(schema: &'a Schema, structure: Option<EventStructure>) -> Self {
        Self {
            schema,
            plans: None,
            stack: FrameStack {
                identity_budget: super::identity_budget::IdentityBudget::new(schema),
                ..FrameStack::default()
            },
            scratch: MatchScratch::default(),
            workspace: None,
            structure,
            invalid: None,
            work_remaining: schema.validation_work_limit,
        }
    }

    pub(in crate::xsd) fn document(schema: &'a Schema, plans: &'a Plans) -> Self {
        let mut validator = Self::new(schema);
        validator.structure = Some(EventStructure::document());
        validator.plans = Some(plans);
        validator
    }

    pub(in crate::xsd) fn native(schema: &'a Schema, plans: &'a Plans) -> Self {
        let mut validator = Self::with_structure(schema, None);
        validator.plans = Some(plans);
        validator
    }

    pub(in crate::xsd) fn with_workspace(
        schema: &'a Schema,
        plans: &'a Plans,
        workspace: &'a mut crate::xsd::ValidationWorkspace,
    ) -> Self {
        let mut validator = Self::document(schema, plans);
        mem::swap(&mut validator.scratch, &mut workspace.scratch);
        validator.workspace = Some(workspace);
        validator
    }

    #[cfg(feature = "std")]
    pub(in crate::xsd) fn native_with_workspace(
        schema: &'a Schema,
        plans: &'a Plans,
        workspace: &'a mut crate::xsd::ValidationWorkspace,
    ) -> Self {
        let mut validator = Self::native(schema, plans);
        mem::swap(&mut validator.scratch, &mut workspace.scratch);
        validator.workspace = Some(workspace);
        validator
    }

    #[inline]
    pub(in crate::xsd) fn push(
        &mut self,
        event: &XmlEvent<'_>,
        interner: &Interner,
    ) -> Result<(), crate::xsd::AssessmentError> {
        let units = match event {
            XmlEvent::StartElement { attributes, .. } => {
                attributes.iter().fold(1usize, |units, attr| {
                    units
                        .saturating_add(1)
                        .saturating_add(attr.value.as_str().len())
                })
            }
            XmlEvent::Text(text) | XmlEvent::CData(text) => text.as_str().len().saturating_add(1),
            _ => 1,
        };
        let Some(left) = self.work_remaining.checked_sub(units as u64) else {
            self.work_remaining = 0;
            return Err(error(
                ValidationErrorCategory::ResourceLimit,
                self.stack.open(),
                VALIDATION_WORK_LIMIT,
            )
            .into());
        };
        self.work_remaining = left;
        if let Some(structure) = &mut self.structure {
            structure
                .push(event, interner)
                .map_err(crate::xsd::AssessmentError::Parse)?;
        }
        if let XmlEvent::StartElement { attributes, .. } = event
            && attributes.iter().any(|attr| {
                attr.expanded.namespace.map(|ns| interner.resolve(ns)) == Some(crate::xsd::XSI_NS)
                    && matches!(interner.resolve(attr.expanded.local), "type" | "nil")
            })
        {
            return Err(unsupported("instance xsi:type or xsi:nil controls").into());
        }
        if matches!(event, XmlEvent::EntityReference(_) | XmlEvent::Doctype(_)) {
            return Err(error(
                ValidationErrorCategory::UnsupportedFeature,
                self.stack.open(),
                "DTD and unexpanded entity references are not supported in streaming validation",
            )
            .into());
        }
        if self.invalid.is_some() {
            return Ok(());
        }
        match self.assess(event, interner) {
            Ok(()) => Ok(()),
            Err(error) => self.assessment_failed(error),
        }
    }

    #[cold]
    fn assessment_failed(
        &mut self,
        error: crate::xsd::AssessmentError,
    ) -> Result<(), crate::xsd::AssessmentError> {
        match error {
            crate::xsd::AssessmentError::Processing(errors)
                if errors.operational_category().is_none() =>
            {
                self.invalid = Some(errors);
                self.stack.clear();
                Ok(())
            }
            error => Err(error),
        }
    }

    #[expect(
        clippy::inline_always,
        reason = "single caller; merging frames removes a per-event call layer"
    )]
    #[inline(always)]
    fn assess(
        &mut self,
        event: &XmlEvent<'_>,
        interner: &Interner,
    ) -> Result<(), crate::xsd::AssessmentError> {
        match event {
            XmlEvent::StartElement {
                expanded,
                attributes,
                ..
            } => begin_element(
                self.schema,
                self.plans,
                &mut self.stack,
                interner,
                *expanded,
                attributes,
                &mut self.scratch,
                &mut self.work_remaining,
            )?,
            XmlEvent::Text(text) | XmlEvent::CData(text) => {
                if let Some(frame) = self.stack.last_mut() {
                    frame.character_content |= !text.as_str().is_empty();
                    match &frame.assessment {
                        Assessment::Simple(_) => frame.text.push_str(text.as_str()),
                        _ if !text
                            .as_str()
                            .trim_matches(
                                // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "The trim pattern is an unordered character membership set.")]
                                [' ', '\t', '\r', '\n'],
                            )
                            .is_empty() =>
                        {
                            return Err(error(
                                ValidationErrorCategory::ContentModel,
                                self.stack.open(),
                                "element-only content must not have non-whitespace text",
                            )
                            .into());
                        }
                        Assessment::Complex(_) => {}
                    }
                }
            }
            XmlEvent::EndElement { .. } => {
                end_element(
                    self.schema,
                    &mut self.stack,
                    &mut self.scratch,
                    &mut self.work_remaining,
                )?;
            }
            // `push` rejects entity references and doctypes before assessment.
            _ => {}
        }
        Ok(())
    }

    pub(in crate::xsd) fn finish(
        mut self,
    ) -> Result<crate::xsd::ValidationReport, crate::xsd::AssessmentError> {
        if let Some(structure) = &mut self.structure {
            structure
                .finish()
                .map_err(crate::xsd::AssessmentError::Parse)?;
        }
        crate::xsd::ValidationReport::from_assessment(match self.invalid.take() {
            Some(errors) => Err(errors),
            None => Ok(()),
        })
    }
}

impl Drop for EventValidator<'_> {
    fn drop(&mut self) {
        if let Some(workspace) = &mut self.workspace {
            // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="The workspace retains the same primitive scratch allocations either way; the next regex simulation clears and rebuilds all state before reading it.")]
            self.scratch.reset();
            mem::swap(&mut self.scratch, &mut workspace.scratch);
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::assertions_on_result_states,
        clippy::assert_is_empty,
        reason = "streaming admission and scalar verdict regressions"
    )]
    #![expect(clippy::unwrap_used, reason = "test fixtures and assertions")]
    #![cfg_attr(
        feature = "std",
        expect(clippy::panic, reason = "test fixtures and assertions")
    )]

    use super::*;
    use crate::dom::ReadOnlyDocument as Document;
    use crate::stream::adapters::StringEventReader;
    use crate::xsd::SchemaForStreaming;
    use alloc::vec;
    use core::cell::Cell;
    #[cfg(feature = "std")]
    use std::panic;

    std::thread_local! {
        pub(super) static RUNTIME_ASSESSMENTS: Cell<usize> = const { Cell::new(0) };
        pub(super) static RUNTIME_ATTRIBUTE_RESOLUTIONS: Cell<usize> = const { Cell::new(0) };
        pub(super) static CAPTURE_ATTRIBUTE_PROBES: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn campaign_stream_namespace_types_report_the_first_error_by_expanded_name() {
        let schema = super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="A"><xs:attribute name="a" fixed="x"/></xs:complexType><xs:complexType name="Z"><xs:attribute name="z" fixed="x"/></xs:complexType></xs:schema>"#,
            &|_| None,
        ).unwrap();
        let a = String::from("a");
        let z = String::from("z");
        let error = check_namespace_complex_types(
            &schema,
            vec![
                (&z, &schema.complex_types["Z"]),
                (&a, &schema.complex_types["A"]),
            ],
        )
        .unwrap_err();
        assert!(error.to_string().contains("attribute declaration 'a'"));
    }

    #[test]
    fn campaign_stream_required_attributes_do_not_borrow_presence_from_other_namespaces() {
        let mut schema = super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType><xs:attribute name="a" type="xs:string" use="required"/><xs:attribute name="other" type="xs:string"/></xs:complexType></xs:element></xs:schema>"#,
            &|_| None,
        ).unwrap();
        let decl = schema
            .elements
            .get_mut(&super::super::schema::expanded_key(None, "r"))
            .unwrap();
        let TypeRef::Inline(def) = &mut decl.type_ref else {
            panic!("inline type")
        };
        let TypeDef::Complex(ct) = def.as_mut() else {
            panic!("complex type")
        };
        let ct = Arc::make_mut(ct);
        ct.attributes[1].name = "a".into();
        ct.attributes[1].namespace = Some(Arc::from("urn:other"));
        preflight(&schema, &[]).unwrap();
        let mut reader = StringEventReader::from_str("<r xmlns:p='urn:other' p:a='value'/>");
        let mut validator = EventValidator::new(&schema);
        while let Some(event) = reader.next_raw_event() {
            validator.push(&event.unwrap(), reader.interner()).unwrap();
        }
        let errors = validator.finish().unwrap();
        assert_eq!(errors.findings().len(), 1);
        assert!(
            errors.findings()[0]
                .to_string()
                .contains("missing required attribute 'a'")
        );
    }

    #[test]
    fn campaign_stream_self_selectors_capture_needed_attributes_and_other_frames_skip_the_capture_scan()
     {
        for selected in [false, true] {
            let constraint = if selected {
                r#"<xs:key name="K"><xs:selector xpath="."/><xs:field xpath="@id"/></xs:key>"#
            } else {
                ""
            };
            let schema = checked(&format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType><xs:attribute name="id" type="xs:string"/><xs:attribute name="unused" type="xs:string"/></xs:complexType>{constraint}</xs:element></xs:schema>"#
            ));
            let mut reader = StringEventReader::from_str("<r id='v' unused='ignore'/>");
            let mut validator = EventValidator::document(&schema.schema.inner, &schema.plans);
            CAPTURE_ATTRIBUTE_PROBES.with(|count| count.set(0));
            let mut visited = false;
            while let Some(event) = reader.next_raw_event() {
                let event = event.unwrap();
                validator.push(&event, reader.interner()).unwrap();
                if matches!(event, XmlEvent::StartElement { .. }) {
                    let frame = validator.stack.last_mut().unwrap();
                    assert_eq!(frame.selected_by.len(), usize::from(selected));
                    assert_eq!(frame.selected_attrs.iter().count(), usize::from(selected));
                    assert_eq!(
                        CAPTURE_ATTRIBUTE_PROBES.with(Cell::get),
                        if selected { 2 } else { 0 }
                    );
                    visited = true;
                    break;
                }
            }
            assert!(visited);
        }
    }

    #[test]
    fn campaign_stream_identity_plans_type_attribute_keys_and_capture_only_selected_fields() {
        let schema = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType><xs:sequence><xs:element name="e" maxOccurs="unbounded"><xs:complexType><xs:attribute name="id" type="xs:int"/><xs:attribute name="unused" type="xs:string"/></xs:complexType></xs:element></xs:sequence></xs:complexType><xs:unique name="U"><xs:selector xpath="e"/><xs:field xpath="@id"/></xs:unique></xs:element></xs:schema>"#,
        );
        for prepared in [false, true] {
            RUNTIME_ATTRIBUTE_RESOLUTIONS.with(|count| count.set(0));
            assert_eq!(
                findings(&schema, "<r><e id='01'/><e id='1'/></r>", prepared).len(),
                1
            );
            if prepared {
                assert_eq!(RUNTIME_ATTRIBUTE_RESOLUTIONS.with(Cell::get), 0);
            }
        }
        let mut reader =
            StringEventReader::from_str("<r><e id='1' unused='large-unrelated-value'/></r>");
        let mut validator = EventValidator::document(&schema.schema.inner, &schema.plans);
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            validator.push(&event, reader.interner()).unwrap();
            if validator.stack.depth == 2 && matches!(event, XmlEvent::StartElement { .. }) {
                assert_eq!(
                    validator
                        .stack
                        .last_mut()
                        .unwrap()
                        .selected_attrs
                        .iter()
                        .collect::<Vec<_>>(),
                    vec![(None, "id", "1")]
                );
                return;
            }
        }
        panic!("child start element");
    }

    #[test]
    fn campaign_stream_scalar_and_complex_admission_reject_independent_unsupported_features() {
        let schema = super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="S"><xs:restriction base="xs:string"><xs:assertion test="true()"/></xs:restriction></xs:simpleType><xs:complexType name="C"><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType></xs:schema>"#,
            &|_| None,
        ).unwrap();
        assert!(atomic(&schema.simple_types["S"]).is_err());
        let mut scalar = SimpleType::atomic(BuiltIn::String);
        scalar.facets.explicit_timezone = Some(super::super::model::ExplicitTimezone::Required);
        assert!(atomic(&scalar).is_err());
        let mut complex = (*schema.complex_types["C"]).clone();
        complex.derivation = None;
        assert!(check_complex(&schema, &complex).is_err());
    }

    #[test]
    fn campaign_stream_preflight_checks_namespace_only_types_and_frame_admission_returns_errors() {
        let mut schema = super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="S"><xs:restriction base="xs:date"/></xs:simpleType><xs:complexType name="C" mixed="true"/><xs:element name="r" type="S"/></xs:schema>"#,
            &|_| None,
        ).unwrap();
        let decl = schema.element_by(None, "r").unwrap();
        assert!(assess(&schema, &decl.type_ref).is_err());
        assert!(FrameStack::default().push(&schema, decl, None).is_err());
        let mut reader = StringEventReader::from_str("<r/>");
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            if let XmlEvent::StartElement {
                expanded,
                attributes,
                ..
            } = &event
            {
                let mut work = u64::MAX;
                assert!(
                    begin_element(
                        &schema,
                        None,
                        &mut FrameStack::default(),
                        reader.interner(),
                        *expanded,
                        attributes,
                        &mut MatchScratch::default(),
                        &mut work
                    )
                    .is_err()
                );
            }
        }
        schema.simple_types.clear();
        schema.simple_types_ns.clear();
        schema.elements.clear();
        schema.complex_types.clear();
        assert!(
            preflight(&schema, &[]).is_err(),
            "strict-namespace complex types must be checked too"
        );
    }

    #[test]
    fn campaign_stream_unqualified_attribute_references_keep_the_supplied_type_namespace() {
        let schema = super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:t"><xs:simpleType name="S"><xs:restriction base="xs:string"><xs:length value="3"/></xs:restriction></xs:simpleType></xs:schema>"#,
            &|_| None,
        ).unwrap();
        let resolved = resolve_simple(
            &schema,
            &SimpleRef::Named("S".into()),
            Some("urn:t"),
            |st| st.facets.length,
            |_| None,
        )
        .unwrap();
        assert_eq!(resolved, Some(3));
    }

    #[test]
    fn campaign_stream_prepared_frames_do_not_repeat_runtime_type_assessment() {
        let schema = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType><xs:sequence><xs:element name="e" type="xs:string" maxOccurs="unbounded"/></xs:sequence></xs:complexType></xs:element></xs:schema>"#,
        );
        for prepared in [true, false] {
            RUNTIME_ASSESSMENTS.with(|count| count.set(0));
            assert!(findings(&schema, "<r><e/><e/><e/></r>", prepared).is_empty());
            assert_eq!(
                RUNTIME_ASSESSMENTS.with(Cell::get),
                if prepared { 0 } else { 4 }
            );
        }
    }

    #[test]
    fn campaign_stream_attribute_plans_include_unused_nonempty_types_but_not_empty_types() {
        let schema = super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="Empty"/><xs:complexType name="Unused"><xs:attribute name="a" type="xs:string"/></xs:complexType><xs:element name="r" type="xs:string"/></xs:schema>"#,
            &|_| None,
        ).unwrap();
        preflight(&schema, &[]).unwrap();
        let plans = Plans::new(&schema);
        assert_eq!(plans.attributes.len(), 1);
        assert_eq!(
            plans.attributes[&(ptr::from_ref(schema.complex_types["Unused"].as_ref()) as usize)]
                .len(),
            1
        );
    }

    #[test]
    fn campaign_stream_operational_errors_are_not_downgraded_and_invalid_frames_release_storage() {
        let schema = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r" type="xs:string"/></xs:schema>"#,
        );
        let inner = &schema.schema.inner;
        let mut validator = EventValidator::new(inner);
        let resource = ValidationErrors::from_instance(
            ValidationErrorCategory::ResourceLimit,
            "/r".into(),
            "work".into(),
        );
        assert!(validator.assessment_failed(resource.into()).is_err());
        validator
            .stack
            .push(inner, inner.element_by(None, "r").unwrap(), None)
            .unwrap();
        validator.stack.last_mut().unwrap().text = "allocated".repeat(256);
        let invalid = ValidationErrors::from_instance(
            ValidationErrorCategory::Type,
            "/r".into(),
            "bad value".into(),
        );
        assert!(validator.assessment_failed(invalid.into()).is_ok());
        assert_eq!(validator.stack.depth, 0);
        assert_eq!(validator.stack.slots.len(), 0);
        assert!(validator.invalid.is_some());
    }

    #[test]
    fn campaign_stream_attribute_pattern_exhaustion_remains_an_operational_error() {
        let schema = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="S"><xs:restriction base="xs:string"><xs:pattern value="a+"/></xs:restriction></xs:simpleType><xs:element name="r"><xs:complexType><xs:attribute name="a" type="S"/></xs:complexType></xs:element></xs:schema>"#,
        );
        let mut reader = StringEventReader::from_str("<r a='aaaa'/>");
        let mut validator = EventValidator::document(&schema.schema.inner, &schema.plans);
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            if matches!(event, XmlEvent::StartElement { .. }) {
                validator.work_remaining = 6;
                let error = validator.push(&event, reader.interner()).unwrap_err();
                let crate::xsd::AssessmentError::Processing(errors) = error else {
                    panic!("processing failure")
                };
                assert_eq!(
                    errors.operational_category(),
                    Some(crate::ErrorCategory::ResourceLimit)
                );
                return;
            }
            validator.push(&event, reader.interner()).unwrap();
        }
        panic!("start element");
    }

    #[test]
    fn campaign_stream_reuses_frame_occurrences_and_retains_only_bounded_text_buffers() {
        let schema = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType><xs:sequence><xs:element name="group" maxOccurs="unbounded"><xs:complexType><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType></xs:element></xs:sequence></xs:complexType></xs:element><xs:element name="text" type="xs:string"/></xs:schema>"#,
        );
        for prepared in [false, true] {
            assert!(
                findings(
                    &schema,
                    "<r><group><a/></group><group><a/></group></r>",
                    prepared
                )
                .is_empty()
            );
            assert!(!findings(&schema, "<r><group><a/></group><group/></r>", prepared).is_empty());
        }
        let inner = &schema.schema.inner;
        let decl = inner.element_by(None, "text").unwrap();
        for capacity in [
            RETAINED_TEXT_CAPACITY - 1,
            RETAINED_TEXT_CAPACITY,
            RETAINED_TEXT_CAPACITY + 1,
        ] {
            let mut frame = Frame::new(decl, assess(inner, &decl.type_ref).unwrap(), None, None);
            frame.text = "x".repeat(capacity);
            assert_eq!(frame.text.capacity(), capacity);
            frame.release();
            assert!(frame.text.is_empty());
            assert_eq!(
                frame.text.capacity(),
                if capacity <= RETAINED_TEXT_CAPACITY {
                    capacity
                } else {
                    0
                }
            );
        }
    }

    #[test]
    fn campaign_stream_identity_refill_allocates_exactly_once_and_keeps_warm_storage() {
        for count in [1_usize, 3, 7] {
            let mut buffer = Vec::new();
            refill(&mut buffer, 0..count);
            assert_eq!(buffer, (0..count).collect::<Vec<_>>());
            assert_eq!(buffer.capacity(), count);
            buffer.reserve(16);
            let capacity = buffer.capacity();
            let pointer = buffer.as_ptr();
            buffer.clear();
            refill(&mut buffer, [9, 10].into_iter());
            assert_eq!(buffer, [9, 10]);
            assert_eq!(buffer.capacity(), capacity);
            assert_eq!(buffer.as_ptr(), pointer);
        }
    }

    #[test]
    fn campaign_stream_preflight_checks_optional_complex_and_attribute_features_separately() {
        let schema = super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="E"><xs:attribute name="a" type="xs:string"/></xs:complexType><xs:complexType name="A"><xs:assert test="true()"/></xs:complexType><xs:complexType name="O"><xs:openContent><xs:any/></xs:openContent></xs:complexType><xs:complexType name="W"><xs:anyAttribute/></xs:complexType></xs:schema>"#,
            &|_| None,
        ).unwrap();
        assert!(check_complex(&schema, &schema.complex_types["E"]).is_ok());
        for name in ["A", "O", "W"] {
            let error = check_complex(&schema, &schema.complex_types[name]).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("mixed, derived, abstract, asserted, open or wildcard")
            );
        }
        for flag in 0..4 {
            let mut value = (*schema.complex_types["E"]).clone();
            match flag {
                0 => value.attributes[0].prohibited = true,
                1 => value.attributes[0].fixed = Some("x".into()),
                2 => value.attributes[0].default = Some("x".into()),
                _ => value.attributes[0].inheritable = true,
            }
            assert!(
                check_complex(&schema, &value)
                    .unwrap_err()
                    .to_string()
                    .contains("attribute declaration 'a'")
            );
        }
    }

    #[test]
    fn campaign_stream_preflight_explains_each_unsupported_model_shape() {
        let schema = super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="G"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType></xs:schema>"#,
            &|_| None,
        ).unwrap();
        for variant in 0..3 {
            let mut value = (*schema.complex_types["G"]).clone();
            let Content::Elements(group) = &mut value.content else {
                panic!("element group")
            };
            let reason = match variant {
                0 => {
                    group.compositor = Compositor::Choice;
                    "choice, all, or nested model groups"
                }
                1 => {
                    let nested = group.clone();
                    group.particles[0].term = Term::Group(nested);
                    "wildcards or nested model groups"
                }
                _ => {
                    group.particles.push(group.particles[0].clone());
                    "repeated element names in one sequence"
                }
            };
            assert!(
                check_complex(&schema, &value)
                    .unwrap_err()
                    .to_string()
                    .contains(reason)
            );
        }
    }

    #[test]
    fn campaign_stream_character_content_keeps_carriage_returns_and_specific_diagnostics() {
        let element_only = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType><xs:sequence><xs:element name="a" type="xs:string" minOccurs="0"/></xs:sequence></xs:complexType></xs:element></xs:schema>"#,
        );
        let mut reader = StringEventReader::from_str("<r>&#13;</r>");
        let mut saw_carriage_return = false;
        while let Some(event) = reader.next_raw_event() {
            if let XmlEvent::Text(text) = event.unwrap() {
                saw_carriage_return |= text.as_str().contains('\r');
            }
        }
        assert!(saw_carriage_return);
        for prepared in [false, true] {
            assert!(findings(&element_only, "<r>&#13;</r>", prepared).is_empty());
            let errors = findings(&element_only, "<r>x</r>", prepared);
            assert_eq!(errors.len(), 1);
            assert!(
                errors[0]
                    .message()
                    .contains("element-only content must not have non-whitespace")
            );
        }
        let empty = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType/></xs:element></xs:schema>"#,
        );
        let errors = findings(&empty, "<r> </r>", true);
        assert_eq!(errors.len(), 1);
        assert!(
            errors[0]
                .message()
                .contains("element declared empty but has character content")
        );
    }

    #[test]
    fn campaign_stream_identity_diagnostics_use_boolean_values_and_skip_undeclared_fields() {
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType><xs:sequence><xs:element name="row" maxOccurs="unbounded"><xs:complexType><xs:attribute name="b" type="xs:boolean"/></xs:complexType></xs:element></xs:sequence></xs:complexType><xs:unique name="u"><xs:selector xpath="row"/><xs:field xpath="@b"/></xs:unique></xs:element></xs:schema>"#;
        let schema = checked(source);
        for prepared in [false, true] {
            for (first, second, duplicate) in [
                ("1", "false", None),
                ("1", "true", Some("true")),
                ("0", "false", Some("false")),
            ] {
                let xml = format!("<r><row b='{first}'/><row b='{second}'/></r>");
                let errors = findings(&schema, &xml, prepared);
                if let Some(value) = duplicate {
                    assert_eq!(errors.len(), 1);
                    assert_eq!(
                        errors[0].category(),
                        ValidationErrorCategory::IdentityConstraint
                    );
                    assert!(errors[0].message().contains(&format!("[{value:?}]")));
                } else {
                    assert!(errors.is_empty());
                }
            }
            let missing = checked(&source.replace("xpath=\"@b\"", "xpath=\"@missing\""));
            let errors = findings(&missing, "<r><row missing='x'/></r>", prepared);
            assert_eq!(errors.len(), 1);
            assert_eq!(errors[0].category(), ValidationErrorCategory::Attribute);
        }
    }

    #[test]
    fn latest_stream_preflight_rejects_each_declaration_and_complex_flag_independently() {
        let schema = super::super::parse::compile(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="E"/><xs:complexType name="D"><xs:complexContent><xs:extension base="E"/></xs:complexContent></xs:complexType><xs:element name="r" type="xs:string"/><xs:element name="alt" type="xs:anyType"><xs:alternative type="xs:string"/></xs:element></xs:schema>"#, &|_| None).unwrap();
        let baseline = schema.element_by(None, "r").unwrap();
        assert!(check_decl(&schema, baseline).is_ok());
        for flag in 0..9 {
            let mut decl = baseline.clone();
            match flag {
                0 => decl.implicit_any_type = true,
                1 => decl.is_abstract = true,
                2 => decl.nillable = true,
                3 => decl.fixed = Some("x".into()),
                4 => decl.default = Some("x".into()),
                5 => decl.substitution_group = vec![(None, "head".into())],
                6 => decl.reference = true,
                7 => decl.recursive = true,
                _ => {
                    decl.alternatives =
                        schema.element_by(None, "alt").unwrap().alternatives.clone();
                }
            }
            assert!(
                check_decl(&schema, &decl)
                    .unwrap_err()
                    .to_string()
                    .contains("element declaration 'r'"),
                "{flag}"
            );
        }
        for flag in 0..3 {
            let mut complex = (*schema.complex_types["E"]).clone();
            match flag {
                0 => complex.mixed = true,
                1 => complex.is_abstract = true,
                _ => complex.derivation = schema.complex_types["D"].derivation.clone(),
            }
            assert!(check_complex(&schema, &complex).is_err());
        }
    }

    #[test]
    fn latest_stream_attribute_and_child_skips_keep_later_errors_and_expanded_names() {
        let schema = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r" type="xs:string"/></xs:schema>"#,
        );
        for xml in [
            r#"<r xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:schemaLocation="urn:a a.xsd" bad="x"/>"#,
            r#"<r xmlns:u="urn:other" u:type="anything"/>"#,
            r#"<r nil="ordinary"/>"#,
        ] {
            assert_eq!(findings(&schema, xml, true).len(), 1, "{xml}");
        }
        let schema = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType><xs:attribute name="count" type="xs:int" use="required"/></xs:complexType></xs:element></xs:schema>"#,
        );
        for prepared in [false, true] {
            let errors = findings(
                &schema,
                r#"<r xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:schemaLocation="urn:a a.xsd" count="not-an-integer"/>"#,
                prepared,
            );
            assert_eq!(errors.len(), 1);
            assert!(errors[0].message().contains("attribute 'count'"));
        }
        let schema = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType><xs:sequence><xs:element name="e" type="xs:string"/></xs:sequence></xs:complexType></xs:element></xs:schema>"#,
        );
        assert!(!findings(&schema, r#"<r><e xmlns="urn:other"/></r>"#, true).is_empty());
        assert!(findings(&schema, "<r><e/></r>", true).is_empty());
    }

    #[test]
    fn latest_stream_scalar_enum_digits_and_work_failures_have_exact_oracles() {
        let schema = super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
            &|_| None,
        )
        .unwrap();
        let mut boolean = SimpleType::atomic(BuiltIn::Boolean);
        boolean.facets.enumeration = vec!["1".into()];
        let boolean = Arc::new(boolean);
        let mut work = u64::MAX;
        assert!(
            value(
                &schema,
                &SimpleValue::Stored(&boolean),
                "true",
                &mut MatchScratch::default(),
                &mut work
            )
            .is_ok()
        );
        let mut decimal = SimpleType::atomic(BuiltIn::Decimal);
        decimal.facets.total_digits = Some(1);
        let decimal = Arc::new(decimal);
        assert!(
            value(
                &schema,
                &SimpleValue::Stored(&decimal),
                "12",
                &mut MatchScratch::default(),
                &mut work
            )
            .is_err()
        );
        let mut string = SimpleType::atomic(BuiltIn::String);
        string.facets.patterns = vec![vec![super::super::regex::Regex::compile("a")]];
        let string = Arc::new(string);
        let mut work = 0;
        assert_eq!(
            value(
                &schema,
                &SimpleValue::Stored(&string),
                "a",
                &mut MatchScratch::default(),
                &mut work
            )
            .unwrap_err(),
            (
                ValidationErrorCategory::ResourceLimit,
                VALIDATION_WORK_LIMIT.to_string()
            )
        );
        let schema = super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="S"><xs:restriction base="xs:byte"><xs:enumeration value="01"/></xs:restriction></xs:simpleType><xs:element name="r" type="S"/></xs:schema>"#,
            &|_| None,
        ).unwrap();
        let mut work = u64::MAX;
        assert!(
            value(
                &schema,
                &SimpleValue::Stored(schema.simple_types.get("S").unwrap()),
                "1",
                &mut MatchScratch::default(),
                &mut work
            )
            .is_ok()
        );
    }

    #[test]
    fn latest_stream_work_exhaustion_clears_the_allowance_and_preserves_xsi_reason() {
        let schema = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r" type="xs:string"/></xs:schema>"#,
        );
        let mut reader = StringEventReader::from_str("<r>xx</r>");
        let mut validator = EventValidator::document(&schema.schema.inner, &schema.plans);
        let mut exhausted = false;
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            if matches!(event, XmlEvent::Text(_)) {
                validator.work_remaining = 1;
                assert!(validator.push(&event, reader.interner()).is_err());
                assert_eq!(validator.work_remaining, 0);
                exhausted = true;
                break;
            }
            validator.push(&event, reader.interner()).unwrap();
        }
        assert!(exhausted);
        for local in ["type", "nil"] {
            let xml = format!(
                r#"<r xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:{local}="x"/>"#
            );
            let mut reader = StringEventReader::from_str(&xml);
            let mut validator = EventValidator::document(&schema.schema.inner, &schema.plans);
            let mut rejected = false;
            while let Some(event) = reader.next_raw_event() {
                if let Err(error) = validator.push(&event.unwrap(), reader.interner()) {
                    assert!(
                        error
                            .to_string()
                            .contains("instance xsi:type or xsi:nil controls")
                    );
                    rejected = true;
                    break;
                }
            }
            assert!(rejected);
        }
    }

    #[cfg(feature = "std")]
    mod workspace_fixtures {
        use std::{
            format,
            string::{String, ToString},
            vec::Vec,
        };
        include!("../../../benches/core/support/streaming_workspaces.rs");
    }

    #[cfg(feature = "std")]
    #[test]
    fn workspace_reuse_matches_fresh_event_and_byte_sessions_after_all_exits() {
        let mut workspace = crate::xsd::ValidationWorkspace::default();
        for mode in ["event", "byte"] {
            for kind in workspace_fixtures::KINDS {
                for width in [1, 8, 64] {
                    let fixture =
                        workspace_fixtures::Fixture::new(&format!("p23-{mode}-{kind}"), width, 3);
                    fixture.run(&mut workspace);
                    fixture.run(&mut workspace);
                    workspace.clear();
                    fixture.run(&mut workspace);
                }
            }
        }
    }

    #[cfg(feature = "std")]
    #[test]
    fn streaming_workspace_returns_capacity_on_operational_errors_and_unwind() {
        // The pattern uses a bounded range because fixed-length patterns take a fast path that needs
        // no scratch capacity.
        let schema = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r"><xs:complexType><xs:sequence>
      <xs:element name="row" minOccurs="0" maxOccurs="unbounded"><xs:complexType>
      <xs:attribute name="code"><xs:simpleType><xs:restriction base="xs:string">
      <xs:pattern value="[A-Z]{1,64}"/></xs:restriction></xs:simpleType></xs:attribute>
      </xs:complexType></xs:element></xs:sequence></xs:complexType>
      <xs:key name="k"><xs:selector xpath="row"/><xs:field xpath="@code"/></xs:key>
      </xs:element></xs:schema>"#,
        );
        let mut workspace = crate::xsd::ValidationWorkspace::default();
        let prefix = format!("<r><row code='{}'/>", "A".repeat(64));
        for _ in 0..2 {
            let mut bytes = schema.byte_validator_with_workspace(&mut workspace);
            bytes.push(&prefix).unwrap();
            let error = bytes.push(b"</wrong>").unwrap_err().to_string();
            assert_eq!(bytes.push(b"<ignored/>").unwrap_err().to_string(), error);
            assert_eq!(bytes.finish().unwrap_err().to_string(), error);
            let capacity = workspace.scratch.retained_capacity();
            assert!(capacity > 0);
            let canceled = panic::catch_unwind(panic::AssertUnwindSafe(|| {
                let mut session = schema.byte_validator_with_workspace(&mut workspace);
                session.push(&prefix).unwrap();
                panic!("test session unwind");
            }));
            assert!(canceled.is_err());
            assert_eq!(workspace.scratch.retained_capacity(), capacity);
            let xml = format!("{prefix}</r>");
            let mut bytes = schema.byte_validator_with_workspace(&mut workspace);
            for chunk in xml.as_bytes().chunks(1) {
                bytes.push(chunk).unwrap();
            }
            assert!(bytes.finish().unwrap().is_valid());
            let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            assert!(
                schema
                    .schema
                    .validate_with_workspace(&document, &mut workspace)
                    .unwrap()
                    .is_valid()
            );
            let options = crate::stream::ReaderOptions::default().with_max_document_size(4);
            let mut limited = schema
                .byte_validator_with_options_and_workspace(&options, &mut workspace)
                .unwrap();
            assert!(limited.push(xml.as_bytes()).is_err());
            drop(limited);
            assert_eq!(workspace.scratch.retained_capacity(), capacity);
        }
        let mut other = crate::xsd::ValidationWorkspace::default();
        let first = schema.validate_events_with_workspace(&mut workspace);
        let second = schema.validate_events_with_workspace(&mut other);
        drop((first, second));
        workspace.clear();
        assert_eq!(workspace.scratch.retained_capacity(), 0);
        assert_eq!(format!("{workspace:?}"), "ValidationWorkspace { .. }");
    }

    fn checked(source: &str) -> SchemaForStreaming {
        SchemaForStreaming::compile(Document::parse(StringEventReader::from_str(source)).unwrap())
            .unwrap()
            .into_result()
            .unwrap()
    }

    #[test]
    fn mutation_indexed_stream_attributes_do_not_assume_the_first_slot_is_present() {
        use core::fmt::Write as _;
        let mut source = String::from(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType>"#,
        );
        for index in 0..32 {
            let required = if index == 0 || index == 31 {
                "required"
            } else {
                "optional"
            };
            write!(
                source,
                r#"<xs:attribute name="a{index}" use="{required}"/>"#
            )
            .unwrap();
        }
        source.push_str("</xs:complexType></xs:element></xs:schema>");
        let schema = checked(&source);
        for prepared in [false, true] {
            for (xml, expected) in [
                ("<r/>", Some("missing required attribute 'a0'")),
                ("<r a0='x'/>", Some("missing required attribute 'a31'")),
                ("<r a0='x' a31='y'/>", None),
            ] {
                let errors = findings(&schema, xml, prepared);
                let messages: Vec<_> = errors
                    .iter()
                    .map(crate::xsd::ValidationError::message)
                    .collect();
                assert_eq!(
                    messages,
                    expected.into_iter().collect::<Vec<_>>(),
                    "{prepared}: {xml}"
                );
            }
        }
    }

    #[test]
    fn raw_event_protocol_failures_remain_sticky_without_losing_the_first_error() {
        let schema = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="r" type="xs:string"/>
        </xs:schema>"#,
        );
        let mut validator = schema.validate_events();
        assert!(format!("{validator:?}").contains("failure: None"));
        let names = crate::Interner::new();
        let error = validator
            .push_raw(&crate::XmlEvent::EndDocument, &names)
            .unwrap_err();
        assert!(format!("{validator:?}").contains("failure: Some"));
        assert_eq!(
            validator
                .push_raw(
                    &crate::XmlEvent::StartDocument { declaration: None },
                    &names
                )
                .unwrap_err()
                .to_string(),
            error.to_string()
        );
        assert_eq!(
            validator.finish().unwrap_err().to_string(),
            error.to_string()
        );
    }

    fn findings(
        schema: &SchemaForStreaming,
        xml: &str,
        prepared: bool,
    ) -> Vec<crate::xsd::ValidationError> {
        let mut validator = if prepared {
            EventValidator::document(&schema.schema.inner, &schema.plans)
        } else {
            EventValidator::new(&schema.schema.inner)
        };
        let mut reader = StringEventReader::from_str(xml);
        while let Some(event) = reader.next_raw_event() {
            validator.push(&event.unwrap(), reader.interner()).unwrap();
        }
        validator.finish().unwrap().findings().to_vec()
    }

    #[test]
    fn prepared_attributes_preserve_types_errors_interner_independence_and_cancellation() {
        let schema = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:simpleType name="N"><xs:restriction base="xs:decimal">
          <xs:minInclusive value="1"/><xs:maxInclusive value="10"/>
          <xs:enumeration value="2.00"/><xs:enumeration value="3"/>
        </xs:restriction></xs:simpleType>
        <xs:element name="r"><xs:complexType>
          <xs:attribute name="n" type="N" use="required"/>
          <xs:attribute name="flag" type="xs:boolean"/>
          <xs:attribute name="word"><xs:simpleType><xs:restriction base="xs:token">
            <xs:pattern value="[A-Z]+"/><xs:minLength value="2"/>
          </xs:restriction></xs:simpleType></xs:attribute>
        </xs:complexType></xs:element></xs:schema>"#,
        );
        assert_eq!(schema.plans.attributes.len(), 1);
        for (xml, valid) in [
            ("<r n='+02.0' flag='1' word=' AB '/>", true),
            ("<r word='ABC' flag='false' n='3'/>", true),
            ("<r n='2' flag='bad' word='bad'/>", false),
            ("<r n='4'/>", false),
            ("<r n='bad'/>", false),
            ("<r flag='true'/>", false),
            ("<r n='2' extra='x'/>", false),
            ("<r n='2' word='bad'/>", false),
        ] {
            let actual = findings(&schema, xml, true);
            assert_eq!(actual.is_empty(), valid, "{xml}: {actual:?}");
            assert_eq!(actual, findings(&schema, xml, false));
            #[cfg(feature = "std")]
            {
                let mut bytes = schema.byte_validator();
                for chunk in xml.as_bytes().chunks(3) {
                    bytes.push(chunk).unwrap();
                }
                assert_eq!(bytes.finish().unwrap().findings(), actual);
                let mut abandoned = schema.byte_validator();
                abandoned.push("<r n='2'>").unwrap();
                drop(abandoned);
            }
        }
    }

    #[test]
    fn prepared_identity_attributes_preserve_slots_namespaces_missing_fields_and_local_state() {
        let schema = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:p="urn:items" targetNamespace="urn:items" elementFormDefault="qualified">
        <xs:element name="r"><xs:complexType><xs:sequence>
          <xs:element name="link" minOccurs="0" maxOccurs="unbounded"><xs:complexType>
            <xs:attribute name="code" form="qualified" type="xs:int"/>
          </xs:complexType></xs:element>
          <xs:element name="row" minOccurs="0" maxOccurs="unbounded"><xs:complexType>
            <xs:attribute name="label" type="xs:token"/>
            <xs:attribute name="code" form="qualified" type="xs:decimal"/>
          </xs:complexType></xs:element>
        </xs:sequence></xs:complexType>
        <xs:key name="k"><xs:selector xpath="p:row"/><xs:field xpath="@p:code"/></xs:key>
        <xs:unique name="u"><xs:selector xpath="p:row"/><xs:field xpath="@label"/></xs:unique>
        <xs:unique name="missing"><xs:selector xpath="p:row"/><xs:field xpath="@absent"/></xs:unique>
        <xs:keyref name="ref" refer="p:k"><xs:selector xpath="p:link"/><xs:field xpath="@p:code"/></xs:keyref>
        </xs:element></xs:schema>"#,
        );
        for (body, valid) in [
            (
                "<q:link q:code='1'/><q:row label=' A ' q:code='1.0'/>",
                true,
            ),
            (
                "<q:row q:code='1' label='A'/><q:row label='B' q:code='01'/>",
                false,
            ),
            (
                "<q:row q:code='1' label=' A '/><q:row q:code='2' label='A'/>",
                false,
            ),
            ("<q:row label='A'/>", false),
            ("<q:link q:code='2'/><q:row q:code='1'/>", false),
            ("<q:row q:code='1'/><q:row q:code='2'/>", true),
        ] {
            let xml = format!("<q:r xmlns:q='urn:items'>{body}</q:r>");
            let actual = findings(&schema, &xml, true);
            assert_eq!(actual.is_empty(), valid, "{xml}: {actual:?}");
            assert_eq!(actual, findings(&schema, &xml, false));
            #[cfg(feature = "std")]
            {
                let mut bytes = schema.byte_validator();
                for chunk in xml.as_bytes().chunks(7) {
                    bytes.push(chunk).unwrap();
                }
                assert_eq!(bytes.finish().unwrap().findings(), actual);
                let mut abandoned = schema.byte_validator();
                abandoned
                    .push("<q:r xmlns:q='urn:items'><q:row q:code='1'/>")
                    .unwrap();
                drop(abandoned);
            }
        }
    }

    #[test]
    fn cor122_unbounded_sequence_count_saturates_at_u32_max() {
        let schema = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="r"><xs:complexType><xs:sequence>
                <xs:element name="item" type="xs:string" minOccurs="1" maxOccurs="unbounded"/>
              </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        );
        let mut reader = StringEventReader::from_str("<r><item/><item/></r>");
        let mut validator = EventValidator::document(&schema.schema.inner, &schema.plans);
        let mut primed = false;
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            validator.push(&event, reader.interner()).unwrap();
            if !primed
                && validator.stack.depth == 1
                && validator.stack.last_mut().unwrap().count == 1
            {
                validator.stack.last_mut().unwrap().count = u32::MAX;
                primed = true;
            }
        }
        assert!(primed);
        assert!(
            validator.finish().unwrap().is_valid(),
            "saturating at u32::MAX must not wrap to 0 and fail minOccurs=1"
        );
    }

    #[test]
    fn unprepared_value_enumeration_and_range_work_limits_are_enforced() {
        let schema = super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
            &|_| None,
        )
        .unwrap();
        let mut scratch = MatchScratch::default();

        // Lookup work exhaustion before checking enumeration members.
        let mut string_enum = SimpleType::atomic(BuiltIn::String);
        string_enum.facets.enumeration = vec!["one".into(), "two".into()];
        let string_enum = Arc::new(string_enum);
        let mut work = 0;
        assert_eq!(
            value(
                &schema,
                &SimpleValue::Stored(&string_enum),
                "two",
                &mut scratch,
                &mut work,
            ),
            Err((
                ValidationErrorCategory::ResourceLimit,
                VALIDATION_WORK_LIMIT.to_string(),
            ))
        );
        assert_eq!(work, 0);

        // Per-member work exhaustion inside the unprepared enumeration scan.
        let mut work = 1;
        assert_eq!(
            value(
                &schema,
                &SimpleValue::Stored(&string_enum),
                "two",
                &mut scratch,
                &mut work,
            ),
            Err((
                ValidationErrorCategory::ResourceLimit,
                VALIDATION_WORK_LIMIT.to_string(),
            ))
        );

        // Unprepared string enumeration skips non-matching members and accepts matching ones.
        let mut work = u64::MAX;
        assert!(
            value(
                &schema,
                &SimpleValue::Stored(&string_enum),
                "two",
                &mut scratch,
                &mut work,
            )
            .is_ok()
        );
        assert!(
            value(
                &schema,
                &SimpleValue::Stored(&string_enum),
                "three",
                &mut scratch,
                &mut work,
            )
            .is_err()
        );

        // Unprepared numeric enumeration compares by ordered value space.
        let mut decimal_enum = SimpleType::atomic(BuiltIn::Decimal);
        decimal_enum.facets.enumeration = vec!["1.0".into(), "2.00".into()];
        let decimal_enum = Arc::new(decimal_enum);
        assert!(
            value(
                &schema,
                &SimpleValue::Stored(&decimal_enum),
                "+02.0",
                &mut scratch,
                &mut work,
            )
            .is_ok()
        );
        assert!(
            value(
                &schema,
                &SimpleValue::Stored(&decimal_enum),
                "3.0",
                &mut scratch,
                &mut work,
            )
            .is_err()
        );

        // Range bound check reports resource exhaustion when work is zero.
        let mut bounded = SimpleType::atomic(BuiltIn::Decimal);
        bounded.facets.min_inclusive = Some("0".into());
        let bounded = Arc::new(bounded);
        let mut work = 0;
        assert_eq!(
            value(
                &schema,
                &SimpleValue::Stored(&bounded),
                "1",
                &mut scratch,
                &mut work,
            ),
            Err((
                ValidationErrorCategory::ResourceLimit,
                VALIDATION_WORK_LIMIT.to_string(),
            ))
        );
    }

    #[test]
    fn unplanned_finish_and_unsummarized_wide_attribute_work_limits_are_enforced() {
        use crate::xsd::AssessmentError;
        // Unplanned `Frame::finish` rejects character content on all-maxOccurs=0 sequences
        // and charges work in both the character-content scan and the particle-minimum scan.
        let zero_schema = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="r"><xs:complexType><xs:sequence>
                <xs:element name="a" type="xs:string" minOccurs="0" maxOccurs="0"/>
              </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        );
        let mixed_zero_schema = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="r"><xs:complexType><xs:sequence>
                <xs:element name="a" type="xs:string" minOccurs="0" maxOccurs="0"/>
                <xs:element name="b" type="xs:string" minOccurs="0" maxOccurs="1"/>
              </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        );

        let run_unplanned = |schema: &Schema, xml: &str, zero_work_before_end: bool| {
            let mut reader = StringEventReader::from_str(xml);
            let mut validator = EventValidator::new(schema);
            while let Some(event) = reader.next_raw_event() {
                let event = event.unwrap();
                if zero_work_before_end && matches!(event, XmlEvent::EndElement { .. }) {
                    validator.work_remaining = 1;
                }
                validator.push(&event, reader.interner())?;
            }
            validator.finish()
        };

        let report = run_unplanned(&zero_schema.schema.inner, "<r> </r>", false).unwrap();
        assert!(!report.is_valid());
        assert!(
            report.findings()[0]
                .message()
                .contains("element declared empty but has character content")
        );

        let err = run_unplanned(&zero_schema.schema.inner, "<r> </r>", true).unwrap_err();
        assert!(matches!(err, AssessmentError::Processing(_)));

        let report = run_unplanned(&mixed_zero_schema.schema.inner, "<r> </r>", false).unwrap();
        assert!(report.is_valid());

        let err = run_unplanned(&zero_schema.schema.inner, "<r/>", true).unwrap_err();
        assert!(matches!(err, AssessmentError::Processing(_)));

        // Unsummarized wide attribute type (>= 8 attributes without prepared AttributeSummary)
        // charges per declaration and stops with ResourceLimit when work runs out.
        let wide_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="r"><xs:complexType>
            <xs:attribute name="a0" type="xs:string"/>
            <xs:attribute name="a1" type="xs:string"/>
            <xs:attribute name="a2" type="xs:string"/>
            <xs:attribute name="a3" type="xs:string"/>
            <xs:attribute name="a4" type="xs:string"/>
            <xs:attribute name="a5" type="xs:string"/>
            <xs:attribute name="a6" type="xs:string"/>
            <xs:attribute name="a7" type="xs:string" use="required"/>
          </xs:complexType></xs:element>
        </xs:schema>"#;
        let mut unsummarized = super::super::parse::compile(wide_xsd, &|_| None).unwrap();
        unsummarized.preparation.attribute_summaries.clear();
        assert!(
            run_unplanned(&unsummarized, "<r a7='ok'/>", false)
                .unwrap()
                .is_valid()
        );
        let mut reader = StringEventReader::from_str("<r a7='ok'/>");
        let mut validator = EventValidator::new(&unsummarized);
        validator.work_remaining = 8;
        let mut hit_limit = false;
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            if let Err(AssessmentError::Processing(errors)) =
                validator.push(&event, reader.interner())
            {
                assert_eq!(
                    errors.as_slice()[0].category(),
                    ValidationErrorCategory::ResourceLimit
                );
                hit_limit = true;
                break;
            }
        }
        assert!(hit_limit, "expected unsummarized wide attribute work limit");
    }

    #[test]
    fn campaign_stream_plans_preflight_order_seen_complex_and_global_complex_types() {
        // L133: Plans::element returns None for an unplanned ElementDecl.
        let schema = super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r" type="xs:string"/></xs:schema>"#,
            &|_| None,
        )
        .unwrap();
        let plans = Plans::new(&schema);
        let extra = ElementDecl {
            name: "unplanned".into(),
            namespace: None,
            type_ref: TypeRef::named_local("xs:string"),
            implicit_any_type: false,
            nillable: false,
            is_abstract: false,
            fixed: None,
            default: None,
            substitution_group: Vec::new(),
            block: super::super::model::DerivationSet::default(),
            constraints: Vec::new(),
            alternatives: Vec::new(),
            reference: false,
            recursive: false,
        };
        assert!(plans.element(&extra).is_none());

        // L420-421: PreflightState::drain skips already-seen complex types without stopping early.
        let mixed_schema = super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:complexType name="Ok"><xs:sequence/></xs:complexType>
              <xs:complexType name="Bad" mixed="true"><xs:sequence/></xs:complexType>
            </xs:schema>"#,
            &|_| None,
        )
        .unwrap();
        let ok_ct = &*mixed_schema.complex_types["Ok"];
        let bad_ct = &*mixed_schema.complex_types["Bad"];
        let mut state = PreflightState::default();
        state.seen_complex.insert(ptr::from_ref(bad_ct) as usize);
        state.stack.push(PreflightWork::Complex(bad_ct));
        assert!(state.drain(&mixed_schema).is_ok());

        let mut state2 = PreflightState::default();
        state2.seen_complex.insert(ptr::from_ref(ok_ct) as usize);
        state2.stack.push(PreflightWork::Complex(bad_ct));
        state2.stack.push(PreflightWork::Complex(ok_ct));
        assert!(state2.drain(&mixed_schema).is_err());

        // L498-L499: Unreferenced global complex type in schema.complex_types is checked even when complex_types_ns is empty.
        assert!(preflight(&mixed_schema, &[]).is_err());
        let mut unscoped_only = mixed_schema;
        unscoped_only.complex_types_ns.clear();
        assert!(preflight(&unscoped_only, &[]).is_err());

        // L468: Sequence children are reversed onto the LIFO stack so the first failing child is reported.
        let order_schema = super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="r"><xs:complexType><xs:sequence>
                <xs:element name="first" type="xs:string" nillable="true"/>
                <xs:element name="second" type="xs:string" nillable="true"/>
              </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            &|_| None,
        )
        .unwrap();
        let err = preflight(&order_schema, &[]).unwrap_err();
        assert!(
            err.to_string().contains("element declaration 'first'"),
            "expected first child error, got: {err}"
        );
    }

    #[test]
    fn campaign_stream_enumeration_lookup_cost_and_unprepared_scan_work() {
        let mut scratch = MatchScratch::default();
        // Prepared enumeration: exercises exact lookup_cost = 1 + len / 64 without fallback loop.
        let prepared_xsd = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="r"><xs:simpleType><xs:restriction base="xs:string">
                <xs:enumeration value="{s63}"/>
                <xs:enumeration value="{s64}"/>
                <xs:enumeration value="{s128}"/>
              </xs:restriction></xs:simpleType></xs:element>
            </xs:schema>"#,
            s63 = "a".repeat(63),
            s64 = "b".repeat(64),
            s128 = "c".repeat(128),
        );
        let prepared = checked(&prepared_xsd);
        let decl = prepared.schema.inner.element_by(None, "r").unwrap();
        let TypeRef::Inline(def) = &decl.type_ref else {
            panic!("inline simple type")
        };
        let TypeDef::Simple(st) = def.as_ref() else {
            panic!("simple type")
        };
        for (len, ch, expected_cost) in [(63, 'a', 1_u64), (64, 'b', 2), (128, 'c', 3)] {
            let text: String = core::iter::repeat_n(ch, len).collect();
            let mut work = 10;
            assert!(
                value(
                    &prepared.schema.inner,
                    &SimpleValue::Stored(st),
                    &text,
                    &mut scratch,
                    &mut work,
                )
                .is_ok()
            );
            assert_eq!(work, 10 - expected_cost, "len={len}");

            let mut exact = expected_cost;
            assert!(
                value(
                    &prepared.schema.inner,
                    &SimpleValue::Stored(st),
                    &text,
                    &mut scratch,
                    &mut exact,
                )
                .is_ok()
            );
            assert_eq!(exact, 0);
        }
        // Exhausting lookup_cost with non-zero work < lookup_cost clears *work to 0.
        let s64 = "b".repeat(64);
        let mut work = 1;
        assert!(
            value(
                &prepared.schema.inner,
                &SimpleValue::Stored(st),
                &s64,
                &mut scratch,
                &mut work,
            )
            .is_err()
        );
        assert_eq!(work, 0);

        // Unprepared enumeration: matching the first of 3 items charges 1 (lookup) + 1 (first item) = 2 and breaks.
        let mut raw = SimpleType::atomic(BuiltIn::String);
        raw.facets.enumeration = vec!["first".into(), "second".into(), "third".into()];
        let raw = Arc::new(raw);
        let mut work = 2;
        assert!(
            value(
                &prepared.schema.inner,
                &SimpleValue::Stored(&raw),
                "first",
                &mut scratch,
                &mut work,
            )
            .is_ok()
        );
        assert_eq!(work, 0);
    }

    #[test]
    fn campaign_stream_frame_reuse_release_child_and_finish_exact_work() {
        let schema = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="r"><xs:complexType><xs:sequence>
                <xs:element name="a" type="xs:string" minOccurs="1" maxOccurs="2"/>
                <xs:element name="b" type="xs:string" minOccurs="0" maxOccurs="2"/>
                <xs:element name="c" type="xs:string" minOccurs="1" maxOccurs="1"/>
              </xs:sequence></xs:complexType></xs:element>
              <xs:element name="opt"><xs:complexType><xs:sequence>
                <xs:element name="p" type="xs:string" minOccurs="1" maxOccurs="2"/>
                <xs:element name="q" type="xs:string" minOccurs="0" maxOccurs="1"/>
              </xs:sequence></xs:complexType></xs:element>
              <xs:element name="empty_seq"><xs:complexType><xs:sequence>
                <xs:element name="z" type="xs:string" minOccurs="0" maxOccurs="0"/>
              </xs:sequence></xs:complexType></xs:element>
              <xs:element name="two_opt"><xs:complexType><xs:sequence>
                <xs:element name="x" type="xs:string" minOccurs="0" maxOccurs="1"/>
                <xs:element name="y" type="xs:string" minOccurs="0" maxOccurs="1"/>
              </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        );
        let s = &schema.schema.inner;
        let r_decl = s.element_by(None, "r").unwrap();
        let r_plan = schema.plans.element(r_decl).unwrap();
        let r_ct = match assess(s, &r_decl.type_ref).unwrap() {
            Assessment::Complex(ct) => ct,
            Assessment::Simple(_) => panic!("complex"),
        };

        // Frame::reuse updates group_plan and resets count; Frame::release clears bubbled_keys.
        let mut frame = Frame::new(r_decl, Assessment::Complex(r_ct), None, None);
        frame.count = 7;
        frame
            .bubbled_keys
            .insert("K".into(), identity::BubbledKeyTable::default());
        frame.release();
        assert!(frame.bubbled_keys.is_empty());
        frame.reuse(r_decl, Assessment::Complex(r_ct), r_plan.group_plan, None);
        assert!(frame.group_plan.is_some());
        assert_eq!(frame.count, 0);

        // Frame::child exact step charge (skipping b from index 0 after matching a, or skipping a when optional):
        // Match a (1), a (2 -> advances index to 1, resets count = 0), then b (1), b (2 -> allowed only if count was reset!).
        let mut work = 100;
        assert!(frame.child(None, "a", &mut work).is_ok());
        assert_eq!(work, 100);
        assert!(frame.child(None, "a", &mut work).is_ok());
        assert_eq!(work, 100);
        assert_eq!(frame.index, 1);
        assert_eq!(frame.count, 0);
        assert!(frame.child(None, "b", &mut work).is_ok());
        assert_eq!(work, 100);
        assert!(frame.child(None, "b", &mut work).is_ok());
        assert_eq!(work, 100);

        // Skipping optional b (index 1) to match c (index 2) takes 1 step > 0 and charges exactly 1 work.
        let mut skip_frame = Frame::new(r_decl, Assessment::Complex(r_ct), r_plan.group_plan, None);
        skip_frame.index = 1;
        let mut work = 10;
        assert!(skip_frame.child(None, "c", &mut work).is_ok());
        assert_eq!(work, 9);
    }

    #[test]
    fn campaign_stream_frame_finish_planned_and_unplanned_exact_work() {
        let schema = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="r"><xs:complexType><xs:sequence>
                <xs:element name="a" type="xs:string" minOccurs="1" maxOccurs="2"/>
                <xs:element name="b" type="xs:string" minOccurs="0" maxOccurs="2"/>
                <xs:element name="c" type="xs:string" minOccurs="1" maxOccurs="1"/>
              </xs:sequence></xs:complexType></xs:element>
              <xs:element name="opt"><xs:complexType><xs:sequence>
                <xs:element name="p" type="xs:string" minOccurs="1" maxOccurs="2"/>
                <xs:element name="q" type="xs:string" minOccurs="0" maxOccurs="1"/>
              </xs:sequence></xs:complexType></xs:element>
              <xs:element name="empty_seq"><xs:complexType><xs:sequence>
                <xs:element name="z" type="xs:string" minOccurs="0" maxOccurs="0"/>
              </xs:sequence></xs:complexType></xs:element>
              <xs:element name="two_opt"><xs:complexType><xs:sequence>
                <xs:element name="x" type="xs:string" minOccurs="0" maxOccurs="1"/>
                <xs:element name="y" type="xs:string" minOccurs="0" maxOccurs="1"/>
              </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        );
        let s = &schema.schema.inner;
        let r_decl = s.element_by(None, "r").unwrap();
        let r_plan = schema.plans.element(r_decl).unwrap();
        let Assessment::Complex(r_ct) = assess(s, &r_decl.type_ref).unwrap() else {
            panic!("complex")
        };

        // Planned Frame::finish:
        // 1. last_required == self.index (opt: p min=1 max=2, q min=0) charges 0 work (kills gt_to_ge at L934).
        let mut scratch = MatchScratch::default();
        let opt_decl = s.element_by(None, "opt").unwrap();
        let opt_plan = schema.plans.element(opt_decl).unwrap();
        let Assessment::Complex(opt_ct) = assess(s, &opt_decl.type_ref).unwrap() else {
            panic!("complex")
        };
        let mut opt_frame = Frame::new(
            opt_decl,
            Assessment::Complex(opt_ct),
            opt_plan.group_plan,
            None,
        );
        opt_frame.count = 1;
        let mut work = 10;
        assert!(opt_frame.finish(s, &mut scratch, &mut work).is_ok());
        assert_eq!(work, 10);

        // 2. last_required > self.index (r: index=0 count=1, skips a, checks b (+1) and c (+1 -> err "particle 3")).
        let mut fin_frame = Frame::new(r_decl, Assessment::Complex(r_ct), r_plan.group_plan, None);
        fin_frame.count = 1;
        let mut work = 10;
        let err = fin_frame.finish(s, &mut scratch, &mut work).unwrap_err();
        assert!(err.1.contains("particle 3"), "got: {}", err.1);
        assert_eq!(work, 8);

        // 3. Same with self.index = 1 on [a?, b(1..2), c?, d(1)] to also distinguish 1 + 1 = 2 from 1 * 1 = 1.
        let s4 = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="r4"><xs:complexType><xs:sequence>
                <xs:element name="a" type="xs:string" minOccurs="0" maxOccurs="1"/>
                <xs:element name="b" type="xs:string" minOccurs="1" maxOccurs="2"/>
                <xs:element name="c" type="xs:string" minOccurs="0" maxOccurs="1"/>
                <xs:element name="d" type="xs:string" minOccurs="1" maxOccurs="1"/>
              </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        );
        let four_decl = s4.schema.inner.element_by(None, "r4").unwrap();
        let four_plan = s4.plans.element(four_decl).unwrap();
        let Assessment::Complex(four_ct) = assess(&s4.schema.inner, &four_decl.type_ref).unwrap()
        else {
            panic!("complex")
        };
        let mut four_frame = Frame::new(
            four_decl,
            Assessment::Complex(four_ct),
            four_plan.group_plan,
            None,
        );
        four_frame.index = 1;
        four_frame.count = 1;
        let mut work = 10;
        let err4 = four_frame
            .finish(&s4.schema.inner, &mut scratch, &mut work)
            .unwrap_err();
        assert!(err4.1.contains("particle 4"), "got: {}", err4.1);
        assert_eq!(work, 8);
    }

    #[test]
    fn campaign_stream_frame_finish_unplanned_exact_work() {
        let schema = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="r"><xs:complexType><xs:sequence>
                <xs:element name="a" type="xs:string" minOccurs="1" maxOccurs="2"/>
                <xs:element name="b" type="xs:string" minOccurs="0" maxOccurs="2"/>
                <xs:element name="c" type="xs:string" minOccurs="1" maxOccurs="1"/>
              </xs:sequence></xs:complexType></xs:element>
              <xs:element name="empty_seq"><xs:complexType><xs:sequence>
                <xs:element name="z" type="xs:string" minOccurs="0" maxOccurs="0"/>
              </xs:sequence></xs:complexType></xs:element>
              <xs:element name="two_opt"><xs:complexType><xs:sequence>
                <xs:element name="x" type="xs:string" minOccurs="0" maxOccurs="1"/>
                <xs:element name="y" type="xs:string" minOccurs="0" maxOccurs="1"/>
              </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        );
        let s = &schema.schema.inner;
        let mut scratch = MatchScratch::default();
        let r_decl = s.element_by(None, "r").unwrap();
        let Assessment::Complex(r_ct) = assess(s, &r_decl.type_ref).unwrap() else {
            panic!("complex")
        };

        // Unplanned Frame::finish (group_plan = None):
        // - character_content = false on empty_seq succeeds (kills L956 cond.always_true).
        let empty_seq_decl = s.element_by(None, "empty_seq").unwrap();
        let Assessment::Complex(empty_seq_ct) = assess(s, &empty_seq_decl.type_ref).unwrap() else {
            panic!("complex")
        };
        let empty_seq_frame = Frame::new(
            empty_seq_decl,
            Assessment::Complex(empty_seq_ct),
            None,
            None,
        );
        let mut work = 10;
        assert!(empty_seq_frame.finish(s, &mut scratch, &mut work).is_ok());
        assert_eq!(work, 9);

        // - character_content = true on two_opt (x, y both max=1): all_zero breaks on x (1) + loop checks x,y (2) = 3 work.
        let two_opt_decl = s.element_by(None, "two_opt").unwrap();
        let Assessment::Complex(two_opt_ct) = assess(s, &two_opt_decl.type_ref).unwrap() else {
            panic!("complex")
        };
        let mut two_opt_frame =
            Frame::new(two_opt_decl, Assessment::Complex(two_opt_ct), None, None);
        two_opt_frame.character_content = true;
        let mut work = 10;
        assert!(two_opt_frame.finish(s, &mut scratch, &mut work).is_ok());
        assert_eq!(work, 7);

        // - unplanned missing second particle (r with index=0, count=1): fails on particle 3 (kills L981 always_true / 1).
        let mut unplanned_frame = Frame::new(r_decl, Assessment::Complex(r_ct), None, None);
        unplanned_frame.count = 1;
        let mut work = 10;
        let u_err = unplanned_frame
            .finish(s, &mut scratch, &mut work)
            .unwrap_err();
        assert!(u_err.1.contains("particle 3"), "got: {}", u_err.1);
    }

    #[test]
    fn campaign_stream_identity_capture_budgets_attributes_bubbling_and_workspace() {
        // Exact identity startup & attribute capture budgets (L1049-L1152).
        let id_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="r"><xs:complexType>
            <xs:attribute name="id" type="xs:string"/>
          </xs:complexType>
          <xs:key name="K"><xs:selector xpath="."/><xs:field xpath="@id"/></xs:key>
          </xs:element>
        </xs:schema>"#;
        let base_schema = super::super::parse::compile(id_xsd, &|_| None).unwrap();
        let target_bytes = mem::size_of::<identity::Target>() * 2;
        // Without attribute: fields=2 -> (128, 2); slots=1 -> (target_bytes, 1).
        let no_attr_bytes = 128 + target_bytes;
        let no_attr_entries = 3;
        // With id="ab": adds attr bytes = (0 + 2 + 2) * 2 + 64 = 72, entries = 1.
        let with_attr_bytes = no_attr_bytes + 72;
        let with_attr_entries = no_attr_entries + 1;

        let run_begin = |xml: &str, bytes: usize, entries: usize, work: u64| {
            let mut s = base_schema.clone();
            s.identity_tuple_bytes = bytes;
            s.identity_tuple_entries = entries;
            let mut reader = StringEventReader::from_str(xml);
            let mut validator = EventValidator::new(&s);
            validator.work_remaining = work;
            while let Some(ev) = reader.next_raw_event() {
                let ev = ev.unwrap();
                if matches!(ev, XmlEvent::StartElement { .. }) {
                    let res = validator.push(&ev, reader.interner());
                    return (res.is_ok(), validator.work_remaining);
                }
                validator.push(&ev, reader.interner()).unwrap();
            }
            panic!("no StartElement")
        };

        let (ok0, rem0) = run_begin("<r/>", no_attr_bytes, no_attr_entries, 10_000);
        assert!(ok0);
        let work0 = 10_000 - rem0;
        // 1 (StartElement) + 1 (root lookup) + 2 (fields) + 1 * (len("r") + 0 + 1) = 6.
        assert_eq!(work0, 6);
        assert_eq!(
            run_begin("<r/>", no_attr_bytes, no_attr_entries, work0),
            (true, 0)
        );
        assert!(!run_begin("<r/>", no_attr_bytes, no_attr_entries, work0 - 1).0);
        assert!(!run_begin("<r/>", no_attr_bytes - 1, no_attr_entries, 10_000).0);
        assert!(!run_begin("<r/>", no_attr_bytes, no_attr_entries - 1, 10_000).0);

        let (ok1, rem1) = run_begin("<r id='ab'/>", with_attr_bytes, with_attr_entries, 10_000);
        assert!(ok1);
        let work1 = 10_000 - rem1;
        assert!(work1 > work0);
        assert_eq!(
            run_begin("<r id='ab'/>", with_attr_bytes, with_attr_entries, work1),
            (true, 0)
        );
        assert!(
            !run_begin(
                "<r id='ab'/>",
                with_attr_bytes,
                with_attr_entries,
                work1 - 1
            )
            .0
        );
        assert!(
            !run_begin(
                "<r id='ab'/>",
                with_attr_bytes - 1,
                with_attr_entries,
                10_000
            )
            .0
        );
        assert!(
            !run_begin(
                "<r id='ab'/>",
                with_attr_bytes,
                with_attr_entries - 1,
                10_000
            )
            .0
        );
    }

    #[test]
    fn campaign_stream_xsi_undeclared_and_required_attr_budgets() {
        // L1213 (xsi:* followed by undeclared attr) & L1249 (required attr on child frame, not root).
        let attr_schema = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="r"><xs:complexType><xs:sequence>
                <xs:element name="c" minOccurs="0"><xs:complexType>
                  <xs:attribute name="req" type="xs:string" use="required"/>
                </xs:complexType></xs:element>
              </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        );
        let xsi_then_bad = findings(
            &attr_schema,
            r#"<r xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:noNamespaceSchemaLocation="x.xsd" bad="1"/>"#,
            true,
        );
        assert_eq!(xsi_then_bad.len(), 1);
        assert!(
            xsi_then_bad[0]
                .message()
                .contains("undeclared attribute 'bad'")
        );

        let child_missing_req = findings(&attr_schema, "<r><c/></r>", true);
        assert_eq!(child_missing_req.len(), 1);
        assert!(
            child_missing_req[0]
                .message()
                .contains("missing required attribute 'req'")
        );

        // L1273 & L1279: summarized attribute required check (requires >= 8 attributes) charges
        // 1 work per summary.absent slot and returns ResourceLimit when exhausted.
        let req_schema = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="r"><xs:complexType>
                <xs:attribute name="req0" type="xs:string" use="required"/>
                <xs:attribute name="req1" type="xs:string" use="required"/>
                <xs:attribute name="o0" type="xs:string"/>
                <xs:attribute name="o1" type="xs:string"/>
                <xs:attribute name="o2" type="xs:string"/>
                <xs:attribute name="o3" type="xs:string"/>
                <xs:attribute name="o4" type="xs:string"/>
                <xs:attribute name="o5" type="xs:string"/>
              </xs:complexType></xs:element>
            </xs:schema>"#,
        );
        assert!(
            !req_schema
                .schema
                .inner
                .preparation
                .attribute_summaries
                .is_empty()
        );
        let run_req_start = |work: u64| {
            let mut reader = StringEventReader::from_str("<r req0='x' req1='y'/>");
            let mut validator =
                EventValidator::document(&req_schema.schema.inner, &req_schema.plans);
            while let Some(ev) = reader.next_raw_event() {
                let ev = ev.unwrap();
                if matches!(ev, XmlEvent::StartElement { .. }) {
                    validator.work_remaining = work;
                    let res = validator.push(&ev, reader.interner());
                    return (res.is_ok(), validator.work_remaining);
                }
                validator.push(&ev, reader.interner()).unwrap();
            }
            panic!("no StartElement")
        };
        // 1 (StartElement) + 2*2 (req0/req1 attr + value) + 2 (summary.absent) = 7.
        assert_eq!(run_req_start(10), (true, 3));
        assert_eq!(run_req_start(7), (true, 0));
        assert!(!run_req_start(6).0);
        assert!(!run_req_start(5).0);
    }

    #[test]
    fn campaign_stream_unsummarized_attrs_bubbling_structure_and_workspace() {
        use core::fmt::Write;

        // L1279, L1282, L1283: unsummarized attribute count threshold (7 -> 0 work, 8 -> 8 work, 7 work fails).
        let make_unsummarized = |n: usize| {
            let mut attrs = String::new();
            for i in 0..n {
                let _ = write!(attrs, r#"<xs:attribute name="a{i}" type="xs:string"/>"#);
            }
            let mut s = super::super::parse::compile(
                &format!(
                    r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType>{attrs}</xs:complexType></xs:element></xs:schema>"#
                ),
                &|_| None,
            )
            .unwrap();
            s.preparation.attribute_summaries.clear();
            s
        };
        let run_start_only = |s: &Schema, work: u64| {
            let mut reader = StringEventReader::from_str("<r/>");
            let mut validator = EventValidator::new(s);
            while let Some(ev) = reader.next_raw_event() {
                let ev = ev.unwrap();
                if matches!(ev, XmlEvent::StartElement { .. }) {
                    validator.work_remaining = work;
                    let res = validator.push(&ev, reader.interner());
                    return (res.is_ok(), validator.work_remaining);
                }
                validator.push(&ev, reader.interner()).unwrap();
            }
            panic!("no StartElement")
        };
        let s7 = make_unsummarized(7);
        assert_eq!(run_start_only(&s7, 10), (true, 9));
        let s8 = make_unsummarized(8);
        assert_eq!(run_start_only(&s8, 9), (true, 0));
        assert!(!run_start_only(&s8, 8).0);

        // L1356: intermediate element with empty identities bubbles child keys up to root keyref.
        let bubble_schema = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="root"><xs:complexType><xs:sequence>
                <xs:element name="mid"><xs:complexType><xs:sequence>
                  <xs:element name="leaf"><xs:complexType><xs:sequence>
                    <xs:element name="item"><xs:complexType>
                      <xs:attribute name="id" type="xs:string"/>
                    </xs:complexType></xs:element>
                  </xs:sequence></xs:complexType>
                  <xs:key name="K"><xs:selector xpath="item"/><xs:field xpath="@id"/></xs:key>
                  </xs:element>
                </xs:sequence></xs:complexType></xs:element>
                <xs:element name="ref"><xs:complexType>
                  <xs:attribute name="to" type="xs:string"/>
                </xs:complexType></xs:element>
              </xs:sequence></xs:complexType>
              <xs:keyref name="R" refer="K"><xs:selector xpath="ref"/><xs:field xpath="@to"/></xs:keyref>
              </xs:element>
            </xs:schema>"#,
        );
        assert!(
            findings(
                &bubble_schema,
                "<root><mid><leaf><item id='v1'/></leaf></mid><ref to='v1'/></root>",
                true
            )
            .is_empty()
        );

        // L1391 & L1394: EventValidator::new initializes EventStructure and rejects malformed raw event sequences.
        let mut ev_val = EventValidator::new(&bubble_schema.schema.inner);
        assert!(ev_val.structure.is_some());
        let names = crate::Interner::new();
        assert!(ev_val.push(&XmlEvent::EndDocument, &names).is_err());

        // L1429 & L1430: EventValidator::native_with_workspace swaps scratch in and stores workspace to swap back on drop.
        let pat_schema = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="r"><xs:simpleType><xs:restriction base="xs:string">
                <xs:pattern value="[A-Z]{1,32}"/>
              </xs:restriction></xs:simpleType></xs:element>
            </xs:schema>"#,
        );
        let mut ws = crate::xsd::ValidationWorkspace::default();
        let mut v = EventValidator::native_with_workspace(
            &pat_schema.schema.inner,
            &pat_schema.plans,
            &mut ws,
        );
        assert!(v.workspace.is_some());
        let xml = format!("<r>{}</r>", "A".repeat(32));
        let mut reader = StringEventReader::from_str(&xml);
        while let Some(ev) = reader.next_raw_event() {
            v.push(&ev.unwrap(), reader.interner()).unwrap();
        }
        assert!(v.finish().unwrap().is_valid());
        let retained = ws.scratch.retained_capacity();
        assert!(retained > 0);
        // Second session must inherit workspace.scratch capacity immediately upon construction.
        let v2 = EventValidator::native_with_workspace(
            &pat_schema.schema.inner,
            &pat_schema.plans,
            &mut ws,
        );
        assert_eq!(v2.scratch.retained_capacity(), retained);
        drop(v2);
        assert_eq!(ws.scratch.retained_capacity(), retained);
    }

    #[test]
    fn event_validator_with_workspace_retains_scratch_capacity() {
        let pat_schema = checked(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="r"><xs:simpleType><xs:restriction base="xs:string">
                <xs:pattern value="[A-Z]{1,32}"/>
              </xs:restriction></xs:simpleType></xs:element>
            </xs:schema>"#,
        );
        let xml = format!("<r>{}</r>", "A".repeat(32));

        // L1440-L1441: EventValidator::with_workspace swaps scratch in and retains it on drop.
        let mut ws_pub = crate::xsd::ValidationWorkspace::default();
        let mut vp = EventValidator::with_workspace(
            &pat_schema.schema.inner,
            &pat_schema.plans,
            &mut ws_pub,
        );
        assert!(vp.workspace.is_some());
        let mut reader = StringEventReader::from_str(&xml);
        while let Some(ev) = reader.next_raw_event() {
            vp.push(&ev.unwrap(), reader.interner()).unwrap();
        }
        assert!(vp.finish().unwrap().is_valid());
        let retained_pub = ws_pub.scratch.retained_capacity();
        assert!(retained_pub > 0);
        let vp2 = EventValidator::with_workspace(
            &pat_schema.schema.inner,
            &pat_schema.plans,
            &mut ws_pub,
        );
        assert_eq!(vp2.scratch.retained_capacity(), retained_pub);
        drop(vp2);
        assert_eq!(ws_pub.scratch.retained_capacity(), retained_pub);
    }
}
