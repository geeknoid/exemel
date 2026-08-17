//! Identity indexes and descendant key tables retained for active ancestor keyrefs.

use super::super::identity_budget::{IdentityBudget, charge, comparison_cost};
use super::{Assessment, Frame, SimpleValue, assess, simple, unsupported};
use crate::xpath::SharedNamespaces;
use crate::xsd::validate::ValidationErrors;
use crate::xsd::validate::built_in::BuiltIn;
use crate::xsd::validate::check::{apply_white_space, canonical_decimal, effective_white_space};
use crate::xsd::validate::model::{
    ConstraintKind, Content, ElementDecl, IdentityConstraint, WhiteSpace,
};
use crate::xsd::validate::schema::Schema;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use compact_str::CompactString;
use smallvec::SmallVec;

mod tuple_value;

use core::mem;
use tuple_value::TupleValue;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Name {
    pub(super) ns: Option<String>,
    pub(super) local: String,
}

impl Name {
    fn matches(&self, ns: Option<&str>, local: &str) -> bool {
        self.ns.as_deref() == ns && self.local == local
    }
}

#[derive(Debug)]
enum Selector {
    SelfElement,
    Child(Name),
}

#[derive(Debug)]
enum Field {
    SelfElement,
    Attribute(Name),
}

fn qname(
    text: &str,
    constraint: &IdentityConstraint,
    namespaces: &SharedNamespaces,
    default_ns: Option<&str>,
) -> Result<Name, ValidationErrors> {
    let (prefix, local) = match text.split_once(':') {
        Some((prefix, local)) => (Some(prefix), local),
        None => (None, text),
    };
    let is_ncname = |name: &str| {
        let mut chars = name.chars();
        chars.next().is_some_and(crate::chars::is_ncname_start)
            && chars.all(crate::chars::is_ncname_char)
    };
    if !is_ncname(local) || prefix.is_some_and(|p| !is_ncname(p)) {
        return Err(unsupported(format!(
            "identity XPath {text:?} in '{}'",
            constraint.name
        )));
    }
    let ns = if let Some(prefix) = prefix {
        let uri = namespaces.get(prefix).expect(
            "schema compilation rejects an identity XPath prefix that its own element does not bind",
        );
        Some(uri.to_string())
    } else {
        default_ns.map(ToString::to_string)
    };
    Ok(Name {
        ns,
        local: local.to_string(),
    })
}

fn selector(c: &IdentityConstraint) -> Result<Selector, ValidationErrors> {
    let expression = c.selector.trim();
    if expression == "." {
        return Ok(Selector::SelfElement);
    }
    let name = expression.strip_prefix("./").unwrap_or(expression);
    qname(
        name,
        c,
        &c.selector_namespaces,
        c.selector_default_ns.as_deref(),
    )
    .map(Selector::Child)
}

fn field(c: &IdentityConstraint, index: usize) -> Result<Field, ValidationErrors> {
    let expression = c.fields[index].trim();
    if expression == "." {
        return Ok(Field::SelfElement);
    }
    let name = expression.strip_prefix("./").unwrap_or(expression);
    let name = name.strip_prefix('@').ok_or_else(|| {
        unsupported(format!(
            "identity field XPath {expression:?} in '{}'",
            c.name
        ))
    })?;
    let name = qname(name, c, &c.field_namespaces[index], None)?;
    // The streaming checker types only declared attributes, so it cannot key on xsi attributes.
    if name.ns.as_deref() == Some(crate::xsd::XSI_NS) {
        return Err(unsupported(format!(
            "identity field on an xsi attribute in '{}'",
            c.name
        )));
    }
    Ok(Field::Attribute(name))
}

fn fields(c: &IdentityConstraint) -> Result<Vec<Field>, ValidationErrors> {
    (0..c.fields.len()).map(|index| field(c, index)).collect()
}

fn selected_declaration<'a>(
    schema: &'a Schema,
    owner: &'a ElementDecl,
    selector: &Selector,
) -> Result<Option<&'a ElementDecl>, ValidationErrors> {
    Ok(match selector {
        Selector::SelfElement => Some(owner),
        Selector::Child(name) => {
            let assessment =
            // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="check_decl has already admitted this immutable owner type before identity preflight, and runtime plan construction only follows successful preflight.")]
            assess(schema, &owner.type_ref)?;
            match assessment {
                Assessment::Complex(ct) => match &ct.content {
                    Content::Elements(group) => group
                        .particles
                        .iter()
                        .filter_map(|p| p.term.as_element())
                        .find(|decl| name.matches(decl.namespace.as_deref(), &decl.name)),
                    _ => None,
                },
                Assessment::Simple(_) => None,
            }
        }
    })
}

pub(super) fn preflight(schema: &Schema, owner: &ElementDecl) -> Result<(), ValidationErrors> {
    for constraint in &owner.constraints {
        let selector = selector(constraint)?;
        for index in 0..constraint.fields.len() {
            let path = field(constraint, index)?;
            if matches!(path, Field::SelfElement) {
                let selected =
                    // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="selected_declaration can fail only while assessing this owner; check_decl already assessed the same immutable owner successfully before invoking identity preflight.")]
                    selected_declaration(schema, owner, &selector)?;
                let supported = selected.is_some_and(|decl| {
                    assess(schema, &decl.type_ref)
                        .is_ok_and(|assessment| assessment.simple().is_some())
                });
                if !supported {
                    return Err(unsupported(format!(
                        "identity field '.' on non-simple selector in '{}'",
                        constraint.name
                    )));
                }
            }
        }
    }
    Ok(())
}

pub(super) struct Target {
    pub(super) scope_depth: usize,
    pub(super) index: usize,
}

type TypedTuple = SmallVec<[(&'static str, TupleValue); 1]>;

fn tuple_cost(tuple: &TypedTuple) -> usize {
    // #[gamma::skip(expr.increment, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
    tuple.iter().fold(0usize, |cost, (tag, value)| {
        cost.saturating_add(tag.len())
            .saturating_add(value.as_ref().len())
            .saturating_add(mem::size_of::<(&str, TupleValue)>())
    })
}

// #[gamma::skip(fn_value.one, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
fn tuple_comparison_work(tuple: &TypedTuple) -> usize {
    tuple.iter().fold(0usize, |cost, (tag, value)| {
        cost.saturating_add(tag.len())
            .saturating_add(value.as_ref().len())
            .saturating_add(1)
    })
}

fn reserve(
    budget: &IdentityBudget,
    work: &mut u64,
    bytes: usize,
    entries: usize,
) -> Result<(), crate::Error> {
    charge(work, bytes.saturating_add(entries))?;
    budget.reserve(bytes, entries)
}

#[derive(Debug)]
pub(super) enum Failure {
    Resource(crate::Error),
    Invalid(String),
}

impl From<crate::Error> for Failure {
    fn from(error: crate::Error) -> Self {
        Self::Resource(error)
    }
}

/// The values of a typed tuple, for diagnostics.
fn values(tuple: &TypedTuple) -> Vec<&str> {
    tuple.iter().map(|(_, value)| value.as_ref()).collect()
}

pub(super) struct IdentityState<'a> {
    declaration: &'a IdentityConstraint,
    plan: Arc<Plan>,
    seen: BTreeSet<TypedTuple>,
    references: BTreeSet<TypedTuple>,
}

#[derive(Debug)]
pub(super) struct Plan {
    selector: Selector,
    fields: Vec<Field>,
    attribute_slots: Option<Vec<Option<usize>>>,
}

impl Plan {
    pub(super) fn new(decl: &IdentityConstraint) -> Result<Self, ValidationErrors> {
        Ok(Self {
            selector:
                // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="Plans are built only after identity preflight successfully parses this same immutable selector.")]
                selector(decl)?,
            fields:
                // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="Identity preflight already invokes field for every index of these immutable fields, so recollecting them cannot fail.")]
                fields(decl)?,
            attribute_slots: None,
        })
    }

    pub(super) fn prepare_attributes(&mut self, schema: &Schema, owner: &ElementDecl) {
        if
        // #[gamma::skip(cond.always_false, iter.any_to_all, tag="equivalent", reason="This only selects an optional precomputed attribute-slot cache. collect uses the identical validated declaration search when the cache is absent; SelfElement fields never read that cache.")]
        !self
            .fields
            .iter()
            .any(|field| matches!(field, Field::Attribute(_)))
        {
            return;
        }
        let selected = selected_declaration(schema, owner, &self.selector)
            .expect("streaming preflight assessed the identity owner");
        let complex = selected.and_then(|decl| {
            match assess(schema, &decl.type_ref)
                .expect("streaming preflight assessed the selected declaration")
            {
                Assessment::Complex(ct) => Some(ct),
                Assessment::Simple(_) => None,
            }
        });
        self.attribute_slots = Some(
            self.fields
                .iter()
                .map(|field| match field {
                    Field::Attribute(name) => complex.and_then(|ct| {
                        ct.attributes.iter().position(|attribute| {
                            name.matches(attribute.namespace.as_deref(), &attribute.name)
                        })
                    }),
                    Field::SelfElement => None,
                })
                .collect(),
        );
    }
}

impl<'a> IdentityState<'a> {
    pub(super) fn needs_attribute(
        &self,
        namespace: Option<&str>,
        local: &str,
        work: &mut u64,
    ) -> Result<bool, crate::Error> {
        for field in &self.plan.fields {
            let cost = match field {
                Field::Attribute(name) => name
                    .local
                    .len()
                    .saturating_add(name.ns.as_deref().map_or(0, str::len)),
                Field::SelfElement => 1,
            };
            charge(work, cost.saturating_add(1))?;
            if matches!(field, Field::Attribute(name) if name.matches(namespace, local)) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(super) fn new(decl: &'a IdentityConstraint, plan: Arc<Plan>) -> Self {
        Self {
            declaration: decl,
            plan,
            seen: BTreeSet::new(),
            references: BTreeSet::new(),
        }
    }

    pub(super) fn selects_self(&self) -> bool {
        matches!(self.plan.selector, Selector::SelfElement)
    }

    pub(super) fn matches_child(&self, ns: Option<&str>, local: &str) -> bool {
        matches!(&self.plan.selector, Selector::Child(name) if name.matches(ns, local))
    }

    pub(super) fn record(
        &mut self,
        tuple: Option<TypedTuple>,
        budget: &IdentityBudget,
        work: &mut u64,
    ) -> Result<(), Failure> {
        let Some(typed) = tuple else {
            if matches!(self.declaration.kind, ConstraintKind::Key) {
                return Err(Failure::Invalid(format!(
                    "key '{}' is missing a field value",
                    self.declaration.name
                )));
            }
            return Ok(());
        };
        charge(
            work,
            comparison_cost(
                tuple_comparison_work(&typed),
                self.seen.len().saturating_add(self.references.len()),
            ),
        )?;
        reserve(
            budget,
            work,
            mem::size_of::<TypedTuple>().saturating_add(64),
            1,
        )?;
        match &self.declaration.kind {
            ConstraintKind::Key | ConstraintKind::Unique => {
                if let Some(previous) = self.seen.replace(typed) {
                    reserve(
                        budget,
                        work,
                        tuple_cost(&previous).saturating_mul(8),
                        previous.len(),
                    )?;
                    return Err(Failure::Invalid(format!(
                        "duplicate value for {} '{}': {:?}",
                        if matches!(self.declaration.kind, ConstraintKind::Key) {
                            "key"
                        } else {
                            "unique"
                        },
                        self.declaration.name,
                        values(&previous)
                    )));
                }
            }
            ConstraintKind::KeyRef(_) => {
                self.references.insert(typed);
            }
        }
        Ok(())
    }
}

fn simple_base(value: &SimpleValue<'_>) -> BuiltIn {
    match value {
        SimpleValue::BuiltIn(base) => *base,
        SimpleValue::Stored(st) => st
            .atomic_base()
            .expect("preflight accepts only atomic simple types"),
    }
}

pub(super) fn collect(
    schema: &Schema,
    target: &Frame<'_>,
    state: &IdentityState<'_>,
    budget: &IdentityBudget,
    work: &mut u64,
) -> Result<Option<TypedTuple>, crate::Error> {
    reserve(
        budget,
        work,
        state
            .plan
            .fields
            .len()
            .saturating_mul(mem::size_of::<(&str, TupleValue)>()),
        state.plan.fields.len().saturating_add(1),
    )?;
    let mut typed = SmallVec::with_capacity(state.plan.fields.len());
    for (field_index, field) in state.plan.fields.iter().enumerate() {
        charge(work, 1)?;
        let (raw, ty) = match field {
            Field::SelfElement => {
                (
                    target.text.as_str(),
                    match target.assessment.simple().expect(
                        "preflight permits a '.' field only on a simple-typed selected element",
                    ) {
                        SimpleValue::BuiltIn(base) => SimpleValue::BuiltIn(*base),
                        SimpleValue::Stored(st) => SimpleValue::Stored(st),
                    },
                )
            }
            Field::Attribute(name) => {
                let name_cost = name
                    .local
                    .len()
                    .saturating_add(name.ns.as_deref().map_or(0, str::len))
                    .saturating_add(1);
                charge(
                    work,
                    target
                        .selected_attrs
                        .iter()
                        .count()
                        .saturating_mul(name_cost)
                        .saturating_add(1),
                )?;
                let Some(value) = target
                    .selected_attrs
                    .iter()
                    .find_map(|(ns, local, value)| name.matches(ns, local).then_some(value))
                else {
                    return Ok(None);
                };
                let ct = target.assessment.complex().expect(
                    "simple-typed elements accept only xsi attributes, which streaming identity fields cannot name",
                );
                let ty = if let Some(slots) = &state.plan.attribute_slots {
                    let slot = slots[field_index].expect("captured attribute has a declared slot");
                    target
                        .attribute_types
                        .expect("selected attributes have compiled type descriptions")[slot]
                        .value()
                } else {
                    charge(work, ct.attributes.len().saturating_mul(name_cost))?;
                    let declared = ct
                        .attributes
                        .iter()
                        .find(|a| name.matches(a.namespace.as_deref(), &a.name))
                        .expect("captured attribute has a declaration");
                    simple(
                        schema,
                        &declared.simple,
                        declared.simple_namespace.as_deref(),
                    )
                    .expect("preflight resolved the attribute type")
                };
                (value, ty)
            }
        };
        reserve(
            budget,
            work,
            raw.len().saturating_mul(3).saturating_add(64),
            0,
        )?;
        let base = simple_base(&ty);
        let ws = match &ty {
            SimpleValue::Stored(st) => effective_white_space(st),
            SimpleValue::BuiltIn(BuiltIn::String) => WhiteSpace::Preserve,
            SimpleValue::BuiltIn(_) => WhiteSpace::Collapse,
        };
        let normalized = apply_white_space(ws, raw);
        let unique_value = if matches!(base, BuiltIn::Int | BuiltIn::Integer | BuiltIn::Decimal) {
            TupleValue::from(canonical_decimal(&normalized).as_str())
        } else if base == BuiltIn::Boolean {
            // The value already passed boolean validation, so it is one of its four literals.
            TupleValue::from(if matches!(normalized.as_ref(), "1" | "true") {
                "true"
            } else {
                "false"
            })
        } else {
            TupleValue::from(normalized.as_ref())
        };
        typed.push((base.value_space(), unique_value));
    }
    Ok(Some(typed))
}

#[derive(Default)]
pub(super) struct BubbledKeyTable {
    present: BTreeSet<TypedTuple>,
    conflicted: BTreeSet<TypedTuple>,
}

impl BubbledKeyTable {
    fn merge_child(
        &mut self,
        child_tuples: impl IntoIterator<Item = TypedTuple>,
        budget: &IdentityBudget,
        work: &mut u64,
    ) -> Result<(), crate::Error> {
        for tuple in child_tuples {
            let cost = tuple_cost(&tuple);
            charge(
                work,
                comparison_cost(
                    tuple_comparison_work(&tuple).saturating_mul(3),
                    self.present.len().saturating_add(self.conflicted.len()),
                ),
            )?;
            if self.conflicted.contains(&tuple) {
                continue;
            }
            reserve(
                budget,
                work,
                cost.saturating_add(64),
                tuple.len().saturating_add(1),
            )?;
            if !self.present.insert(tuple.clone()) {
                self.present.remove(&tuple);
                self.conflicted.insert(tuple);
            }
        }
        Ok(())
    }
}

pub(super) fn resolve(
    states: &[IdentityState<'_>],
    bubbled: &BTreeMap<CompactString, BubbledKeyTable>,
    budget: &IdentityBudget,
    work: &mut u64,
) -> Result<(), Failure> {
    for state in states {
        charge(work, states.len().saturating_add(1))?;
        let ConstraintKind::KeyRef(refer) = &state.declaration.kind else {
            continue;
        };
        let direct = states.iter().find(|candidate| {
            candidate.declaration.key == *refer
                && matches!(
                    candidate.declaration.kind,
                    ConstraintKind::Key | ConstraintKind::Unique
                )
        });
        let keys = direct
            .map(|target| &target.seen)
            .or_else(|| bubbled.get(refer.as_str()).map(|table| &table.present));
        for tuple in &state.references {
            charge(
                work,
                comparison_cost(
                    tuple_comparison_work(tuple),
                    keys.map_or(
                        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "comparison_cost uses entries.checked_ilog2().unwrap_or(0) + 1, which equals 1 for both entries = 0 and entries = 1")]
                        0,
                        BTreeSet::len,
                    ),
                ),
            )?;
            if !keys.is_some_and(|target| target.contains(tuple)) {
                reserve(
                    budget,
                    work,
                    tuple_cost(tuple).saturating_mul(8),
                    tuple.len(),
                )?;
                return Err(Failure::Invalid(format!(
                    "keyref '{}' has no matching key for {:?}",
                    state.declaration.name,
                    values(tuple)
                )));
            }
        }
    }
    Ok(())
}

/// Bubble key/unique node-tables upward from a closing element to its parent (W3C XSD §3.11.5
/// clause 4.3), retaining only keys referenced by an ancestor `keyref` and excluding tuples that
/// conflict across sibling subtrees.
pub(super) fn bubble_to_parent(
    states: &[IdentityState<'_>],
    bubbled: BTreeMap<CompactString, BubbledKeyTable>,
    ancestors: &mut [Frame<'_>],
    budget: &IdentityBudget,
    work: &mut u64,
) -> Result<(), crate::Error> {
    let Some((parent, higher)) = ancestors.split_last_mut() else {
        return Ok(());
    };
    let parent_identities = &parent.identities;
    let ancestor_cost = higher.iter().fold(
        // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        1usize.saturating_add(parent_identities.len()),
        |cost, frame| cost.saturating_add(frame.identities.len()),
    );
    let ancestor_needs = |key: &str| {
        parent_identities
            .iter()
            .chain(higher.iter().flat_map(|frame| frame.identities.iter()))
            .any(|state| {
                matches!(&state.declaration.kind, ConstraintKind::KeyRef(refer) if refer == key)
            })
    };
    let mut direct_keys: BTreeSet<&str> = BTreeSet::new();
    let mut to_merge: Vec<(CompactString, Vec<TypedTuple>)> = Vec::new();
    for state in states {
        charge(work, ancestor_cost)?;
        if !matches!(
            state.declaration.kind,
            ConstraintKind::Key | ConstraintKind::Unique
        ) {
            continue;
        }
        let key = state.declaration.key.as_str();
        reserve(budget, work, mem::size_of::<&str>().saturating_add(64), 1)?;
        direct_keys.insert(key);
        if ancestor_needs(key) {
            reserve(budget, work, key.len().saturating_add(64), 1)?;
            for tuple in &state.seen {
                reserve(
                    budget,
                    work,
                    tuple_cost(tuple).saturating_add(mem::size_of::<TypedTuple>()),
                    tuple.len().saturating_add(1),
                )?;
            }
            to_merge.push((
                CompactString::from(key),
                state.seen.iter().cloned().collect(),
            ));
        }
    }
    for (key, table) in bubbled {
        charge(work, ancestor_cost)?;
        if direct_keys.contains(key.as_str()) || !ancestor_needs(key.as_str()) {
            continue;
        }
        reserve(
            budget,
            work,
            table
                .present
                .len()
                .saturating_mul(mem::size_of::<TypedTuple>()),
            table.present.len(),
        )?;
        to_merge.push((key, table.present.into_iter().collect()));
    }
    for (key, tuples) in to_merge {
        parent
            .bubbled_keys
            .entry(key)
            .or_default()
            .merge_child(tuples, budget, work)?;
    }
    Ok(())
}

pub(super) fn scope_error(
    stack: &[Frame<'_>],
    closing: &Frame<'_>,
    depth: usize,
    message: &str,
) -> ValidationErrors {
    let mut path = String::new();
    for frame in stack.iter().take(
        // #[gamma::skip(expr.increment, literal.int_increment, tag = "equivalent", reason = "Streaming selectors select only self or direct children, so callers pass depth equal to stack.len() or stack.len()-1; either take bound is already at least stack.len() and increasing it cannot add a frame")]
        depth + 1,
    ) {
        path.push('/');
        path.push_str(&frame.decl.name);
    }

    if depth == stack.len() {
        path.push('/');
        path.push_str(&closing.decl.name);
    }
    ValidationErrors::from_instance(
        super::ValidationErrorCategory::IdentityConstraint,
        path,
        message.to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn keyref_resolution_charges_comparison_bytes_after_collection() {
        let schema = super::super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:element name="r"><xs:complexType><xs:attribute name="id"/><xs:attribute name="ref"/></xs:complexType>
            <xs:key name="K"><xs:selector xpath="."/><xs:field xpath="@id"/></xs:key>
            <xs:keyref name="R" refer="K"><xs:selector xpath="."/><xs:field xpath="@ref"/></xs:keyref>
            </xs:element></xs:schema>"#,
            &|_| None,
        ).expect("schema");
        let owner = schema.element_by(None, "r").expect("root");
        for length in [1, 512] {
            let budget = IdentityBudget::new(&schema);
            let mut states: Vec<_> = owner
                .constraints
                .iter()
                .map(|declaration| {
                    IdentityState::new(declaration, Arc::new(Plan::new(declaration).expect("plan")))
                })
                .collect();
            let value = "x".repeat(length);
            let mut work = 10_000;
            for state in &mut states {
                let tuple = SmallVec::from_vec(vec![("string", TupleValue::from(value.as_str()))]);
                state
                    .record(Some(tuple), &budget, &mut work)
                    .expect("record");
            }
            work = 128;
            let result = resolve(&states, &BTreeMap::new(), &budget, &mut work);
            if length == 1 {
                assert!(result.is_ok());
            } else {
                assert!(
                    matches!(result, Err(Failure::Resource(error)) if error.category() == crate::ErrorCategory::ResourceLimit)
                );
            }
        }
    }

    fn collect(
        schema: &Schema,
        target: &Frame<'_>,
        state: &IdentityState<'_>,
    ) -> Option<TypedTuple> {
        let mut work = u64::MAX;
        super::collect(
            schema,
            target,
            state,
            &IdentityBudget::new(schema),
            &mut work,
        )
        .expect("identity collection budget")
    }

    fn fixture(selector: &str, field: &str) -> Schema {
        super::super::super::parse::compile(
                &format!(
                    r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType><xs:attribute name="id" type="xs:string"/></xs:complexType><xs:key name="K"><xs:selector xpath="{selector}"/><xs:field xpath="{field}"/></xs:key></xs:element></xs:schema>"#
                ),
                &|_| None,
            ).expect("schema")
    }

    #[test]
    fn unprepared_attribute_fields_resolve_the_declared_type_and_skip_missing_values() {
        let schema = fixture(".", "@id");
        let owner = schema.element_by(None, "r").expect("root");
        let declaration = &owner.constraints[0];
        let plan = Plan::new(declaration).expect("identity plan");
        assert!(plan.attribute_slots.is_none());
        let state = IdentityState::new(declaration, Arc::new(plan));
        let mut frame = Frame::new(
            owner,
            assess(&schema, &owner.type_ref).expect("type"),
            None,
            None,
        );
        assert!(collect(&schema, &frame, &state).is_none());
        frame.selected_attrs.push(None, "id", " alpha ");
        let tuple = collect(&schema, &frame, &state).expect("unprepared attribute field");
        frame.selected_attrs.clear(0);
        frame.selected_attrs.push(None, "id", "alpha");
        let other = collect(&schema, &frame, &state).expect("unprepared attribute field");
        assert_ne!(
            tuple, other,
            "xs:string identity fields must preserve whitespace"
        );
        frame.selected_attrs.clear(0);
        frame.selected_attrs.push(None, "id", " alpha ");
        assert_eq!(collect(&schema, &frame, &state), Some(tuple));
    }

    #[test]
    fn zero_dec11_stream_identity_names_require_an_ncname_start_not_only_continuations() {
        let schema = fixture(".", "@id");
        let declaration = &schema.element_by(None, "r").expect("root").constraints[0];
        for invalid in ["", "1value", "-value", ".value", ":value", "value:"] {
            assert!(
                qname(invalid, declaration, &declaration.selector_namespaces, None).is_err(),
                "{invalid:?}"
            );
        }
        for valid in ["value", "_value", "évalue", "value-1"] {
            let name =
                qname(valid, declaration, &declaration.selector_namespaces, None).expect("name");
            assert!(name.matches(None, valid));
        }
    }

    #[test]
    fn campaign_stream_identity_names_keep_namespace_and_default_namespace_distinct() {
        let schema = fixture(".", "@id");
        let owner = schema.element_by(None, "r").expect("root");
        let declaration = &owner.constraints[0];
        let name = qname(
            "a",
            declaration,
            &declaration.selector_namespaces,
            Some("urn:default"),
        )
        .expect("unprefixed name");
        assert!(name.matches(Some("urn:default"), "a"));
        assert!(!name.matches(Some("urn:other"), "a"));
        assert!(!name.matches(None, "a"));
        assert!(!name.matches(Some("urn:default"), "other"));
    }

    #[test]
    fn campaign_stream_identity_preflight_propagates_unsupported_field_and_selector_errors() {
        let schema = fixture(".", "@*");
        let owner = schema.element_by(None, "r").expect("root");
        let error = field(&owner.constraints[0], 0).expect_err("wildcard field is unsupported");
        assert!(error.to_string().contains("identity XPath"));
        let schema = fixture("child/grandchild", "@id");
        let owner = schema.element_by(None, "r").expect("root");
        let error = preflight(&schema, owner).expect_err("nested selector is unsupported");
        assert!(error.to_string().contains("identity XPath"));
    }

    #[test]
    fn campaign_stream_identity_cost_helpers_needs_attribute_and_record_exact_budgets() {
        // L185-187, L196-199, L209: exact tuple_cost, tuple_comparison_work, and reserve formulas.
        let t1: TypedTuple = SmallVec::from_vec(vec![("string", TupleValue::from("abc"))]);
        assert_eq!(
            tuple_cost(&t1),
            "string".len() + "abc".len() + mem::size_of::<(&str, TupleValue)>()
        );
        assert_eq!(tuple_comparison_work(&t1), "string".len() + "abc".len() + 1);
        let budget = IdentityBudget::default();
        let mut work = 100;
        reserve(&budget, &mut work, 10, 2).expect("reserve");
        assert_eq!(work, 88);

        // L305-308: needs_attribute exact work for unnamespaced Attribute and SelfElement fields.
        let attr_schema = fixture(".", "@id");
        let attr_decl = &attr_schema.element_by(None, "r").expect("root").constraints[0];
        let attr_state = IdentityState::new(
            attr_decl,
            Arc::new(Plan::new(attr_decl).expect("attr plan")),
        );
        let mut work = 20;
        assert!(
            attr_state
                .needs_attribute(None, "id", &mut work)
                .expect("needs attr")
        );
        assert_eq!(work, 20 - (2 + 1)); // local="id" (2) + ns=0 + 1

        let self_schema = fixture(".", ".");
        let self_decl = &self_schema.element_by(None, "r").expect("root").constraints[0];
        let self_state = IdentityState::new(
            self_decl,
            Arc::new(Plan::new(self_decl).expect("self plan")),
        );
        let mut work = 20;
        assert!(
            !self_state
                .needs_attribute(None, "id", &mut work)
                .expect("needs attr")
        );
        assert_eq!(work, 20 - (1 + 1)); // SelfElement cost=1 + 1
    }

    #[test]
    fn campaign_stream_identity_record_exact_budgets() {
        let attr_schema = fixture(".", "@id");
        let attr_decl = &attr_schema.element_by(None, "r").expect("root").constraints[0];
        let t1: TypedTuple = SmallVec::from_vec(vec![("string", TupleValue::from("abc"))]);

        // L351-367: record exact comparison_cost, reserve bytes/entries, and duplicate reserve boundary.
        let t2: TypedTuple = SmallVec::from_vec(vec![("string", TupleValue::from("def"))]);
        let rec_bytes = mem::size_of::<TypedTuple>() + 64;
        let cmp1 = comparison_cost(tuple_comparison_work(&t1), 0);
        let rec_work = (cmp1 + rec_bytes + 1) as u64;

        let make_budget = |bytes: usize, entries: usize| {
            let mut s = Schema::new();
            s.identity_tuple_bytes = bytes;
            s.identity_tuple_entries = entries;
            IdentityBudget::new(&s)
        };

        let mut st = IdentityState::new(attr_decl, Arc::new(Plan::new(attr_decl).expect("plan")));
        let mut work = rec_work;
        st.record(Some(t1.clone()), &make_budget(rec_bytes, 1), &mut work)
            .expect("exact record");
        assert_eq!(work, 0);

        // Tighter work / bytes / entries fail with Resource.
        let mut st_low_w =
            IdentityState::new(attr_decl, Arc::new(Plan::new(attr_decl).expect("plan")));
        let mut work = rec_work - 1;
        assert!(matches!(
            st_low_w.record(Some(t1.clone()), &make_budget(rec_bytes, 1), &mut work),
            Err(Failure::Resource(_))
        ));
        let mut st_low_b =
            IdentityState::new(attr_decl, Arc::new(Plan::new(attr_decl).expect("plan")));
        assert!(matches!(
            st_low_b.record(
                Some(t1.clone()),
                &make_budget(rec_bytes - 1, 1),
                &mut 10_000
            ),
            Err(Failure::Resource(_))
        ));
        let mut st_low_e =
            IdentityState::new(attr_decl, Arc::new(Plan::new(attr_decl).expect("plan")));
        assert!(matches!(
            st_low_e.record(Some(t1.clone()), &make_budget(rec_bytes, 0), &mut 10_000),
            Err(Failure::Resource(_))
        ));

        // Duplicate record exact bytes: rec_bytes + tuple_cost * 8 returns Invalid; -1 returns Resource (kills L364, L367).
        let dup_bytes = rec_bytes + tuple_cost(&t1) * 8;
        let dup_entries = 1 + t1.len();
        let mut st_dup_ok =
            IdentityState::new(attr_decl, Arc::new(Plan::new(attr_decl).expect("plan")));
        st_dup_ok.seen.insert(t1.clone());
        assert!(matches!(
            st_dup_ok.record(Some(t1.clone()), &make_budget(dup_bytes, dup_entries), &mut 10_000),
            Err(Failure::Invalid(msg)) if msg.contains("duplicate")
        ));
        let mut st_dup_oom =
            IdentityState::new(attr_decl, Arc::new(Plan::new(attr_decl).expect("plan")));
        st_dup_oom.seen.insert(t1.clone());
        assert!(matches!(
            st_dup_oom.record(
                Some(t1.clone()),
                &make_budget(dup_bytes - 1, dup_entries),
                &mut 10_000
            ),
            Err(Failure::Resource(_))
        ));
        // Also exercise seen.len() == 2 so comparison_cost scales with log2(2)+1 = 2.
        let mut st2 = IdentityState::new(attr_decl, Arc::new(Plan::new(attr_decl).expect("plan")));
        st2.seen.insert(t1);
        st2.seen.insert(t2);
        let t3: TypedTuple = SmallVec::from_vec(vec![("string", TupleValue::from("ghi"))]);
        let cmp3 = comparison_cost(tuple_comparison_work(&t3), 2);
        let mut work = (cmp3 + rec_bytes + 1) as u64;
        st2.record(Some(t3), &make_budget(rec_bytes, 1), &mut work)
            .expect("record with log2(2)");
        assert_eq!(work, 0);
    }

    fn make_identity_budget(bytes: usize, entries: usize) -> IdentityBudget {
        let mut s = Schema::new();
        s.identity_tuple_bytes = bytes;
        s.identity_tuple_entries = entries;
        IdentityBudget::new(&s)
    }

    #[test]
    fn campaign_stream_identity_collect_self_element_exact_budgets() {
        // SelfElement field: exact entries = fields.len() + 1 = 2, bytes = size_of + raw.len()*3 + 64, work.
        let self_schema = super::super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="r" type="xs:string">
                <xs:key name="K"><xs:selector xpath="."/><xs:field xpath="."/></xs:key>
              </xs:element>
            </xs:schema>"#,
            &|_| None,
        )
        .expect("self schema");
        let owner = self_schema.element_by(None, "r").expect("root");
        let decl = &owner.constraints[0];
        let state = IdentityState::new(decl, Arc::new(Plan::new(decl).expect("plan")));
        let mut frame = Frame::new(
            owner,
            assess(&self_schema, &owner.type_ref).expect("assess"),
            None,
            None,
        );
        frame.text.push_str("abcd"); // len = 4 -> raw*3 + 64 = 76
        let field_slot_bytes = mem::size_of::<(&str, TupleValue)>();
        let exact_bytes = field_slot_bytes + 4 * 3 + 64;
        let exact_entries = 2;
        let exact_work = (field_slot_bytes + exact_entries + 1 + (4 * 3 + 64)) as u64;
        let mut work = exact_work;
        let got = super::collect(
            &self_schema,
            &frame,
            &state,
            &make_identity_budget(exact_bytes, exact_entries),
            &mut work,
        )
        .expect("exact collect");
        assert!(got.is_some());
        assert_eq!(work, 0);
        let _ = super::collect(
            &self_schema,
            &frame,
            &state,
            &make_identity_budget(exact_bytes, exact_entries),
            &mut (exact_work - 1),
        )
        .expect_err("low work");
        let _ = super::collect(
            &self_schema,
            &frame,
            &state,
            &make_identity_budget(exact_bytes - 1, exact_entries),
            &mut 10_000,
        )
        .expect_err("low bytes");
        let _ = super::collect(
            &self_schema,
            &frame,
            &state,
            &make_identity_budget(exact_bytes, exact_entries - 1),
            &mut 10_000,
        )
        .expect_err("low entries");
    }

    #[test]
    fn campaign_stream_identity_collect_unindexed_attr_exact_work() {
        // Unindexed Attribute field (attribute_slots = None): exact name_cost, selected_attrs scan, ct.attributes scan (L435-L463).
        let attr_schema = super::super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="r"><xs:complexType>
                <xs:attribute name="other" type="xs:string"/>
                <xs:attribute name="id" type="xs:string"/>
              </xs:complexType>
              <xs:key name="K"><xs:selector xpath="."/><xs:field xpath="@id"/></xs:key>
              </xs:element>
            </xs:schema>"#,
            &|_| None,
        )
        .expect("attr schema");
        let a_owner = attr_schema.element_by(None, "r").expect("root");
        let a_decl = &a_owner.constraints[0];
        let a_state = IdentityState::new(a_decl, Arc::new(Plan::new(a_decl).expect("plan")));
        assert!(a_state.plan.attribute_slots.is_none());
        let mut a_frame = Frame::new(
            a_owner,
            assess(&attr_schema, &a_owner.type_ref).expect("assess"),
            None,
            None,
        );
        a_frame.selected_attrs.push(None, "id", "xy"); // len 2 -> raw*3 + 64 = 70
        let field_slot_bytes = mem::size_of::<(&str, TupleValue)>();
        // name_cost = "id".len() + 0 + 1 = 3
        // work = (field_slot_bytes + 2) + 1 (per-field) + (1 * 3 + 1) (selected_attrs) + (2 * 3) (ct.attributes) + 70 (raw reserve)
        let attr_bytes = field_slot_bytes + 2 * 3 + 64;
        let attr_work = (field_slot_bytes + 2 + 1 + 4 + 6 + 70) as u64;
        let mut work = attr_work;
        assert!(
            super::collect(
                &attr_schema,
                &a_frame,
                &a_state,
                &make_identity_budget(attr_bytes, 2),
                &mut work,
            )
            .expect("collect attr")
            .is_some()
        );
        assert_eq!(work, 0);
        // Failing specifically at L463 (ct.attributes.len() * name_cost): work = (field_slot_bytes + 2) + 1 + 4 + 5 (1 short of 6).
        let mut fail_l463 = (field_slot_bytes + 2 + 1 + 4 + 5) as u64;
        let _ = super::collect(
            &attr_schema,
            &a_frame,
            &a_state,
            &make_identity_budget(attr_bytes, 2),
            &mut fail_l463,
        )
        .expect_err("short on ct.attributes work");
    }

    #[test]
    fn campaign_stream_identity_merge_child_exact_budgets() {
        let mk_tuple =
            |v: &str| -> TypedTuple { SmallVec::from_vec(vec![("string", TupleValue::from(v))]) };
        let t1 = mk_tuple("aa");
        let t2 = mk_tuple("bb");

        // BubbledKeyTable::merge_child: conflicted tuple triggers continue (not break) so t2 is still inserted,
        // and exact bytes/entries/work kill L523-L538.
        let mut table = BubbledKeyTable::default();
        table.conflicted.insert(t1.clone());
        let t1_cmp = comparison_cost(tuple_comparison_work(&t1) * 3, 1);
        let t2_cmp = comparison_cost(tuple_comparison_work(&t2) * 3, 1);
        let t2_bytes = tuple_cost(&t2) + 64;
        let t2_entries = t2.len() + 1;
        let merge_work = (t1_cmp + t2_cmp + t2_bytes + t2_entries) as u64;
        let mut work = merge_work;
        table
            .merge_child(
                vec![t1.clone(), t2.clone()],
                &make_identity_budget(t2_bytes, t2_entries),
                &mut work,
            )
            .expect("exact merge");
        assert_eq!(work, 0);
        assert!(table.present.contains(&t2));
        assert!(!table.present.contains(&t1));

        let mut t_low_w = BubbledKeyTable::default();
        t_low_w.conflicted.insert(t1.clone());
        let _ = t_low_w
            .merge_child(
                vec![t1.clone(), t2.clone()],
                &make_identity_budget(t2_bytes, t2_entries),
                &mut (merge_work - 1),
            )
            .expect_err("low work");
        let mut t_low_b = BubbledKeyTable::default();
        t_low_b.conflicted.insert(t1.clone());
        let _ = t_low_b
            .merge_child(
                vec![t1.clone(), t2.clone()],
                &make_identity_budget(t2_bytes - 1, t2_entries),
                &mut 10_000,
            )
            .expect_err("low bytes");
        let mut t_low_e = BubbledKeyTable::default();
        t_low_e.conflicted.insert(t1.clone());
        let _ = t_low_e
            .merge_child(
                vec![t1, t2],
                &make_identity_budget(t2_bytes, t2_entries - 1),
                &mut 10_000,
            )
            .expect_err("low entries");
    }

    #[test]
    fn campaign_stream_identity_resolve_exact_budgets() {
        let mk_tuple =
            |v: &str| -> TypedTuple { SmallVec::from_vec(vec![("string", TupleValue::from(v))]) };
        let t1 = mk_tuple("aa");
        let t2 = mk_tuple("bb");

        // resolve: KeyRef with same key as its refer ignores itself (L561), exact work (L556, L573), exact missing reserve (L579).
        let kr_same = super::super::super::model::IdentityConstraint {
            name: "K".into(),
            key: "K".into(),
            kind: ConstraintKind::KeyRef("K".into()),
            selector: ".".into(),
            fields: vec!["@id".into()],
            selector_namespaces: Arc::default(),
            field_namespaces: vec![Arc::default()],
            selector_default_ns: None,
            field_default_ns: vec![None],
        };
        let mut kr_state =
            IdentityState::new(&kr_same, Arc::new(Plan::new(&kr_same).expect("plan")));
        kr_state.references.insert(t1.clone());
        let mut bubbled = BTreeMap::new();
        let mut bt = BubbledKeyTable::default();
        bt.present.insert(t1.clone());
        bt.present.insert(t2);
        bubbled.insert(CompactString::from("K"), bt);
        // Exact work: (states.len() + 1 = 2) + comparison_cost(tuple_comparison_work(&t1), 2)
        let res_work = (2 + comparison_cost(tuple_comparison_work(&t1), 2)) as u64;
        let mut work = res_work;
        resolve(
            &[kr_state],
            &bubbled,
            &make_identity_budget(0, 0),
            &mut work,
        )
        .expect("exact resolve");
        assert_eq!(work, 0);

        // Missing tuple reserve exact bytes = tuple_cost * 8, entries = tuple.len().
        let mut kr_miss =
            IdentityState::new(&kr_same, Arc::new(Plan::new(&kr_same).expect("plan")));
        kr_miss.references.insert(t1.clone());
        let miss_bytes = tuple_cost(&t1) * 8;
        let miss_entries = t1.len();
        assert!(matches!(
            resolve(
                &[kr_miss],
                &BTreeMap::new(),
                &make_identity_budget(miss_bytes, miss_entries),
                &mut 10_000,
            ),
            Err(Failure::Invalid(msg)) if msg.contains("no matching key")
        ));
        let mut kr_miss2 =
            IdentityState::new(&kr_same, Arc::new(Plan::new(&kr_same).expect("plan")));
        kr_miss2.references.insert(t1);
        assert!(matches!(
            resolve(
                &[kr_miss2],
                &BTreeMap::new(),
                &make_identity_budget(miss_bytes - 1, miss_entries),
                &mut 10_000,
            ),
            Err(Failure::Resource(_))
        ));
    }

    #[test]
    fn campaign_stream_identity_bubble_to_parent_exact_budgets() {
        let bubble_schema = super::super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="parent"><xs:complexType><xs:sequence>
                <xs:element name="child" type="xs:string"/>
              </xs:sequence></xs:complexType>
              <xs:keyref name="R" refer="K"><xs:selector xpath="child"/><xs:field xpath="."/></xs:keyref>
              <xs:key name="K"><xs:selector xpath="child"/><xs:field xpath="."/></xs:key>
              </xs:element>
            </xs:schema>"#,
            &|_| None,
        )
        .expect("bubble schema");
        let parent_decl = bubble_schema.element_by(None, "parent").expect("parent");
        let other_kr_decl = super::super::super::model::IdentityConstraint {
            name: "OtherRef".into(),
            key: "OtherRef".into(),
            kind: ConstraintKind::KeyRef("Other".into()),
            selector: ".".into(),
            fields: vec![".".into()],
            selector_namespaces: Arc::default(),
            field_namespaces: vec![Arc::default()],
            selector_default_ns: None,
            field_default_ns: vec![None],
        };

        // L609: parent has 0 identities -> ancestor_cost = 1 (not 2).
        let mut empty_parent = vec![Frame::new(
            parent_decl,
            assess(&bubble_schema, &parent_decl.type_ref).expect("assess"),
            None,
            None,
        )];
        let only_kr = vec![IdentityState::new(
            &other_kr_decl,
            Arc::new(Plan::new(&other_kr_decl).expect("plan")),
        )];
        let mut work = 1;
        bubble_to_parent(
            &only_kr,
            BTreeMap::new(),
            &mut empty_parent,
            &make_identity_budget(0, 0),
            &mut work,
        )
        .expect("empty parent bubble");
        assert_eq!(work, 0);
    }

    #[test]
    fn campaign_stream_identity_bubble_shadowing_and_exact_budgets() {
        let mk_tuple =
            |v: &str| -> TypedTuple { SmallVec::from_vec(vec![("string", TupleValue::from(v))]) };
        let t1 = mk_tuple("aa");
        let t2 = mk_tuple("bb");
        let bubble_schema = super::super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="parent"><xs:complexType><xs:sequence>
                <xs:element name="child" type="xs:string"/>
              </xs:sequence></xs:complexType>
              <xs:keyref name="R" refer="K"><xs:selector xpath="child"/><xs:field xpath="."/></xs:keyref>
              <xs:key name="K"><xs:selector xpath="child"/><xs:field xpath="."/></xs:key>
              </xs:element>
            </xs:schema>"#,
            &|_| None,
        )
        .expect("bubble schema");
        let parent_decl = bubble_schema.element_by(None, "parent").expect("parent");
        let parent_kr_decl = &parent_decl.constraints[0];
        let key_decl = super::super::super::model::IdentityConstraint {
            name: "K".into(),
            key: parent_decl.constraints[1].key.clone(),
            kind: ConstraintKind::Key,
            selector: ".".into(),
            fields: vec![".".into()],
            selector_namespaces: Arc::default(),
            field_namespaces: vec![Arc::default()],
            selector_default_ns: None,
            field_default_ns: vec![None],
        };
        let other_kr_decl = super::super::super::model::IdentityConstraint {
            name: "OtherRef".into(),
            key: "OtherRef".into(),
            kind: ConstraintKind::KeyRef("Other".into()),
            selector: ".".into(),
            fields: vec![".".into()],
            selector_namespaces: Arc::default(),
            field_namespaces: vec![Arc::default()],
            selector_default_ns: None,
            field_default_ns: vec![None],
        };

        // L628, L631-L640, L632, L651: child has [KeyRef, Key("K" -> {t1})] + bubbled["K" -> {t2}];
        // parent needs "K". KeyRef is skipped via continue, Key("K") is bubbled with exact bytes/entries,
        // and bubbled["K" -> {t2}] is shadowed by direct_keys!
        let key_name = key_decl.key.clone();
        let run_bubble = |bytes: usize, entries: usize| {
            let mut parent_frame = Frame::new(
                parent_decl,
                assess(&bubble_schema, &parent_decl.type_ref).expect("assess"),
                None,
                None,
            );
            parent_frame.identities.push(IdentityState::new(
                parent_kr_decl,
                Arc::new(Plan::new(parent_kr_decl).expect("plan")),
            ));
            let mut ancestors = vec![parent_frame];
            let kr_st = IdentityState::new(
                &other_kr_decl,
                Arc::new(Plan::new(&other_kr_decl).expect("plan")),
            );
            let mut key_st =
                IdentityState::new(&key_decl, Arc::new(Plan::new(&key_decl).expect("plan")));
            key_st.seen.insert(t1.clone());
            let mut child_bubbled = BTreeMap::new();
            let mut shadowed_table = BubbledKeyTable::default();
            shadowed_table.present.insert(t2.clone());
            child_bubbled.insert(key_name.clone(), shadowed_table);
            let mut work = 100_000;
            let res = bubble_to_parent(
                &[kr_st, key_st],
                child_bubbled,
                &mut ancestors,
                &make_identity_budget(bytes, entries),
                &mut work,
            );
            (res, ancestors.pop().expect("parent").bubbled_keys)
        };
        let b_bytes = (mem::size_of::<&str>() + 64)
            + (key_name.len() + 64)
            + (tuple_cost(&t1) + mem::size_of::<TypedTuple>())
            + (tuple_cost(&t1) + 64);
        let b_entries = 1 + 1 + (t1.len() + 1) + (t1.len() + 1);
        let (ok_res, parent_bubbled) = run_bubble(b_bytes, b_entries);
        ok_res.expect("exact bubble");
        let k_table = parent_bubbled.get(&key_name).expect("K bubbled to parent");
        assert!(k_table.present.contains(&t1));
        assert!(
            !k_table.present.contains(&t2),
            "child direct key must shadow child bubbled key"
        );
        let _ = run_bubble(b_bytes - 1, b_entries).0.expect_err("low bytes");
        let _ = run_bubble(b_bytes, b_entries - 1)
            .0
            .expect_err("low entries");
    }
}
