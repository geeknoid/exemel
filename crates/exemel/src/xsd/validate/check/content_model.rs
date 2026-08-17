//! Content-model matching: particle/group structural assignment, `xs:all`/wildcard reachability, and Unique Particle Attribution.

use super::super::expanded_key::{ExpandedKey, is_expanded_key};
use super::super::model::{
    ComplexType, Compositor, Content, DerivationMethod, ElementDecl, Group, MaxOccurs, OpenContent,
    OpenContentMode, Particle, ProcessContents, Term, TypeDef, TypeRef, Wildcard, WildcardNs,
};
use super::super::schema::Schema;
use super::super::schema::{expanded_key, expanded_key_compact, key_ns};
use super::content_children::ContentChildren;
use super::reach_positions::ReachPositions;
use super::schema_checks::type_validly_derives;
use super::uniform_repeat::UniformRepeat;
use super::vec_scratch::VecScratch;
use super::wildcards::{WildKind, wildcard_allows, wildcard_allows_key, wildcards_overlap};
use super::{
    Checker, OccurrenceMaxima, Path, ResolvedType, VALIDATION_WORK_LIMIT, ValidationErrorCategory,
};
use crate::dom::NodeRef;
use crate::dom::{Navigator, NodeHandle, NodeSource};
use crate::{ExpandedName, Interner};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use compact_str::CompactString;
#[cfg(test)]
use core::cell::Cell;
use core::iter;
use core::ptr;
use core::slice;
use smallvec::SmallVec;

#[cfg(test)]
std::thread_local! {
    static UPA_CHECKS: Cell<usize> = const { Cell::new(0) };
    static UPA_SCAN_STEPS: Cell<usize> = const { Cell::new(0) };
    static LABEL_NAME_PROBES: Cell<usize> = const { Cell::new(0) };
    static INITIAL_REACH_BUDGET: Cell<u32> = const { Cell::new(MAX_REACH_STEPS) };
    static GROUP_MATCHES: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
fn count_scan_steps(steps: usize) {
    UPA_SCAN_STEPS.with(|total| total.set(total.get().saturating_add(steps)));
}

/// A content model's flattened element-declaration index (by expanded name, including
/// substitution-group members), the flattened content wildcards, and the sibling name set. This is
/// a pure function of the (schema-owned, address-stable) `Group`, so it is memoized in
/// [`Checker::flatten_cache`] keyed by the group's address to avoid re-flattening the same content
/// model once per instance element that uses it.
pub(super) type FlattenedModel = (
    BTreeMap<String, ElementDecl>,
    Vec<Wildcard>,
    Arc<BTreeSet<String>>,
);

#[derive(Debug)]
pub(super) struct AllParticles {
    // `None` when no nested all-group is inlined, so the group's own particles apply.
    flattened: Option<Vec<Particle>>,
    // Only fully disjoint, direct-name groups can bypass the ordered particle walk.
    by_name: Option<BTreeMap<CompactString, usize>>,
}

impl AllParticles {
    #[cfg(all(feature = "std", feature = "internal-bench"))]
    pub(super) fn vector_slack(&self) -> (usize, usize) {
        // #[gamma::skip(fallback.map_or_to_default, tag = "equivalent", reason = "Dec13 b102d6d4ea37: The default value of the (usize, usize) fallback is exactly (0, 0).")]
        self.flattened.as_ref().map_or((0, 0), |values| {
            (
                (values.capacity() - values.len()) * size_of::<Particle>(),
                1,
            )
        })
    }

    /// The inlined particles this index owns. Empty when it uses the group's own particles.
    pub(super) fn flattened(&self) -> &[Particle] {
        self.flattened.as_deref().unwrap_or_default()
    }

    fn particles<'a>(&'a self, group: &'a Group) -> &'a [Particle] {
        self.flattened.as_deref().unwrap_or(&group.particles)
    }

    fn new(group: &Group) -> Self {
        let flattened = group
            .particles
            .iter()
            .any(inlines_all_group)
            .then(|| flatten_all_particles(&group.particles));
        let by_name = all_name_index(flattened.as_deref().unwrap_or(&group.particles));
        Self { flattened, by_name }
    }
}

fn all_name_index(particles: &[Particle]) -> Option<BTreeMap<CompactString, usize>> {
    let mut by_name = BTreeMap::new();
    for (index, particle) in particles.iter().enumerate() {
        let Term::Element(decl) = &particle.term else {
            return None;
        };
        // A reference may also consume substitution-group members, including a name
        // declared by a different particle. Keep the ordered matcher for such groups.
        if decl.reference && !decl.block.substitution {
            return None;
        }
        let key = expanded_key_compact(decl.namespace.as_deref(), &decl.name);
        if by_name.insert(key, index).is_some() {
            return None;
        }
    }
    Some(by_name)
}

fn direct_element_decl(term: &Term) -> &ElementDecl {
    match term {
        Term::Element(decl) => decl,
        _ => unreachable!("direct sequence contains only element particles"),
    }
}

/// Whether `name` is the declared name. `wanted` caches the atoms of the first match.
#[inline]
fn direct_name_matches(
    names: &Interner,
    decl: &ElementDecl,
    wanted: &mut Option<ExpandedName>,
    name: ExpandedName,
) -> bool {
    if let Some(wanted) = *wanted {
        return name == wanted;
    }
    let matches = names.resolve(name.local) == decl.name.as_str()
        && name.namespace.map(|uri| names.resolve(uri)) == decl.namespace.as_deref();
    if matches {
        *wanted = Some(name);
    }
    matches
}

pub(super) fn direct_element_sequence(group: &Group) -> bool {
    group.compositor == Compositor::Sequence
        && group.particles.iter().all(|particle| {
            matches!(&particle.term, Term::Element(decl) if !decl.reference && !decl.recursive)
        })
}

#[derive(Clone, Copy)]
struct ParticleEnd(usize);

impl ParticleEnd {
    fn new(end: usize) -> Self {
        Self(end)
    }
}

// #[gamma::skip(parameter.default_shadow, tag = "timeout", reason = "Defaulting only the isolated current position accepts empty matches as progress and repeats them indefinitely.")]
fn particle_position_exceeds_end(end: ParticleEnd, p: usize) -> bool {
    end.0 > p
}

/// Flatten an `xs:all` group's particles by inlining the members of any nested `xs:all` reached
/// through a `minOccurs=maxOccurs=1` group reference (XSD 1.1 allows a group ref to an all-group
/// inside an all-group). The inlined members then interleave freely with the enclosing all's
/// members during structural matching (XSTS All/all007). Non-all particles are kept as-is.
fn flatten_all_particles(particles: &[Particle]) -> Vec<Particle> {
    let mut out = Vec::with_capacity(particles.len());
    for_each_all_particle(particles, &mut |particle| out.push(particle.clone()));
    out.shrink_to_fit();
    out
}

fn for_each_all_particle<'a>(particles: &'a [Particle], emit: &mut impl FnMut(&'a Particle)) {
    for p in particles {
        match &p.term {
            Term::Group(g) if inlines_all_group(p) => {
                for_each_all_particle(&g.particles, emit);
            }
            _ => emit(p),
        }
    }
}

/// Whether `p` is a single-occurrence reference to an all-group that joins its parent all-group.
fn inlines_all_group(p: &Particle) -> bool {
    matches!(&p.term, Term::Group(g) if g.compositor == Compositor::All)
        && p.min_occurs == 1
        && matches!(p.max_occurs, MaxOccurs::Bounded(1))
}

/// An upper bound on how many times each element name can occur in a content model (`None` =
/// unbounded). Used with open content to detect over-count elements that must be attributed to the
/// open-content wildcard rather than the declared particle (XSTS Open/open047).
fn max_occurrences_by_name(group: &Group) -> OccurrenceMaxima {
    let mut out = OccurrenceMaxima::new();
    accumulate_max_occurrences(group, Some(1), &mut out);
    out
}

/// Whether a content-model group has no active element or wildcard particle at any depth (an empty
/// `sequence`/`choice`/`all`, possibly nesting only empty groups or `maxOccurs="0"` particles) —
/// i.e. it is *empty* content.
pub(super) fn group_is_empty(group: &Group) -> bool {
    group.particles.iter().all(|p| {
        matches!(p.max_occurs, MaxOccurs::Bounded(0))
            || match &p.term {
                Term::Element(_) | Term::Any(_) => false,
                Term::Group(g) => group_is_empty(g),
            }
    })
}

pub(super) fn accumulate_max_occurrences(
    group: &Group,
    factor: Option<u32>,
    out: &mut BTreeMap<CompactString, Option<u32>>,
) {
    let mul = |a: Option<u32>, b: Option<u32>| match (a, b) {
        (Some(0), _) | (_, Some(0)) => Some(0),
        (Some(x), Some(y)) => Some(x.saturating_mul(y)),
        _ => None,
    };
    let add = |m: &mut BTreeMap<CompactString, Option<u32>>, key: CompactString, v: Option<u32>| {
        let e = m.entry(key).or_insert(Some(0));
        *e = e.zip(v).map(|(x, y)| x.saturating_add(y)).or(None);
    };
    let max_opt = |a: Option<u32>, b: Option<u32>| match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        _ => None,
    };
    if group.compositor == Compositor::Choice {
        let mut choice_max: BTreeMap<CompactString, Option<u32>> = BTreeMap::new();
        for p in &group.particles {
            let pmax = match p.max_occurs {
                MaxOccurs::Bounded(n) => Some(n),
                MaxOccurs::Unbounded => None,
            };
            let f = mul(factor, pmax);
            let mut branch = BTreeMap::new();
            match &p.term {
                Term::Element(e) => {
                    let key = expanded_key_compact(e.namespace.as_deref(), &e.name);
                    add(&mut branch, key, f);
                }
                Term::Group(g) => accumulate_max_occurrences(g, f, &mut branch),
                Term::Any(_) => {}
            }
            for (k, v) in branch {
                choice_max
                    .entry(k)
                    .and_modify(|cur| *cur = max_opt(*cur, v))
                    .or_insert(v);
            }
        }
        for (k, v) in choice_max {
            add(out, k, v);
        }
        return;
    }
    for p in &group.particles {
        let pmax = match p.max_occurs {
            MaxOccurs::Bounded(n) => Some(n),
            MaxOccurs::Unbounded => None,
        };
        let f = mul(factor, pmax);
        match &p.term {
            Term::Element(e) => {
                let key = expanded_key_compact(e.namespace.as_deref(), &e.name);
                add(out, key, f);
            }
            Term::Group(g) => accumulate_max_occurrences(g, f, out),
            Term::Any(_) => {}
        }
    }
}

/// The outcome of the structural content-model assignment for one child: the element declaration it
/// is type-validated against, or the content wildcard that admits it.
///
/// Both alternatives borrow, and nothing here is ever owned. The declaration comes either from the
/// content model being matched or — when the child matched by substitution, or resolved a recursive
/// placeholder — from the schema's global element table, and both outlive the assignment. An
/// assignment is built for every element with element content, so making this owned cost a deep
/// copy of the declaration, including its `alternatives` and `constraints`, once per child.
pub(super) enum ChildMatch<'m> {
    Element(&'m ElementDecl),
    Wildcard(&'m Wildcard),
}

struct Follow<'m, 'f> {
    slice: &'m [Particle],
    optional: bool,
    next: Option<&'f Self>,
}

/// Whether a particle can match the empty sequence (it is optional, or every member of its group is
/// emptiable), used so an all-optional `choice` branch admits empty content in the assignment matcher.
pub(super) fn particle_matches_empty(particle: &Particle) -> bool {
    if particle.min_occurs == 0 {
        return true;
    }
    match &particle.term {
        Term::Element(_) | Term::Any(_) => false,
        Term::Group(g) => match g.compositor {
            Compositor::Sequence | Compositor::All => {
                g.particles.iter().all(particle_matches_empty)
            }
            Compositor::Choice => g.particles.iter().any(particle_matches_empty),
        },
    }
}

/// Memo tables plus hard work budgets for the backtracking content-model reachability matcher.
///
/// Both the group and particle relations are memoized by `(term address, position)`. `budget` caps
/// the steps for one element, and `work` is the validation work left for the whole document, charged
/// one unit per position copied out of the memo or merged into a set. Both are last-resort ceilings
/// so a pathological model can never dominate validation cost. Exhausting either yields an
/// operational resource-limit error rather than a content-model mismatch.
struct ReachMemo {
    groups: BTreeMap<(usize, usize), ReachPositions>,
    particles: BTreeMap<(usize, usize), ReachPositions>,
    budget: u32,
    work: u64,
}

impl Default for ReachMemo {
    fn default() -> Self {
        #[cfg(not(test))]
        let budget = MAX_REACH_STEPS;
        #[cfg(test)]
        let budget = INITIAL_REACH_BUDGET.with(Cell::get);
        Self {
            groups: BTreeMap::new(),
            particles: BTreeMap::new(),
            budget,
            work: u64::MAX,
        }
    }
}

impl ReachMemo {
    fn charge(&mut self) -> bool {
        self.budget = self.budget.saturating_sub(1);
        self.budget > 0
    }

    /// Charge `positions` copied or merged set entries to the validation work. Running out also
    /// spends the step budget, so every later step fails too.
    fn charge_positions(&mut self, positions: usize) -> bool {
        let cost = u64::try_from(positions).unwrap_or(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "usize fits u64 on every supported pointer width, so this conversion fallback is unreachable")]
            u64::MAX,
        );
        if cost > self.work {
            self.work = 0;
            self.budget = 0;
            return false;
        }
        self.work -= cost;
        true
    }
}

/// Work ceiling for forward and memoized fallback matching. Generous enough at the 512-child gate
/// (memoization already keeps that well under a million steps) while bounding the worst case.
pub(super) const MAX_REACH_STEPS: u32 = 4_000_000;

/// A failed cheap proof is inconclusive; it never grants more reachability work or accepts input.
const MAX_REJECTION_STEPS: u32 = 16_384;

type CountBounds = (u64, Option<u64>);

fn counts_fit_bounds(
    total: u64,
    counts: &BTreeMap<&str, u64>,
    declarations: &BTreeMap<String, ElementDecl>,
    mut bounds: impl FnMut(Option<&str>) -> Option<CountBounds>,
) -> Option<bool> {
    let fits = |count, (min, max): CountBounds| count >= min && max.is_none_or(|max| count <= max);
    if !fits(total, bounds(None)?) {
        return Some(false);
    }
    for (&name, &count) in counts {
        if !fits(count, bounds(Some(name))?) {
            return Some(false);
        }
    }
    for name in declarations
        .keys()
        .filter(|name| !counts.contains_key(name.as_str()))
    {
        if !fits(0, bounds(Some(name))?) {
            return Some(false);
        }
    }
    Some(true)
}

/// Whether a content model contains a repeatable or optional subgroup. Such groups require the
/// backtracking fallback because the greedy matcher may consume too many children.
fn group_has_repeatable_subgroup(group: &Group) -> bool {
    group.particles.iter().any(|p| {
        let repeatable = !(p.min_occurs == 1 && matches!(p.max_occurs, MaxOccurs::Bounded(1)));
        match &p.term {
            Term::Group(g) => repeatable || group_has_repeatable_subgroup(g),
            Term::Any(_) => repeatable,
            Term::Element(_) => false,
        }
    })
}

// ---- schema-correctness (UPA, final, substitution) -----------------------

/// Check the schema itself for correctness problems: Unique Particle Attribution violations in
/// content models, derivations that a base type blocks with `final`, and substitution-group
/// members whose head is `final`/`block`ed for substitution. Returns `schema:`-prefixed messages.
/// Only the exact Glushkov UPA checks over every content model, for use as a schema-verdict gate
/// (the substitution/derivation checks in `schema_errors` are tuned for instance validation).
pub(crate) fn schema_upa_errors(
    schema: &Schema,
    xsd11: bool,
    limit: usize,
    remaining: &mut usize,
) -> Result<Vec<String>, crate::xsd::CompilationError> {
    let mut errors = Vec::new();
    let mut check = |group: &Group, name: &str| {
        if check_upa_budget(schema, group, name, &mut errors, xsd11, remaining) {
            Ok(())
        } else {
            Err(crate::xsd::CompilationError::ResourceLimit {
                resource: crate::xsd::CompilationResource::UpaWork,
                limit,
                location: None,
            })
        }
    };
    for (name, ct) in &schema.complex_types {
        if let Content::Elements(group) = &ct.content {
            check(group, name)?;
        }
    }
    for (name, decl) in &schema.elements {
        if let TypeRef::Inline(def) = &decl.type_ref
            && let TypeDef::Complex(ct) = def.as_ref()
            && let Content::Elements(group) = &ct.content
        {
            check(group, name)?;
        }
    }
    Ok(errors)
}

/// Cap on how many copies an occurrence range is expanded into when building the UPA automaton;
/// beyond it a bound is treated like `unbounded` (a sound over-approximation that keeps the
/// position count — and the collision scan — bounded).
const UPA_OCCURS_CAP: u32 = 20;

/// Exact Unique Particle Attribution via a Glushkov position automaton.
///
/// Each element leaf in the content model is a *position*; the model is deterministic (UPA-valid)
/// iff from every automaton state no two outgoing transitions carry the same element name. The
/// states are the start (whose transitions are the model's FIRST set) and each position (whose
/// transitions are that position's FOLLOW set). Occurrence bounds greater than one add the standard
/// repetition self-loops (each of a particle's LAST positions may be followed by its FIRST
/// positions). Unlike a heuristic that only compares adjacent sequence particles, this catches
/// collisions that reach across intervening nullable particles (e.g. `(a?, b?, a)`). Wildcards
/// and substitution-group member names participate in the transition labels, so overlaps with
/// concrete elements are detected too.
#[cfg(test)]
pub(super) fn check_upa(
    schema: &Schema,
    group: &Group,
    type_name: &str,
    errors: &mut Vec<String>,
    xsd11: bool,
) {
    let mut remaining = UPA_BUILD_BUDGET as usize;
    let _ = check_upa_budget(schema, group, type_name, errors, xsd11, &mut remaining);
}

pub(super) fn check_upa_budget(
    schema: &Schema,
    group: &Group,
    type_name: &str,
    errors: &mut Vec<String>,
    xsd11: bool,
    remaining: &mut usize,
) -> bool {
    #[cfg(test)]
    let _previous_checks = UPA_CHECKS.with(|checks| checks.replace(checks.get().saturating_add(1)));
    let mut single = group;
    while let [particle] = single.particles.as_slice() {
        let Some(left) = remaining.checked_sub(1) else {
            return false;
        };
        *remaining = left;
        match &particle.term {
            Term::Group(nested) => single = nested,
            // Repetition copies of one syntactic leaf cannot compete with another particle.
            Term::Element(_) | Term::Any(_) => return true,
        }
    }
    if single.particles.is_empty() {
        return true;
    }
    let mut g = Glushkov::new(schema, xsd11);
    g.budget = u32::try_from(*remaining).unwrap_or(u32::MAX);
    let initial = g.budget;
    let frag = g.build_group(group);
    // Occurrence expansion can multiply positions. Charge during construction, not after it.
    if g.exhausted {
        *remaining = remaining.saturating_sub(initial as usize);
        return false;
    }
    *remaining = remaining.saturating_sub((initial - g.budget) as usize);
    // Admit the index construction and every transition scan before either executes. Admission
    // itself is incremental, so a large shared substitution closure cannot make it unbounded.
    for label in &g.labels {
        if !charge_scan_label(label, remaining) {
            return false;
        }
    }
    for set in iter::once(&frag.first).chain(&g.follow) {
        for &position in set {
            if !charge_scan_label(&g.labels[position], remaining) {
                return false;
            }
        }
    }
    let mut scan = CollisionScan::new(&g);
    for set in iter::once(&frag.first).chain(&g.follow) {
        if let Some(dup) = scan.first_collision(set) {
            errors.push(upa_error(type_name, &dup));
            return true;
        }
    }
    true
}

fn charge_scan_label(label: &Label, remaining: &mut usize) -> bool {
    let mut take = |cost: usize| {
        let Some(left) = remaining.checked_sub(cost) else {
            return false;
        };
        *remaining = left;
        true
    };
    match label {
        Label::Element(label) => {
            take(1)
                && label
                    .names
                    .iter()
                    .all(|name| take(name.len().saturating_add(1)))
        }
        Label::Wildcard(w) => {
            let names = match &w.namespace {
                WildcardNs::List(names) | WildcardNs::NotList(names) => names.len(),
                _ => 0,
            };
            take(names.saturating_add(w.not_qnames.len()).saturating_add(1))
                && take(wildcard_cost(w))
        }
    }
}

/// Ceiling on Glushkov automaton construction work (positions, weighted by how many came before,
/// plus follow edges). Deeply nested bounded-occurrence groups multiply positions as
/// `maxOccurs^depth`, so the ceiling must be charged during construction.
const UPA_BUILD_BUDGET: u32 = 1_000_000;

fn empty_fragment() -> Frag {
    Frag {
        nullable: true,
        first: BTreeSet::new(),
        last: BTreeSet::new(),
    }
}

fn wildcard_cost(wildcard: &Wildcard) -> usize {
    let namespaces = match &wildcard.namespace {
        WildcardNs::List(names) | WildcardNs::NotList(names) => {
            names.iter().fold(1usize, |cost, name| {
                cost.saturating_add(name.as_deref().map_or(0, str::len).saturating_add(1))
            })
        }
        WildcardNs::Any | WildcardNs::Other => 1,
    };
    wildcard.not_qnames.iter().fold(namespaces, |cost, name| {
        cost.saturating_add(match name {
            super::super::model::NotQName::QName(name) => name.len().saturating_add(1),
            _ => 1,
        })
    })
}

/// Reserve name-copy and index work before materializing a substitution closure.
pub(super) fn charge_substitution_names(
    schema: &Schema,
    head: &str,
    mut charge: impl FnMut(usize) -> bool,
) -> bool {
    if let Some(closure) = schema
        .preparation
        .substitutions
        .as_ref()
        .and_then(|index| index.closure(head))
    {
        // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        let factor = closure.len().checked_ilog2().unwrap_or(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "checked_ilog2 is None only when closure is empty, in which case the loop never reads factor")]
            0,
        ) as usize
            + 1;
        charge(closure.len())
            && closure
                .iter()
                .all(|name| charge(name.len().saturating_add(1).saturating_mul(factor)))
    } else {
        charge(
            schema
                .substitutions
                .len()
                .saturating_add(head.len())
                .saturating_add(1),
        ) && schema.substitutions.iter().all(|(name, members)| {
            charge(name.len().saturating_add(members.len()).saturating_add(1))
                && members
                    .iter()
                    .all(|member| charge(member.len().saturating_add(1)))
        })
    }
}

fn upa_error(type_name: &str, dup: &str) -> String {
    format!(
        "schema: content model of '{type_name}' violates Unique Particle Attribution (element '{dup}' can match two particles)"
    )
}

/// A Glushkov automaton fragment: whether the sub-model matches the empty sequence, and its FIRST
/// and LAST position sets.
pub(super) struct Frag {
    pub(super) nullable: bool,
    pub(super) first: BTreeSet<usize>,
    pub(super) last: BTreeSet<usize>,
}

/// Builder that assigns positions to element leaves and accumulates FOLLOW relations.
pub(super) struct Glushkov<'a> {
    schema: &'a Schema,
    /// Whether the schema is being validated under XSD 1.1 UPA semantics. XSD 1.0 and 1.1 differ in
    /// two ways that matter here: 1.0 uses the *actual* substitution group (abstract members, which
    /// cannot appear in an instance, are excluded), whereas 1.1 uses the full substitution group;
    /// and 1.0 applies UPA to element-vs-wildcard competition, whereas 1.1 gives element
    /// declarations priority over a wildcard so they never compete.
    xsd11: bool,
    labels: Vec<Label>,
    /// Remaining automaton-construction budget (positions plus follow edges), and whether it ran
    /// out. Once exhausted every builder short-circuits to an empty fragment and `check_upa` bails.
    budget: u32,
    exhausted: bool,
    /// The originating syntactic leaf (its `Term` address) of each position. Positions that come
    /// from the same leaf — e.g. copies produced by expanding an occurrence range like `a{0,2}` —
    /// share this id, so their mutual overlap is *not* a Unique Particle Attribution violation
    /// (a single particle's own repetitions are unambiguously attributed); only positions from
    /// *distinct* leaves collide.
    leaf_ids: Vec<usize>,
    follow: Vec<BTreeSet<usize>>,
    /// The names each referenced element key admits, shared by every position that references it.
    closures: BTreeMap<String, Arc<ElementLabel>>,
}

#[derive(Clone)]
enum Label {
    Element(Arc<ElementLabel>),
    Wildcard(Wildcard),
}

/// The element names one position admits, with a name-ordered index so that two labels intersect in
/// time that grows with the shorter one.
struct ElementLabel {
    names: Vec<String>,
    /// Indexes into `names`, ordered by name and then by index.
    sorted: Vec<usize>,
}

impl ElementLabel {
    fn new(names: Vec<String>) -> Self {
        let mut sorted: Vec<usize> = (0..names.len()).collect();
        sorted.sort_unstable_by(|&x, &y| names[x].cmp(&names[y]).then(x.cmp(&y)));
        Self { names, sorted }
    }

    /// The first index of `name` in `names`.
    fn position(&self, name: &str) -> Option<usize> {
        #[cfg(test)]
        LABEL_NAME_PROBES.with(|count| count.set(count.get() + 1));
        let at = self
            .sorted
            .partition_point(|&i| self.names[i].as_str() < name);
        self.sorted
            .get(at)
            .copied()
            .filter(|&i| self.names[i] == name)
    }

    /// The first of these names, in order, that `other` also admits.
    fn first_shared(&self, other: &Self) -> Option<&String> {
        if self.names.len() <= other.names.len() {
            self.names
                .iter()
                .find(|name| other.position(name).is_some())
        } else {
            other
                .names
                .iter()
                .filter_map(|name| self.position(name))
                .min()
                .map(|i| &self.names[i])
        }
    }
}

/// The label a leaf gives each of its positions: an element-label class, shared by every leaf
/// that holds the same `Arc<ElementLabel>`, or a wildcard.
#[derive(Clone, Copy)]
enum LeafLabel<'g> {
    Element(usize),
    Wildcard(&'g Wildcard),
}

/// Finds the collision that comparing every pair of a transition set would report first, without
/// comparing every pair.
///
/// That pairwise scan reports the smallest position `left` that overlaps a later position from a
/// different leaf, paired with the first such later position. Every position of one leaf carries
/// the same label, so `left` is the first position of the earliest leaf (by first position in the
/// set) that overlaps any other leaf in the set. Name counts (for element labels) and namespace
/// counts (for wildcards) find that leaf; `left` is then compared once against the rest of the set.
/// The per-set work is linear in the set's positions plus the names its element labels admit. The
/// leaf, class, and name numbering is built once for each model, and bumping `generation` resets
/// the per-set scratch.
struct CollisionScan<'g, 'a> {
    g: &'g Glushkov<'a>,
    /// The dense number of each position's leaf.
    leaf_of: Vec<usize>,
    leaf_label: Vec<LeafLabel<'g>>,
    class_label: Vec<&'g ElementLabel>,
    /// The dense numbers of each class's names, in `names` order.
    class_names: Vec<Vec<usize>>,
    generation: usize,
    leaf_seen: Vec<usize>,
    class_seen: Vec<usize>,
    /// How many of the set's leaves hold each class, and the first position of the earliest one.
    class_leaves: Vec<usize>,
    class_first: Vec<usize>,
    name_seen: Vec<usize>,
    /// The earliest class in the set that admits each name, and that class's first position.
    name_class: Vec<usize>,
    name_first: Vec<usize>,
}

impl<'g, 'a> CollisionScan<'g, 'a> {
    fn new(g: &'g Glushkov<'a>) -> Self {
        let mut leaves: BTreeMap<usize, usize> = BTreeMap::new();
        let mut classes: BTreeMap<*const ElementLabel, usize> = BTreeMap::new();
        let mut names: BTreeMap<&'g str, usize> = BTreeMap::new();
        let mut leaf_of = Vec::with_capacity(g.labels.len());
        let mut leaf_label = Vec::new();
        let mut class_label = Vec::new();
        let mut class_names: Vec<Vec<usize>> = Vec::new();
        for (label, &leaf_id) in g.labels.iter().zip(&g.leaf_ids) {
            let next_leaf = leaves.len();
            let leaf = *leaves.entry(leaf_id).or_insert(next_leaf);
            if leaf == next_leaf {
                leaf_label.push(match label {
                    Label::Wildcard(w) => LeafLabel::Wildcard(w),
                    Label::Element(element) => {
                        let next_class = classes.len();
                        let class = *classes.entry(Arc::as_ptr(element)).or_insert(next_class);
                        if class == next_class {
                            #[cfg(test)]
                            count_scan_steps(element.names.len());
                            class_label.push(&**element);
                            class_names.push(
                                element
                                    .names
                                    .iter()
                                    .map(|name| {
                                        let next_name = names.len();
                                        *names.entry(name.as_str()).or_insert(next_name)
                                    })
                                    .collect(),
                            );
                        }
                        LeafLabel::Element(class)
                    }
                });
            }
            leaf_of.push(leaf);
        }
        #[cfg(test)]
        count_scan_steps(leaf_of.len());
        let (leaf_count, class_count, name_count) =
            (leaf_label.len(), class_label.len(), names.len());
        Self {
            g,
            leaf_of,
            leaf_label,
            class_label,
            class_names,
            generation:
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The sole production scan increments before observing marks; starting at zero or one gives a fresh nonzero generation for each construction-budget-bounded frontier and cannot reach overflow")]
                0,
            leaf_seen: vec![0; leaf_count],
            class_seen: vec![0; class_count],
            class_leaves: vec![0; class_count],
            class_first: vec![0; class_count],
            name_seen: vec![0; name_count],
            name_class: vec![0; name_count],
            name_first: vec![0; name_count],
        }
    }

    /// The element name shared by two positions of different leaves in `set`, if any (i.e. a
    /// transition set that is not name-deterministic), as the first pair in position order gives
    /// it. Positions from the same syntactic leaf are exempt.
    fn first_collision(&mut self, set: &BTreeSet<usize>) -> Option<String> {
        #[cfg(test)]
        count_scan_steps(set.len());
        self.generation +=
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "UPA scans are bounded by the construction budget, so either increment gives fresh nonzero generations without overflow; only equality to the current generation is observed")]
            1;
        let generation = self.generation;
        let mut classes = Vec::new();
        let mut wildcards = Vec::new();
        for &position in set {
            let leaf = self.leaf_of[position];
            if self.leaf_seen[leaf] == generation {
                continue;
            }
            self.leaf_seen[leaf] = generation;
            match self.leaf_label[leaf] {
                LeafLabel::Element(class) => {
                    if self.class_seen[class] != generation {
                        self.class_seen[class] = generation;
                        self.class_leaves[class] = 0;
                        self.class_first[class] = position;
                        classes.push(class);
                    }
                    self.class_leaves[class] += 1;
                }
                LeafLabel::Wildcard(w) => wildcards.push((w, position)),
            }
        }
        // `classes` and `wildcards` are in order of first position, which the overlap searches
        // rely on.
        let mut left = self.element_overlap(&classes);
        left = left.min(wildcard_overlap(
            &wildcards,
            self.g.schema.target_namespace.as_deref(),
        ));
        if !self.g.xsd11 {
            left = left.min(self.element_wildcard_overlap(&classes, &wildcards));
        }
        if left == usize::MAX {
            return None;
        }
        let leaf = self.leaf_of[left];
        set.range(
            // #[gamma::skip(arith.add_to_mul, expr.decrement, literal.int_decrement, tag = "equivalent", reason = "Starting at left includes only one extra self-position, which the immediately following same-leaf check rejects before label comparison")]
            left + 1..,
        )
        .find_map(|&right| {
            #[cfg(test)]
            count_scan_steps(1);
            if self.leaf_of[right] == leaf {
                return None;
            }
            self.g
                .labels_overlap(&self.g.labels[left], &self.g.labels[right])
        })
    }

    /// The first position of the earliest element class in the set that shares a name with
    /// another leaf's element label, or `usize::MAX`. Names are counted for every class except the
    /// largest, which is probed by lookup instead, so a large substitution group costs nothing
    /// unless a second large one is present.
    fn element_overlap(&mut self, classes: &[usize]) -> usize {
        let mut left = usize::MAX;
        for &class in classes {
            if self.class_leaves[class] >= 2 && !self.class_label[class].names.is_empty() {
                left = left.min(self.class_first[class]);
            }
        }
        let Some(&largest) = classes
            .iter()
            .max_by_key(|&&class| self.class_label[class].names.len())
        else {
            return left;
        };
        let generation = self.generation;
        for &class in classes {
            if class == largest {
                continue;
            }
            let label = self.class_label[class];
            #[cfg(test)]
            count_scan_steps(label.names.len());
            for (name, &id) in label.names.iter().zip(&self.class_names[class]) {
                if self.name_seen[id] != generation {
                    self.name_seen[id] = generation;
                    self.name_class[id] = class;
                    self.name_first[id] = self.class_first[class];
                } else if self.name_class[id] != class {
                    left = left.min(self.name_first[id]);
                }
                if self.class_label[largest].position(name).is_some() {
                    left = left.min(self.class_first[class].min(self.class_first[largest]));
                }
            }
        }
        left
    }

    /// Under XSD 1.0, where an element and a wildcard compete: the earliest first position of an
    /// element class and a wildcard that admits one of its names, or `usize::MAX`. Element names
    /// are bucketed by namespace, so a wildcard reads only the buckets its namespaces cover.
    fn element_wildcard_overlap(
        &self,
        classes: &[usize],
        wildcards: &[(&Wildcard, usize)],
    ) -> usize {
        if
        // #[gamma::skip(cond.always_false, logical.or_remove_left, logical.or_remove_right, logical.or_to_and, tag = "equivalent", reason = "An empty class set creates no buckets, and an empty wildcard set runs no comparisons; either complete scan still returns usize::MAX without charged work")]
        classes.is_empty() || wildcards.is_empty() {
            return usize::MAX;
        }
        let schema = self.g.schema;
        // Each bucket lists its names in order of their class's first position.
        let mut buckets: BTreeMap<Option<&str>, Vec<(usize, &str)>> = BTreeMap::new();
        for &class in classes {
            let label = self.class_label[class];
            #[cfg(test)]
            count_scan_steps(label.names.len());
            for name in &label.names {
                buckets
                    .entry(key_ns(name))
                    .or_default()
                    .push((self.class_first[class], name));
            }
        }
        let mut left = usize::MAX;
        for &(w, first) in wildcards {
            let mut covered = usize::MAX;
            let mut cover = |entries: &[(usize, &str)]| {
                for &(position, name) in entries {
                    if
                    // #[gamma::skip(relational.ge_to_gt, tag = "equivalent", reason = "Rechecking a position equal to covered can only assign the identical covered position; all later bucket positions are nondecreasing")]
                    position >= covered {
                        // #[gamma::skip(loop.break_to_continue, tag = "equivalent", reason = "Bucket positions are nondecreasing; every later entry also fails this same guard and produces no comparison or state change")]
                        break;
                    }
                    #[cfg(test)]
                    count_scan_steps(1);
                    if wildcard_allows_key(w, name, schema, WildKind::Element, &BTreeSet::new()) {
                        covered = position;
                        // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "equivalent", reason = "After the earliest match, the next nondecreasing bucket entry hits position >= covered and exits before another comparison")]
                        break;
                    }
                }
            };
            if let WildcardNs::List(list) = &w.namespace {
                for ns in list {
                    if let Some(entries) = buckets.get(&ns.as_deref()) {
                        cover(entries);
                    }
                }
            } else {
                #[cfg(test)]
                count_scan_steps(buckets.len());
                for (&ns, entries) in &buckets {
                    if
                    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Extra namespace buckets are rejected again by wildcard_allows_key inside cover; no forbidden name can change covered")]
                    wildcard_allows(w, ns, schema.target_namespace.as_deref()) {
                        cover(entries);
                    }
                }
            }
            if covered != usize::MAX {
                left = left.min(first.min(covered));
            }
        }
        left
    }
}

/// The first position of the earliest wildcard in `wildcards` (in order of first position) whose
/// namespaces overlap another wildcard's, by the rules of [`wildcards_overlap`], or `usize::MAX`.
fn wildcard_overlap(wildcards: &[(&Wildcard, usize)], target: Option<&str>) -> usize {
    use WildcardNs::{Any, List, NotList, Other};
    fn distinct(list: &[Option<String>]) -> BTreeSet<Option<&str>> {
        list.iter().map(Option::as_deref).collect()
    }
    if wildcards.len() < 2 {
        return usize::MAX;
    }
    #[cfg(test)]
    count_scan_steps(
        2 * wildcards
            .iter()
            .map(|(w, _)| match &w.namespace {
                List(list) | NotList(list) => 1 + list.len(),
                Any | Other => 1,
            })
            .sum::<usize>(),
    );
    let foreign = |ns: Option<&str>| ns.is_some() && ns != target;
    let (mut any, mut other, mut excluding, mut foreign_lists) = (0, 0, 0, 0);
    // How many `List` wildcards name each namespace, and how many `NotList` wildcards exclude it.
    let mut listed: BTreeMap<Option<&str>, usize> = BTreeMap::new();
    let mut excluded: BTreeMap<Option<&str>, usize> = BTreeMap::new();
    for (w, _) in wildcards {
        match &w.namespace {
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Any is tested only for presence. An Other or NotList alongside Any already makes broad at least two; doubling the Any count cannot change overlap or its earliest position. Slice length bounds prevent overflow.")]
            Any => any += 1,
            Other => other += 1,
            List(list) => {
                let list = distinct(list);
                foreign_lists += usize::from(list.iter().any(|&ns| foreign(ns)));
                for ns in list {
                    *listed.entry(ns).or_default() += 1;
                }
            }
            NotList(list) => {
                excluding += 1;
                for ns in distinct(list) {
                    *excluded.entry(ns).or_default() += 1;
                }
            }
        }
    }
    // `Any`, `Other`, and `NotList` each overlap every other wildcard of those three kinds.
    let broad = any + other + excluding;
    let mut left = usize::MAX;
    for &(w, first) in wildcards {
        let overlaps = match &w.namespace {
            Any => true,
            Other => broad >= 2 || foreign_lists > 0,
            NotList(list) => {
                broad >= 2 || {
                    let list = distinct(list);
                    listed.keys().any(|ns| !list.contains(ns))
                }
            }
            List(list) => {
                any > 0
                    || list.iter().map(Option::as_deref).any(|ns| {
                        (other > 0 && foreign(ns))
                            || listed.get(&ns).is_some_and(|&count| count >= 2)
                            || excluded.get(&ns).copied().unwrap_or(0) < excluding
                    })
            }
        };
        if overlaps {
            left = left.min(first);
        }
    }
    left
}

impl<'a> Glushkov<'a> {
    pub(super) fn new(schema: &'a Schema, xsd11: bool) -> Self {
        Self {
            schema,
            xsd11,
            labels: Vec::new(),
            budget: UPA_BUILD_BUDGET,
            exhausted: false,
            leaf_ids: Vec::new(),
            follow: Vec::new(),
            closures: BTreeMap::new(),
        }
    }

    /// Charge `n` units of construction work, latching `exhausted` when the budget runs out.
    fn charge(&mut self, n: usize) -> bool {
        self.budget = self.budget.saturating_sub(u32::try_from(n).unwrap_or(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "The production budget starts at one million and only decreases; both u32::MAX and u32::MAX-1 therefore saturate it to zero on every conversion overflow")]
            u32::MAX,
        ));
        if self.budget == 0 {
            self.exhausted = true;
        }
        !self.exhausted
    }

    fn add_position(&mut self, label: Label, leaf_id: usize) -> usize {
        let i = self.labels.len();
        self.labels.push(label);
        self.leaf_ids.push(
            // #[gamma::skip(expr.increment, expr.decrement, tag = "equivalent", reason = "All production ids are nonzero aligned Term addresses and are used only for identity comparisons, never dereferenced; uniformly shifting them by one is injective, cannot overflow, and preserves their ordering and equivalence classes")]
            leaf_id,
        );
        self.follow.push(BTreeSet::new());
        i
    }

    fn labels_overlap(&self, a: &Label, b: &Label) -> Option<String> {
        match (a, b) {
            (Label::Element(ak), Label::Element(bk)) => ak.first_shared(bk).cloned(),
            (Label::Element(keys), Label::Wildcard(w))
            | (Label::Wildcard(w), Label::Element(keys)) => {
                // XSD 1.1 gives an element declaration priority over a competing wildcard, so an
                // element and a wildcard never violate UPA (only 1.0 flags this).
                if self.xsd11 {
                    return None;
                }
                keys.names
                    .iter()
                    .find(|key| {
                        wildcard_allows_key(
                            w,
                            key,
                            self.schema,
                            WildKind::Element,
                            &BTreeSet::new(),
                        )
                    })
                    .cloned()
            }
            (Label::Wildcard(a), Label::Wildcard(b)) => {
                wildcards_overlap(a, b, self.schema).then(|| "wildcard".to_string())
            }
        }
    }

    fn link(&mut self, from: &BTreeSet<usize>, to: &BTreeSet<usize>) {
        if !self.charge(from.len().saturating_mul(to.len())) {
            return;
        }
        for &x in from {
            for &y in to {
                self.follow[x].insert(y);
            }
        }
    }

    fn build_particle(&mut self, p: &Particle) -> Frag {
        let min = p.min_occurs;
        // Expand the occurrence range into copies rather than a self-loop: a self-loop cannot model
        // a fixed/bounded count (so `b{2,2}` then `b` was wrongly flagged), whereas `m` sequential
        // copies (the first `n` required, the rest optional) do. Copies of the same leaf share a
        // leaf id, so a particle's own repetitions never count as an ambiguity (see `CollisionScan`
        // / `leaf_ids`). A `maxOccurs="0"` particle contributes nothing; very large explicit bounds
        // are capped and treated like `unbounded` (a sound over-approximation).
        let (copies, unbounded) = match p.max_occurs {
            MaxOccurs::Unbounded => (min.clamp(1, UPA_OCCURS_CAP), true),
            MaxOccurs::Bounded(0) => (
                0,
                // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Zero copies have empty tail sets; the extra link charges zero and preserves both the fragment and the sticky exhaustion invariant")]
                false,
            ),
            MaxOccurs::Bounded(n) if n > UPA_OCCURS_CAP => (min.clamp(1, UPA_OCCURS_CAP), min < n),
            MaxOccurs::Bounded(n) => (n, false),
        };
        // A zero-copy expansion runs the loop below zero times, and an exhausted builder breaks out
        // of it immediately; either way the fragment is the empty, nullable one, so no early return
        // is needed here.
        let mut seq_nullable = true;
        let mut first = BTreeSet::new();
        let mut last: BTreeSet<usize> = BTreeSet::new();
        let (mut tail_first, mut tail_last) = (BTreeSet::new(), BTreeSet::new());
        for i in 1..=copies {
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Exhaustion is sticky; build_term and link perform zero work and return an empty nullable fragment that leaves seq_nullable, first, and last unchanged")]
            self.exhausted {
                // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "equivalent", reason = "Exhaustion is sticky and the bounded copy loop has at most UPA_OCCURS_CAP iterations; every remaining iteration skips all builder work and leaves the fragment unchanged")]
                break;
            }
            let mut frag = self.build_term(&p.term);
            if i > min {
                frag.nullable = true;
            }
            self.link(&last, &frag.first);
            if seq_nullable {
                first.extend(&frag.first);
            }
            if frag.nullable {
                last.extend(&frag.last);
            } else {
                last.clone_from(&frag.last);
            }
            seq_nullable = seq_nullable && frag.nullable;
            tail_first = frag.first;
            tail_last = frag.last;
        }
        if unbounded {
            self.link(&tail_last, &tail_first);
        }
        Frag {
            nullable:
                // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "With min zero every copy was already made nullable and the empty initial fragment is nullable; otherwise OR false changes nothing")]
                seq_nullable || min == 0,
            first,
            last,
        }
    }

    pub(super) fn build_term(&mut self, term: &Term) -> Frag {
        if !self.charge(1 + self.labels.len().saturating_add(1) / 64) {
            return empty_fragment();
        }
        // The leaf's identity is the address of its `Term`; every expansion copy of the same leaf
        // shares it (see `leaf_ids`).
        let leaf_id = ptr::from_ref(term) as usize;
        match term {
            Term::Element(decl) => {
                if !self.charge(
                    decl.namespace
                        .as_deref()
                        .map_or(0, str::len)
                        .saturating_add(decl.name.len()),
                ) {
                    return empty_fragment();
                }
                let key = expanded_key(decl.namespace.as_deref(), &decl.name);
                let keys = if decl.block.substitution || !decl.reference {
                    Arc::new(ElementLabel::new(vec![key]))
                } else if let Some(names) = self.closures.get(&key) {
                    Arc::clone(names)
                } else {
                    if !charge_substitution_names(self.schema, &key, |cost| self.charge(cost)) {
                        return empty_fragment();
                    }
                    let mut names = self.schema.substitutable_names(&key);
                    if !self.xsd11 {
                        // XSD 1.0 UPA is computed over the *actual* substitution group: an abstract
                        // element (whether the referenced head or a member) cannot appear in an
                        // instance, so it does not compete for particle attribution. XSD 1.1 keeps
                        // abstract members in the group (Bugzilla 4337), so only filter under 1.0.
                        names.retain(|n| {
                            !self.schema.element_by_key(n).is_some_and(|d| d.is_abstract)
                        });
                    }
                    let names = Arc::new(ElementLabel::new(names));
                    self.closures.insert(key, Arc::clone(&names));
                    names
                };
                let pos = self.add_position(
                    Label::Element(keys),
                    // #[gamma::skip(expr.increment, expr.decrement, tag = "equivalent", reason = "Tagging every element Term address by plus/minus one preserves repeated-copy identity and distinctness: Term alignment separates element addresses from unmodified wildcard addresses; ids are never dereferenced")]
                    leaf_id,
                );
                Frag {
                    nullable: false,
                    first: BTreeSet::from([pos]),
                    last: BTreeSet::from([pos]),
                }
            }
            Term::Any(w) => {
                if !self.charge(wildcard_cost(w)) {
                    return empty_fragment();
                }
                let pos = self.add_position(
                    Label::Wildcard(w.clone()),
                    // #[gamma::skip(expr.increment, expr.decrement, tag = "equivalent", reason = "Tagging every wildcard Term address by plus/minus one preserves repeated-copy identity and distinctness: Term alignment separates wildcard addresses from unmodified element addresses; ids are never dereferenced")]
                    leaf_id,
                );
                Frag {
                    nullable: false,
                    first: BTreeSet::from([pos]),
                    last: BTreeSet::from([pos]),
                }
            }
            Term::Group(g) => self.build_group(g),
        }
    }

    pub(super) fn build_group(&mut self, g: &Group) -> Frag {
        // #[gamma::skip(cond.always_false, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        if !self.charge(g.particles.len().saturating_add(1)) {
            return empty_fragment();
        }
        match g.compositor {
            Compositor::Sequence => {
                let mut nullable = true;
                let mut first = BTreeSet::new();
                let mut last: BTreeSet<usize> = BTreeSet::new();
                for p in &g.particles {
                    let frag = self.build_particle(p);
                    self.link(&last, &frag.first);
                    if !self.charge(frag.first.len().saturating_add(frag.last.len())) {
                        return empty_fragment();
                    }
                    if nullable {
                        first.extend(&frag.first);
                    }
                    if frag.nullable {
                        last.extend(&frag.last);
                    } else {
                        last = frag.last;
                    }
                    nullable = nullable && frag.nullable;
                }
                Frag {
                    nullable,
                    first,
                    last,
                }
            }
            Compositor::Choice => {
                let mut nullable = g.particles.is_empty();
                let mut first = BTreeSet::new();
                let mut last = BTreeSet::new();
                for p in &g.particles {
                    let frag = self.build_particle(p);
                    if !self.charge(frag.first.len().saturating_add(frag.last.len())) {
                        return empty_fragment();
                    }
                    first.extend(&frag.first);
                    last.extend(&frag.last);
                    nullable = nullable || frag.nullable;
                }
                Frag {
                    nullable,
                    first,
                    last,
                }
            }
            Compositor::All => {
                if !self.charge(g.particles.len().saturating_mul(g.particles.len())) {
                    return empty_fragment();
                }
                // Order-independent: any member may start and, after any member, any other may
                // follow, so cross-link every member's LAST to every other member's FIRST.
                let frags: Vec<Frag> = g.particles.iter().map(|p| self.build_particle(p)).collect();
                let mut first = BTreeSet::new();
                let mut last = BTreeSet::new();
                let mut nullable = true;
                for f in &frags {
                    if !self.charge(f.first.len().saturating_add(f.last.len())) {
                        return empty_fragment();
                    }
                    first.extend(&f.first);
                    last.extend(&f.last);
                    nullable = nullable && f.nullable;
                }
                for (i, fi) in frags.iter().enumerate() {
                    for (j, fj) in frags.iter().enumerate() {
                        if i != j {
                            self.link(&fi.last, &fj.first);
                        }
                    }
                }
                Frag {
                    nullable,
                    first,
                    last,
                }
            }
        }
    }
}

impl<'s, N: Navigator + ?Sized> Checker<'s, N> {
    // ---- content model matching ------------------------------------------

    /// Validate the common flat `xs:sequence` of local element declarations without materializing
    /// child and assignment vectors. A first pass proves the complete structural match before any
    /// child is assessed, so failures fall through to the generic matcher and retain its diagnostics
    /// without validating a prefix twice.
    // The whole scanner is an optimization: it either reproduces the generic matcher's verdict
    // exactly or declines, and every mutation below can only make it decline more often — which
    // hands the element to that matcher and reaches the same verdict by the longer road.
    pub(super) fn check_direct_element_sequence(
        &mut self,
        node: NodeRef<'s, N>,
        group: &Group,
        path: Path<'_>,
    ) -> bool {
        if !direct_element_sequence(group) {
            return false;
        }

        let names = node.document().interner();
        let base = self.direct_counts.len();
        let mut children = node.child_elements().peekable();
        for particle in &group.particles {
            if !self.charge_validation_work(1) {
                self.direct_counts.truncate(base);
                self.restore_resource_failure();
                return true;
            }
            let decl = direct_element_decl(&particle.term);
            // The first matching child compares name text. Interning is one-to-one, so later
            // children compare against that child's atoms.
            let mut wanted = None;
            let mut count = 0_u32;
            while particle.max_occurs.allows(count + 1)
                && children.peek().is_some_and(|child| {
                    direct_name_matches(names, decl, &mut wanted, child.raw_expanded_name())
                })
            {
                children.next();
                count += 1;
            }
            if count < particle.min_occurs {
                self.direct_counts.truncate(base);
                return false;
            }
            self.direct_counts.push(count);
        }
        if children.next().is_some() {
            self.direct_counts.truncate(base);
            return false;
        }

        // The children matched the particles in order, so the counts assign each child its
        // declaration. Nested sequences push above `base` and truncate back before returning.
        let mut children = node.child_elements();
        for (index, particle) in group.particles.iter().enumerate() {
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Every child check_element call immediately returns on resource_failed(), and the final truncate(base) + true reproduces the exact same exit state")]
            self.resource_failed() {
                self.direct_counts.truncate(base);
                return true;
            }
            let decl = direct_element_decl(&particle.term);
            for child in children
                .by_ref()
                .take(self.direct_counts[base + index] as usize)
            {
                if
                // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "check_element returns immediately on resource_failed() with no side effects, and the enclosing check or final truncate(base) + true produces the identical state")]
                self.resource_failed() {
                    self.direct_counts.truncate(base);
                    return true;
                }
                // A matched child's local name is the declaration's name.
                self.check_element(
                    child.as_node(),
                    decl,
                    Path::Child(&path, decl.name.as_str()),
                );
            }
        }
        self.direct_counts.truncate(base);
        true
    }

    /// Assess each child against the particle it structurally matched (the UPA-guaranteed exact
    /// assignment, used when there is no open content). A declared-name child routed to an assessing
    /// wildcard (an over-count) additionally obeys the XSD 1.1 tighter matching rule for EDC.
    fn assess_assigned_children(
        &mut self,
        children: &[(NodeHandle, &str, CompactString)],
        assignment: &[ChildMatch<'_>],
        by_name: &BTreeMap<String, ElementDecl>,
        base_by_name: &BTreeMap<String, ElementDecl>,
        path: Path<'_>,
    ) {
        for ((child, name, key), m) in children.iter().zip(assignment) {
            let child_path = Path::Child(&path, name);
            match m {
                ChildMatch::Element(decl) => {
                    self.check_element(NodeRef::new(self.doc, *child), decl, child_path);
                }
                ChildMatch::Wildcard(w) => {
                    self.validate_wildcard_child(
                        w,
                        NodeRef::new(self.doc, *child),
                        name,
                        child_path,
                        path,
                    );
                    if w.process != ProcessContents::Skip {
                        // The tighter EDC rule considers every same-named local element declaration
                        // whose scope the wildcard-matched element could take on: this content
                        // model's own declaration, and — for a restriction — any same-named
                        // declaration shadowed in the base type chain (XSTS Wild/wild068.n1, whose
                        // `e` lives only in the restriction's base type).
                        if let Some(local) = by_name.get(key.as_str()) {
                            self.edc_check_wildcard_child(
                                NodeRef::new(self.doc, *child),
                                name,
                                key,
                                child_path,
                                local,
                            );
                        }
                        if let Some(base) = base_by_name
                            .get(key.as_str())
                            .filter(|_| !by_name.contains_key(key.as_str()))
                        {
                            self.edc_check_wildcard_child(
                                NodeRef::new(self.doc, *child),
                                name,
                                key,
                                child_path,
                                base,
                            );
                        }
                    }
                }
            }
        }
    }

    /// Apply the XSD 1.1 tighter matching rule for EDC to a wildcard-matched child against one
    /// same-named local element declaration: its governing type must be validly derived from the
    /// declaration's type. A named local type drives a direct derivation check; an inline (unnamed)
    /// local type is approximated by assessing the child against the declaration itself.
    fn edc_check_wildcard_child(
        &mut self,
        child: NodeRef<'s, N>,
        name: &str,
        key: &str,
        child_path: Path<'_>,
        local: &ElementDecl,
    ) {
        match &local.type_ref {
            TypeRef::Named {
                local: local_ty, ..
            } => {
                if let Some(gov) = self.wildcard_governing_type(child, key)
                    && let TypeRef::Named {
                        local: gov_name, ..
                    } = &gov
                    && !type_validly_derives(self.schema, &gov, &local.type_ref)
                {
                    self.err(
                        ValidationErrorCategory::ContentModel,
                        child_path,
                        &format!(
                            "element '{name}' matches a wildcard but its governing type '{gov_name}' is \
                             not validly derived from the same-named local declaration's type \
                             '{local_ty}'"
                        ),
                    );
                }
            }
            TypeRef::Inline(_) => {
                self.check_element(child, local, child_path);
            }
        }
    }

    /// Collect the element declarations shadowed by a wildcard through this complex type's
    /// *restriction* base chain, keyed by expanded name. Only restriction steps are followed: a
    /// restriction replaces the base's content model (so a same-named base element may be covered by
    /// a wildcard in the derived type), whereas an extension's base content is already part of the
    /// effective model. Nearest base wins on a name collision.
    pub(super) fn collect_restriction_base_decls(
        &self,
        ct: &ComplexType,
    ) -> Arc<BTreeMap<String, ElementDecl>> {
        if self.schema.preparation.collect_node_types.is_some()
            && ct
                .derivation
                .as_ref()
                .is_none_or(|d| d.method != DerivationMethod::Restriction)
        {
            return Arc::clone(&self.schema.preparation.empty_declarations);
        }
        // Keyed by the address of the schema-owned, `'a`-stable `ComplexType` (shared through an
        // `Arc` even across the remaining `ElementDecl` clones), exactly as `flattened_model` keys
        // its content-model group: the base-declaration set is a pure function of `ct`, so it is
        // computed once and shared rather than recomputed and re-cloned per instance element.
        let key = ptr::from_ref(ct) as usize;
        if let Some(cached) = self.schema.preparation.restrictions.get(&key) {
            return Arc::clone(cached);
        }
        if let Some(cached) = self.restriction_base_cache.borrow().get(&key) {
            return Arc::clone(cached);
        }
        let mut out = BTreeMap::new();
        let mut cur = ct;
        for _ in
            // #[gamma::skip(range.exclusive_to_inclusive, literal.int_increment, tag="equivalent", reason="The walk limit is one more than the named-type count. Every productive acyclic restriction step visits a named type, so the count alone suffices and either neighboring terminating iteration count visits the identical chain.")]
            0..self.schema.complex_derivation_walk_limit()
        {
            let Some(d) = &cur.derivation else {
                // #[gamma::skip(loop.break_to_continue, tag="equivalent", reason="No derivation leaves cur and the output unchanged; every remaining bounded iteration repeats this same effect-free check.")]
                break;
            };
            if d.method != DerivationMethod::Restriction {
                // #[gamma::skip(loop.break_to_continue, tag="equivalent", reason="An extension step leaves cur and the output unchanged; continuing only repeats this check within the fixed named-type walk bound.")]
                break;
            }
            let (ns, local) = super::super::schema::reference_parts(&d.base);
            let Some(base) = self.schema.complex_type_by(ns, local) else {
                // #[gamma::skip(loop.break_to_continue, tag="equivalent", reason="A missing base leaves cur and the output unchanged; continuing repeats this same side-effect-free lookup within the fixed walk bound.")]
                break;
            };
            if let Content::Elements(g) = &base.content {
                let mut base_wildcards = Vec::new();
                self.flatten(g, &mut out, &mut base_wildcards);
            }
            cur = base;
        }
        let out = Arc::new(out);
        self.restriction_base_cache
            .borrow_mut()
            .insert(key, Arc::clone(&out));
        out
    }

    #[expect(
        clippy::too_many_lines,
        reason = "content assignment and bounded fallback matching share diagnostics"
    )]
    /// Validate the children of `node` against `group`. `rejected` means that the model's automaton
    /// already proved the children do not match, so only the diagnostics remain to be found.
    pub(super) fn check_content_model(
        &mut self,
        node: NodeRef<'s, N>,
        group: &Group,
        open_content: Option<&OpenContent>,
        base_decls: &BTreeMap<String, ElementDecl>,
        rejected: bool,
        path: Path<'_>,
    ) {
        let children = ContentChildren::new(
            Rc::clone(&self.child_scratch),
            node,
            group
                .particles
                .len()
                .saturating_mul(
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "This multiplier only reserves child scratch capacity; iteration independently determines every child and its position.")]
                    // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "This multiplier only reserves child scratch capacity; iteration independently determines every child and its position.")]
                    // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "This multiplier only reserves child scratch capacity; iteration independently determines every child and its position.")]
                    2,
                )
                .clamp(
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "This lower bound only reserves child scratch capacity; it does not constrain child count or charge validation work.")]
                    // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "This lower bound only reserves child scratch capacity; it does not constrain child count or charge validation work.")]
                    // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "This lower bound only reserves child scratch capacity; it does not constrain child count or charge validation work.")]
                    // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Zero is only an initial scratch reservation bound; the complete child iterator independently fills the vector")]
                    8,
                    // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "127, 128 and 129 are bounded initial scratch allocation limits and do not constrain the complete child iteration")]
                    128,
                ),
        );

        // 1) Type-validate each child. When the content model deterministically assigns every child
        //    to a particle (the common, UPA-guaranteed case with no open content), validate each
        //    child against the term it *structurally* matched — positionally correct for same-named
        //    local elements and for an element competing with a content wildcard. Otherwise fall back
        //    to by-name attribution, accepting/validating through a content wildcard as before.
        let model = self.flattened_model(group);
        let by_name = &model.0;
        // The content model's own wildcards are cached; an `open_content` wildcard is per-call, so it
        // is appended by iteration rather than by cloning the cached vector.
        let open_wildcard = open_content.map(|open| &open.wildcard);
        // Element declarations in this content model are the `##definedSibling` set for any element
        // wildcard it contains; install it for the duration of matching (restored on return).
        let prev_siblings = self.sib_names.replace(Arc::clone(&model.2));
        // The structural assignment is used only without open content. `assign_group` routes a
        // declared-name child to a content wildcard only when its local particle is exhausted
        // (over-count). Such a surplus child is assessed against the wildcard's governing (global)
        // type, and — under the XSD 1.1 "tighter matching rule for EDC" (§3.8.6, cos-element-
        // consistent, Bugzilla 12130) — its governing type must additionally be validly derived
        // from the type of any same-named local element declaration in this content model. XSTS
        // edcWildcard/s3_8_6ii01 fails the global integer on value; s3_8_6v01 is invalid purely
        // because global `integer` is not derived from local `string`; Wild/wild064.n1 fails
        // because global `decimal` is not derived from local `integer`.
        let assignment = if rejected {
            None
        } else if let Some(open) = open_content {
            let mut out: Vec<ChildMatch> = Vec::with_capacity(children.len());
            self.assign_open_content(group, &children, open, &mut out)
                .then_some(out)
        } else {
            let mut out: Vec<ChildMatch> = Vec::with_capacity(children.len());
            match self.assign_group(group, &children, 0, &mut out) {
                Some(end) if end == children.len() => Some(out),
                _ => None,
            }
        };
        if self.resource_failed() {
            self.restore_resource_failure();
            self.sib_names = prev_siblings;
            return;
        }
        if let Some(assignment) = assignment {
            self.assess_assigned_children(&children, &assignment, by_name, base_decls, path);
            self.sib_names = prev_siblings;
            return;
        }
        // With open content, an element that matches a declared name but exceeds that name's maximum
        // occurrences in the declared model is *over-count*: it is not consumed by the model and must
        // instead be attributed to the open-content wildcard (XSD 1.1 §3.4.4; XSTS Open/open047.v3 —
        // a second `b` beyond the declared `b?` is skip-validated open content, not the declared int).
        let declared_max = open_content.map(|_| self.open_content_max_occurrences(group));
        let mut seen: BTreeMap<CompactString, u32> = BTreeMap::new();
        let mut disallowed_child = false;
        for (child, name, key) in children.iter() {
            if self.resource_failed() {
                self.restore_resource_failure();
                self.sib_names = prev_siblings;
                return;
            }
            let child_path = Path::Child(&path, name);
            let over_count = matches!(
                declared_max
                    .as_ref()
                    .and_then(|maxes| maxes.get(key.as_str())),
                Some(Some(m)) if seen.get(key.as_str()).copied().unwrap_or(0) >= *m
            );
            if let Some(decl) = by_name.get(key.as_str()).filter(|_| !over_count) {
                self.check_element(NodeRef::new(self.doc, *child), decl, child_path);
                *seen.entry(key.clone()).or_default() += 1;
            } else if let Some(w) = model
                .1
                .iter()
                .chain(open_wildcard)
                .find(|w| self.child_allowed_by_wildcard(w, NodeRef::new(self.doc, *child)))
            {
                self.validate_wildcard_child(
                    w,
                    NodeRef::new(self.doc, *child),
                    name,
                    child_path,
                    path,
                );
            } else {
                disallowed_child = true;
                self.err(
                    ValidationErrorCategory::ContentModel,
                    path,
                    &format!("element '{name}' is not allowed here"),
                );
            }
        }

        // 2) Structural match (order + occurrences) over the recursive particle tree.
        let structural_ok = if disallowed_child || rejected {
            // No occurrence split can admit a child rejected by every declaration and wildcard, or
            // children that the exact automaton rejected.
            false
        } else if let Some(open) = open_content {
            self.open_content_structural_match(group, &children, open)
        } else {
            // The greedy matcher handles the vast majority of models in linear time; only when it
            // fails AND the model contains a repeatable sub-group (the shape it cannot handle) do we
            // try a uniform forward plan before the backtracking reachability matcher, bounded so the
            // (rare) fallback cannot dominate validation cost (XSTS ComplexType_w3c/ctZ006,ctZ009).
            if matches!(self.match_group(group, &children, 0), Some(end) if end == children.len()) {
                true
            } else if group_has_repeatable_subgroup(group) {
                if let Some(plan) = self.uniform_repeat_plan(group) {
                    let Ok(matched) = self.uniform_repeat_match(
                        group,
                        &children,
                        plan,
                        self.uniform_repeat_steps,
                    ) else {
                        self.err(
                            ValidationErrorCategory::ResourceLimit,
                            path,
                            "content-model matching limit exceeded",
                        );
                        // #[gamma::skip(stmt.delete_assign, tag="equivalent", reason="The immediately preceding err permanently records an operational resource failure. No later element is assessed and the failed assessment publishes no PSVI; sibling-name scratch cannot affect the returned first resource error before this Checker is dropped.")]
                        self.sib_names = prev_siblings;
                        return;
                    };
                    matched
                } else if self.content_model_definitely_rejects(group, &children, by_name) {
                    false
                } else {
                    let reachable = (children.len() <= 512)
                        .then(|| self.group_reachable(group, &children, 0))
                        .flatten();
                    let Some(reachable) = reachable else {
                        let message = if self.validation_work.get() == 0 {
                            VALIDATION_WORK_LIMIT
                        } else {
                            "content-model backtracking limit exceeded"
                        };
                        self.err(ValidationErrorCategory::ResourceLimit, path, message);
                        self.sib_names = prev_siblings;
                        return;
                    };
                    reachable.contains(children.len())
                }
            } else {
                false
            }
        };
        if self.resource_failed() {
            self.restore_resource_failure();
            self.sib_names = prev_siblings;
            return;
        }
        if !structural_ok {
            // Emit actionable per-name occurrence / choice diagnostics where possible, falling back
            // to a generic message only when the failure is purely one of element ordering.
            let mut counts: BTreeMap<CompactString, u32> = BTreeMap::new();
            for (_, _, key) in children.iter() {
                *counts.entry(key.clone()).or_default() += 1;
            }
            let before = self.entries.len();
            let available = self.validation_work.get();
            self.diagnose(group, &counts, path);
            if available > 0 && self.validation_work.get() == 0 {
                self.err(
                    ValidationErrorCategory::ResourceLimit,
                    path,
                    VALIDATION_WORK_LIMIT,
                );
            } else if self.entries.len() == before {
                let matched = self.match_group(group, &children, 0);
                if self.resource_failed() {
                    // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                    self.restore_resource_failure();
                    self.sib_names = prev_siblings;
                    return;
                }
                match matched.and_then(|end| children.get(end)) {
                    Some((_, name, _)) => self.err(
                        ValidationErrorCategory::ContentModel,
                        path,
                        &format!("unexpected element '{name}' (does not fit the content model)"),
                    ),
                    _ => self.err(
                        ValidationErrorCategory::ContentModel,
                        path,
                        "element content does not match its content model",
                    ),
                }
            }
        }
        self.sib_names = prev_siblings;
    }

    fn uniform_repeat_plan(&self, group: &Group) -> Option<UniformRepeat> {
        let key = ptr::from_ref(group) as usize;
        if let Some(plan) = self.schema.preparation.uniform_repeats.get(&key) {
            return Some(*plan);
        }
        if let Some(plan) = self.uniform_repeat_cache.borrow().get(&key) {
            return *plan;
        }
        let plan = UniformRepeat::compile(group);
        self.uniform_repeat_cache.borrow_mut().insert(
            // #[gamma::skip(expr.increment, expr.decrement, tag="equivalent", reason="Group addresses are aligned, nonzero live pointers. Offsetting only this insertion key makes every later aligned lookup miss without aliasing another group; the same pure UniformRepeat compiler recomputes the identical plan and overwrites the same unused slot.")]
            key, plan,
        );
        plan
    }

    fn uniform_repeat_match(
        &self,
        group: &Group,
        children: &[(NodeHandle, &str, CompactString)],
        plan: UniformRepeat,
        mut remaining: u32,
    ) -> Result<bool, ()> {
        if !children.len().is_multiple_of(plan.width)
            || u64::try_from(children.len() / plan.width).unwrap_or(
                // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "usize fits u64 on every supported pointer width, so this conversion fallback is unreachable")]
                u64::MAX,
            ) < plan.minimum
        {
            return Ok(false);
        }
        let group = plan.group(group);
        for position in 0..children.len() {
            remaining = remaining
                .checked_sub(1)
                .filter(|&left| left != 0)
                .ok_or(())?;
            let term = &group.particles[position % plan.width].term;
            if self.match_term(term, children, position) != Some(position + 1) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn content_model_definitely_rejects(
        &self,
        group: &Group,
        children: &[(NodeHandle, &str, CompactString)],
        declarations: &BTreeMap<String, ElementDecl>,
    ) -> bool {
        let mut counts = BTreeMap::new();
        for (_, _, name) in children {
            *counts.entry(name.as_str()).or_insert(0_u64) += 1;
        }
        let mut budget = MAX_REJECTION_STEPS;
        self.group_may_cover_counts(
            group,
            u64::try_from(children.len()).unwrap_or(
                // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "usize fits u64 on every supported pointer width, so this conversion fallback is unreachable")]
                u64::MAX,
            ),
            &counts,
            declarations,
            &mut budget,
        ) == Some(false)
    }

    /// Bounds ignore order. A choice still needs one branch to cover the complete multiset;
    /// repeated groups deliberately lose that exclusivity because successive choices may differ.
    fn group_may_cover_counts(
        &self,
        group: &Group,
        total: u64,
        counts: &BTreeMap<&str, u64>,
        declarations: &BTreeMap<String, ElementDecl>,
        budget: &mut u32,
    ) -> Option<bool> {
        if !counts_fit_bounds(total, counts, declarations, |name| {
            self.group_count_bounds(group, name, budget)
        })? {
            return Some(false);
        }
        match group.compositor {
            Compositor::Choice if !group.particles.is_empty() => {
                for particle in &group.particles {
                    if self.particle_may_cover_counts(
                        particle,
                        total,
                        counts,
                        declarations,
                        budget,
                    )? {
                        return Some(true);
                    }
                }
                Some(false)
            }
            Compositor::Sequence | Compositor::All if group.particles.len() == 1 => self
                .particle_may_cover_counts(
                    &group.particles[0],
                    total,
                    counts,
                    declarations,
                    budget,
                ),
            _ => Some(true),
        }
    }

    fn particle_may_cover_counts(
        &self,
        particle: &Particle,
        total: u64,
        counts: &BTreeMap<&str, u64>,
        declarations: &BTreeMap<String, ElementDecl>,
        budget: &mut u32,
    ) -> Option<bool> {
        if !counts_fit_bounds(total, counts, declarations, |name| {
            self.particle_count_bounds(particle, name, budget)
        })? {
            return Some(false);
        }
        if (total != 0 || particle.min_occurs != 0)
            && matches!(particle.max_occurs, MaxOccurs::Bounded(1))
            && let Term::Group(group) = &particle.term
        {
            return self.group_may_cover_counts(group, total, counts, declarations, budget);
        }
        Some(true)
    }

    fn group_count_bounds(
        &self,
        group: &Group,
        name: Option<&str>,
        budget: &mut u32,
    ) -> Option<CountBounds> {
        *budget = budget.checked_sub(1)?;
        let choice = group.compositor == Compositor::Choice;
        let mut result = if choice && !group.particles.is_empty() {
            (u64::MAX, Some(0_u64))
        } else {
            (0, Some(0))
        };
        for particle in &group.particles {
            let bounds = self.particle_count_bounds(particle, name, budget)?;
            result = if choice {
                (
                    result.0.min(bounds.0),
                    result.1.zip(bounds.1).map(|(a, b)| a.max(b)),
                )
            } else {
                (
                    result.0.saturating_add(bounds.0),
                    result.1.zip(bounds.1).and_then(|(a, b)| a.checked_add(b)),
                )
            };
        }
        Some(result)
    }

    fn particle_count_bounds(
        &self,
        particle: &Particle,
        name: Option<&str>,
        budget: &mut u32,
    ) -> Option<CountBounds> {
        *budget = budget.checked_sub(1)?;
        if matches!(particle.max_occurs, MaxOccurs::Bounded(0)) {
            return Some((0, Some(0)));
        }
        let (min, max) = match &particle.term {
            Term::Group(group) => self.group_count_bounds(group, name, budget)?,
            _ => match name {
                None => (1, Some(1)),
                Some(name) => {
                    let can_match = self.term_can_match_key(&particle.term, name);
                    let required_name = matches!(&particle.term, Term::Element(decl)
                        if is_expanded_key(name, decl.namespace.as_deref(), &decl.name)
                            && (!decl.reference || decl.block.substitution || !self.schema.has_substitution_groups()));
                    (u64::from(required_name), Some(u64::from(can_match)))
                }
            },
        };
        let max = match (max, particle.max_occurs) {
            (Some(0), _) => Some(0),
            (Some(max), MaxOccurs::Bounded(count)) => max.checked_mul(u64::from(count)),
            _ => None,
        };
        Some((min.saturating_mul(u64::from(particle.min_occurs)), max))
    }

    /// Best-effort occurrence / choice diagnostics for a content model that failed to match, to
    /// turn the generic reject into an actionable message. `counts` is the instance's per-name
    /// child-element tally.
    pub(super) fn diagnose(
        &mut self,
        group: &Group,
        counts: &BTreeMap<CompactString, u32>,
        path: Path<'_>,
    ) {
        match group.compositor {
            Compositor::Sequence | Compositor::All => {
                for particle in &group.particles {
                    self.diagnose_particle(particle, counts, path);
                }
            }
            Compositor::Choice => {
                // How many distinct element branches actually occur?
                let present: Vec<&Particle> = group
                    .particles
                    .iter()
                    .filter(|p| self.particle_present(p, counts))
                    .collect();
                if present.len() > 1 {
                    self.err(
                        ValidationErrorCategory::ContentModel,
                        path,
                        "xs:choice permits only one of its alternatives",
                    );
                } else if let Some(p) =
                    // #[gamma::skip(iter.first_to_last, tag = "equivalent", reason = "The preceding present.len() > 1 branch excludes multiple entries, so first and last select the same sole entry or both return None")]
                    present.first()
                {
                    self.diagnose_particle(p, counts, path);
                }
            }
        }
    }

    fn diagnose_particle(
        &mut self,
        particle: &Particle,
        counts: &BTreeMap<CompactString, u32>,
        path: Path<'_>,
    ) {
        match &particle.term {
            Term::Element(decl) => {
                let head = ExpandedKey::new(decl.namespace.as_deref(), &decl.name);
                let Some(count) = self.substitutable_count(&head, counts) else {
                    return;
                };
                if count < particle.min_occurs {
                    self.err(
                        ValidationErrorCategory::ContentModel,
                        path,
                        &format!(
                            "element '{}' occurs {count} time(s), fewer than the required {}",
                            decl.name, particle.min_occurs
                        ),
                    );
                } else if let MaxOccurs::Bounded(limit) = particle.max_occurs
                    && count > limit
                {
                    self.err(
                        ValidationErrorCategory::ContentModel,
                        path,
                        &format!(
                            "element '{}' occurs {count} time(s), more than the allowed {limit}",
                            decl.name
                        ),
                    );
                }
            }
            Term::Group(g) => self.diagnose(g, counts, path),
            Term::Any(_) => {}
        }
    }

    /// Whether any element named by this particle (or its subtree) occurs in the instance.
    pub(super) fn particle_present(
        &self,
        particle: &Particle,
        counts: &BTreeMap<CompactString, u32>,
    ) -> bool {
        match &particle.term {
            Term::Element(decl) => {
                let head = ExpandedKey::new(decl.namespace.as_deref(), &decl.name);
                self.substitutable_count(&head, counts)
                    .is_some_and(|count| count > 0)
            }
            Term::Group(g) => g.particles.iter().any(|p| self.particle_present(p, counts)),
            Term::Any(_) => false,
        }
    }

    /// How many children `head` or a member of its substitution group names, charging the group
    /// size to the validation allowance. `None` once the allowance is spent.
    fn substitutable_count(
        &self,
        head: &str,
        counts: &BTreeMap<CompactString, u32>,
    ) -> Option<u32> {
        if !self.schema.has_substitution_groups() {
            return Some(counts.get(head).copied().unwrap_or(0));
        }
        let names = self.schema.substitutable_names(head);
        let work = self.validation_work.get();
        let cost = u64::try_from(names.len()).unwrap_or(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "usize fits u64 on every supported pointer width, so this conversion fallback is unreachable")]
            u64::MAX,
        );
        self.validation_work.set(work.saturating_sub(cost));
        (cost < work).then(|| {
            names
                .iter()
                .map(|n| counts.get(n.as_str()).copied().unwrap_or(0))
                .sum()
        })
    }

    /// The memoized [`FlattenedModel`] for a content-model `group` (see [`Self::flatten_cache`]):
    /// its by-expanded-name declaration index, content wildcards, and sibling name set. Flattening
    /// is a pure function of the schema-owned, address-stable `group`, so the result is cached by
    /// group address and reused across every instance element that shares the content model.
    pub(super) fn flattened_model(&self, group: &Group) -> Arc<FlattenedModel> {
        let key = ptr::from_ref(group) as usize;
        if let Some(model) = self.schema.preparation.flattened.get(&key) {
            return Arc::clone(model);
        }
        if let Some(model) = self.flatten_cache.borrow().get(&key) {
            return Arc::clone(model);
        }
        let mut by_name: BTreeMap<String, ElementDecl> = BTreeMap::new();
        let mut wildcards: Vec<Wildcard> = Vec::new();
        self.flatten(group, &mut by_name, &mut wildcards);
        wildcards.shrink_to_fit();
        let sib: Arc<BTreeSet<String>> = Arc::new(by_name.keys().cloned().collect());
        let model = Arc::new((by_name, wildcards, sib));
        self.flatten_cache
            .borrow_mut()
            .insert(key, Arc::clone(&model));
        model
    }

    pub(super) fn open_content_max_occurrences(&self, group: &Group) -> Arc<OccurrenceMaxima> {
        let key = ptr::from_ref(group) as usize;
        if let Some(maxes) = self.schema.preparation.occurrences.get(&key) {
            return Arc::clone(maxes);
        }
        if let Some(maxes) = self.open_content_max_cache.borrow().get(&key) {
            return Arc::clone(maxes);
        }
        let maxes = Arc::new(max_occurrences_by_name(group));
        self.open_content_max_cache
            .borrow_mut()
            .insert(key, Arc::clone(&maxes));
        maxes
    }

    /// Collect every element declaration reachable in the content model keyed by the name that may
    /// appear in the instance (including substitution-group members), plus any content wildcards.
    pub(super) fn flatten(
        &self,
        group: &Group,
        by_name: &mut BTreeMap<String, ElementDecl>,
        wildcards: &mut Vec<Wildcard>,
    ) {
        for p in &group.particles {
            match &p.term {
                Term::Element(decl) => {
                    let decl_key = expanded_key(decl.namespace.as_deref(), &decl.name);
                    // A recursive placeholder (a self-referential `<xs:element ref>` whose type was
                    // stubbed with a lenient `anyType` to break the compile-time cycle) is resolved
                    // to the fully-compiled global element of the same name, so a recursively-defined
                    // content model is validated to the instance's actual depth (the global's own
                    // content contains the placeholder one level down, so recursion unfolds lazily,
                    // one level per instance element).
                    let resolved = if decl.recursive || decl.reference {
                        self.schema.elements.get(&decl_key).unwrap_or(decl)
                    } else {
                        decl
                    };
                    by_name
                        .entry(decl_key.clone())
                        .or_insert_with(|| resolved.clone());
                    if !decl.block.substitution {
                        for member in self.schema.substitutable_names(&decl_key) {
                            // An abstract element cannot appear in an instance, so it is excluded
                            // from the ·actual substitution group·; it must not shadow a concrete
                            // (e.g. local) same-named declaration elsewhere in the content model
                            // (XSTS substitution-groups/sg-abstract-upa).
                            if member != decl_key
                                && let Some(md) = self.schema.elements.get(&member)
                                && !md.is_abstract
                            {
                                by_name.entry(member).or_insert_with(|| md.clone());
                            }
                        }
                    }
                }
                Term::Group(g) => self.flatten(g, by_name, wildcards),
                Term::Any(w) => wildcards.push(w.clone()),
            }
        }
    }

    pub(super) fn group_can_match_key(&self, group: &Group, key: &str) -> bool {
        group
            .particles
            .iter()
            .any(|particle| self.term_can_match_key(&particle.term, key))
    }

    pub(super) fn term_can_match_key(&self, term: &Term, key: &str) -> bool {
        match term {
            Term::Element(decl) => {
                is_expanded_key(key, decl.namespace.as_deref(), &decl.name)
                    || (self.schema.has_substitution_groups()
                        && self.schema.can_substitute(
                            &ExpandedKey::new(decl.namespace.as_deref(), &decl.name),
                            key,
                        ))
            }
            Term::Group(group) => self.group_can_match_key(group, key),
            Term::Any(w) => {
                wildcard_allows_key(w, key, self.schema, WildKind::Element, self.sibling_names())
            }
        }
    }

    /// The set of child positions reachable after matching `group` starting at `pos`, exploring all
    /// occurrence splits (an NFA-style backtracking matcher). Unlike the greedy [`match_group`], this
    /// finds a match even when an inner repeatable particle must consume *fewer* children so an outer
    /// occurrence bound can be met — e.g. `sequence{2,∞}[element{1,∞}]` matching two elements (XSTS
    /// `ComplexType_w3c/ctZ006,ctZ009`). Memoized by `(group, pos)` to stay polynomial. Used for the
    /// top-level content-model acceptance test, only when the greedy matcher has already failed.
    /// The work is charged to the validation's shared allowance.
    fn group_reachable(
        &self,
        group: &Group,
        children: &[(NodeHandle, &str, CompactString)],
        pos: usize,
    ) -> Option<ReachPositions> {
        let mut memo = ReachMemo {
            work: self.validation_work.get(),
            ..ReachMemo::default()
        };
        let result = self.group_reachable_memo(group, children, pos, &mut memo);
        self.validation_work.set(memo.work);
        (memo.budget > 0).then_some(result)
    }

    fn group_reachable_memo(
        &self,
        group: &Group,
        children: &[(NodeHandle, &str, CompactString)],
        pos: usize,
        memo: &mut ReachMemo,
    ) -> ReachPositions {
        let key = (ptr::from_ref(group) as usize, pos);
        if let Some(hit) = memo.groups.get(&key).cloned() {
            return if memo.charge_positions(hit.len()) {
                hit
            } else {
                ReachPositions::default()
            };
        }
        if !memo.charge() {
            return ReachPositions::default();
        }
        let result = match group.compositor {
            Compositor::Sequence => {
                let mut cur = ReachPositions::from([pos]);
                for particle in &group.particles {
                    // An empty frontier stays empty through the remaining particles (each one only
                    // maps positions already in it), so no early exit is needed here.
                    let mut next = ReachPositions::default();
                    for &p in &cur {
                        let reached = self.particle_reachable(particle, children, p, memo);
                        if !memo.charge_positions(reached.len()) {
                            return ReachPositions::default();
                        }
                        next.extend(reached);
                    }
                    cur = next;
                }
                cur
            }
            Compositor::Choice => {
                let mut set = ReachPositions::default();
                for particle in &group.particles {
                    let reached = self.particle_reachable(particle, children, pos, memo);
                    if !memo.charge_positions(reached.len()) {
                        return ReachPositions::default();
                    }
                    set.extend(reached);
                }
                set
            }
            // `all` is unordered; the greedy matcher already explores it soundly.
            Compositor::All => self.match_all(group, children, pos).into_iter().collect(),
        };
        if !memo.charge_positions(result.len()) {
            return ReachPositions::default();
        }
        memo.groups.insert(key, result.clone());
        result
    }

    /// The set of positions reachable after matching `particle` (its term repeated within its
    /// occurrence bounds) starting at `pos`, exploring every occurrence count.
    fn particle_reachable(
        &self,
        particle: &Particle,
        children: &[(NodeHandle, &str, CompactString)],
        pos: usize,
        memo: &mut ReachMemo,
    ) -> ReachPositions {
        let key = (ptr::from_ref(particle) as usize, pos);
        if let Some(hit) = memo.particles.get(&key).cloned() {
            return if memo.charge_positions(hit.len()) {
                hit
            } else {
                ReachPositions::default()
            };
        }
        if !memo.charge() {
            return ReachPositions::default();
        }
        let mut result = ReachPositions::default();
        // `pos` itself is a valid end when the particle can be satisfied without consuming any child:
        // either it is optional (`minOccurs="0"`), or its term can match *empty* here (e.g. a
        // required group wrapping only `minOccurs="0"` particles — a base `sequence(any*)` merged by
        // a complexContent extension), in which case the required occurrences are all empty matches
        // and do not advance the position (XSTS ibmData/S3_12/s3_12v09).
        if particle.min_occurs == 0
            || self
                .term_reachable(&particle.term, children, pos, memo)
                .contains(pos)
        {
            result.insert(pos);
        }
        let mut frontier = ReachPositions::from([pos]);
        let mut count = 0_u32;
        // Once `count` has reached `min_occurs` every further layer is simply accumulated, so the
        // remaining work is a plain transitive closure and each position needs expanding only once.
        // Without this the layered walk re-expanded the same positions on every layer, which is what
        // made the fallback super-cubic in the child count (C10).
        let mut expanded = ReachPositions::default();
        while
        // #[gamma::skip(logical.and_remove_right, tag = "timeout", reason = "Unbounded particles must stop when the reachable-position frontier is empty.")]
        // #[gamma::skip(logical.and_to_or, tag = "timeout", reason = "Either unbounded occurrences or a nonempty frontier alone cannot guarantee termination.")]
        particle.max_occurs.allows(count + 1) && !frontier.is_empty() {
            let accumulating = count >= particle.min_occurs;
            let mut next = ReachPositions::default();
            for &p in &frontier {
                if accumulating && !expanded.insert(p) {
                    continue;
                }
                if !memo.charge() {
                    return ReachPositions::default();
                }
                let reached = self.term_reachable(&particle.term, children, p, memo);
                if !memo.charge_positions(reached.len()) {
                    return ReachPositions::default();
                }
                for e in reached {
                    // Only advancing matches extend the count; an empty inner match cannot loop,
                    // but it lets every remaining required occurrence match empty at `p`.
                    if e > p {
                        next.insert(e);
                    } else {
                        result.insert(p);
                    }
                }
            }
            // An empty frontier ends the walk through the `while` condition below, so no early exit
            // is needed here.
            count += 1;
            if count >= particle.min_occurs {
                if !memo.charge_positions(next.len()) {
                    return ReachPositions::default();
                }
                result.extend(&next);
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The reachability frontier must advance to the next generation to terminate unbounded particles.")]
            frontier = next;
        }
        if !memo.charge_positions(result.len()) {
            return ReachPositions::default();
        }
        memo.particles.insert(key, result.clone());
        result
    }

    /// The set of positions reachable after matching one occurrence of `term` starting at `pos`.
    fn term_reachable(
        &self,
        term: &Term,
        children: &[(NodeHandle, &str, CompactString)],
        pos: usize,
        memo: &mut ReachMemo,
    ) -> ReachPositions {
        match term {
            Term::Element(_) | Term::Any(_) => {
                self.match_term(term, children, pos).into_iter().collect()
            }
            Term::Group(g) => self.group_reachable_memo(g, children, pos, memo),
        }
    }

    /// Match one occurrence of a group starting at `pos`; return the end position on success.
    pub(super) fn match_group(
        &self,
        group: &Group,
        children: &[(NodeHandle, &str, CompactString)],
        pos: usize,
    ) -> Option<usize> {
        #[cfg(test)]
        GROUP_MATCHES.with(|count| count.set(count.get() + 1));
        match group.compositor {
            Compositor::Sequence => {
                let mut p = pos;
                for particle in &group.particles {
                    if !self.charge_validation_work(1) {
                        return None;
                    }
                    p = self.match_particle(particle, children, p)?;
                }
                Some(p)
            }
            Compositor::Choice => {
                // Prefer an alternative that consumes at least one child; else an empty match.
                let mut empty_ok = false;
                for particle in &group.particles {
                    if !self.charge_validation_work(1) {
                        return None;
                    }
                    if let Some(end) = self.match_particle(particle, children, pos) {
                        if end > pos {
                            return Some(end);
                        }
                        empty_ok = true;
                    } else if self.resource_failed() {
                        return None;
                    }
                }
                empty_ok.then_some(pos)
            }
            Compositor::All => self.match_all(group, children, pos),
        }
    }

    fn match_all(
        &self,
        group: &Group,
        children: &[(NodeHandle, &str, CompactString)],
        pos: usize,
    ) -> Option<usize> {
        // A `<xs:group ref>` to an `<xs:all>` nested inside an enclosing `<xs:all>` (XSD 1.1) is
        // merged: its members join the enclosing all-group so they may interleave freely with the
        // outer members, rather than having to match as a contiguous run (XSTS All/all007). The type
        // validation flatten already descends into the nested group, so only structural matching
        // needs this.
        let all = self.flattened_all_particles(group);
        let particles = all.particles(group);
        let mut used = VecScratch::new(Rc::clone(&self.all_counts_scratch));
        used.resize(
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Only indices from particles.enumerate are read or written, and final checks zip with particles; one extra zero counter is never observed")]
            particles.len(),
            0,
        );
        let mut p = pos;
        if let Some(by_name) = &all.by_name {
            while let Some((child, _, key)) = children.get(p) {
                if !self.charge_validation_work(1) {
                    return None;
                }
                let Some(&index) = by_name.get(key) else {
                    // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "Continuing on an unknown all-group child repeats the same input position")]
                    break;
                };
                let particle = &particles[index];
                if
                // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "The all-group index maps each exact declaration key to its own particle; element_particle_accepts immediately accepts that same expanded key")]
                !particle.max_occurs.allows(used[index] + 1)
                    || !self.element_particle_matches(
                        direct_element_decl(&particle.term),
                        key,
                        NodeRef::new(self.doc, *child),
                    )
                {
                    // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "The rejected all-group child does not advance the input position.")]
                    break;
                }
                used[index] += 1;
                p += 1;
            }
        } else {
            'outer: loop {
                for (i, particle) in particles.iter().enumerate() {
                    if !self.charge_validation_work(1) {
                        return None;
                    }
                    if !particle.max_occurs.allows(used[i] + 1) {
                        continue;
                    }
                    if let Some(end) = self.match_term(&particle.term, children, p)
                        && end > p
                    {
                        used[i] += 1;
                        p = end;
                        continue 'outer;
                    }
                    if self.resource_failed() {
                        return None;
                    }
                }
                // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "timeout", reason = "No particle matched; repeating the outer loop cannot advance.")]
                break;
            }
        }
        for (particle, count) in particles.iter().zip(used.iter()) {
            if !self.charge_validation_work(1) {
                return None;
            }
            if *count < particle.min_occurs {
                return None;
            }
        }
        Some(p)
    }

    pub(super) fn flattened_all_particles(&self, group: &Group) -> Arc<AllParticles> {
        let key = ptr::from_ref(group) as usize;
        if let Some(particles) = self.schema.preparation.all_particles.get(&key) {
            return Arc::clone(particles);
        }
        if let Some(particles) = self.all_particles_cache.borrow().get(&key) {
            return Arc::clone(particles);
        }
        let particles = Arc::new(AllParticles::new(group));
        self.all_particles_cache
            .borrow_mut()
            .insert(key, Arc::clone(&particles));
        particles
    }

    /// Match a particle (its term repeated within its occurrence bounds), greedily.
    fn match_particle(
        &self,
        particle: &Particle,
        children: &[(NodeHandle, &str, CompactString)],
        pos: usize,
    ) -> Option<usize> {
        let mut p = pos;
        let mut count = 0_u32;
        while particle.max_occurs.allows(count + 1) {
            if !self.charge_validation_work(1) {
                return None;
            }
            match self.match_term(&particle.term, children, p) {
                Some(end) if
                // #[gamma::skip(match_guard.always_true, relational.gt_to_ge, tag = "timeout", reason = "An empty match cannot be treated as progress in unbounded repetition.")]
                end > p => {
                    p = end;
                    count += 1;
                }
                // An empty match (e.g. a nullable inner group) satisfies any remaining required
                // occurrences up to `min_occurs`, then stops because it makes no forward progress.
                Some(end) => {
                    count = count
                        .saturating_add(
                            // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "Immediately followed by break, and the only subsequent read checks count >= particle.min_occurs, which x.max(particle.min_occurs) satisfies for any x")]
                            1,
                        )
                        .max(particle.min_occurs);
                    let _ = end;
                    break;
                }
                None => {
                    if self.resource_failed() {
                        return None;
                    }
                    // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "An unsuccessful match cannot advance this repetition.")]
                    break;
                }
            }
        }
        (count >= particle.min_occurs).then_some(p)
    }

    /// Match exactly one occurrence of a term at `pos`.
    fn match_term(
        &self,
        term: &Term,
        children: &[(NodeHandle, &str, CompactString)],
        pos: usize,
    ) -> Option<usize> {
        match term {
            Term::Element(decl) => {
                let (child, _, key) = children.get(pos)?;
                self.element_particle_matches(decl, key, NodeRef::new(self.doc, *child))
                    .then_some(pos + 1)
            }
            Term::Any(w) => {
                let (child, _, _) = children.get(pos)?;
                self.child_allowed_by_wildcard(w, NodeRef::new(self.doc, *child))
                    .then_some(pos + 1)
            }
            Term::Group(g) => self.match_group(g, children, pos),
        }
    }

    /// Structural analogue of [`Self::match_group`] that, on a full match, records **which term
    /// consumed each child** (the particle→child assignment). Under Unique Particle Attribution this
    /// assignment is unique, so type validation can follow the *structural* match instead of a
    /// by-name lookup — correct for two same-named local elements that differ by position and for an
    /// element that competes with a content wildcard. Returns the end position and appends one
    /// [`ChildMatch`] per consumed child to `out`; the caller uses the assignment only when it
    /// covers every child (else it falls back to by-name attribution). Occurrence splits that need
    /// backtracking (a repeatable sub-group) are not explored here — the greedy leftmost parse
    /// suffices for the deterministic models this is used on, and any residue falls back.
    ///
    /// **Rollback invariant.** Every entry point of this family — [`Self::assign_group`],
    /// [`Self::assign_all`], [`Self::assign_particle`] and [`Self::assign_term`] — leaves `out`
    /// exactly as it found it unless it returns an *advancing* `Some(end)` with `end > pos`. A
    /// `None` return and a non-advancing `Some(pos)` both restore it. That is what keeps `out`
    /// aligned one-entry-per-consumed-child, which [`Self::assess_assigned_children`] relies on when
    /// it zips the assignment against the children; callers therefore need no rollback of their own
    /// around a failed or empty attempt.
    fn assign_group<'m>(
        &self,
        group: &'m Group,
        children: &[(NodeHandle, &str, CompactString)],
        pos: usize,
        out: &mut Vec<ChildMatch<'m>>,
    ) -> Option<usize>
    where
        's: 'm,
    {
        match group.compositor {
            Compositor::Sequence => {
                let start = out.len();
                let mut p = pos;
                for particle in &group.particles {
                    if !self.charge_validation_work(1) {
                        out.truncate(start);
                        return None;
                    }
                    let Some(end) = self.assign_particle(particle, children, p, out) else {
                        out.truncate(start);
                        return None;
                    };
                    p = end;
                }
                Some(p)
            }
            Compositor::Choice => {
                for particle in &group.particles {
                    if !self.charge_validation_work(1) {
                        return None;
                    }
                    // A branch that fails, or that matches without advancing, leaves `out` exactly
                    // as it found it (see the rollback invariant above), so no rollback is needed.
                    if let Some(end) = self.assign_particle(particle, children, pos, out)
                        && end > pos
                    {
                        return Some(end);
                    }
                    if self.resource_failed() {
                        return None;
                    }
                }
                // An empty match is permitted when some branch accepts the empty string.
                for particle in &group.particles {
                    if !self.charge_validation_work(1) {
                        return None;
                    }
                    if
                    // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "particle_matches_empty is pure and begins with `if particle.min_occurs == 0 { return true; }`")]
                    particle.min_occurs == 0 || particle_matches_empty(particle) {
                        return Some(pos);
                    }
                }
                None
            }
            Compositor::All => self.assign_all(group, children, pos, out),
        }
    }

    /// An `all` group's assignment: greedily attribute each child to the first all-member that can
    /// still occur, mirroring [`Self::match_all`]. Nested all-group refs (which `match_all` merges by
    /// flattening) are matched as a contiguous run here; when that diverges from the flattened
    /// interleave the assignment simply fails and the caller falls back to by-name (all-group member
    /// names are unique, so by-name is already correct there).
    fn assign_all<'m>(
        &self,
        group: &'m Group,
        children: &[(NodeHandle, &str, CompactString)],
        pos: usize,
        out: &mut Vec<ChildMatch<'m>>,
    ) -> Option<usize>
    where
        's: 'm,
    {
        let particles = &group.particles;
        let start = out.len();
        let mut used = VecScratch::new(Rc::clone(&self.all_counts_scratch));
        used.resize(
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Only indices from particles.enumerate are read or written, and final checks zip with particles; one extra zero counter is never observed")]
            particles.len(),
            0,
        );
        let mut p = pos;
        // The name index uses the group's own indices only when nothing was inlined; nested
        // all-group references still take the existing assignment fallback.
        let all = self.flattened_all_particles(group);
        if let Some(by_name) = &all.by_name
            && all.flattened.is_none()
        {
            while let Some((_, _, key)) = children.get(p) {
                if !self.charge_validation_work(1) {
                    out.truncate(start);
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Option::default() is identically None")]
                    return None;
                }
                let Some(&index) = by_name.get(key) else {
                    // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "Continuing on an unknown all-group assignment repeats the same input position")]
                    break;
                };
                let particle = &particles[index];
                if !particle.max_occurs.allows(used[index] + 1) {
                    // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "Continuing after an exhausted all-group particle repeats the same input position")]
                    break;
                }
                // The indexed key belongs to this direct element, so assign_term must consume it.
                let end = self
                    .assign_term(&particle.term, children, p, out)
                    .expect("indexed direct element must match its own key");
                debug_assert_eq!(
                    end,
                    p + 1,
                    "a direct indexed element must consume exactly one child"
                );
                used[index] += 1;
                p = end;
            }
        } else {
            'outer: loop {
                for (i, particle) in particles.iter().enumerate() {
                    if !self.charge_validation_work(1) {
                        out.truncate(start);
                        return None;
                    }
                    if !particle.max_occurs.allows(used[i] + 1) {
                        continue;
                    }
                    let mark = out.len();
                    if let Some(end) = self.assign_term(&particle.term, children, p, out)
                        && end > p
                    {
                        used[i] += 1;
                        p = end;
                        continue 'outer;
                    }
                    if self.resource_failed() {
                        out.truncate(start);
                        return None;
                    }
                    // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "assign_term satisfies the rollback invariant: failed or non-advancing attempts append nothing, so out already has exactly mark entries here.")]
                    out.truncate(mark);
                }
                // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "timeout", reason = "No all-group particle matched; another iteration cannot advance.")]
                break;
            }
        }
        for (particle, count) in particles.iter().zip(used.iter()) {
            if !self.charge_validation_work(1) {
                out.truncate(start);
                return None;
            }
            if *count < particle.min_occurs {
                out.truncate(start);
                return None;
            }
        }
        Some(p)
    }

    fn assign_particle<'m>(
        &self,
        particle: &'m Particle,
        children: &[(NodeHandle, &str, CompactString)],
        pos: usize,
        out: &mut Vec<ChildMatch<'m>>,
    ) -> Option<usize>
    where
        's: 'm,
    {
        let start = out.len();
        let mut p = pos;
        let mut count = 0_u32;
        while particle.max_occurs.allows(count + 1) {
            if !self.charge_validation_work(1) {
                out.truncate(start);
                return None;
            }
            match self.assign_term(&particle.term, children, p, out) {
                Some(end) if particle_position_exceeds_end(ParticleEnd::new(end), p) => {
                    p = end;
                    count += 1;
                }
                // A non-advancing or failed assignment leaves `out` exactly as it found it (see the
                // rollback invariant above), so no rollback is needed here. An empty match
                // satisfies any remaining required occurrences up to `min_occurs`, then stops
                // because it makes no forward progress.
                Some(_) => {
                    count = count
                        .saturating_add(
                            // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "Immediately followed by break, and the only subsequent read checks count >= particle.min_occurs, which x.max(particle.min_occurs) satisfies for any x")]
                            1,
                        )
                        .max(particle.min_occurs);
                    break;
                }
                None => {
                    if self.resource_failed() {
                        out.truncate(start);
                        return None;
                    }
                    // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "Continuing a failed particle assignment repeats without consuming children")]
                    // #[gamma::skip(loop.delete_break, tag = "timeout", reason = "Deleting the failed-assignment exit repeats without consuming children")]
                    break;
                }
            }
        }
        if count >= particle.min_occurs {
            Some(p)
        } else {
            out.truncate(start);
            None
        }
    }

    fn assign_term<'m>(
        &self,
        term: &'m Term,
        children: &[(NodeHandle, &str, CompactString)],
        pos: usize,
        out: &mut Vec<ChildMatch<'m>>,
    ) -> Option<usize>
    where
        's: 'm,
    {
        match term {
            Term::Element(decl) => {
                let (child, _, key) = children.get(pos)?;
                self.element_particle_matches(decl, key, NodeRef::new(self.doc, *child))
                    .then(|| {
                        out.push(ChildMatch::Element(self.resolve_matched_decl(decl, key)));
                        pos + 1
                    })
            }
            Term::Any(w) => {
                let (child, _, _) = children.get(pos)?;
                self.child_allowed_by_wildcard(w, NodeRef::new(self.doc, *child))
                    .then(|| {
                        out.push(ChildMatch::Wildcard(w));
                        pos + 1
                    })
            }
            Term::Group(g) => self.assign_group(g, children, pos, out),
        }
    }

    /// Assign children against `group` with XSD 1.1 `xs:openContent` (`interleave` or `suffix`),
    /// preferring declared particles over the open-content wildcard at the current position
    /// (§3.4.4, §3.8.4.1.3).
    pub(super) fn assign_open_content<'m>(
        &self,
        group: &'m Group,
        children: &[(NodeHandle, &str, CompactString)],
        open: &'m OpenContent,
        out: &mut Vec<ChildMatch<'m>>,
    ) -> bool
    where
        's: 'm,
    {
        let start = out.len();
        let end = match open.mode {
            OpenContentMode::Interleave => {
                self.assign_group_interleave(group, children, 0, &open.wildcard, None, out)
            }
            OpenContentMode::Suffix => self.assign_group(group, children, 0, out),
        };
        let Some(end) = end else {
            // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Both assign_group_interleave and assign_group enforce the rollback invariant and already truncate out to start on every None return")]
            out.truncate(start);
            return false;
        };
        for (child, _, _) in &children[end..] {
            if !self.child_allowed_by_wildcard(&open.wildcard, NodeRef::new(self.doc, *child)) {
                out.truncate(start);
                return false;
            }
            out.push(ChildMatch::Wildcard(&open.wildcard));
        }
        true
    }

    fn term_can_start_with(&self, term: &Term, child: NodeRef<'s, N>, key: &str) -> bool {
        match term {
            Term::Element(decl) => self.element_particle_matches(decl, key, child),
            Term::Any(w) => self.child_allowed_by_wildcard(w, child),
            Term::Group(g) => self.group_can_start_with(g, child, key),
        }
    }

    fn group_can_start_with(&self, group: &Group, child: NodeRef<'s, N>, key: &str) -> bool {
        match group.compositor {
            Compositor::Sequence => {
                for p in &group.particles {
                    // #[gamma::skip(logical.and_remove_left, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                    if !matches!(p.max_occurs, MaxOccurs::Bounded(0))
                        && self.term_can_start_with(&p.term, child, key)
                    {
                        return true;
                    }
                    // #[gamma::skip(call.replace_with_default, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                    if !particle_matches_empty(p) {
                        break;
                    }
                }
                false
            }
            Compositor::Choice | Compositor::All => group.particles.iter().any(|p| {
                !matches!(p.max_occurs, MaxOccurs::Bounded(0))
                    && self.term_can_start_with(&p.term, child, key)
            }),
        }
    }

    fn follow_can_start_with(
        &self,
        mut follow: Option<&Follow<'_, '_>>,
        child: NodeRef<'s, N>,
        key: &str,
    ) -> bool {
        while let Some(node) = follow {
            let mut blocked = false;
            for p in node.slice {
                if !matches!(p.max_occurs, MaxOccurs::Bounded(0))
                    && self.term_can_start_with(&p.term, child, key)
                {
                    return true;
                }
                if !node.optional && !particle_matches_empty(p) {
                    blocked = true;
                    break;
                }
            }
            if blocked {
                return false;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
            follow = node.next;
        }
        false
    }

    fn assign_group_interleave<'m>(
        &self,
        group: &'m Group,
        children: &[(NodeHandle, &str, CompactString)],
        pos: usize,
        open_w: &'m Wildcard,
        follow: Option<&Follow<'m, '_>>,
        out: &mut Vec<ChildMatch<'m>>,
    ) -> Option<usize>
    where
        's: 'm,
    {
        match group.compositor {
            Compositor::Sequence => {
                self.assign_sequence_interleave(group, children, pos, open_w, follow, out)
            }
            Compositor::Choice => {
                self.assign_choice_interleave(group, children, pos, open_w, follow, out)
            }
            Compositor::All => {
                self.assign_all_interleave(group, children, pos, open_w, follow, out)
            }
        }
    }

    fn assign_choice_interleave<'m>(
        &self,
        group: &'m Group,
        children: &[(NodeHandle, &str, CompactString)],
        pos: usize,
        open_w: &'m Wildcard,
        follow: Option<&Follow<'m, '_>>,
        out: &mut Vec<ChildMatch<'m>>,
    ) -> Option<usize>
    where
        's: 'm,
    {
        let start = out.len();
        let mut p = pos;
        let choice_nullable = group.particles.iter().any(particle_matches_empty);
        loop {
            if let Some((child, _, key)) = children.get(p) {
                let node = NodeRef::new(self.doc, *child);
                for particle in &group.particles {
                    if !self.charge_validation_work(1) {
                        out.truncate(start);
                        return None;
                    }
                    if
                    // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "A maxOccurs=0 particle causes assign_particle_interleave to run zero loop iterations with zero work charged and return non-advancing Some(p) or None without changing resource_failed")]
                    matches!(particle.max_occurs, MaxOccurs::Bounded(0))
                        || !self.term_can_start_with(&particle.term, node, key)
                    {
                        continue;
                    }
                    if let Some(end) =
                        self.assign_particle_interleave(particle, children, p, open_w, follow, out)
                        // #[gamma::skip(relational.gt_to_ge, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                        && end > p
                    {
                        return Some(end);
                    }
                    if self.resource_failed() {
                        out.truncate(start);
                        return None;
                    }
                }
                if choice_nullable && self.follow_can_start_with(follow, node, key) {
                    return Some(p);
                }
                if self.child_allowed_by_wildcard(open_w, node) {
                    if !self.charge_validation_work(1) {
                        out.truncate(start);
                        return None;
                    }
                    out.push(ChildMatch::Wildcard(open_w));
                    p += 1;
                    continue;
                }
                out.truncate(start);
                return None;
            }
            if choice_nullable {
                return Some(p);
            }
            out.truncate(start);
            return None;
        }
    }

    fn assign_all_interleave<'m>(
        &self,
        group: &'m Group,
        children: &[(NodeHandle, &str, CompactString)],
        pos: usize,
        open_w: &'m Wildcard,
        follow: Option<&Follow<'m, '_>>,
        out: &mut Vec<ChildMatch<'m>>,
    ) -> Option<usize>
    where
        's: 'm,
    {
        let start = out.len();
        let mut p = pos;
        let mut particles = SmallVec::<[&Particle; 8]>::new();
        for_each_all_particle(&group.particles, &mut |particle| particles.push(particle));
        let mut used = VecScratch::new(Rc::clone(&self.all_counts_scratch));
        used.resize(
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Only indices from particles.enumerate are read or written; one extra zero counter is never observed")]
            particles.len(),
            0_u32,
        );
        while let Some((child, _, key)) = children.get(p) {
            let node = NodeRef::new(self.doc, *child);
            let mut matched = false;
            for (idx, &particle) in particles.iter().enumerate() {
                if !self.charge_validation_work(1) {
                    out.truncate(start);
                    return None;
                }
                if particle.max_occurs.allows(used[idx] + 1)
                    && let Some(end) = self.assign_term(&particle.term, children, p, out)
                {
                    used[idx] += 1;
                    p = end;
                    matched = true;
                    break;
                }
                // #[gamma::skip(cond.always_false, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                if self.resource_failed() {
                    out.truncate(start);
                    return None;
                }
            }
            if matched {
                continue;
            }
            let all_mins_met = particles
                .iter()
                .enumerate()
                .all(|(i, particle)| used[i] >= particle.min_occurs);
            if all_mins_met && self.follow_can_start_with(follow, node, key) {
                break;
            }
            if self.child_allowed_by_wildcard(open_w, node) {
                out.push(ChildMatch::Wildcard(open_w));
                p += 1;
                continue;
            }
            break;
        }
        for (i, particle) in particles.iter().enumerate() {
            if !self.charge_validation_work(1) {
                out.truncate(start);
                return None;
            }
            if used[i] < particle.min_occurs {
                out.truncate(start);
                return None;
            }
        }
        Some(p)
    }

    fn assign_sequence_interleave<'m>(
        &self,
        group: &'m Group,
        children: &[(NodeHandle, &str, CompactString)],
        pos: usize,
        open_w: &'m Wildcard,
        follow: Option<&Follow<'m, '_>>,
        out: &mut Vec<ChildMatch<'m>>,
    ) -> Option<usize>
    where
        's: 'm,
    {
        let start = out.len();
        let mut position = pos;
        for (index, particle) in group.particles.iter().enumerate() {
            if !self.charge_validation_work(1) {
                // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                out.truncate(start);
                return None;
            }
            let next_follow = Follow {
                slice: &group.particles[index + 1..],
                optional: false,
                next: follow,
            };
            let Some(end) = self.assign_particle_interleave(
                particle,
                children,
                position,
                open_w,
                Some(&next_follow),
                out,
            ) else {
                out.truncate(start);
                return None;
            };
            position = end;
        }
        Some(position)
    }

    fn assign_particle_interleave<'m>(
        &self,
        particle: &'m Particle,
        children: &[(NodeHandle, &str, CompactString)],
        pos: usize,
        open_w: &'m Wildcard,
        follow: Option<&Follow<'m, '_>>,
        out: &mut Vec<ChildMatch<'m>>,
    ) -> Option<usize>
    where
        's: 'm,
    {
        let start = out.len();
        let mut p = pos;
        let mut count = 0_u32;
        while particle.max_occurs.allows(count + 1) {
            if !self.charge_validation_work(1) {
                out.truncate(start);
                return None;
            }
            match &particle.term {
                Term::Element(_) | Term::Any(_) => {
                    if let Some(end) = self.assign_term(&particle.term, children, p, out) {
                        p = end;
                        count += 1;
                        continue;
                    }
                    let Some((child, _, key)) = children.get(p) else {
                        break;
                    };
                    let node = NodeRef::new(self.doc, *child);
                    if count >= particle.min_occurs && self.follow_can_start_with(follow, node, key)
                    {
                        break;
                    }
                    if self.child_allowed_by_wildcard(open_w, node) {
                        out.push(ChildMatch::Wildcard(open_w));
                        p += 1;
                        continue;
                    }
                    break;
                }
                Term::Group(g) => {
                    if let Some((child, _, key)) = children.get(p) {
                        let node = NodeRef::new(self.doc, *child);
                        if count >= particle.min_occurs
                            && !self.group_can_start_with(g, node, key)
                            && self.follow_can_start_with(follow, node, key)
                        {
                            break;
                        }
                    }
                    let repeat_follow = Follow {
                        slice: slice::from_ref(particle),
                        optional: count + 1 >= particle.min_occurs,
                        next: follow,
                    };
                    let inner_follow = if particle.max_occurs.allows(count + 2) {
                        Some(&repeat_follow)
                    } else {
                        follow
                    };
                    match self.assign_group_interleave(g, children, p, open_w, inner_follow, out) {
                        Some(end) if end > p => {
                            p = end;
                            count += 1;
                        }
                        Some(_) => {
                            count = count
                                .saturating_add(
                                    // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "Immediately followed by break, and the only subsequent read checks count >= particle.min_occurs, which x.max(particle.min_occurs) satisfies for any x")]
                                    1,
                                )
                                .max(particle.min_occurs);
                            break;
                        }
                        None => {
                            if self.resource_failed() {
                                out.truncate(start);
                                return None;
                            }
                            break;
                        }
                    }
                }
            }
        }
        if count >= particle.min_occurs {
            Some(p)
        } else {
            out.truncate(start);
            None
        }
    }

    /// The declaration a matched child is type-validated against: its own (a recursive placeholder
    /// resolves to the fully-compiled global element), or — when it matched by substitution — the
    /// substituting member's *own* global declaration (mirrors [`Self::flatten`]).
    pub(super) fn resolve_matched_decl<'m>(
        &self,
        decl: &'m ElementDecl,
        child_key: &str,
    ) -> &'m ElementDecl
    where
        's: 'm,
    {
        // Copied out of `self` so the borrow it yields is the schema's, not this `&self` call's:
        // the assignment it feeds is consumed by `&mut self` methods afterwards.
        let schema: &'s Schema = self.schema;
        if ExpandedKey::new(decl.namespace.as_deref(), &decl.name) == *child_key {
            if decl.recursive || decl.reference {
                return schema.elements.get(child_key).unwrap_or(decl);
            }
            return decl;
        }
        schema.elements.get(child_key).unwrap_or(decl)
    }

    /// Whether a child element satisfies an element particle: same name, or a substitution-group
    /// member of the particle's head (unless substitution is blocked at the head).
    pub(super) fn element_particle_matches(
        &self,
        decl: &ElementDecl,
        child_key: &str,
        _child: NodeRef<'s, N>,
    ) -> bool {
        self.element_particle_accepts(decl, child_key)
    }

    /// [`Self::element_particle_matches`] for any child whose expanded-name key is `child_key`.
    pub(super) fn element_particle_accepts(&self, decl: &ElementDecl, child_key: &str) -> bool {
        if is_expanded_key(child_key, decl.namespace.as_deref(), &decl.name) {
            return true;
        }
        // Substitution applies only to an element *reference* to a global head, not to a local
        // element declaration that merely shares the head's qualified name (XSTS
        // Element_w3c/elemZ021b, elemZ023).
        if !decl.reference || decl.block.substitution || !self.schema.has_substitution_groups() {
            return false;
        }
        if let Some(verdict) = self
            .schema
            .preparation
            .substitution_verdicts
            .as_ref()
            .and_then(|verdicts| verdicts.verdict(decl, child_key))
        {
            return verdict;
        }
        let head_key = ExpandedKey::new(decl.namespace.as_deref(), &decl.name);
        // An abstract element cannot appear in an instance, so it is excluded from the *actual*
        // substitution group used for matching: a child sharing its name must instead match a
        // concrete (e.g. local) declaration (XSD ·actual substitution group·; XSTS
        // substitution-groups/sg-abstract-upa).
        if self
            .schema
            .element_by_key(child_key)
            .is_some_and(|e| e.is_abstract)
        {
            return false;
        }
        self.schema.can_substitute(&head_key, child_key)
            && !self.substitution_derivation_blocked(decl, child_key)
    }

    /// Whether a substitution-group member (`member_key`) may not substitute for `head` because the
    /// head's `block` disallows the derivation method by which the member's type derives from the
    /// head's type (XSD Element Declaration; XSTS ElemDecl/disallowedSubst005*).
    pub(super) fn substitution_derivation_blocked(
        &self,
        head: &ElementDecl,
        member_key: &str,
    ) -> bool {
        let Some(member) = self.schema.element_by_key(member_key) else {
            return false;
        };
        let TypeRef::Named {
            ns: head_ns,
            local: head_name,
            ..
        } = &head.type_ref
        else {
            return false;
        };
        let head_local = ExpandedKey::new(head_ns.as_deref(), head_name);
        let head_local = head_local.as_str();
        // The blocking set is the head element's block together with the head type's {prohibited
        // substitutions} (`block`); every derivation step from the member's type to the head's type
        // must avoid it (XSTS ElemDecl/disallowedSubst005*).
        let mut blocking = head.block;
        // `DerivationSet::blocks` answers only for the two derivation methods, and the schema
        // parser already expands `#all` into them, so only those two flags can matter here.
        if let ResolvedType::Complex(ct) = self.resolve_type(&head.type_ref) {
            blocking.extension |= ct.block.extension;
            blocking.restriction |= ct.block.restriction;
        }
        match &member.type_ref {
            TypeRef::Named { ns, local, .. } => {
                let mem_local = ExpandedKey::new(ns.as_deref(), local);
                let mem_local = mem_local.as_str();
                if mem_local == head_local {
                    return false;
                }
                if self.derivation_method(mem_local, head_local).is_some() {
                    return self
                        .chain_blocked_method(mem_local, head_local, blocking)
                        .is_some();
                }
                // A simple-type restriction is by restriction.
                if self.type_derives_from(mem_local, head_local) {
                    return blocking.blocks(DerivationMethod::Restriction);
                }
                false
            }
            TypeRef::Inline(def) => {
                // An anonymous member type: its immediate {derivation method} must not be blocked,
                // then the remaining chain from its base up to the head is checked (XSTS
                // ElemDecl/disallowedSubst00105/00106 — an inline extension of a `block="extension"`
                // head may not substitute).
                let TypeDef::Complex(ct) = def.as_ref() else {
                    return false;
                };
                let Some(der) = &ct.derivation else {
                    return false;
                };
                if blocking.blocks(der.method) {
                    return true;
                }
                let base_local = der.base.as_str();
                base_local != head_local
                    && self
                        .chain_blocked_method(base_local, head_local, blocking)
                        .is_some()
            }
        }
    }
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::redundant_clone,
    clippy::needless_raw_string_hashes,
    clippy::similar_names,
    reason = "test code"
)]
mod tests {
    use super::super::super::model::{Derivation, DerivationSet, ReferenceId};
    use super::super::automaton_symbols::AutomatonSymbols;
    use super::super::substitution_verdicts::SubstitutionVerdicts;
    use super::super::ur_any_type;
    use super::*;
    use crate::dom::LegacyNavigator;
    use crate::dom::ReadOnlyDocument as Document;
    use crate::stream::adapters::StringEventReader;
    use crate::xsd::XSD_NS;
    use alloc::boxed::Box;
    use alloc::vec;

    #[test]
    fn cor103_choice_maxima_do_not_add_branches_and_zero_cancels_unbounded() {
        let group = choice(vec![
            particle("a", 1, MaxOccurs::Bounded(2)),
            particle("a", 1, MaxOccurs::Bounded(3)),
        ]);
        let maxima = max_occurrences_by_name(&group);
        assert_eq!(maxima[expanded_key(None, "a").as_str()], Some(3));
        let all = Group {
            compositor: Compositor::All,
            particles: vec![
                particle("a", 0, MaxOccurs::Bounded(2)),
                particle("a", 0, MaxOccurs::Bounded(3)),
                particle("b", 0, MaxOccurs::Bounded(4)),
            ],
        };
        let maxima = max_occurrences_by_name(&all);
        assert_eq!(maxima[expanded_key(None, "a").as_str()], Some(5));
        assert_eq!(maxima[expanded_key(None, "b").as_str()], Some(4));
        let disabled = seq(vec![group_particle(
            seq(vec![particle("a", 0, MaxOccurs::Unbounded)]),
            0,
            MaxOccurs::Bounded(0),
        )]);
        let maxima = max_occurrences_by_name(&disabled);
        assert_eq!(maxima[expanded_key(None, "a").as_str()], Some(0));
    }

    #[test]
    fn campaign_rejected_open_content_does_not_repeat_matching_or_retain_sibling_bindings() {
        let schema = Schema::new();
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><bad xmlns='urn:bad'/></r>",
        ))
        .expect("document");
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .expect("root")
            .as_node();
        let child = root.child_elements().next().expect("child").as_node();
        let group = Group {
            compositor: Compositor::Sequence,
            particles: vec![particle("expected", 0, MaxOccurs::Bounded(1))],
        };
        let open = OpenContent {
            mode: OpenContentMode::Interleave,
            wildcard: Wildcard {
                namespace: WildcardNs::List(vec![Some("urn:allowed".into())]),
                process: ProcessContents::Skip,
                not_qnames: Vec::new(),
            },
        };
        let mut checker = Checker::new(&schema, &doc);
        GROUP_MATCHES.with(|count| count.set(0));
        checker.check_content_model(
            root,
            &group,
            Some(&open),
            &BTreeMap::new(),
            false,
            Path::Root("r"),
        );
        assert_eq!(checker.entries.len(), 2);
        assert_eq!(GROUP_MATCHES.with(Cell::get), 1);
        assert!(
            checker.sib_names.is_none(),
            "temporary sibling bindings must not escape matching"
        );
        let children = [(
            child.handle(),
            "bad",
            expanded_key(Some("urn:bad"), "bad").into(),
        )];
        assert!(!checker.open_content_structural_match(&group, &children, &open));
    }

    #[test]
    fn campaign_open_content_counts_each_declared_occurrence_once_and_skip_assessment_bypasses_edc()
    {
        let schema = super::super::super::parse::compile(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e" type="xs:int"/></xs:schema>"#, &|_| None).expect("schema");
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><e>1</e><e>bad</e><e>open content</e></r>",
        ))
        .expect("document");
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .expect("root")
            .as_node();
        let mut element = decl("e");
        element.type_ref = TypeRef::Named {
            ns: Some(XSD_NS.into()),
            local: "int".into(),
            linked: ReferenceId::default(),
        };
        let group = Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                term: Term::Element(element),
                min_occurs: 0,
                max_occurs: MaxOccurs::Bounded(2),
            }],
        };
        let wildcard = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        let open = OpenContent {
            mode: OpenContentMode::Interleave,
            wildcard: wildcard.clone(),
        };
        let mut checker = Checker::new(&schema, &doc);
        checker.check_content_model(
            root,
            &group,
            Some(&open),
            &BTreeMap::new(),
            false,
            Path::Root("r"),
        );
        assert_eq!(checker.entries.len(), 1);
        let first = root.child_elements().next().expect("first").as_node();
        let children = [(first.handle(), "e", CompactString::from("e"))];
        let mut checker = Checker::new(&schema, &doc);
        checker.assess_assigned_children(
            &children,
            &[ChildMatch::Wildcard(&wildcard)],
            &BTreeMap::from([("e".into(), decl("e"))]),
            &BTreeMap::new(),
            Path::Root("r"),
        );
        assert_eq!(checker.entries.len(), 0);
        assert!(checker.skipped_subtrees.contains(&first.handle()));
    }

    #[test]
    fn zero_dec11_upa_overapproximation_bounds_real_expanded_positions() {
        let schema = Schema::new();
        let p = particle("repeated", 21, MaxOccurs::Bounded(22));
        let mut builder = Glushkov::new(&schema, true);
        let fragment = builder.build_particle(&p);
        assert!(!builder.exhausted);
        assert!(!fragment.nullable);
        assert_eq!(builder.labels.len(), 20);
        assert_eq!(builder.leaf_ids.len(), 20);
        assert!(builder.leaf_ids.windows(2).all(|pair| pair[0] == pair[1]));
        assert_eq!(fragment.first.len(), 1);
        assert_eq!(fragment.last.len(), 1);
        assert_eq!(builder.follow.iter().map(BTreeSet::len).sum::<usize>(), 20);
    }

    #[test]
    fn campaign_exhausted_upa_builds_are_never_scanned_as_complete_automata() {
        let schema = Schema::new();
        let mut explosive = particle("huge", 1, MaxOccurs::Bounded(20));
        for _ in 0..4 {
            explosive = Particle {
                term: Term::Group(Group {
                    compositor: Compositor::Sequence,
                    particles: vec![explosive],
                }),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(20),
            };
        }

        let group = Group {
            compositor: Compositor::Choice,
            particles: vec![
                particle("duplicate", 1, MaxOccurs::Bounded(1)),
                particle("duplicate", 1, MaxOccurs::Bounded(1)),
                explosive,
            ],
        };
        let mut errors = Vec::new();
        UPA_SCAN_STEPS.with(|count| count.set(0));
        check_upa(&schema, &group, "budgeted", &mut errors, true);
        let mut builder = Glushkov::new(&schema, true);
        builder.build_group(&group);
        assert!(builder.exhausted, "fixture must exhaust construction");
        assert!(
            errors.is_empty(),
            "an incomplete automaton has no UPA verdict"
        );
        assert_eq!(UPA_SCAN_STEPS.with(Cell::get), 0);
    }

    #[test]
    fn campaign_schemas_without_substitutions_do_not_allocate_lookup_keys_for_negative_matches() {
        use super::super::super::expanded_key::KEY_SPILLS;
        let schema = Schema::new();
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>"))
            .expect("document");
        let checker = Checker::new(&schema, &doc);
        let mut declaration = decl(&"long-name".repeat(128));
        declaration.reference = true;
        let different = expanded_key(None, "different");
        KEY_SPILLS.with(|count| count.set(0));
        assert!(!checker.element_particle_accepts(&declaration, &different));
        assert!(!checker.term_can_match_key(&Term::Element(declaration), &different));
        assert_eq!(KEY_SPILLS.with(Cell::get), 0);
    }

    #[test]
    fn campaign_local_global_and_substituting_declarations_keep_their_distinct_types() {
        let schema = super::super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="head" type="xs:anyType"/><xs:element name="member" type="xs:int" substitutionGroup="head"/></xs:schema>"#,
            &|_| None,
        ).expect("schema");
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>"))
            .expect("document");
        let checker = Checker::new(&schema, &doc);
        let global = schema.element_by(None, "head").expect("head");
        let member = schema.element_by(None, "member").expect("member");
        let head_key = expanded_key(None, "head");
        let member_key = expanded_key(None, "member");
        for (reference, recursive) in [(false, false), (true, false), (false, true)] {
            let mut local = global.clone();
            local.reference = reference;
            local.recursive = recursive;
            let expected = if reference || recursive {
                global
            } else {
                &local
            };
            assert!(ptr::eq(
                checker.resolve_matched_decl(&local, &head_key),
                expected
            ));
            assert!(ptr::eq(
                checker.resolve_matched_decl(&local, &member_key),
                member
            ));
            let group = seq(vec![Particle {
                term: Term::Element(local),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }]);
            let Term::Element(local) = &group.particles[0].term else {
                unreachable!()
            };
            let mut declarations = BTreeMap::new();
            checker.flatten(&group, &mut declarations, &mut Vec::new());
            assert_eq!(
                declarations[&head_key].reference,
                if reference || recursive {
                    global.reference
                } else {
                    local.reference
                }
            );
            assert_eq!(
                declarations[&head_key].recursive,
                if reference || recursive {
                    global.recursive
                } else {
                    local.recursive
                }
            );
        }
    }

    #[test]
    fn campaign_substitution_count_charges_every_reachable_name_but_no_work_without_groups() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>"))
            .expect("document");
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);
        checker.validation_work.set(10);
        assert_eq!(
            checker.substitutable_count("head", &BTreeMap::new()),
            Some(0)
        );
        assert_eq!(checker.validation_work.get(), 10);
        let mut schema = Schema::new();
        schema
            .substitutions
            .insert("head".into(), BTreeSet::from(["a".into(), "b".into()]));
        let checker = Checker::new(&schema, &doc);
        let counts = BTreeMap::from([("head".into(), 1), ("a".into(), 2), ("b".into(), 4)]);
        checker.validation_work.set(4);
        assert_eq!(checker.substitutable_count("head", &counts), Some(7));
        assert_eq!(checker.validation_work.get(), 1);
        checker.validation_work.set(3);
        assert_eq!(checker.substitutable_count("head", &counts), None);
        assert_eq!(checker.validation_work.get(), 0);
    }

    #[test]
    fn campaign_assigned_child_validation_restores_the_parent_sibling_names() {
        let schema = Schema::new();
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a/></r>",
        ))
        .expect("document");
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .expect("root")
            .as_node();
        let mut checker = Checker::new(&schema, &doc);
        let previous = Arc::new(BTreeSet::from(["parent-only".into()]));
        checker.sib_names = Some(Arc::clone(&previous));
        checker.check_content_model(
            root,
            &seq(vec![particle("a", 1, MaxOccurs::Bounded(1))]),
            None,
            &BTreeMap::new(),
            false,
            Path::Root("r"),
        );
        assert!(Arc::ptr_eq(
            checker.sib_names.as_ref().expect("restored"),
            &previous
        ));
    }

    #[test]
    fn campaign_only_prepared_nonrestrictions_share_the_global_empty_declaration_map() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>"))
            .expect("document");
        let ct = ur_any_type();
        for prepared in [false, true] {
            let mut schema = Schema::new();
            schema.preparation.collect_node_types = prepared.then_some(false);
            let checker = Checker::new(&schema, &doc);
            let declarations = checker.collect_restriction_base_decls(&ct);
            assert_eq!(
                Arc::ptr_eq(&declarations, &schema.preparation.empty_declarations),
                prepared
            );
            assert_eq!(
                checker.restriction_base_cache.borrow().len(),
                usize::from(!prepared)
            );
        }
    }

    #[test]
    fn campaign_reachability_accepts_the_last_remaining_positive_step() {
        struct Restore(u32);
        impl Drop for Restore {
            fn drop(&mut self) {
                INITIAL_REACH_BUDGET.with(|budget| budget.set(self.0));
            }
        }
        let schema = Schema::new();
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>"))
            .expect("document");
        let checker = Checker::new(&schema, &doc);
        let _restore = Restore(INITIAL_REACH_BUDGET.with(|budget| budget.replace(2)));
        assert_eq!(
            checker.group_reachable(&seq(vec![]), &[], 0),
            Some(ReachPositions::from([0]))
        );
    }

    #[test]
    fn campaign_choice_assignments_accept_one_nullable_branch_without_advancing_or_appending() {
        let schema = Schema::new();
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><prefix/></r>",
        ))
        .expect("document");
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .expect("root")
            .as_node();
        let children = kids(&doc, root.handle());
        let checker = Checker::new(&schema, &doc);
        let group = choice(vec![
            particle("a", 0, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ]);
        let mut assigned = Vec::new();
        assert_eq!(
            checker.assign_group(&group, &children, 1, &mut assigned),
            Some(1)
        );
        assert_eq!(assigned.len(), 0);
    }

    #[test]
    fn campaign_reachability_keeps_nonzero_starts_and_charges_cached_frontiers_before_continuing() {
        let schema = Schema::new();
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><prefix/><a/></r>",
        ))
        .expect("document");
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .expect("root")
            .as_node();
        let children = kids(&doc, root.handle());
        let checker = Checker::new(&schema, &doc);
        let group = seq(vec![particle("a", 1, MaxOccurs::Bounded(1))]);
        let reached = checker
            .group_reachable(&group, &children, 1)
            .expect("work allowance");
        assert_eq!(reached.len(), 1);
        assert!(reached.contains(2));
        let group = seq(vec![
            particle("optional", 0, MaxOccurs::Bounded(0)),
            particle("missing", 1, MaxOccurs::Bounded(1)),
        ]);
        let mut memo = ReachMemo {
            work: 2,
            ..ReachMemo::default()
        };
        assert!(
            checker
                .particle_reachable(&group.particles[0], &[], 0, &mut memo)
                .contains(0)
        );
        assert_eq!(memo.work, 1);
        assert_eq!(
            checker
                .group_reachable_memo(&group, &[], 0, &mut memo)
                .len(),
            0
        );
        assert_eq!(memo.work, 0);
        assert_eq!(memo.budget, 0);
    }

    #[test]
    fn campaign_element_label_intersections_probe_the_shorter_side_and_keep_equal_size_early_exit()
    {
        let wide = iter::once("shared".to_string())
            .chain((0..63).map(|index| format!("other{index}")))
            .collect::<Vec<_>>();
        let mut last = wide.clone();
        last.reverse();
        for (left, right) in [
            (vec!["shared".into()], wide.clone()),
            (last, vec!["shared".into()]),
            (wide.clone(), wide),
        ] {
            let left = ElementLabel::new(left);
            let right = ElementLabel::new(right);
            LABEL_NAME_PROBES.with(|count| count.set(0));
            assert_eq!(
                left.first_shared(&right).map(String::as_str),
                Some("shared")
            );
            assert_eq!(LABEL_NAME_PROBES.with(Cell::get), 1);
        }
    }

    #[test]
    fn campaign_count_bounds_prune_zero_occurrences_before_descending_and_propagate_exhaustion() {
        let schema = Schema::new();
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>"))
            .expect("document");
        let checker = Checker::new(&schema, &doc);
        let zero = group_particle(
            seq(vec![particle("a", 1, MaxOccurs::Bounded(1))]),
            0,
            MaxOccurs::Bounded(0),
        );
        for name in [None, Some("a"), Some("absent")] {
            let mut budget = 1;
            assert_eq!(
                checker.particle_count_bounds(&zero, name, &mut budget),
                Some((0, Some(0)))
            );
            assert_eq!(budget, 0);
        }
        assert_eq!(
            checker.group_count_bounds(&choice(vec![zero]), None, &mut 2),
            Some((0, Some(0)))
        );
        assert_eq!(
            checker.group_count_bounds(&choice(vec![]), None, &mut 1),
            Some((0, Some(0)))
        );
        let required = seq(vec![particle("a", 1, MaxOccurs::Bounded(1))]);
        assert_eq!(checker.group_count_bounds(&required, None, &mut 1), None);
        assert_eq!(
            checker.group_count_bounds(&required, None, &mut 2),
            Some((1, Some(1)))
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "The fixture covers required/optional count pruning, charged merges, and a restriction chain together."
    )]
    fn dec10_count_pruning_preserves_required_choice_minima_and_optional_exclusivity() {
        let schema = Schema::new();
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a/><b/></r>",
        ))
        .expect("document");
        let checker = Checker::new(&schema, &document);
        let mut inheritance = Schema::new();
        let mut grand = super::super::ur_any_type();
        grand.content = Content::Elements(seq(vec![particle("old", 1, MaxOccurs::Bounded(1))]));
        inheritance
            .complex_types
            .insert("Grand".into(), Arc::new(grand));
        let mut base = super::super::ur_any_type();
        base.derivation = Some(super::super::super::model::Derivation {
            method: DerivationMethod::Restriction,
            base: "Grand".into(),
        });
        base.content = Content::Elements(seq(vec![particle("near", 1, MaxOccurs::Bounded(1))]));
        inheritance
            .complex_types
            .insert("Base".into(), Arc::new(base));
        let mut derived = super::super::ur_any_type();
        derived.derivation = Some(super::super::super::model::Derivation {
            method: DerivationMethod::Restriction,
            base: "Base".into(),
        });
        let inherited_checker = Checker::new(&inheritance, &document);
        let declarations = inherited_checker.collect_restriction_base_decls(&derived);
        assert_eq!(declarations.len(), 2);
        assert_eq!(declarations["\u{1f}old"].name.as_str(), "old");
        assert_eq!(declarations["\u{1f}near"].name.as_str(), "near");
        for copies in 2..=4 {
            let alternatives = choice(vec![
                particle("a", copies, MaxOccurs::Bounded(copies)),
                particle("b", copies, MaxOccurs::Bounded(copies)),
            ]);
            assert_eq!(
                checker.group_count_bounds(&alternatives, None, &mut 100),
                Some((u64::from(copies), Some(u64::from(copies))))
            );
            for minimum in [0, 1] {
                let grouped = seq(vec![group_particle(
                    alternatives.clone(),
                    minimum,
                    MaxOccurs::Bounded(1),
                )]);
                let counts = BTreeMap::from([("a", 1), ("b", u64::from(copies - 1))]);
                assert_eq!(
                    checker.group_may_cover_counts(
                        &grouped,
                        u64::from(copies),
                        &counts,
                        &BTreeMap::new(),
                        &mut 1000
                    ),
                    Some(false)
                );
            }

            assert_eq!(
                checker.particle_count_bounds(
                    &group_particle(alternatives, 1, MaxOccurs::Bounded(1)),
                    None,
                    &mut 1
                ),
                None
            );
        }
        let children: Vec<_> = document
            .document_element()
            .expect("root")
            .as_node()
            .child_elements()
            .map(|element| {
                let node = element.as_node();
                (
                    node.handle(),
                    node.local_name().expect("name"),
                    expanded_key_compact(None, node.local_name().expect("name")),
                )
            })
            .collect();
        let all = Group {
            compositor: Compositor::All,
            particles: vec![particle("b", 1, MaxOccurs::Bounded(1))],
        };
        assert_eq!(
            checker
                .group_reachable(&all, &children, 1)
                .expect("reachable")
                .into_iter()
                .collect::<Vec<_>>(),
            vec![2]
        );
        let selection = choice(vec![particle("a", 1, MaxOccurs::Bounded(1))]);
        let mut memo = ReachMemo::default();
        assert!(
            checker
                .particle_reachable(&selection.particles[0], &children, 0, &mut memo)
                .contains(1)
        );
        memo.work = 2;
        assert!(
            checker
                .group_reachable_memo(&selection, &children, 0, &mut memo)
                .is_empty(),
            "copying a cached particle, merging it, and retaining the group each cost one position"
        );
    }

    #[test]
    fn dec10_late_count_pruning_descends_single_optional_choice_wrappers() {
        let schema = super::super::super::parse::compile(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:element name='r'><xs:complexType><xs:sequence><xs:choice minOccurs='0'><xs:element name='a' minOccurs='2' maxOccurs='2'/><xs:element name='b' minOccurs='2' maxOccurs='2'/></xs:choice></xs:sequence></xs:complexType></xs:element></xs:schema>",
            &|_| None,
        ).expect("schema");
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a/><b/></r>",
        ))
        .expect("instance");
        let checker = Checker::new(&schema, &document);
        let declaration = schema.element_by(None, "r").expect("root declaration");
        let ResolvedType::Complex(complex) = checker.resolve_type(&declaration.type_ref) else {
            unreachable!()
        };
        let Content::Elements(group) = &complex.content else {
            unreachable!()
        };
        let children: Vec<_> = document
            .document_element()
            .expect("root")
            .as_node()
            .child_elements()
            .map(|child| {
                (
                    child.as_node().handle(),
                    child.local_name(),
                    expanded_key_compact(child.namespace_uri(), child.local_name()),
                )
            })
            .collect();
        let declarations = checker.flattened_model(group);
        assert!(checker.content_model_definitely_rejects(group, &children, &declarations.0));
    }

    #[test]
    fn dec10_content_diagnostics_distinguish_initial_exhaustion_and_the_last_counting_unit() {
        let mut schema = Schema::new();
        schema.substitutions.insert(
            expanded_key_compact(None, "head").to_string(),
            BTreeSet::from([expanded_key_compact(None, "member").to_string()]),
        );
        let document =
            Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>"))
                .expect("document");
        let root = document
            .root()
            .as_node()
            .child_elements()
            .next()
            .expect("root")
            .as_node();
        let group = seq(vec![particle("head", 1, MaxOccurs::Bounded(1))]);
        for (limit, category) in [
            (0, ValidationErrorCategory::ResourceLimit),
            (1, ValidationErrorCategory::ResourceLimit),
            (3, ValidationErrorCategory::ContentModel),
        ] {
            let mut checker = Checker::new(&schema, &document)
                .with_validation_work(Arc::new(crate::U64Cell::new(limit)));
            checker.check_content_model(
                root,
                &group,
                None,
                &BTreeMap::new(),
                true,
                Path::Root("r"),
            );
            assert_eq!(
                checker.entries.len(),
                1,
                "limit={limit}: {:?}",
                checker.messages()
            );
            assert_eq!(
                checker.entries[0].category(),
                category,
                "limit={limit}: {:?}",
                checker.messages()
            );
        }
    }

    #[test]
    fn dec10_fixed_models_keep_ordering_diagnostics_without_unneeded_backtracking() {
        let schema = Schema::new();
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a/><c/><b/></r>",
        ))
        .expect("document");
        let root = document
            .root()
            .as_node()
            .child_elements()
            .next()
            .expect("root")
            .as_node();
        let group = seq(["a", "b", "c"]
            .into_iter()
            .map(|name| particle(name, 1, MaxOccurs::Bounded(1)))
            .collect());
        let mut checker = Checker::new(&schema, &document)
            .with_validation_work(Arc::new(crate::U64Cell::new(24)));
        checker.check_content_model(root, &group, None, &BTreeMap::new(), false, Path::Root("r"));
        assert_eq!(checker.entries.len(), 1, "{:?}", checker.messages());
        assert_eq!(
            checker.entries[0].category(),
            ValidationErrorCategory::ContentModel
        );
        assert!(checker.messages()[0].contains("does not match its content model"));
    }

    #[test]
    fn dec10_ambiguous_repeat_reports_validation_work_not_a_backtracking_ceiling() {
        let schema = Schema::new();
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a/><b/></r>",
        ))
        .expect("document");
        let root = document
            .root()
            .as_node()
            .child_elements()
            .next()
            .expect("root")
            .as_node();
        let group = seq(vec![
            group_particle(
                choice(vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    particle("b", 1, MaxOccurs::Bounded(1)),
                ]),
                1,
                MaxOccurs::Bounded(2),
            ),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ]);
        let mut enough = Checker::new(&schema, &document);
        enough.check_content_model(root, &group, None, &BTreeMap::new(), false, Path::Root("r"));
        assert!(enough.entries.is_empty(), "{:?}", enough.messages());
        let mut limited =
            Checker::new(&schema, &document).with_validation_work(Arc::new(crate::U64Cell::new(1)));
        let previous = Arc::new(BTreeSet::from(["parent-only".into()]));
        limited.sib_names = Some(Arc::clone(&previous));
        limited.check_content_model(root, &group, None, &BTreeMap::new(), false, Path::Root("r"));
        assert!(Arc::ptr_eq(
            limited.sib_names.as_ref().expect("restored"),
            &previous
        ));
        assert_eq!(limited.entries.len(), 1, "{:?}", limited.messages());
        assert_eq!(
            limited.entries[0].category(),
            ValidationErrorCategory::ResourceLimit
        );
        assert!(
            limited.messages()[0].contains(VALIDATION_WORK_LIMIT),
            "{:?}",
            limited.messages()
        );
    }

    #[test]
    fn dec10_skip_assignment_does_not_apply_the_tighter_global_type_rule() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a>not-an-integer</a></r>",
        ))
        .expect("document");
        let root = document
            .root()
            .as_node()
            .child_elements()
            .next()
            .expect("root")
            .as_node();
        let mut schema = Schema::new();
        schema
            .elements
            .insert(expanded_key_compact(None, "a").to_string(), decl("a"));
        let mut local = particle("a", 0, MaxOccurs::Bounded(0));
        if let Term::Element(declaration) = &mut local.term {
            declaration.type_ref = TypeRef::named_local("xs:int");
        }
        let group = seq(vec![
            local,
            Particle {
                term: Term::Any(Wildcard {
                    namespace: WildcardNs::Any,
                    process: ProcessContents::Skip,
                    not_qnames: Vec::new(),
                }),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            },
        ]);
        let mut checker = Checker::new(&schema, &document);
        checker.check_content_model(root, &group, None, &BTreeMap::new(), false, Path::Root("r"));
        assert!(checker.entries.is_empty(), "{:?}", checker.messages());
    }
    #[test]
    fn campaign_single_group_count_checks_keep_choice_exclusivity_and_empty_branch_charges() {
        let schema = Schema::new();
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>"))
            .expect("document");
        let checker = Checker::new(&schema, &doc);
        let alternatives = choice(vec![
            particle("a", 2, MaxOccurs::Bounded(2)),
            particle("b", 2, MaxOccurs::Bounded(2)),
        ]);
        let group = seq(vec![group_particle(alternatives, 0, MaxOccurs::Bounded(1))]);
        let counts = BTreeMap::from([("a", 1), ("b", 1)]);
        assert_eq!(
            checker.group_may_cover_counts(&group, 2, &counts, &BTreeMap::new(), &mut 1000),
            Some(false)
        );
        let empty = group_particle(seq(vec![]), 1, MaxOccurs::Bounded(1));
        let mut budget = 3;
        assert_eq!(
            checker.particle_may_cover_counts(
                &empty,
                0,
                &BTreeMap::new(),
                &BTreeMap::new(),
                &mut budget
            ),
            Some(true)
        );
        assert_eq!(budget, 0);
    }

    #[test]
    fn campaign_flattened_model_caches_release_spare_particle_and_wildcard_storage() {
        let nested = Group {
            compositor: Compositor::All,
            particles: ["a", "b", "c", "d", "e"]
                .into_iter()
                .map(|name| particle(name, 1, MaxOccurs::Bounded(1)))
                .collect(),
        };
        let group = Group {
            compositor: Compositor::All,
            particles: vec![group_particle(nested, 1, MaxOccurs::Bounded(1))],
        };
        let all = AllParticles::new(&group);
        let flattened = all.flattened.expect("nested all owns particles");
        assert_eq!(flattened.len(), 5);
        assert_eq!(flattened.capacity(), flattened.len());
        assert_eq!(
            flattened
                .iter()
                .filter_map(|particle| match &particle.term {
                    Term::Element(decl) => Some(decl.name.as_str()),
                    Term::Group(_) | Term::Any(_) => None,
                })
                .collect::<Vec<_>>(),
            ["a", "b", "c", "d", "e"]
        );

        let group = seq((0..5)
            .map(|_| Particle {
                term: Term::Any(Wildcard {
                    namespace: WildcardNs::Any,
                    process: ProcessContents::Skip,
                    not_qnames: vec![],
                }),
                min_occurs: 0,
                max_occurs: MaxOccurs::Bounded(1),
            })
            .collect());
        let schema = Schema::new();
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>"))
            .expect("document");
        let checker = Checker::new(&schema, &doc);
        let model = checker.flattened_model(&group);
        assert_eq!(model.1.len(), 5);
        assert_eq!(model.1.capacity(), model.1.len());
        assert!(
            model
                .1
                .iter()
                .all(|wildcard| wildcard.process == ProcessContents::Skip)
        );
    }

    #[test]
    #[cfg(all(feature = "std", feature = "internal-bench"))]
    fn campaign_vector_accounting_includes_owned_flattened_all_group_storage() {
        let group = Group {
            compositor: Compositor::All,
            particles: vec![group_particle(
                Group {
                    compositor: Compositor::All,
                    particles: vec![],
                },
                1,
                MaxOccurs::Bounded(1),
            )],
        };
        let mut all = AllParticles::new(&group);
        let flattened = all
            .flattened
            .as_mut()
            .expect("owned flattened all-group storage");
        assert!(flattened.is_empty());
        flattened.reserve(8);
        let bytes = flattened.capacity() * size_of::<Particle>();
        let mut schema = Schema::new();
        schema
            .preparation
            .all_particles
            .insert(ptr::from_ref(&group) as usize, Arc::new(all));
        let before = super::super::model_vector_slack(&schema);
        schema.preparation.all_particles.clear();
        let after = super::super::model_vector_slack(&schema);
        assert_eq!(before[1], after[1] + bytes);
        assert_eq!(before[4], after[4] + 1);
    }

    #[test]
    fn campaign_uniform_repeat_reuses_prepared_plans_without_retaining_duplicate_local_entries() {
        let schema = crate::xsd::validate::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="C"><xs:sequence minOccurs="2" maxOccurs="unbounded"><xs:element name="a" type="xs:string"/><xs:element name="b" type="xs:string"/></xs:sequence></xs:complexType></xs:schema>"#,
            &|_| None,
        ).expect("schema");
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>"))
            .expect("instance");
        let ty = schema.complex_type_by(None, "C").expect("complex type");
        let Content::Elements(group) = &ty.content else {
            panic!("element content")
        };
        assert!(
            schema
                .preparation
                .uniform_repeats
                .contains_key(&(ptr::from_ref(group) as usize))
        );
        let checker = Checker::new(&schema, &doc);
        assert!(checker.uniform_repeat_plan(group).is_some());
        assert!(checker.uniform_repeat_cache.borrow().is_empty());
        let detached = group.clone();
        assert!(checker.uniform_repeat_plan(&detached).is_some());
        assert!(checker.uniform_repeat_plan(&detached).is_some());
        assert_eq!(checker.uniform_repeat_cache.borrow().len(), 1);
    }

    #[test]
    fn campaign_direct_name_cache_never_records_a_failed_match() {
        let mut names = Interner::new();
        let good = ExpandedName::new(None, names.try_intern("ok").expect("name"));
        let wrong = ExpandedName::new(None, names.try_intern("wrong").expect("name"));
        let declaration = decl("ok");
        let mut cached = None;
        assert!(!direct_name_matches(
            &names,
            &declaration,
            &mut cached,
            wrong
        ));
        assert!(direct_name_matches(&names, &declaration, &mut cached, good));
        assert_eq!(
            cached,
            Some(good),
            "successful name checks must warm the memo"
        );
        assert!(!direct_name_matches(
            &names,
            &declaration,
            &mut cached,
            wrong
        ));
        assert!(direct_name_matches(&names, &declaration, &mut cached, good));
        let empty = seq(vec![group_particle(
            seq(Vec::new()),
            1,
            MaxOccurs::Bounded(1),
        )]);
        assert!(group_is_empty(&empty));
    }

    #[test]
    fn latest_substitution_blocking_stops_at_the_head_and_checks_intermediate_steps() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>"))
            .expect("instance");
        let mut schema = Schema::new();
        schema
            .complex_types
            .insert("Base".into(), Arc::new(ur_any_type()));
        for (name, base, method) in [
            ("Head", "Base", DerivationMethod::Restriction),
            ("Allowed", "Head", DerivationMethod::Extension),
            ("Blocked", "Head", DerivationMethod::Restriction),
        ] {
            schema.complex_types.insert(
                name.into(),
                Arc::new(ComplexType {
                    derivation: Some(Derivation {
                        method,
                        base: expanded_key(None, base).into(),
                    }),
                    ..ur_any_type()
                }),
            );
        }
        for base in ["Head", "Allowed", "Blocked"] {
            schema.elements.insert(
                expanded_key(None, base),
                ElementDecl {
                    type_ref: TypeRef::Inline(Box::new(TypeDef::Complex(Arc::new(ComplexType {
                        derivation: Some(Derivation {
                            method: DerivationMethod::Extension,
                            base: expanded_key(None, base).into(),
                        }),
                        ..ur_any_type()
                    })))),
                    ..decl(base)
                },
            );
        }
        let head = ElementDecl {
            type_ref: TypeRef::named_local("Head"),
            block: DerivationSet {
                restriction: true,
                ..DerivationSet::default()
            },
            ..decl("head")
        };
        let checker = Checker::new(&schema, &doc);
        for (member, blocked) in [("Head", false), ("Allowed", false), ("Blocked", true)] {
            assert_eq!(
                checker.substitution_derivation_blocked(&head, &expanded_key(None, member)),
                blocked,
                "{member}"
            );
        }
        drop(checker);
        let integer = TypeRef::Named {
            ns: Some(Arc::from("http://www.w3.org/2001/XMLSchema")),
            local: "integer".into(),
            linked: ReferenceId::default(),
        };
        schema.elements.insert(
            expanded_key(None, "same"),
            ElementDecl {
                type_ref: integer.clone(),
                ..decl("same")
            },
        );
        let head = ElementDecl {
            type_ref: integer,
            ..head
        };
        assert!(
            !Checker::new(&schema, &doc)
                .substitution_derivation_blocked(&head, &expanded_key(None, "same"))
        );
    }

    #[test]
    fn latest_all_matching_and_assignment_keep_offsets_capacity_and_later_particles() {
        for indexed in [true, false] {
            for (maximum, xml, start, expected, assigned) in [
                (1, "<r><prefix/><a/><b/></r>", 1, Some(3), vec!["a", "b"]),
                (1, "<r><a/><a/><b/></r>", 0, None, vec![]),
                (2, "<r><a/><a/><b/></r>", 0, Some(3), vec!["a", "a", "b"]),
            ] {
                let group = Group {
                    compositor: Compositor::All,
                    particles: ["a", "b"]
                        .into_iter()
                        .map(|name| {
                            let maximum = if name == "a" { maximum } else { 1 };
                            if indexed {
                                particle(name, 1, MaxOccurs::Bounded(maximum))
                            } else {
                                group_particle(
                                    seq(vec![particle(name, 1, MaxOccurs::Bounded(1))]),
                                    1,
                                    MaxOccurs::Bounded(maximum),
                                )
                            }
                        })
                        .collect(),
                };
                let doc =
                    Document::parse(crate::stream::adapters::StringEventReader::from_str(xml))
                        .expect("instance");
                let root = doc.document_element_handle().expect("root").as_node();
                let schema = Schema::new();
                let checker = Checker::new(&schema, &doc);
                let children = kids(&doc, root);
                assert_eq!(checker.match_all(&group, &children, start), expected);
                let mut out = Vec::new();
                assert_eq!(
                    checker.assign_all(&group, &children, start, &mut out),
                    expected
                );
                if expected.is_some() {
                    assert_eq!(
                        out.iter()
                            .map(|matched| match matched {
                                ChildMatch::Element(decl) => decl.name.as_str(),
                                ChildMatch::Wildcard(_) => panic!("unexpected wildcard"),
                            })
                            .collect::<Vec<_>>(),
                        assigned
                    );
                }
            }
        }
    }

    #[test]
    fn latest_direct_sequence_restores_outer_counts_on_every_exit() {
        let group = seq(vec![
            particle("a", 1, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ]);
        for (xml, accepted) in [
            ("<r><a/></r>", false),
            ("<r><a/><b/><c/></r>", false),
            ("<r><a/><b/></r>", true),
        ] {
            let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(xml))
                .expect("instance");
            let root = doc.document_element_handle().expect("root").as_node();
            let schema = Schema::new();
            let mut checker = Checker::new(&schema, &doc);
            checker.direct_counts.push(77);
            assert_eq!(
                checker.check_direct_element_sequence(
                    NodeRef::new(&doc, root),
                    &group,
                    Path::Root("r")
                ),
                accepted
            );
            assert_eq!(checker.direct_counts.as_slice(), &[77]);
        }
    }

    #[test]
    fn latest_upa_occurrence_cap_preserves_bounded_edges_and_stops_after_exhaustion() {
        let schema = Schema::new();
        for (minimum, maximum, positions, loops) in [
            (1, MaxOccurs::Bounded(20), 20, false),
            (1, MaxOccurs::Bounded(21), 1, true),
            (21, MaxOccurs::Unbounded, 20, true),
        ] {
            let mut builder = Glushkov::new(&schema, false);
            let fragment = builder.build_particle(&particle("a", minimum, maximum));
            assert!(!fragment.nullable);
            assert_eq!(builder.labels.len(), positions);
            assert_eq!(fragment.first, BTreeSet::from([0]));
            assert_eq!(
                fragment.last,
                if loops {
                    BTreeSet::from([positions - 1])
                } else {
                    (0..positions).collect()
                }
            );
            assert_eq!(
                builder.follow[positions - 1].contains(&(positions - 1)),
                loops
            );
        }
        let mut builder = Glushkov::new(&schema, false);
        builder.budget = 1;
        builder.build_term(&particle("a", 1, MaxOccurs::Bounded(1)).term);
        assert!(builder.exhausted);
        let fragment = builder.build_particle(&particle("b", 1, MaxOccurs::Bounded(2)));
        assert!(fragment.nullable);
        assert!(fragment.first.is_empty());
        assert!(fragment.last.is_empty());
        assert_eq!(builder.labels.len(), 0);
    }

    #[test]
    fn latest_count_filter_preserves_unknown_bounds_and_exact_total_limits() {
        let no_counts = BTreeMap::new();
        let no_declarations = BTreeMap::new();
        assert_eq!(
            counts_fit_bounds(0, &no_counts, &no_declarations, |_| None),
            None
        );
        assert_eq!(
            counts_fit_bounds(0, &no_counts, &no_declarations, |_| Some((1, Some(1)))),
            Some(false)
        );
        assert_eq!(
            counts_fit_bounds(2, &no_counts, &no_declarations, |_| Some((0, Some(1)))),
            Some(false)
        );
        let counts = BTreeMap::from([("a", 1)]);
        assert_eq!(
            counts_fit_bounds(1, &counts, &no_declarations, |name| name
                .is_none()
                .then_some((0, None))),
            None
        );
        let declarations = BTreeMap::from([("a".to_string(), decl("a"))]);
        assert_eq!(
            counts_fit_bounds(0, &no_counts, &declarations, |name| name
                .is_none()
                .then_some((0, None))),
            None
        );
    }

    #[test]
    fn latest_nested_choice_count_filter_and_particle_budget_fail_closed() {
        let schema = crate::xsd::validate::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
            &|_| None,
        )
        .unwrap();
        let doc = Document::new().unwrap();
        let checker = Checker::new(&schema, &doc);
        let a = particle("a", 1, MaxOccurs::Bounded(1));
        assert_eq!(checker.particle_count_bounds(&a, None, &mut 0), None);
        let mut budget = 1;
        assert_eq!(
            checker.particle_count_bounds(&a, None, &mut budget),
            Some((1, Some(1)))
        );
        assert_eq!(budget, 0);
        let empty = BTreeMap::new();
        let declarations = BTreeMap::new();
        let choice = Group {
            compositor: Compositor::Choice,
            particles: vec![a.clone(), particle("b", 1, MaxOccurs::Bounded(1))],
        };
        assert_eq!(
            checker.group_may_cover_counts(&choice, 1, &empty, &declarations, &mut 0),
            None
        );
        assert_eq!(
            checker.group_may_cover_counts(&choice, 1, &empty, &declarations, &mut 3),
            None
        );
        assert_eq!(
            checker.group_may_cover_counts(&choice, 1, &empty, &declarations, &mut 20),
            Some(true)
        );
        let empty_choice = Group {
            compositor: Compositor::Choice,
            particles: vec![],
        };
        assert_eq!(
            checker.group_may_cover_counts(&empty_choice, 0, &empty, &declarations, &mut 20),
            Some(true)
        );
        let branch = |name| Particle {
            term: Term::Group(Group {
                compositor: Compositor::Sequence,
                particles: vec![
                    particle(name, 1, MaxOccurs::Bounded(1)),
                    particle(name, 1, MaxOccurs::Bounded(1)),
                ],
            }),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let nested = Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                term: Term::Group(Group {
                    compositor: Compositor::Choice,
                    particles: vec![branch("a"), branch("b")],
                }),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        };
        let counts = BTreeMap::from([("a", 1), ("b", 1)]);
        assert_eq!(
            checker.group_may_cover_counts(&nested, 2, &counts, &declarations, &mut 1000),
            Some(false)
        );
        let sequence = Group {
            compositor: Compositor::Sequence,
            particles: vec![a, particle("b", 1, MaxOccurs::Bounded(1))],
        };
        assert_eq!(
            checker.group_may_cover_counts(&sequence, 2, &empty, &declarations, &mut 20),
            Some(true)
        );
    }

    #[test]
    fn mutation_wildcard_overlap_preserves_excluded_and_duplicate_namespaces() {
        let wildcard = |namespace| Wildcard {
            namespace,
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        let namespace = || Some(String::from("urn:a"));
        let list = wildcard(WildcardNs::List(vec![namespace(), namespace()]));
        let same = wildcard(WildcardNs::List(vec![namespace()]));
        let other = wildcard(WildcardNs::List(vec![Some(String::from("urn:b"))]));
        let excluded = wildcard(WildcardNs::NotList(vec![namespace(), namespace()]));
        let excluded_other = wildcard(WildcardNs::NotList(vec![Some(String::from("urn:b"))]));
        assert_eq!(
            wildcard_overlap(&[(&list, 1), (&excluded, 3), (&excluded_other, 5)], None),
            1,
            "a list overlaps the wildcard that excludes a different namespace"
        );
        assert_eq!(wildcard_overlap(&[(&list, 3), (&same, 5)], None), 3);
        assert_eq!(
            wildcard_overlap(&[(&list, 3), (&other, 5)], None),
            usize::MAX
        );
        assert_eq!(
            wildcard_overlap(&[(&list, 3), (&excluded, 5)], None),
            usize::MAX
        );
        let any = wildcard(WildcardNs::Any);
        let foreign = wildcard(WildcardNs::Other);
        let empty = wildcard(WildcardNs::List(Vec::new()));
        UPA_SCAN_STEPS.with(|steps| steps.set(0));
        assert_eq!(wildcard_overlap(&[(&any, 3), (&foreign, 5)], None), 3);
        let broad_steps = UPA_SCAN_STEPS.with(Cell::get);
        UPA_SCAN_STEPS.with(|steps| steps.set(0));
        assert_eq!(
            wildcard_overlap(&[(&empty, 3), (&foreign, 5)], None),
            usize::MAX
        );
        let empty_list_steps = UPA_SCAN_STEPS.with(Cell::get);
        assert_eq!(
            broad_steps, empty_list_steps,
            "namespace-free wildcards require the same number of scans"
        );
    }

    #[test]
    fn mutation_particle_reachability_keeps_zero_width_and_budget_boundaries() {
        let doc = Document::parse(StringEventReader::from_str("<r><a/></r>")).expect("instance");
        let root = doc.document_element_handle().expect("root");
        let children: Vec<_> = NodeRef::new(&doc, root.as_node())
            .child_elements()
            .map(|element| {
                (
                    element.as_node().handle(),
                    "a",
                    expanded_key_compact(None, "a"),
                )
            })
            .collect();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);
        let mut particle = Particle {
            term: Term::Any(Wildcard {
                namespace: WildcardNs::Any,
                process: ProcessContents::Skip,
                not_qnames: Vec::new(),
            }),
            min_occurs: 0,
            max_occurs: MaxOccurs::Bounded(0),
        };
        let positions = checker.particle_reachable(&particle, &[], 0, &mut ReachMemo::default());
        assert_eq!(positions.into_iter().collect::<Vec<_>>(), [0]);
        particle.min_occurs = 1;
        particle.max_occurs = MaxOccurs::Bounded(1);
        for (budget, expected) in [(2, Vec::new()), (3, vec![1])] {
            let mut memo = ReachMemo {
                budget,
                ..ReachMemo::default()
            };
            assert_eq!(
                checker
                    .particle_reachable(&particle, &children, 0, &mut memo)
                    .into_iter()
                    .collect::<Vec<_>>(),
                expected
            );
        }
        for (work, expected) in [(2, Vec::new()), (3, vec![1])] {
            let mut memo = ReachMemo {
                work,
                ..ReachMemo::default()
            };
            assert_eq!(
                checker
                    .particle_reachable(&particle, &children, 0, &mut memo)
                    .into_iter()
                    .collect::<Vec<_>>(),
                expected
            );
        }
        particle.term = Term::Group(Group {
            compositor: Compositor::Sequence,
            particles: Vec::new(),
        });
        for (budget, expected) in [(3, Vec::new()), (4, vec![0])] {
            let mut memo = ReachMemo {
                budget,
                ..ReachMemo::default()
            };
            assert_eq!(
                checker
                    .particle_reachable(&particle, &[], 0, &mut memo)
                    .into_iter()
                    .collect::<Vec<_>>(),
                expected,
                "nullable term memoization at the original position, budget {budget}"
            );
        }
        for (work, expected) in [(3, Vec::new()), (4, vec![0])] {
            let mut memo = ReachMemo {
                work,
                ..ReachMemo::default()
            };
            assert_eq!(
                checker
                    .particle_reachable(&particle, &[], 0, &mut memo)
                    .into_iter()
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }

    #[test]
    fn mutation_required_repetitions_do_not_reexpand_completed_frontiers() {
        let doc =
            Document::parse(StringEventReader::from_str("<r><a/><a/><a/></r>")).expect("instance");
        let root = doc.document_element_handle().expect("root");
        let children: Vec<_> = NodeRef::new(&doc, root.as_node())
            .child_elements()
            .map(|element| {
                (
                    element.as_node().handle(),
                    "a",
                    expanded_key_compact(None, "a"),
                )
            })
            .collect();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);
        let optional = Particle {
            term: Term::Any(Wildcard {
                namespace: WildcardNs::Any,
                process: ProcessContents::Skip,
                not_qnames: Vec::new(),
            }),
            min_occurs: 0,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let repeated = Particle {
            term: Term::Group(Group {
                compositor: Compositor::Sequence,
                particles: vec![optional.clone(), optional],
            }),
            min_occurs: 1,
            max_occurs: MaxOccurs::Unbounded,
        };
        for (work, expected) in [(78, Vec::new()), (79, vec![0, 1, 2, 3])] {
            let mut memo = ReachMemo {
                work,
                ..ReachMemo::default()
            };
            let positions = checker.particle_reachable(&repeated, &children, 0, &mut memo);
            assert_eq!(positions.into_iter().collect::<Vec<_>>(), expected);
        }
    }

    fn compile_upa_fixture(
        source: &str,
        documents: &[(&str, &str)],
    ) -> Result<crate::xsd::Schema, crate::xsd::CompilationError> {
        let parse = |source| {
            Document::parse(StringEventReader::from_str(source))
                .map_err(crate::xsd::CompilationError::from)
        };
        let mut step = crate::xsd::Schema::compile(parse(source)?)?;
        loop {
            step = match step {
                crate::CompilationStep::Complete(schema) => return Ok(schema),
                crate::CompilationStep::Document(request) => {
                    if let Some((_, source)) = documents
                        .iter()
                        .find(|(location, _)| *location == request.location())
                    {
                        request.provide(parse(source)?)?
                    } else {
                        request.unavailable()?
                    }
                }
            };
        }
    }

    #[test]
    fn public_compilation_reuses_only_complete_upa_prechecks() {
        let definitions = "<xs:complexType name='T'><xs:sequence>\
          <xs:element name='a' type='xs:string'/>\
          </xs:sequence></xs:complexType><xs:element name='r' type='T'/>";
        let base = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'/>";
        let instance = Document::parse(StringEventReader::from_str("<r><a>ok</a></r>"))
            .expect("valid instance");
        for dependency in ["", "<xs:redefine schemaLocation='base.xsd'/>"] {
            let source = format!(
                "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
                 {dependency}{definitions}</xs:schema>"
            );
            UPA_CHECKS.with(|checks| checks.set(0));
            let schema =
                compile_upa_fixture(&source, &[("base.xsd", base)]).expect("valid type compiles");
            assert!(
                schema
                    .validate(&instance)
                    .expect("assessment completes")
                    .is_valid()
            );
            assert_eq!(
                UPA_CHECKS.with(Cell::get),
                1,
                "one pass is required even when redefine disables the compile-time precheck"
            );
        }
        let ambiguous = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
          <xs:complexType name='T'><xs:choice>\
            <xs:element name='a' type='xs:string'/><xs:element name='a' type='xs:string'/>\
          </xs:choice></xs:complexType><xs:element name='r' type='T'/></xs:schema>";
        UPA_CHECKS.with(|checks| checks.set(0));
        compile_upa_fixture(ambiguous, &[]).expect_err("ambiguous models fail compilation");
        assert_eq!(UPA_CHECKS.with(Cell::get), 1);
    }

    #[test]
    fn namespace_shadowed_types_keep_the_uncovered_upa_pass() {
        let main = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' xmlns:b='urn:b'>\
          <xs:import namespace='urn:a' schemaLocation='a.xsd'/>\
          <xs:import namespace='urn:b' schemaLocation='b.xsd'/>\
          <xs:element name='r' type='b:T'/></xs:schema>";
        let a = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' targetNamespace='urn:a'>\
          <xs:complexType name='T'><xs:sequence><xs:element name='a' type='xs:string'/>\
          </xs:sequence></xs:complexType></xs:schema>";
        let b = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' targetNamespace='urn:b'>\
          <xs:complexType name='T'><xs:sequence><xs:element name='b' type='xs:string'/>\
          </xs:sequence></xs:complexType></xs:schema>";
        UPA_CHECKS.with(|checks| checks.set(0));
        let schema = compile_upa_fixture(main, &[("a.xsd", a), ("b.xsd", b)])
            .expect("same-local names in different namespaces compile");
        assert_eq!(
            UPA_CHECKS.with(Cell::get),
            3,
            "the legacy precheck covers one projection; the expanded pass covers both types"
        );
        let instance = Document::parse(StringEventReader::from_str("<r><b>ok</b></r>"))
            .expect("valid instance");
        assert!(
            schema
                .validate(&instance)
                .expect("assessment completes")
                .is_valid()
        );
    }

    /// Compiles `source` and returns the collision-scan steps and the number of UPA checks it ran.
    fn upa_scan_work(source: &str) -> (usize, usize) {
        UPA_CHECKS.with(|checks| checks.set(0));
        UPA_SCAN_STEPS.with(|steps| steps.set(0));
        let document =
            Document::parse(crate::stream::adapters::StringEventReader::from_str(source))
                .expect("schema document");
        let _schema = crate::xsd::Schema::compile_with_options(
            document,
            crate::xsd::SchemaOptions::new().with_max_upa_work(100_000_000),
        )
        .expect("the deterministic model compiles")
        .into_result()
        .expect("no external schema documents");
        (UPA_SCAN_STEPS.with(Cell::get), UPA_CHECKS.with(Cell::get))
    }

    #[test]
    fn unary_upa_models_skip_scanning_but_nested_competition_still_fails() {
        for term in [
            "<xs:element name='a' type='xs:string' minOccurs='0' maxOccurs='unbounded'/>",
            "<xs:any minOccurs='0' maxOccurs='unbounded'/>",
            "<xs:choice maxOccurs='3'><xs:sequence maxOccurs='4'>\
             <xs:element name='a' type='xs:string' minOccurs='0' maxOccurs='2'/>\
             </xs:sequence></xs:choice>",
        ] {
            let source = format!(
                "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
                 <xs:complexType name='T'><xs:sequence>{term}</xs:sequence>\
                 </xs:complexType></xs:schema>"
            );
            let (steps, checks) = upa_scan_work(&source);
            assert!(checks > 0);
            assert_eq!(steps, 0, "{term}");
        }
        let ambiguous = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
          <xs:complexType name='T'><xs:sequence><xs:choice>\
          <xs:element name='a' type='xs:string'/><xs:element name='a' type='xs:string'/>\
          </xs:choice></xs:sequence></xs:complexType></xs:schema>";
        let error = compile_upa_fixture(ambiguous, &[]).expect_err("nested particles compete");
        assert!(error.to_string().contains("Unique Particle"));
    }

    /// An unbounded choice of N distinct elements puts all N positions in the FIRST set and in
    /// every FOLLOW set. Comparing every pair in each set costs about N³/2 steps; the scan must
    /// stay within a small multiple of the N(N + 1) transition entries.
    #[test]
    fn collision_scan_of_a_wide_unbounded_choice_is_linear_in_its_transitions() {
        use core::fmt::Write as _;
        const N: usize = 900;
        let mut particles = String::new();
        for i in 0..N {
            let _ = write!(particles, "<xs:element name='e{i}' type='xs:string'/>");
        }
        let source = format!(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
             <xs:complexType name='T'><xs:choice maxOccurs='unbounded'>{particles}</xs:choice>\
             </xs:complexType></xs:schema>"
        );
        let (steps, checks) = upa_scan_work(&source);
        let entries = checks * (N + 1) * N;
        assert!(checks >= 1, "the model is checked");
        assert!(
            steps >= entries,
            "{steps} steps cannot visit {entries} entries"
        );
        assert!(
            steps <= 4 * entries,
            "{steps} steps for {entries} transition entries"
        );
    }

    /// Each type that references one group of 40 optional elements inside an unbounded sequence
    /// builds an automaton whose 41 transition sets each hold all 40 positions. The scan work over
    /// 1,000 such types must stay within a small multiple of their transition entries.
    #[test]
    fn collision_scan_over_types_sharing_a_group_is_linear_in_their_transitions() {
        use core::fmt::Write as _;
        const TYPES: usize = 1_000;
        const PARTICLES: usize = 40;
        let mut particles = String::new();
        for i in 0..PARTICLES {
            let _ = write!(
                particles,
                "<xs:element name='e{i}' type='xs:string' minOccurs='0'/>"
            );
        }
        let mut types = String::new();
        for i in 0..TYPES {
            let _ = write!(
                types,
                "<xs:complexType name='T{i}'><xs:sequence maxOccurs='unbounded'>\
                 <xs:group ref='g'/></xs:sequence></xs:complexType>"
            );
        }
        let source = format!(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
             <xs:group name='g'><xs:sequence>{particles}</xs:sequence></xs:group>{types}\
             </xs:schema>"
        );
        let (steps, checks) = upa_scan_work(&source);
        let entries = checks * (PARTICLES + 1) * PARTICLES;
        assert!(checks >= TYPES, "every type is checked");
        assert!(
            steps >= entries,
            "{steps} steps cannot visit {entries} entries"
        );
        assert!(
            steps <= 4 * entries,
            "{steps} steps for {entries} transition entries"
        );
    }

    fn decl(name: &str) -> ElementDecl {
        ElementDecl {
            name: name.into(),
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

    fn particle(name: &str, min: u32, max: MaxOccurs) -> Particle {
        Particle {
            term: Term::Element(decl(name)),
            min_occurs: min,
            max_occurs: max,
        }
    }

    #[test]
    fn uniform_forward_blocks_preserve_order_minimum_and_operational_budget() {
        let block = seq(vec![
            particle("a", 1, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ]);
        let group = seq(vec![group_particle(
            seq(vec![group_particle(block.clone(), 1, MaxOccurs::Unbounded)]),
            3,
            MaxOccurs::Unbounded,
        )]);
        let plan = UniformRepeat::compile(&group).expect("uniform nested repeat");
        for (xml, valid) in [
            ("<r><a/><b/><a/><b/><a/><b/></r>", true),
            ("<r><a/><b/><a/><b/></r>", false),
            ("<r><a/><b/><b/><a/><a/><b/></r>", false),
            ("<r><a/><b/><a/><b/><a/></r>", false),
        ] {
            let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(xml))
                .expect("instance");
            let root = doc.document_element_handle().expect("root").as_node();
            let schema = Schema::new();
            let checker = Checker::new(&schema, &doc);
            let children = kids(&doc, root);
            assert_eq!(
                checker.uniform_repeat_match(&group, &children, plan, MAX_REACH_STEPS),
                Ok(valid)
            );
            if valid {
                assert_eq!(
                    checker.uniform_repeat_match(&group, &children, plan, 7),
                    Ok(true)
                );
                checker
                    .uniform_repeat_match(&group, &children, plan, 6)
                    .expect_err("repeat exceeds the operational step budget");
            }
        }
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a/><b/><a/><b/><a/><b/></r>",
        ))
        .expect("instance");
        let root = doc.document_element_handle().expect("root").as_node();
        let schema = Schema::new();
        let mut checker = Checker::new(&schema, &doc);
        checker.uniform_repeat_steps = 6;
        checker.check_content_model(
            NodeRef::new(&doc, root),
            &group,
            None,
            &BTreeMap::new(),
            false,
            Path::Root("r"),
        );
        let messages = checker.messages();
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(
            messages[0].contains("content-model matching limit exceeded"),
            "{messages:?}"
        );
        assert!(checker.resource_failed());
        assert!(
            UniformRepeat::compile(&seq(vec![group_particle(
                block.clone(),
                2,
                MaxOccurs::Bounded(2),
            )]))
            .is_none()
        );
        assert!(
            UniformRepeat::compile(&seq(vec![group_particle(block, 0, MaxOccurs::Unbounded,)]))
                .is_none()
        );
    }

    #[test]
    fn content_model_resource_failure_guards_short_circuit_fallback_and_choice_loops() {
        fn zero_mat_checker<'a>(schema: &'a Schema, doc: &'a Document) -> Checker<'a, Document> {
            let mut checker = Checker::new(schema, doc);
            checker.validation_work.set(1000);
            checker.xpath_budget = crate::xpath::MaterializationBudget::new(0)
                .with_operation_work_budget(
                    Arc::clone(&checker.validation_work),
                    VALIDATION_WORK_LIMIT,
                );
            checker
        }

        let fallback_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:simpleType name="AssertString">
            <xs:restriction base="xs:string">
              <xs:assertion test="true()"/>
            </xs:restriction>
          </xs:simpleType>
          <xs:element name="a" type="AssertString"/>
          <xs:complexType name="R">
            <xs:sequence>
              <xs:element ref="a"/>
              <xs:any processContents="skip" minOccurs="0"/>
              <xs:element name="b" type="xs:string"/>
            </xs:sequence>
          </xs:complexType>
          <xs:element name="r" type="R"/>
        </xs:schema>"#;
        let fallback_schema = super::super::super::parse::compile_with_options(
            fallback_xsd,
            &|_| None,
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11),
        )
        .expect("fallback schema");
        let r_ct = fallback_schema.complex_types.get("R").expect("R");
        let Content::Elements(group) = &r_ct.content else {
            panic!("expected element content for R");
        };

        // L1708 & L1709: first child's simple-type assertion exhausts xpath_budget materialization
        // (setting xpath_failure without populating resource_failure/entries); the next loop
        // iteration must restore the resource failure and return before assessing `<x/>`.
        let doc_two =
            Document::parse(StringEventReader::from_str("<r><a>ok</a><x/></r>")).expect("doc");
        let root_two = NodeRef::new(
            &doc_two,
            doc_two.document_element_handle().expect("root").as_node(),
        );
        let mut checker_two = zero_mat_checker(&fallback_schema, &doc_two);
        checker_two.check_content_model(
            root_two,
            group,
            None,
            &BTreeMap::new(),
            false,
            Path::Root("r"),
        );
        assert!(checker_two.resource_failure.is_some());
        assert_eq!(checker_two.entries.len(), 1);
        assert_eq!(
            checker_two.entries[0].category(),
            ValidationErrorCategory::ResourceLimit
        );
        assert!(
            checker_two.skipped_subtrees.is_empty(),
            "fallback loop must abort before validating trailing skip-wildcard child"
        );

        // L1800: greedy assign_group fails on `(a?)+ a` with one `<a>`, entering the fallback loop.
        // The sole child sets xpath_failure via materialization budget 0 (leaving validation_work
        // positive and resource_failure unset), then group_reachable reports structural_ok = true;
        // L1800 is the only guard that restores resource_failure before check_content_model returns.
        let a_decl = fallback_schema.element_by(None, "a").expect("a").clone();
        let repeatable_group = seq(vec![
            group_particle(
                seq(vec![Particle {
                    term: Term::Element(a_decl.clone()),
                    min_occurs: 0,
                    max_occurs: MaxOccurs::Bounded(1),
                }]),
                1,
                MaxOccurs::Unbounded,
            ),
            Particle {
                term: Term::Element(a_decl),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            },
        ]);
        let doc_one =
            Document::parse(StringEventReader::from_str("<r><a>ok</a></r>")).expect("doc");
        let root_one = NodeRef::new(
            &doc_one,
            doc_one.document_element_handle().expect("root").as_node(),
        );
        let mut checker_one = zero_mat_checker(&fallback_schema, &doc_one);
        checker_one.check_content_model(
            root_one,
            &repeatable_group,
            None,
            &BTreeMap::new(),
            false,
            Path::Root("r"),
        );
        assert!(checker_one.resource_failure.is_some());
        assert_eq!(checker_one.entries.len(), 1);
        assert_eq!(
            checker_one.entries[0].category(),
            ValidationErrorCategory::ResourceLimit
        );
    }

    #[test]
    fn content_model_choice_and_interleave_abort_on_resource_failure() {
        // L2481: match_group Choice must abort immediately after a failing branch when
        // resource_failed() is already set, rather than matching a later alternative.
        let choice_doc = Document::parse(StringEventReader::from_str("<r><c/></r>")).expect("doc");
        let choice_root = choice_doc
            .document_element_handle()
            .expect("root")
            .as_node();
        let choice_kids = kids(&choice_doc, choice_root);
        let schema = Schema::new();
        let choice_group = Group {
            compositor: Compositor::Choice,
            particles: vec![
                particle("b", 1, MaxOccurs::Bounded(1)),
                particle("c", 1, MaxOccurs::Bounded(1)),
            ],
        };
        let checker_choice = Checker::new(&schema, &choice_doc);
        checker_choice.validation_work.set(100);
        checker_choice
            .xpath_failure
            .borrow_mut()
            .replace(crate::Error::resource_limit(crate::Position::START));
        assert_eq!(
            checker_choice.match_group(&choice_group, &choice_kids, 0),
            None
        );

        // L3071: assign_choice_interleave must abort immediately after a failing branch when
        // resource_failed() is already set, rather than matching a later alternative.
        let interleave_doc =
            Document::parse(StringEventReader::from_str("<r><a/></r>")).expect("doc");
        let interleave_root = interleave_doc
            .document_element_handle()
            .expect("root")
            .as_node();
        let interleave_kids = kids(&interleave_doc, interleave_root);
        let interleave_choice = Group {
            compositor: Compositor::Choice,
            particles: vec![
                group_particle(
                    seq(vec![
                        particle("a", 1, MaxOccurs::Bounded(1)),
                        particle("b", 1, MaxOccurs::Bounded(1)),
                    ]),
                    1,
                    MaxOccurs::Bounded(1),
                ),
                particle("a", 1, MaxOccurs::Bounded(1)),
            ],
        };
        let open_w = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        let checker_interleave = Checker::new(&schema, &interleave_doc);
        checker_interleave.validation_work.set(100);
        checker_interleave
            .xpath_failure
            .borrow_mut()
            .replace(crate::Error::resource_limit(crate::Position::START));
        let mut interleave_out = Vec::new();
        assert_eq!(
            checker_interleave.assign_choice_interleave(
                &interleave_choice,
                &interleave_kids,
                0,
                &open_w,
                None,
                &mut interleave_out,
            ),
            None
        );
        assert!(interleave_out.is_empty());
    }

    #[test]
    fn all_particles_own_only_inlined_members() {
        let plain = Group {
            compositor: Compositor::All,
            particles: vec![particle("a", 1, MaxOccurs::Bounded(1))],
        };
        let index = AllParticles::new(&plain);
        assert!(index.flattened().is_empty());
        assert_eq!(index.particles(&plain).len(), 1);

        let nested = Group {
            compositor: Compositor::All,
            particles: vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                Particle {
                    term: Term::Group(Group {
                        compositor: Compositor::All,
                        particles: vec![
                            particle("b", 1, MaxOccurs::Bounded(1)),
                            particle("c", 1, MaxOccurs::Bounded(1)),
                        ],
                    }),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ],
        };
        let index = AllParticles::new(&nested);
        assert_eq!(index.flattened().len(), 3);
        assert_eq!(index.particles(&nested).len(), 3);
        assert_eq!(
            index
                .by_name
                .as_ref()
                .unwrap()
                .get(&expanded_key_compact(None, "c")),
            Some(&2)
        );
    }

    #[test]
    fn all_name_index_requires_disjoint_direct_elements() {
        let mut direct = vec![
            particle("a", 1, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ];
        let index = all_name_index(&direct);
        assert_eq!(
            index
                .as_ref()
                .unwrap()
                .get(&expanded_key_compact(None, "a")),
            Some(&0),
            "direct names use the indexed matcher"
        );
        let mut repeated = direct.clone();
        repeated.push(particle("a", 0, MaxOccurs::Bounded(1)));
        assert!(all_name_index(&repeated).is_none());

        let mut reference = direct.clone();
        if let Term::Element(decl) = &mut reference[0].term {
            decl.reference = true;
        }
        assert!(all_name_index(&reference).is_none());
        if let Term::Element(decl) = &mut direct[0].term {
            decl.reference = true;
            decl.block.substitution = true;
        }
        assert!(all_name_index(&direct).is_some());

        let nested = vec![Particle {
            term: Term::Group(Group {
                compositor: Compositor::All,
                particles: vec![particle("a", 1, MaxOccurs::Bounded(1))],
            }),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        }];
        assert!(all_name_index(&nested).is_none());
    }

    #[test]
    #[should_panic(expected = "direct sequence contains only element particles")]
    fn direct_element_decl_rejects_non_element_terms() {
        direct_element_decl(&Term::Group(Group {
            compositor: Compositor::Sequence,
            particles: Vec::new(),
        }));
    }

    #[test]
    fn mutant_check_content_model_end_guard_and_comparison() {
        // A partial match must report the specific "unexpected element" diagnostic rather than the
        // generic content-model fallback, which the `_` arm would also produce.
        let doc =
            Document::parse(StringEventReader::from_str(r#"<root><a/><extra/></root>"#)).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let schema = Schema::new();
        let mut checker = Checker::new(&schema, &doc);

        // A content model that matches exactly one "a" child; the second "extra" child is unexpected.
        let group = Group {
            compositor: Compositor::Sequence,
            particles: vec![particle("a", 1, MaxOccurs::Bounded(1))],
        };
        checker.check_content_model(
            NodeRef::new(checker.doc, root),
            &group,
            None,
            &BTreeMap::new(),
            false,
            Path::Root("root"),
        );
        assert!(
            checker
                .messages()
                .iter()
                .any(|e| e.contains("unexpected element 'extra'")),
            "an extra element after a full match must name it specifically; got {:?}",
            checker.messages()
        );
    }
    #[test]
    fn mutant_particle_present_count_threshold() {
        let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);

        let counts: BTreeMap<CompactString, u32> = BTreeMap::new(); // count("a") = 0 → absent
        let p = Particle {
            term: Term::Element(decl("a")),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        assert!(
            !checker.particle_present(&p, &counts),
            "element with count 0 must not be considered present"
        );
        let mut counts_with = BTreeMap::new();
        counts_with.insert(expanded_key_compact(None, "a"), 1_u32);
        assert!(
            checker.particle_present(&p, &counts_with),
            "element with count 1 must be considered present"
        );
    }
    #[test]
    fn reachability_draws_every_element_from_one_validation_allowance() {
        let doc =
            Document::parse(StringEventReader::from_str(r"<root><a/><a/><a/></root>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let schema = Schema::new();
        let children: Vec<_> = crate::dom::NodeRef::new(&doc, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .map(|c| {
                let local = doc.local_name(c).unwrap_or("");
                let key = expanded_key_compact(doc.namespace_uri(c), local);
                (c, local, key)
            })
            .collect();
        let group = Group {
            compositor: Compositor::Sequence,
            particles: vec![particle("a", 0, MaxOccurs::Unbounded)],
        };

        // Computing a set charges its growth.
        let work = Arc::new(crate::U64Cell::new(u64::MAX));
        let checker = Checker::new(&schema, &doc).with_validation_work(Arc::clone(&work));
        assert!(checker.group_reachable(&group, &children, 0).is_some());
        let one_element = u64::MAX - work.get();
        assert!(
            one_element >= 8,
            "set growth must be charged: {one_element}"
        );
        work.set(one_element + one_element / 2);
        assert!(checker.group_reachable(&group, &children, 0).is_some());
        assert!(
            checker.group_reachable(&group, &children, 0).is_none(),
            "a second element must not get a fresh allowance"
        );
        assert_eq!(work.get(), 0);
    }

    /// Every cut of the validation work fails the whole reachability query, whichever memo hit or
    /// set merge runs out first.
    #[test]
    fn reachability_fails_at_every_work_cut() {
        let doc = Document::parse(StringEventReader::from_str(
            r"<root><a/><a/><b/><a/><b/></root>",
        ))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let schema = Schema::new();
        let children = kids(&doc, root);
        let one = MaxOccurs::Bounded(1);
        let either = choice(vec![particle("b", 1, one), particle("a", 1, one)]);
        let block = seq(vec![
            particle("a", 0, MaxOccurs::Unbounded),
            group_particle(either, 1, one),
        ]);
        let group = seq(vec![
            group_particle(block, 0, MaxOccurs::Unbounded),
            particle("a", 0, one),
        ]);
        let work = Arc::new(crate::U64Cell::new(u64::MAX));
        let checker = Checker::new(&schema, &doc).with_validation_work(Arc::clone(&work));
        let reached = checker.group_reachable(&group, &children, 0).unwrap();
        assert!(reached.contains(children.len()));
        let needed = u64::MAX - work.get();
        for limit in 0..needed {
            work.set(limit);
            assert!(
                checker.group_reachable(&group, &children, 0).is_none(),
                "work {limit} of {needed} must not suffice"
            );
            assert_eq!(work.get(), 0);
        }
        work.set(needed);
        assert_eq!(checker.group_reachable(&group, &children, 0), Some(reached));
    }

    #[test]
    fn reachability_memoizes_and_stops_at_the_work_budget() {
        let doc =
            Document::parse(StringEventReader::from_str(r"<root><a/><a/><a/></root>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);
        let children: Vec<_> = crate::dom::NodeRef::new(&doc, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .map(|c| {
                let local = doc.local_name(c).unwrap_or("");
                let key = expanded_key_compact(doc.namespace_uri(c), local);
                (c, local, key)
            })
            .collect();
        let group = Group {
            compositor: Compositor::Sequence,
            particles: vec![particle("a", 0, MaxOccurs::Unbounded)],
        };

        // A second call with the same (group, pos) key is served from the memo, charging only the
        // copied positions to the validation work.
        let mut memo = ReachMemo::default();
        let first = checker.group_reachable_memo(&group, &children, 0, &mut memo);
        let (budget_after_first, work_after_first) = (memo.budget, memo.work);
        let second = checker.group_reachable_memo(&group, &children, 0, &mut memo);
        assert_eq!(
            first, second,
            "the memoized result must match the computed one"
        );
        assert_eq!(
            memo.budget, budget_after_first,
            "a memo hit must not take a matching step"
        );
        assert_eq!(
            work_after_first - memo.work,
            4,
            "a memo hit must charge each copied position"
        );

        // The per-particle memo behaves the same way, keyed on the particle's address.
        let repeated = particle("a", 0, MaxOccurs::Unbounded);
        let first = checker.particle_reachable(&repeated, &children, 0, &mut memo);
        let (budget_after_first, work_after_first) = (memo.budget, memo.work);
        let second = checker.particle_reachable(&repeated, &children, 0, &mut memo);
        assert_eq!(
            first, second,
            "the memoized result must match the computed one"
        );
        assert_eq!(
            memo.budget, budget_after_first,
            "a memo hit must not take a matching step"
        );
        assert_eq!(
            work_after_first - memo.work,
            4,
            "a memo hit must charge each copied position"
        );

        // An exhausted budget makes every reachability entry point fail closed with no positions.
        let mut spent = ReachMemo {
            budget: 1,
            ..ReachMemo::default()
        };
        assert!(
            checker
                .group_reachable_memo(&group, &children, 0, &mut spent)
                .is_empty(),
            "an exhausted budget must yield no reachable positions"
        );
        let mut spent = ReachMemo {
            budget: 1,
            ..ReachMemo::default()
        };
        assert!(
            checker
                .particle_reachable(
                    &particle("a", 0, MaxOccurs::Unbounded),
                    &children,
                    0,
                    &mut spent
                )
                .is_empty(),
            "an exhausted budget must yield no reachable positions"
        );

        // A budget that runs out *inside* the occurrence loop also fails closed.
        let mut mid = ReachMemo {
            budget: 4,
            ..ReachMemo::default()
        };
        assert!(
            checker
                .particle_reachable(
                    &particle("a", 1, MaxOccurs::Unbounded),
                    &children,
                    0,
                    &mut mid
                )
                .is_empty(),
            "exhausting the budget mid-loop must yield no reachable positions"
        );
    }
    #[test]
    fn mutant_particle_reachable_advancing_check() {
        let doc = Document::parse(StringEventReader::from_str(r#"<root><a/><a/></root>"#)).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);

        let children: Vec<_> = crate::dom::NodeRef::new(&doc, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .map(|c| {
                let local = doc.local_name(c).unwrap_or("");
                let key = expanded_key_compact(doc.namespace_uri(c), local);
                (c, local, key)
            })
            .collect();

        // A particle matching exactly 2 "a"s must match both children.
        let group = Group {
            compositor: Compositor::Sequence,
            particles: vec![particle("a", 2, MaxOccurs::Bounded(2))],
        };
        let end = checker.match_group(&group, &children, 0);
        assert_eq!(
            end,
            Some(2),
            "2 'a' elements must match the 2-occurrence particle"
        );
    }
    #[test]
    fn mutant_match_group_choice_advancing_check() {
        let doc = Document::parse(StringEventReader::from_str(r#"<root><b/></root>"#)).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);

        let children: Vec<_> = crate::dom::NodeRef::new(&doc, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .map(|c| {
                let local = doc.local_name(c).unwrap_or("");
                let key = expanded_key_compact(doc.namespace_uri(c), local);
                (c, local, key)
            })
            .collect();

        // The required branch must take precedence over an earlier empty optional match.
        let group = Group {
            compositor: Compositor::Choice,
            particles: vec![
                particle("a", 0, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        };
        let end = checker.match_group(&group, &children, 0);
        assert_eq!(
            end,
            Some(1),
            "Choice must prefer the advancing match over the empty one"
        );
    }
    #[test]
    fn mutant_match_all_operators() {
        let doc = Document::parse(StringEventReader::from_str(r#"<root><a/><b/></root>"#)).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);

        let children: Vec<_> = crate::dom::NodeRef::new(&doc, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .map(|c| {
                let local = doc.local_name(c).unwrap_or("");
                let key = expanded_key_compact(doc.namespace_uri(c), local);
                (c, local, key)
            })
            .collect();

        // An xs:all group requiring exactly one "a" and one "b": must match both.
        let group = Group {
            compositor: Compositor::All,
            particles: vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        };
        let end = checker.match_group(&group, &children, 0);
        assert_eq!(end, Some(2), "xs:all with a+b must match both children");

        // Reversed order must also match.
        let doc2 =
            Document::parse(StringEventReader::from_str(r#"<root><b/><a/></root>"#)).unwrap();
        let root2 = doc2
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let checker2 = Checker::new(&schema, &doc2);
        let children2: Vec<_> = crate::dom::NodeRef::new(&doc2, root2)
            .child_elements()
            .map(|element| element.as_node().handle())
            .map(|c| {
                let local = doc2.local_name(c).unwrap_or("");
                let key = expanded_key_compact(doc2.namespace_uri(c), local);
                (c, local, key)
            })
            .collect();
        let end2 = checker2.match_group(&group, &children2, 0);
        assert_eq!(end2, Some(2), "xs:all must match children in any order");
    }
    #[test]
    fn mutant_match_particle_advancing_and_min_count() {
        let doc =
            Document::parse(StringEventReader::from_str(r#"<root><a/><a/><a/></root>"#)).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);

        let children: Vec<_> = crate::dom::NodeRef::new(&doc, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .map(|c| {
                let local = doc.local_name(c).unwrap_or("");
                let key = expanded_key_compact(doc.namespace_uri(c), local);
                (c, local, key)
            })
            .collect();

        // min=2, max=2: exactly 2 "a"s are required; must consume exactly 2 and leave the 3rd.
        let p_exact = particle("a", 2, MaxOccurs::Bounded(2));
        let group_exact = Group {
            compositor: Compositor::Sequence,
            particles: vec![p_exact],
        };
        let end = checker.match_group(&group_exact, &children, 0);
        assert_eq!(
            end,
            Some(2),
            "particle min=2,max=2 must consume exactly 2 children"
        );

        // min=3, max=3: exactly 3 "a"s required → matches all 3.
        let p_three = particle("a", 3, MaxOccurs::Bounded(3));
        let group_three = Group {
            compositor: Compositor::Sequence,
            particles: vec![p_three],
        };
        let end3 = checker.match_group(&group_three, &children, 0);
        assert_eq!(
            end3,
            Some(3),
            "particle min=max=3 must consume all 3 children"
        );

        // min=4, max=Unbounded: not enough children → no match.
        let p_four = particle("a", 4, MaxOccurs::Unbounded);
        let group_four = Group {
            compositor: Compositor::Sequence,
            particles: vec![p_four],
        };
        let end4 = checker.match_group(&group_four, &children, 0);
        assert!(
            end4.is_none(),
            "particle min=4 must fail when only 3 children present"
        );
    }
    #[test]
    fn mutant_assign_group_choice_advancing_and_conditions() {
        let doc = Document::parse(StringEventReader::from_str(r#"<root><b/></root>"#)).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);

        let children: Vec<_> = crate::dom::NodeRef::new(&doc, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .map(|c| {
                let local = doc.local_name(c).unwrap_or("");
                let key = expanded_key_compact(doc.namespace_uri(c), local);
                (c, local, key)
            })
            .collect();
        let mut out = Vec::<ChildMatch>::new();

        // Choice with optional "a" then required "b": advancing match for "b" must win.
        let group = Group {
            compositor: Compositor::Choice,
            particles: vec![
                particle("a", 0, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        };
        let end = checker.assign_group(&group, &children, 0, &mut out);
        assert_eq!(
            end,
            Some(1),
            "advancing match for b must be returned from Choice"
        );
        out.clear();

        // Empty choice (all-optional): must return Some(0) when no children match.
        let doc2 = Document::parse(StringEventReader::from_str(r#"<root/>"#)).unwrap();
        let checker2 = Checker::new(&schema, &doc2);
        let empty_children: Vec<(_, &str, CompactString)> = Vec::new();
        let group_opt = Group {
            compositor: Compositor::Choice,
            particles: vec![particle("a", 0, MaxOccurs::Bounded(1))],
        };
        let end_empty = checker2.assign_group(&group_opt, &empty_children, 0, &mut out);
        assert_eq!(
            end_empty,
            Some(0),
            "all-optional Choice with no children must return Some(0)"
        );

        // A required, non-emptiable particle cannot admit empty content.
        let group_required = Group {
            compositor: Compositor::Choice,
            particles: vec![particle("a", 1, MaxOccurs::Bounded(1))],
        };
        let end_required = checker2.assign_group(&group_required, &empty_children, 0, &mut out);
        assert!(
            end_required.is_none(),
            "Choice with only a required, non-emptiable particle must reject empty content"
        );

        // A structurally empty nested group remains emptiable with a nonzero particle minimum.
        let group_nested_empty = Group {
            compositor: Compositor::Choice,
            particles: vec![Particle {
                term: Term::Group(Group {
                    compositor: Compositor::Sequence,
                    particles: vec![],
                }),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        };
        let end_nested_empty =
            checker2.assign_group(&group_nested_empty, &empty_children, 0, &mut out);
        assert_eq!(
            end_nested_empty,
            Some(0),
            "Choice with a structurally-emptiable nested group must accept empty content \
                 even though the particle's own min_occurs is nonzero"
        );
    }
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "related content-model cases share setup"
    )]
    fn mutant_assign_all_correctness() {
        let doc = Document::parse(StringEventReader::from_str(r#"<root><a/><b/></root>"#)).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);

        let children: Vec<_> = crate::dom::NodeRef::new(&doc, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .map(|c| {
                let local = doc.local_name(c).unwrap_or("");
                let key = expanded_key_compact(doc.namespace_uri(c), local);
                (c, local, key)
            })
            .collect();

        let group = Group {
            compositor: Compositor::All,
            particles: vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        };
        let mut out = Vec::<ChildMatch>::new();

        let end = checker.assign_all(&group, &children, 0, &mut out);
        assert_eq!(
            end,
            Some(2),
            "assign_all must consume both a and b, returning pos 2"
        );
        assert_eq!(
            out.len(),
            2,
            "assign_all must produce two ChildMatch entries"
        );
        out.clear();

        // Missing required child → must return None.
        let children_a_only: Vec<_> = children[..1].to_vec();
        let end_fail = checker.assign_all(&group, &children_a_only, 0, &mut out);
        assert!(
            end_fail.is_none(),
            "assign_all must return None when a required child is missing"
        );
        assert!(out.is_empty(), "assign_all must clear out when failing");

        // An over-occurring particle must be rejected rather than silently absorbed.
        let doc_extra =
            Document::parse(StringEventReader::from_str(r#"<root><a/><a/><b/></root>"#)).unwrap();
        let root_extra = doc_extra
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let checker_extra = Checker::new(&schema, &doc_extra);
        let children_extra: Vec<_> = crate::dom::NodeRef::new(&doc_extra, root_extra)
            .child_elements()
            .map(|element| element.as_node().handle())
            .map(|c| {
                let local = doc_extra.local_name(c).unwrap_or("");
                let key = expanded_key_compact(doc_extra.namespace_uri(c), local);
                (c, local, key)
            })
            .collect();
        let mut out_extra = Vec::<ChildMatch>::new();
        let end_extra = checker_extra.assign_all(&group, &children_extra, 0, &mut out_extra);
        assert!(
            end_extra.is_none(),
            "assign_all must reject an over-occurring particle (two 'a's against max_occurs=1)"
        );

        // Non-advancing empty matches cannot satisfy a positive minimum occurrence.
        let group_phantom = Group {
            compositor: Compositor::All,
            particles: vec![
                Particle {
                    term: Term::Group(Group {
                        compositor: Compositor::Sequence,
                        particles: vec![],
                    }),
                    min_occurs: 2,
                    max_occurs: MaxOccurs::Bounded(2),
                },
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        };
        let doc_b_only =
            Document::parse(StringEventReader::from_str(r#"<root><b/></root>"#)).unwrap();
        let root_b_only = doc_b_only
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let checker_b_only = Checker::new(&schema, &doc_b_only);
        let children_b_only: Vec<_> = crate::dom::NodeRef::new(&doc_b_only, root_b_only)
            .child_elements()
            .map(|element| element.as_node().handle())
            .map(|c| {
                let local = doc_b_only.local_name(c).unwrap_or("");
                let key = expanded_key_compact(doc_b_only.namespace_uri(c), local);
                (c, local, key)
            })
            .collect();
        let mut out_b_only = Vec::<ChildMatch>::new();
        let end_b_only =
            checker_b_only.assign_all(&group_phantom, &children_b_only, 0, &mut out_b_only);
        assert!(
            end_b_only.is_none(),
            "assign_all must not let a non-advancing match satisfy min_occurs=2 on a phantom \
                 (vacuously-empty) particle"
        );
    }
    #[test]
    fn mutant_assign_particle_min_count_operators() {
        let doc = Document::parse(StringEventReader::from_str(r#"<root><a/></root>"#)).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);

        let children: Vec<_> = crate::dom::NodeRef::new(&doc, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .map(|c| {
                let local = doc.local_name(c).unwrap_or("");
                let key = expanded_key_compact(doc.namespace_uri(c), local);
                (c, local, key)
            })
            .collect();
        let mut out = Vec::<ChildMatch>::new();

        // min=1, max=1: exactly one "a" → must succeed with end=1.
        let p = particle("a", 1, MaxOccurs::Bounded(1));
        let end = checker.assign_particle(&p, &children, 0, &mut out);
        assert_eq!(
            end,
            Some(1),
            "assign_particle min=max=1 must succeed consuming one child"
        );
        out.clear();

        // min=2, max=Unbounded with only one child → must fail.
        let p2 = particle("a", 2, MaxOccurs::Unbounded);
        let end2 = checker.assign_particle(&p2, &children, 0, &mut out);
        assert!(
            end2.is_none(),
            "assign_particle min=2 with one child must fail"
        );
        assert!(out.is_empty());
    }
    #[test]
    fn mutant_substitution_derivation_blocked_or_assignments() {
        // A member cannot extend a head type that blocks extension.
        let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let mut schema = Schema::new();

        // Head type: block=extension (set only on the complex type, NOT on the element decl).
        schema.complex_types.insert(
            "HeadType".to_string(),
            Arc::new(ComplexType {
                block: DerivationSet {
                    extension: true,
                    restriction: false,
                    substitution: false,
                    all: false,
                },
                ..ur_any_type()
            }),
        );
        schema.complex_types.insert(
            "DerivedType".to_string(),
            Arc::new(ComplexType {
                derivation: Some(Derivation {
                    method: DerivationMethod::Extension,
                    base: "HeadType".into(),
                }),
                block: DerivationSet::default(),
                ..ur_any_type()
            }),
        );
        // The member element declares DerivedType.
        schema.elements.insert(
            expanded_key(None, "member"),
            ElementDecl {
                type_ref: TypeRef::named_local("DerivedType"),
                ..decl("member")
            },
        );

        // The head element's own block is clear; blocking must come from the complex type's block.
        let head = ElementDecl {
            type_ref: TypeRef::named_local("HeadType"),
            block: DerivationSet::default(), // no block on the element itself
            ..decl("head")
        };
        let checker = Checker::new(&schema, &doc);
        let blocked = checker.substitution_derivation_blocked(&head, &expanded_key(None, "member"));
        assert!(
            blocked,
            "member extending a block=extension head type must be derivation-blocked"
        );
    }
    #[test]
    fn mutant_flatten_all_particles_guard_conditions() {
        // Only a single-occurrence `all` group reference may be flattened.
        let a = particle("a", 1, MaxOccurs::Bounded(1));
        let b = particle("b", 1, MaxOccurs::Bounded(1));

        // An xs:all group ref with min=max=1 → must be flattened.
        let nested_all = Group {
            compositor: Compositor::All,
            particles: vec![a.clone(), b.clone()],
        };
        let wrapper = Particle {
            term: Term::Group(nested_all.clone()),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let outer = vec![wrapper];
        let flat = flatten_all_particles(&outer);
        assert_eq!(
            flat.len(),
            2,
            "nested all-group with min=max=1 must be flattened to 2 particles"
        );

        // A Sequence ref with min=max=1 → must NOT be flattened.
        let nested_seq = Group {
            compositor: Compositor::Sequence,
            particles: vec![a.clone(), b.clone()],
        };
        let seq_wrapper = Particle {
            term: Term::Group(nested_seq),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let flat_seq = flatten_all_particles(&[seq_wrapper]);
        assert_eq!(flat_seq.len(), 1, "nested sequence must not be flattened");

        // An xs:all ref with min=0 → must NOT be flattened.
        let min0_wrapper = Particle {
            term: Term::Group(nested_all.clone()),
            min_occurs: 0,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let flat_min0 = flatten_all_particles(&[min0_wrapper]);
        assert_eq!(
            flat_min0.len(),
            1,
            "all-group ref with min=0 must not be flattened"
        );

        // An xs:all ref with max=Unbounded → must NOT be flattened.
        let maxu_wrapper = Particle {
            term: Term::Group(nested_all),
            min_occurs: 1,
            max_occurs: MaxOccurs::Unbounded,
        };
        let flat_maxu = flatten_all_particles(&[maxu_wrapper]);
        assert_eq!(
            flat_maxu.len(),
            1,
            "all-group ref with max=unbounded must not be flattened"
        );
    }
    #[test]
    fn mutant_particle_matches_empty_fn_value() {
        assert!(
            !particle_matches_empty(&particle("req", 1, MaxOccurs::Bounded(1))),
            "required element particle must not match empty"
        );
        assert!(
            !particle_matches_empty(&Particle {
                term: Term::Any(Wildcard {
                    namespace: WildcardNs::Any,
                    process: ProcessContents::Skip,
                    not_qnames: Vec::new(),
                }),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }),
            "required any-wildcard particle must not match empty"
        );
        assert!(
            particle_matches_empty(&particle("opt", 0, MaxOccurs::Bounded(1))),
            "optional particle must match empty"
        );
    }
    #[test]
    fn mutant_group_has_repeatable_subgroup_fn_value_and_operators() {
        // Element terms never count as repeatable subgroups; group and wildcard terms may.
        let fixed_subgroup = Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                term: Term::Group(Group {
                    compositor: Compositor::Choice,
                    particles: vec![particle("a", 1, MaxOccurs::Bounded(1))],
                }),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        };
        assert!(
            !group_has_repeatable_subgroup(&fixed_subgroup),
            "a fixed-occurrence (min=max=1) Group particle must not be considered repeatable"
        );

        // An optional sub-group (min=0, max=1): the group-ref particle is repeatable.
        let optional_subgroup = Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                term: Term::Group(Group {
                    compositor: Compositor::Choice,
                    particles: vec![particle("a", 1, MaxOccurs::Bounded(1))],
                }),
                min_occurs: 0, // not 1 → repeatable
                max_occurs: MaxOccurs::Bounded(1),
            }],
        };
        assert!(
            group_has_repeatable_subgroup(&optional_subgroup),
            "an optional (min=0) Group particle must be considered repeatable"
        );

        // An unbounded sub-group (min=1, max=Unbounded): repeatable.
        let unbounded_subgroup = Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                term: Term::Group(Group {
                    compositor: Compositor::Choice,
                    particles: vec![particle("a", 1, MaxOccurs::Bounded(1))],
                }),
                min_occurs: 1,
                max_occurs: MaxOccurs::Unbounded, // not Bounded(1) → repeatable
            }],
        };
        assert!(
            group_has_repeatable_subgroup(&unbounded_subgroup),
            "an unbounded Group particle must be considered repeatable"
        );

        // A repeatable Any wildcard.
        let repeatable_any = Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                term: Term::Any(Wildcard {
                    namespace: WildcardNs::Any,
                    process: ProcessContents::Skip,
                    not_qnames: Vec::new(),
                }),
                min_occurs: 0, // optional → repeatable
                max_occurs: MaxOccurs::Bounded(1),
            }],
        };
        assert!(
            group_has_repeatable_subgroup(&repeatable_any),
            "an optional Any particle must be considered repeatable"
        );
    }

    #[test]
    fn occurrence_maxima_preserve_bounded_and_unbounded_contributions() {
        let group = Group {
            compositor: Compositor::Sequence,
            particles: vec![
                particle("a", 0, MaxOccurs::Bounded(2)),
                particle("a", 0, MaxOccurs::Bounded(3)),
                particle("b", 0, MaxOccurs::Unbounded),
            ],
        };
        let maxima = max_occurrences_by_name(&group);
        assert_eq!(maxima.get(&expanded_key_compact(None, "a")), Some(&Some(5)));
        assert_eq!(maxima.get(&expanded_key_compact(None, "b")), Some(&None));

        let nested = Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                term: Term::Group(group),
                min_occurs: 0,
                max_occurs: MaxOccurs::Bounded(4),
            }],
        };
        let maxima = max_occurrences_by_name(&nested);
        assert_eq!(
            maxima.get(&expanded_key_compact(None, "a")),
            Some(&Some(20))
        );
        assert_eq!(maxima.get(&expanded_key_compact(None, "b")), Some(&None));
    }

    #[test]
    fn emptiness_uses_choice_any_and_sequence_all_semantics() {
        let optional = particle("a", 0, MaxOccurs::Bounded(1));
        let required = particle("b", 1, MaxOccurs::Bounded(1));
        assert!(particle_matches_empty(&Particle {
            term: Term::Group(Group {
                compositor: Compositor::Choice,
                particles: vec![required.clone(), optional.clone()],
            }),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        }));
        assert!(!particle_matches_empty(&Particle {
            term: Term::Group(Group {
                compositor: Compositor::Sequence,
                particles: vec![required, optional],
            }),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        }));
    }

    #[test]
    fn glushkov_fragments_distinguish_repetition_from_distinct_particles() {
        let schema = Schema::new();
        let repeated_leaf = Group {
            compositor: Compositor::Sequence,
            particles: vec![particle("a", 1, MaxOccurs::Bounded(2))],
        };
        let mut errors = Vec::new();
        check_upa(&schema, &repeated_leaf, "Repeated", &mut errors, false);
        assert!(errors.is_empty(), "{errors:?}");

        let distinct_leaf = Group {
            compositor: Compositor::Sequence,
            particles: vec![
                particle("a", 1, MaxOccurs::Bounded(2)),
                particle("a", 1, MaxOccurs::Bounded(1)),
            ],
        };
        check_upa(&schema, &distinct_leaf, "Distinct", &mut errors, false);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("content model of 'Distinct'"));
        assert!(errors[0].contains("can match two particles"));

        let choice = Group {
            compositor: Compositor::Choice,
            particles: vec![
                particle("a", 0, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        };
        let frag = Glushkov::new(&schema, false).build_group(&choice);
        assert!(frag.nullable);
        assert_eq!(frag.first.len(), 2);
        assert_eq!(frag.last.len(), 2);
    }

    #[test]
    fn glushkov_occurrence_expansion_honors_zero_cap_and_unbounded_shapes() {
        let schema = Schema::new();

        let mut zero = Glushkov::new(&schema, false);
        let frag = zero.build_particle(&particle("a", 5, MaxOccurs::Bounded(0)));
        assert!(frag.nullable);
        assert!(frag.first.is_empty());
        assert!(frag.last.is_empty());
        assert!(zero.labels.is_empty());

        let mut bounded = Glushkov::new(&schema, false);
        let frag = bounded.build_particle(&particle("a", 20, MaxOccurs::Bounded(20)));
        assert!(!frag.nullable);
        assert_eq!(bounded.labels.len(), 20);
        assert_eq!(frag.first.len(), 1);
        assert_eq!(frag.last.len(), 1);

        let mut fixed = Glushkov::new(&schema, false);
        let frag = fixed.build_particle(&particle("a", 21, MaxOccurs::Bounded(21)));
        assert!(!frag.nullable);
        let last = *frag.last.iter().next().unwrap();
        assert!(fixed.follow[last].is_empty());
        let group = seq(vec![
            particle("a", 21, MaxOccurs::Bounded(21)),
            particle("a", 1, MaxOccurs::Bounded(1)),
        ]);
        let mut errors = Vec::new();
        check_upa(&schema, &group, "fixed-repeat", &mut errors, false);
        assert!(errors.is_empty(), "{errors:?}");

        let mut capped = Glushkov::new(&schema, false);
        let frag = capped.build_particle(&particle("a", 1, MaxOccurs::Bounded(21)));
        assert!(!frag.nullable);
        assert_eq!(capped.labels.len(), 1);
        let only = *frag.first.iter().next().unwrap();
        assert!(capped.follow[only].contains(&only));

        let mut unbounded = Glushkov::new(&schema, false);
        let frag = unbounded.build_particle(&particle("a", 0, MaxOccurs::Unbounded));
        assert!(frag.nullable);
        assert_eq!(unbounded.labels.len(), 1);
        let only = *frag.first.iter().next().unwrap();
        assert!(unbounded.follow[only].contains(&only));

        let mut mandatory = Glushkov::new(&schema, false);
        let frag = mandatory.build_particle(&particle("a", 21, MaxOccurs::Unbounded));
        assert!(!frag.nullable);
        assert_eq!(mandatory.labels.len(), 20);
        let last = *frag.last.iter().next().unwrap();
        assert!(mandatory.follow[last].contains(&last));
    }

    #[test]
    fn campaign_glushkov_position_word_boundaries_preserve_the_work_limit() {
        let schema = Schema::new();
        let term = Term::Any(Wildcard {
            namespace: super::super::super::model::WildcardNs::Any,
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        });
        let mut builder = Glushkov::new(&schema, false);
        builder.budget = 130;
        for _ in 0..63 {
            let fragment = builder.build_term(&term);
            assert!(!fragment.nullable);
        }
        assert_eq!(builder.labels.len(), 63);
        assert_eq!(builder.budget, 4);
        assert!(!builder.exhausted);
        let fragment = builder.build_term(&term);
        assert_eq!(fragment.first, BTreeSet::from([63]));
        assert_eq!(fragment.last, BTreeSet::from([63]));
        assert_eq!(builder.budget, 1);
        assert!(!builder.exhausted);
        let fragment = builder.build_term(&term);
        assert!(fragment.first.is_empty());
        assert_eq!(builder.labels.len(), 64);
        assert!(builder.exhausted);
        assert!(!builder.charge(0));
    }

    #[test]
    fn campaign_glushkov_link_budget_is_charged_before_inserting_edges() {
        let schema = Schema::new();
        let term = Term::Any(Wildcard {
            namespace: super::super::super::model::WildcardNs::Any,
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        });
        for budget in [4, 5] {
            let mut builder = Glushkov::new(&schema, false);
            for _ in 0..4 {
                let _ = builder.build_term(&term);
            }
            builder.budget = budget;
            builder.link(&BTreeSet::from([0, 1]), &BTreeSet::from([2, 3]));
            if budget == 4 {
                assert!(builder.exhausted);
                assert!(builder.follow.iter().all(BTreeSet::is_empty));
            } else {
                assert!(!builder.exhausted);
                assert_eq!(builder.budget, 1);
                assert_eq!(builder.follow[0], BTreeSet::from([2, 3]));
                assert_eq!(builder.follow[1], BTreeSet::from([2, 3]));
            }
        }
    }

    #[test]
    fn campaign_glushkov_substitution_closures_are_shared_charged_once_and_blockable() {
        let schema = super::super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="h" type="xs:string"/><xs:element name="a" type="xs:string" substitutionGroup="h"/><xs:element name="b" type="xs:string" substitutionGroup="h"/></xs:schema>"#,
            &|_| None,
        ).unwrap();
        let mut declaration = schema.element_by(None, "h").unwrap().clone();
        declaration.reference = true;
        let term = Term::Element(declaration.clone());
        let mut builder = Glushkov::new(&schema, false);
        builder.budget = 100;
        let _ = builder.build_term(&term);
        let first_remaining = builder.budget;
        assert!(first_remaining < 98);
        let _ = builder.build_term(&term);
        assert_eq!(builder.budget, first_remaining - 2);
        match (&builder.labels[0], &builder.labels[1]) {
            (Label::Element(first), Label::Element(second)) => {
                assert!(Arc::ptr_eq(first, second));
                assert_eq!(first.names.len(), 3);
            }
            _ => panic!("element particles produce element labels"),
        }
        declaration.block.substitution = true;
        let mut blocked = Glushkov::new(&schema, false);
        blocked.budget = 10;
        let _ = blocked.build_term(&Term::Element(declaration));
        assert_eq!(blocked.budget, 8);
        match &blocked.labels[0] {
            Label::Element(names) => assert_eq!(names.names, vec![expanded_key(None, "h")]),
            Label::Wildcard(_) => panic!("the blocked head still produces an element label"),
        }
    }

    #[test]
    fn glushkov_sequence_and_all_follow_sets_are_exact() {
        let schema = Schema::new();
        let sequence = Group {
            compositor: Compositor::Sequence,
            particles: vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 0, MaxOccurs::Bounded(1)),
            ],
        };
        let mut builder = Glushkov::new(&schema, false);
        let frag = builder.build_group(&sequence);
        assert!(!frag.nullable);
        assert_eq!(frag.first, BTreeSet::from([0]));
        assert_eq!(frag.last, BTreeSet::from([0, 1]));
        assert_eq!(builder.follow[0], BTreeSet::from([1]));
        assert!(builder.follow[1].is_empty());

        let all = Group {
            compositor: Compositor::All,
            particles: vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        };
        let mut builder = Glushkov::new(&schema, false);
        let frag = builder.build_group(&all);
        assert!(!frag.nullable);
        assert_eq!(frag.first, BTreeSet::from([0, 1]));
        assert_eq!(frag.last, BTreeSet::from([0, 1]));
        assert_eq!(builder.follow[0], BTreeSet::from([1]));
        assert_eq!(builder.follow[1], BTreeSet::from([0]));
    }

    #[test]
    fn wildcard_upa_reports_exactly_under_xsd10_rules() {
        let schema = Schema::new();
        let wildcard = Wildcard {
            namespace: super::super::super::model::WildcardNs::Any,
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        let group = Group {
            compositor: Compositor::Choice,
            particles: vec![
                Particle {
                    term: Term::Any(wildcard.clone()),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                Particle {
                    term: Term::Any(wildcard),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ],
        };
        let mut errors = Vec::new();
        check_upa(&schema, &group, "Wild", &mut errors, false);
        assert_eq!(
            errors,
            [
                "schema: content model of 'Wild' violates Unique Particle Attribution (element 'wildcard' can match two particles)"
            ]
        );
    }

    /// Every per-group artifact this module memoizes is returned as the *same* `Rc` on a second
    /// call, so a lookup that never hit would be visible as a fresh allocation.
    #[test]
    fn group_and_type_artifacts_are_pointer_cached() {
        let doc = Document::parse(StringEventReader::from_str("<root><a/></root>")).unwrap();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);

        let group = Group {
            compositor: Compositor::Sequence,
            particles: vec![particle("a", 1, MaxOccurs::Bounded(1))],
        };
        let first = checker.flattened_model(&group);
        let second = checker.flattened_model(&group);
        assert!(
            Arc::ptr_eq(&first, &second),
            "the flattened model is memoized"
        );

        let first = checker.flattened_all_particles(&group);
        let second = checker.flattened_all_particles(&group);
        assert!(
            Arc::ptr_eq(&first, &second),
            "the flattened `all` particles are memoized"
        );

        let ct = ComplexType {
            content: Content::Elements(group),
            ..ur_any_type()
        };
        let first = checker.collect_restriction_base_decls(&ct);
        let second = checker.collect_restriction_base_decls(&ct);
        assert!(
            Arc::ptr_eq(&first, &second),
            "the restriction base declarations are memoized"
        );
    }

    // ---- last-mile coverage -------------------------------------------------------------------

    /// The `(node, local name, expanded key)` triples the content-model matcher works over.
    fn kids(doc: &Document, root: NodeHandle) -> Vec<(NodeHandle, &str, CompactString)> {
        crate::dom::NodeRef::new(doc, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .map(|c| {
                let local = doc.local_name(c).unwrap_or("");
                let key = expanded_key_compact(doc.namespace_uri(c), local);
                (c, local, key)
            })
            .collect()
    }

    fn seq(particles: Vec<Particle>) -> Group {
        Group {
            compositor: Compositor::Sequence,
            particles,
        }
    }

    fn choice(particles: Vec<Particle>) -> Group {
        Group {
            compositor: Compositor::Choice,
            particles,
        }
    }

    fn group_particle(g: Group, min: u32, max: MaxOccurs) -> Particle {
        Particle {
            term: Term::Group(g),
            min_occurs: min,
            max_occurs: max,
        }
    }

    fn errors_11(xsd: &str, xml: &str) -> String {
        let schema =
            format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{xsd}</xs:schema>"#);
        match crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(&schema))
            .map_err(crate::xsd::CompilationError::from)
            .and_then(|document| {
                crate::xsd::Schema::compile_with_options(
                    document,
                    crate::xsd::SchemaOptions::default()
                        .with_version(crate::xsd::SchemaVersion::Xsd11),
                )
            })
            .map(|step| match step {
                crate::CompilationStep::Complete(schema) => schema,
                crate::CompilationStep::Document(_) => panic!("test schema has no references"),
            })
            .map_err(crate::xsd::test_xsd_error::TestXsdError::Schema)
            .and_then(|schema| {
                let doc = crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(xml))
                    .map_err(crate::xsd::test_xsd_error::TestXsdError::Parse)?;
                schema
                    .validate(&doc)
                    .expect("assessment completed")
                    .into_result()
                    .map_err(crate::xsd::test_xsd_error::TestXsdError::Invalid)
            }) {
            Ok(()) => String::new(),
            Err(e) => e.to_string(),
        }
    }

    /// A `maxOccurs` above the expansion cap is treated like `unbounded`, which still needs at
    /// least one automaton copy — otherwise the particle contributes no position at all and can
    /// never be seen to compete with anything.
    #[test]
    fn an_over_cap_occurrence_range_still_expands_to_one_copy() {
        let schema = Schema::new();
        let mut g = Glushkov::new(&schema, false);

        let over_cap = Particle {
            term: Term::Element(decl("a")),
            min_occurs: 0,
            max_occurs: MaxOccurs::Bounded(u32::MAX),
        };
        let frag = g.build_particle(&over_cap);
        assert_eq!(
            frag.first.len(),
            1,
            "an optional over-cap particle still contributes a start position"
        );
        assert!(frag.nullable);

        // A `maxOccurs="0"` particle really does contribute nothing.
        let mut g = Glushkov::new(&schema, false);
        let none = Particle {
            term: Term::Element(decl("a")),
            min_occurs: 0,
            max_occurs: MaxOccurs::Bounded(0),
        };
        let frag = g.build_particle(&none);
        assert!(frag.first.is_empty() && frag.last.is_empty() && frag.nullable);
    }

    /// A repeated particle whose term is emptiable stays emptiable, and every copy can start it.
    #[test]
    fn repeating_an_emptiable_term_keeps_the_fragment_nullable() {
        let schema = Schema::new();
        let mut g = Glushkov::new(&schema, false);

        let emptiable = group_particle(
            seq(vec![particle("a", 0, MaxOccurs::Bounded(1))]),
            1,
            MaxOccurs::Bounded(2),
        );
        let frag = g.build_particle(&emptiable);
        assert!(
            frag.nullable,
            "two copies of an emptiable group are still emptiable"
        );
        assert_eq!(
            frag.first.len(),
            2,
            "every copy of an emptiable term can start the fragment"
        );

        // A required, non-emptiable term is not nullable however often it repeats.
        let mut g = Glushkov::new(&schema, false);
        let required = Particle {
            term: Term::Element(decl("a")),
            min_occurs: 2,
            max_occurs: MaxOccurs::Bounded(2),
        };
        assert!(!g.build_particle(&required).nullable);
    }

    /// An `all` group is emptiable exactly when every one of its members is.
    #[test]
    fn an_all_group_is_nullable_only_when_every_member_is() {
        let schema = Schema::new();
        let all_optional = Group {
            compositor: Compositor::All,
            particles: vec![
                particle("a", 0, MaxOccurs::Bounded(1)),
                particle("b", 0, MaxOccurs::Bounded(1)),
            ],
        };
        let mut g = Glushkov::new(&schema, false);
        assert!(
            g.build_group(&all_optional).nullable,
            "an all-group of optional members is emptiable"
        );

        let with_required = Group {
            compositor: Compositor::All,
            particles: vec![
                particle("a", 0, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        };
        let mut g = Glushkov::new(&schema, false);
        assert!(
            !g.build_group(&with_required).nullable,
            "one required member makes the all-group non-emptiable"
        );
    }

    /// The collision scan looks at every pair in a transition set: a same-leaf pair is exempt but
    /// must not stop the scan of the pairs after it.
    #[test]
    fn the_collision_scan_skips_a_same_leaf_pair_without_ending() {
        let schema = Schema::new();
        let mut g = Glushkov::new(&schema, false);
        let a = expanded_key(None, "a");
        let b = expanded_key(None, "b");

        // Two positions of one leaf (`a`, then `b`), and a *different* leaf that re-uses `a`.
        let p0 = g.add_position(
            Label::Element(Arc::new(ElementLabel::new(vec![a.clone()]))),
            7,
        );
        let p1 = g.add_position(
            Label::Element(Arc::new(ElementLabel::new(vec![b.clone()]))),
            7,
        );
        let p2 = g.add_position(
            Label::Element(Arc::new(ElementLabel::new(vec![a.clone()]))),
            9,
        );
        let set: BTreeSet<usize> = [p0, p1, p2].into_iter().collect();

        assert_eq!(
            CollisionScan::new(&g).first_collision(&set).as_deref(),
            Some(a.as_str()),
            "the exempt same-leaf pair must not hide the collision after it"
        );

        // Positions that all belong to one leaf never collide, however many there are.
        let mut g = Glushkov::new(&schema, false);
        let q0 = g.add_position(
            Label::Element(Arc::new(ElementLabel::new(vec![a.clone()]))),
            3,
        );
        let q1 = g.add_position(
            Label::Element(Arc::new(ElementLabel::new(vec![a.clone()]))),
            3,
        );
        let set: BTreeSet<usize> = [q0, q1].into_iter().collect();
        assert_eq!(CollisionScan::new(&g).first_collision(&set), None);
    }

    /// Comparing every pair of a set, in position order, defines which collision is reported.
    fn pairwise_collision(g: &Glushkov<'_>, set: &BTreeSet<usize>) -> Option<String> {
        for (i, &left) in set.iter().enumerate() {
            for &right in set.iter().skip(i + 1) {
                if g.leaf_ids[left] != g.leaf_ids[right]
                    && let Some(name) = g.labels_overlap(&g.labels[left], &g.labels[right])
                {
                    return Some(name);
                }
            }
        }
        None
    }

    /// The counting scan reports exactly the collision that the pairwise scan reports first, over
    /// generated mixes of element labels (shared and separate), every wildcard namespace form,
    /// `notQName` exclusions, repeated leaves, and both XSD versions, with each scan reused across
    /// several sets.
    #[test]
    fn the_collision_scan_reports_the_first_pairwise_collision() {
        use super::super::super::model::NotQName;

        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = move |bound: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            usize::try_from(seed % u64::try_from(bound).unwrap()).unwrap()
        };
        let namespaces = [None, Some("urn:t"), Some("urn:a"), Some("urn:b")];
        let keys: Vec<String> = namespaces
            .iter()
            .flat_map(|ns| ["a", "b", "c"].map(|local| expanded_key(*ns, local)))
            .collect();
        let mut schema = Schema::new();
        schema.target_namespace = Some("urn:t".into());
        let (mut collisions, mut clean) = (0, 0);
        for case in 0..4_000 {
            let mut labels: Vec<Label> = Vec::new();
            for _ in 0..2 + next(6) {
                let shared = labels
                    .iter()
                    .rposition(|label| matches!(label, Label::Element(_)));
                let label = match (next(10), shared) {
                    (0..=1, Some(at)) => labels[at].clone(),
                    (2..=5, _) => Label::Element(Arc::new(ElementLabel::new(
                        (0..next(4))
                            .map(|_| keys[next(keys.len())].clone())
                            .collect(),
                    ))),
                    _ => {
                        let kind = next(4);
                        let list = (0..next(3))
                            .map(|_| namespaces[next(namespaces.len())].map(String::from))
                            .collect();
                        let namespace = match kind {
                            0 => WildcardNs::Any,
                            1 => WildcardNs::Other,
                            2 => WildcardNs::List(list),
                            _ => WildcardNs::NotList(list),
                        };
                        let not_qnames = (0..next(3) / 2)
                            .map(|_| NotQName::QName(keys[next(keys.len())].clone()))
                            .collect();
                        Label::Wildcard(Wildcard {
                            namespace,
                            process: ProcessContents::Lax,
                            not_qnames,
                        })
                    }
                };
                labels.push(label);
            }
            let xsd11 = case % 2 == 1;
            let mut g = Glushkov::new(&schema, xsd11);
            for _ in 0..labels.len() + next(2 * labels.len()) {
                let leaf = next(labels.len());
                g.add_position(labels[leaf].clone(), 100 + leaf);
            }
            let mut scan = CollisionScan::new(&g);
            for _ in 0..4 {
                let set: BTreeSet<usize> = (0..g.labels.len()).filter(|_| next(3) > 0).collect();
                let expected = pairwise_collision(&g, &set);
                assert_eq!(
                    scan.first_collision(&set),
                    expected,
                    "case {case} (xsd11 {xsd11}), set {set:?}"
                );
                if expected.is_some() {
                    collisions += 1;
                } else {
                    clean += 1;
                }
            }
        }
        assert!(
            collisions > 1_000 && clean > 1_000,
            "{collisions} / {clean}"
        );
    }

    /// Two labels share the first name, in the order of the left label, whichever label is longer.
    #[test]
    fn element_labels_share_their_first_common_name_in_left_order() {
        let label =
            |names: &[&str]| ElementLabel::new(names.iter().map(|n| (*n).to_string()).collect());
        let long = label(&["q", "z", "y", "a", "z"]);
        let short = label(&["a", "y"]);
        assert_eq!(long.first_shared(&short).map(String::as_str), Some("y"));
        assert_eq!(short.first_shared(&long).map(String::as_str), Some("a"));
        assert_eq!(long.position("z"), Some(1));
        assert_eq!(long.position("b"), None);
        assert_eq!(long.first_shared(&label(&["b", "c"])), None);
        assert_eq!(label(&["b", "c"]).first_shared(&long), None);
    }

    /// Only *restriction* steps shadow declarations behind a wildcard: an extension's base content
    /// is already part of the effective model, so the chain walk stops at one.
    #[test]
    fn the_shadowed_base_walk_follows_restriction_steps_only() {
        let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let mut schema = Schema::new();
        let base = ComplexType {
            content: Content::Elements(seq(vec![particle("b", 1, MaxOccurs::Bounded(1))])),
            ..ur_any_type()
        };
        schema
            .complex_types
            .insert("Base".to_string(), Arc::new(base));
        let checker = Checker::new(&schema, &doc);

        let derived = |method| ComplexType {
            content: Content::Elements(seq(Vec::new())),
            derivation: Some(Derivation {
                method,
                base: "Base".into(),
            }),
            ..ur_any_type()
        };

        let restriction = derived(DerivationMethod::Restriction);
        assert!(
            checker
                .collect_restriction_base_decls(&restriction)
                .contains_key(&expanded_key(None, "b")),
            "a restriction shadows its base's declarations"
        );

        let extension = derived(DerivationMethod::Extension);
        assert!(
            checker
                .collect_restriction_base_decls(&extension)
                .is_empty(),
            "an extension's base content is already in the effective model"
        );
    }

    /// Presence is a question about the whole subtree a particle names: one substitution-group
    /// member, or one member of a nested group, is enough.
    #[test]
    fn a_particle_is_present_when_any_name_it_can_match_occurs() {
        let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let mut schema = Schema::new();
        schema.substitutions.insert(
            expanded_key(None, "head"),
            BTreeSet::from([expanded_key(None, "member")]),
        );
        let checker = Checker::new(&schema, &doc);

        let counts: BTreeMap<CompactString, u32> =
            BTreeMap::from([(expanded_key_compact(None, "member"), 1)]);

        assert!(
            checker.particle_present(&particle("head", 1, MaxOccurs::Bounded(1)), &counts),
            "a substituting member makes the head's particle present"
        );

        let nested = group_particle(
            seq(vec![
                particle("absent", 1, MaxOccurs::Bounded(1)),
                particle("member", 1, MaxOccurs::Bounded(1)),
            ]),
            1,
            MaxOccurs::Bounded(1),
        );
        assert!(
            checker.particle_present(&nested, &counts),
            "one present member of a nested group makes the group present"
        );

        let absent = group_particle(
            seq(vec![particle("absent", 1, MaxOccurs::Bounded(1))]),
            1,
            MaxOccurs::Bounded(1),
        );
        assert!(!checker.particle_present(&absent, &counts));
    }

    /// A term can match any name in its declaration's substitution group, not only its own.
    #[test]
    fn a_term_can_match_any_name_in_its_substitution_group() {
        let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let mut schema = Schema::new();
        schema.substitutions.insert(
            expanded_key(None, "head"),
            BTreeSet::from([expanded_key(None, "member")]),
        );
        let checker = Checker::new(&schema, &doc);

        let head = Term::Element(decl("head"));
        assert!(checker.term_can_match_key(&head, &expanded_key(None, "member")));
        assert!(checker.term_can_match_key(&head, &expanded_key(None, "head")));
        assert!(!checker.term_can_match_key(&head, &expanded_key(None, "stranger")));
    }

    /// Flattening resolves a recursive placeholder to the fully-compiled global element, and honours
    /// a declaration that blocks substitution by leaving its members out.
    #[test]
    fn flattening_resolves_recursive_placeholders_and_honours_blocked_substitution() {
        let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let mut schema = Schema::new();
        let mut global = decl("e");
        global.type_ref = TypeRef::named_local("Concrete");
        schema.elements.insert(expanded_key(None, "e"), global);
        schema
            .elements
            .insert(expanded_key(None, "member"), decl("member"));
        schema.substitutions.insert(
            expanded_key(None, "head"),
            BTreeSet::from([expanded_key(None, "member")]),
        );
        let checker = Checker::new(&schema, &doc);

        let mut placeholder = decl("e");
        placeholder.recursive = true;
        placeholder.type_ref = TypeRef::named_local("xs:anyType");
        let group = seq(vec![Particle {
            term: Term::Element(placeholder),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        }]);
        let mut by_name = BTreeMap::new();
        let mut wildcards = Vec::new();
        checker.flatten(&group, &mut by_name, &mut wildcards);
        let resolved = by_name.get(&expanded_key(None, "e")).unwrap();
        assert!(
            matches!(&resolved.type_ref, TypeRef::Named { local, .. } if local == "Concrete"),
            "a recursive placeholder resolves to the compiled global declaration"
        );

        let open = seq(vec![particle("head", 1, MaxOccurs::Bounded(1))]);
        let mut by_name = BTreeMap::new();
        checker.flatten(&open, &mut by_name, &mut Vec::new());
        assert!(
            by_name.contains_key(&expanded_key(None, "member")),
            "substitution members join the flattened model"
        );

        let mut blocked_decl = decl("head");
        blocked_decl.block.substitution = true;
        let blocked = seq(vec![Particle {
            term: Term::Element(blocked_decl),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        }]);
        let mut by_name = BTreeMap::new();
        checker.flatten(&blocked, &mut by_name, &mut Vec::new());
        assert!(by_name.contains_key(&expanded_key(None, "head")));
        assert!(
            !by_name.contains_key(&expanded_key(None, "member")),
            "a declaration that blocks substitution admits none of its members"
        );
    }

    /// The layered reachability walk must keep the required occurrences layer-precise: the
    /// transitive-closure dedup may only start once the minimum has been met, and it may only skip
    /// the position it already expanded — never the rest of the frontier.
    #[test]
    fn the_reachability_walk_dedups_only_after_the_minimum_and_only_per_position() {
        let schema = Schema::new();

        // One or two children per occurrence, so a position is reached at several layer counts.
        let one_or_two = || {
            choice(vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                group_particle(
                    seq(vec![
                        particle("a", 1, MaxOccurs::Bounded(1)),
                        particle("a", 1, MaxOccurs::Bounded(1)),
                    ]),
                    1,
                    MaxOccurs::Bounded(1),
                ),
            ])
        };

        // Three required occurrences over three children: only the all-singles split works, and it
        // is found only if the required layers are not collapsed by the dedup.
        let doc =
            Document::parse(StringEventReader::from_str("<root><a/><a/><a/></root>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let checker = Checker::new(&schema, &doc);
        let children = kids(&doc, root);
        let three = group_particle(one_or_two(), 3, MaxOccurs::Unbounded);
        let mut memo = ReachMemo::default();
        assert!(
            checker
                .particle_reachable(&three, &children, 0, &mut memo)
                .contains(3),
            "three single-child occurrences must be reachable"
        );

        // With no minimum the dedup runs from the first layer; skipping an already-expanded
        // position must not abandon the positions after it in the same frontier.
        let doc = Document::parse(StringEventReader::from_str(
            "<root><a/><a/><a/><a/><a/></root>",
        ))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let checker = Checker::new(&schema, &doc);
        let children = kids(&doc, root);
        let any_count = group_particle(one_or_two(), 0, MaxOccurs::Unbounded);
        let mut memo = ReachMemo::default();
        assert!(
            checker
                .particle_reachable(&any_count, &children, 0, &mut memo)
                .contains(5),
            "an already-expanded position must be skipped, not end the frontier scan"
        );
    }

    /// In the reachability walk only an *advancing* inner match extends the occurrence count; an
    /// empty inner match instead completes every remaining required occurrence where it starts.
    #[test]
    fn an_empty_inner_match_completes_the_remaining_required_occurrences() {
        let doc = Document::parse(StringEventReader::from_str("<root><a/></root>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);
        let children = kids(&doc, root);

        let twice = group_particle(
            seq(vec![particle("a", 0, MaxOccurs::Bounded(1))]),
            2,
            MaxOccurs::Bounded(2),
        );
        let mut memo = ReachMemo::default();
        let reachable = checker.particle_reachable(&twice, &children, 0, &mut memo);
        assert!(
            reachable.contains(1),
            "the second occurrence matches empty after the child: {reachable:?}"
        );
        assert!(reachable.contains(0), "both occurrences match empty");
        assert_eq!(reachable.len(), 2, "{reachable:?}");
    }

    /// A `choice` whose branches can only match empty still matches — at the unchanged position.
    #[test]
    fn a_choice_of_empty_branches_matches_without_advancing() {
        let doc = Document::parse(StringEventReader::from_str("<root><b/></root>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);
        let children = kids(&doc, root);

        let optional_only = choice(vec![particle("a", 0, MaxOccurs::Bounded(1))]);
        assert_eq!(
            checker.match_group(&optional_only, &children, 0),
            Some(0),
            "an all-optional choice matches the empty sequence"
        );

        let required_only = choice(vec![particle("a", 1, MaxOccurs::Bounded(1))]);
        assert_eq!(
            checker.match_group(&required_only, &children, 0),
            None,
            "a choice with no satisfiable branch does not match"
        );
    }

    /// An `all` member that matches without consuming a child has not occurred, so it cannot
    /// satisfy that member's `minOccurs`.
    #[test]
    fn an_empty_all_member_does_not_count_as_an_occurrence() {
        let doc = Document::parse(StringEventReader::from_str("<root><a/></root>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);
        let children = kids(&doc, root);

        let all = Group {
            compositor: Compositor::All,
            particles: vec![
                group_particle(seq(Vec::new()), 1, MaxOccurs::Bounded(1)),
                particle("a", 1, MaxOccurs::Bounded(1)),
            ],
        };
        assert_eq!(
            checker.match_all(&all, &children, 0),
            None,
            "the required empty member never consumed a child"
        );

        let optional = Group {
            compositor: Compositor::All,
            particles: vec![
                group_particle(seq(Vec::new()), 0, MaxOccurs::Bounded(1)),
                particle("a", 1, MaxOccurs::Bounded(1)),
            ],
        };
        assert_eq!(checker.match_all(&optional, &children, 0), Some(1));
    }

    /// A nullable group can satisfy every required occurrence without consuming a child.
    #[test]
    fn an_empty_match_satisfies_all_required_nullable_occurrences() {
        let doc = Document::parse(StringEventReader::from_str("<root><b/></root>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);
        let children = kids(&doc, root);

        let emptiable = || seq(vec![particle("a", 0, MaxOccurs::Bounded(1))]);
        let once = group_particle(emptiable(), 1, MaxOccurs::Bounded(1));
        let twice = group_particle(emptiable(), 2, MaxOccurs::Bounded(2));

        assert_eq!(
            checker.match_particle(&once, &children, 0),
            Some(0),
            "one empty match satisfies a single required occurrence"
        );
        assert_eq!(
            checker.match_particle(&twice, &children, 0),
            Some(0),
            "two nullable occurrences can both match the empty sequence"
        );

        // The assignment matcher agrees, and pushes nothing for a match that consumed no child.
        let mut out = Vec::new();
        assert_eq!(
            checker.assign_particle(&once, &children, 0, &mut out),
            Some(0)
        );
        assert!(out.is_empty(), "an empty assignment records no child");
        let mut out = Vec::new();
        assert_eq!(
            checker.assign_particle(&twice, &children, 0, &mut out),
            Some(0)
        );
        assert!(out.is_empty(), "an empty assignment records no child");
    }

    /// A wildcard term is tested against the child at the position it was handed.
    #[test]
    fn a_wildcard_term_matches_the_child_at_its_own_position() {
        let doc = Document::parse(StringEventReader::from_str("<root><a/></root>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);
        let children = kids(&doc, root);

        let anything = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        let group = seq(vec![Particle {
            term: Term::Any(anything),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        }]);
        assert_eq!(
            checker.match_group(&group, &children, 0),
            Some(1),
            "the only child must be consumed by the wildcard"
        );
    }

    /// A sequence assignment that fails part-way rolls back every child it had already recorded, so
    /// the caller never sees a partial attribution.
    #[test]
    fn a_failed_sequence_assignment_rolls_back_everything_it_recorded() {
        let doc = Document::parse(StringEventReader::from_str("<root><a/></root>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);
        let children = kids(&doc, root);

        let group = seq(vec![
            particle("a", 1, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ]);
        let mut out = Vec::new();
        assert_eq!(checker.assign_group(&group, &children, 0, &mut out), None);
        assert!(
            out.is_empty(),
            "the `a` already recorded must be rolled back with the failed sequence"
        );

        // A choice that passes over an empty branch records exactly the child it consumed.
        let branches = choice(vec![
            group_particle(
                seq(vec![particle("z", 0, MaxOccurs::Bounded(1))]),
                1,
                MaxOccurs::Bounded(1),
            ),
            particle("a", 1, MaxOccurs::Bounded(1)),
        ]);
        let mut out = Vec::new();
        assert_eq!(
            checker.assign_group(&branches, &children, 0, &mut out),
            Some(1)
        );
        assert_eq!(out.len(), 1, "exactly the one consumed child is recorded");
    }

    /// A member whose type *is* the head's type substitutes freely, and a `block` on the head only
    /// bites when the member's type really derives from the head's.
    #[test]
    fn substitution_blocking_needs_an_actual_derivation_step() {
        let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let mut schema = Schema::new();
        schema
            .complex_types
            .insert("T".to_string(), Arc::new(ur_any_type()));
        schema
            .complex_types
            .insert("U".to_string(), Arc::new(ur_any_type()));

        let mut same = decl("same");
        same.type_ref = TypeRef::named_local("T");
        schema.elements.insert(expanded_key(None, "same"), same);
        let mut other = decl("other");
        other.type_ref = TypeRef::named_local("U");
        schema.elements.insert(expanded_key(None, "other"), other);

        let checker = Checker::new(&schema, &doc);
        let mut head = decl("head");
        head.type_ref = TypeRef::named_local("T");
        head.block.restriction = true;
        head.block.extension = true;

        assert!(
            !checker.substitution_derivation_blocked(&head, &expanded_key(None, "same")),
            "a member of the head's own type takes no derivation step to block"
        );
        assert!(
            !checker.substitution_derivation_blocked(&head, &expanded_key(None, "other")),
            "a member whose type does not derive from the head's is not blocked by the head"
        );
        assert!(
            !checker.substitution_derivation_blocked(&head, &expanded_key(None, "absent")),
            "an unknown member cannot be blocked"
        );
    }

    /// The `##definedSibling` set belongs to the content model being matched, so every nested
    /// element declaration must restore its parent's on the way out — whichever of the two
    /// attribution paths it took.
    #[test]
    fn a_nested_element_restores_its_parents_sibling_names() {
        // A choice defeats the direct-sequence fast path, so the inner element's own model really
        // is matched by `check_content_model`; without open content it takes the assignment path.
        let assignment_path = r###"<xs:element name="root">
              <xs:complexType>
                <xs:openContent mode="interleave"><xs:any namespace="##other" processContents="skip"/></xs:openContent>
                <xs:sequence>
                  <xs:element name="a" maxOccurs="1">
                    <xs:complexType><xs:choice><xs:element name="b" type="xs:string"/></xs:choice></xs:complexType>
                  </xs:element>
                  <xs:any namespace="##local" processContents="skip" notQName="##definedSibling" minOccurs="0" maxOccurs="unbounded"/>
                </xs:sequence>
              </xs:complexType>
            </xs:element>"###;
        // Giving the inner element open content of its own routes it through the by-name path.
        let by_name_path = assignment_path.replace(
            r#"<xs:complexType><xs:choice><xs:element name="b" type="xs:string"/></xs:choice></xs:complexType>"#,
            r###"<xs:complexType>
                 <xs:openContent mode="interleave"><xs:any namespace="##other" processContents="skip"/></xs:openContent>
                 <xs:choice><xs:element name="b" type="xs:string"/></xs:choice>
               </xs:complexType>"###,
        );

        for (which, xsd) in [
            ("assignment", assignment_path.to_string()),
            ("by-name", by_name_path),
        ] {
            let err = errors_11(&xsd, "<root><a><b/></a><a><b/></a></root>");
            assert!(
                err.contains("element 'a' is not allowed here"),
                "{which}: the surplus 'a' is a defined sibling and the wildcard must refuse it: {err}"
            );
        }
    }

    /// A child admitted only by one of the content model's own wildcards is still assessed against
    /// that wildcard's `processContents`.
    #[test]
    fn a_wildcard_matched_child_is_assessed_not_merely_counted() {
        let xsd = r###"<xs:element name="root">
              <xs:complexType>
                <xs:openContent mode="interleave"><xs:any namespace="##other" processContents="skip"/></xs:openContent>
                <xs:sequence>
                  <xs:any namespace="##local" processContents="strict" minOccurs="0" maxOccurs="unbounded"/>
                </xs:sequence>
              </xs:complexType>
            </xs:element>
            <xs:element name="known" type="xs:int"/>"###;

        assert!(
            errors_11(xsd, "<root><known>1</known></root>").is_empty(),
            "a valid strictly-assessed child is accepted"
        );
        let err = errors_11(xsd, "<root><known>x</known></root>");
        assert!(
            err.contains("known"),
            "a strict wildcard must type-check the child it admits: {err}"
        );
    }

    /// The structural attribution is used only when there is no open content: with open content a
    /// surplus child belongs to the open wildcard, not to the declared particle it out-counted.
    #[test]
    fn open_content_keeps_a_surplus_child_off_the_declared_particle() {
        let xsd = r###"<xs:element name="root">
              <xs:complexType>
                <xs:openContent mode="interleave"><xs:any namespace="##other" processContents="skip"/></xs:openContent>
                <xs:sequence>
                  <xs:element name="e" type="xs:int" minOccurs="0" maxOccurs="1"/>
                  <xs:any namespace="##local" processContents="lax" minOccurs="0" maxOccurs="unbounded"/>
                </xs:sequence>
              </xs:complexType>
            </xs:element>
            <xs:element name="e" type="xs:byte"/>"###;

        let err = errors_11(xsd, "<root><e>1</e><e>127</e></root>");
        assert!(
            err.is_empty(),
            "the surplus 'e' is laxly assessed against its own global declaration: {err}"
        );
        let err = errors_11(xsd, "<root><e>1</e><e>128</e></root>");
        assert!(
            err.contains("128"),
            "the surplus child must use global byte, not local int: {err}"
        );
    }

    /// The all-group assignment must restart its member scan after every member it consumes, so
    /// that members may be assigned in any instance order (and repeatedly, up to their maximum).
    #[test]
    fn an_all_group_assignment_restarts_its_scan_after_every_member() {
        let doc =
            Document::parse(StringEventReader::from_str("<root><b/><a/><a/></root>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);
        let children = kids(&doc, root);

        let group = Group {
            compositor: Compositor::All,
            particles: vec![
                particle("a", 1, MaxOccurs::Bounded(2)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        };
        let mut out = Vec::<ChildMatch>::new();
        assert_eq!(
            checker.assign_all(&group, &children, 0, &mut out),
            Some(3),
            "an all-group must consume 'b a a' although the members are declared 'a b' and 'a' repeats"
        );
        assert_eq!(out.len(), 3, "every consumed child must be recorded");
    }

    /// A substitution-group member that simply reuses the head's own type performs no derivation
    /// step, so no derivation method can be blocked — even when the head blocks restriction.
    #[test]
    fn a_member_reusing_the_heads_own_type_is_never_derivation_blocked() {
        let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let mut schema = Schema::new();
        schema.elements.insert(
            expanded_key(None, "member"),
            ElementDecl {
                type_ref: TypeRef::named_local("integer"),
                ..decl("member")
            },
        );
        let head = ElementDecl {
            type_ref: TypeRef::named_local("integer"),
            block: DerivationSet {
                extension: true,
                restriction: true,
                substitution: false,
                all: false,
            },
            ..decl("head")
        };
        let checker = Checker::new(&schema, &doc);
        assert!(
            !checker.substitution_derivation_blocked(&head, &expanded_key(None, "member")),
            "a member declaring the head's own type derives from it by no method at all, so a \
             blocked restriction must not be inferred from the reflexive built-in hierarchy"
        );
    }

    const OCCURRENCES: [(u32, MaxOccurs); 9] = [
        (0, MaxOccurs::Bounded(0)),
        (0, MaxOccurs::Bounded(1)),
        (1, MaxOccurs::Bounded(1)),
        (0, MaxOccurs::Bounded(2)),
        (1, MaxOccurs::Bounded(2)),
        (2, MaxOccurs::Bounded(2)),
        (0, MaxOccurs::Unbounded),
        (1, MaxOccurs::Unbounded),
        (2, MaxOccurs::Unbounded),
    ];

    /// Leaf occurrences in a top-level group of two leaves.
    const PAIRED_OCCURRENCES: [(u32, MaxOccurs); 7] = [
        (0, MaxOccurs::Bounded(0)),
        (0, MaxOccurs::Bounded(1)),
        (1, MaxOccurs::Bounded(1)),
        (1, MaxOccurs::Bounded(2)),
        (2, MaxOccurs::Bounded(2)),
        (0, MaxOccurs::Unbounded),
        (1, MaxOccurs::Unbounded),
    ];

    /// Occurrences of a nested group.
    const OUTER_OCCURRENCES: [(u32, MaxOccurs); 6] = [
        (0, MaxOccurs::Bounded(1)),
        (1, MaxOccurs::Bounded(2)),
        (2, MaxOccurs::Bounded(2)),
        (0, MaxOccurs::Unbounded),
        (1, MaxOccurs::Unbounded),
        (2, MaxOccurs::Unbounded),
    ];

    /// Leaf occurrences in a nested group of two leaves.
    const NESTED_OCCURRENCES: [(u32, MaxOccurs); 4] = [
        (0, MaxOccurs::Bounded(1)),
        (1, MaxOccurs::Bounded(1)),
        (2, MaxOccurs::Bounded(2)),
        (1, MaxOccurs::Unbounded),
    ];

    /// A particle for the local name `a` or `b`, or for a reference to the head `h`.
    fn decider_leaf(name: &str, (min_occurs, max_occurs): (u32, MaxOccurs)) -> Particle {
        let mut decl = decl(name);
        decl.reference = name == "h";
        Particle {
            term: Term::Element(decl),
            min_occurs,
            max_occurs,
        }
    }

    /// Sequences and choices of one leaf, and of two leaves named by `pairs`.
    fn decider_groups(
        single: &[(u32, MaxOccurs)],
        paired: &[(u32, MaxOccurs)],
        pairs: &[(&str, &str)],
    ) -> Vec<Group> {
        let mut leaves = Vec::new();
        for name in ["a", "h"] {
            for &occurs in single {
                leaves.push(vec![decider_leaf(name, occurs)]);
            }
        }
        for &(first, second) in pairs {
            for &left in paired {
                for &right in paired {
                    leaves.push(vec![decider_leaf(first, left), decider_leaf(second, right)]);
                }
            }
        }
        let mut groups = Vec::new();
        for particles in leaves {
            for compositor in [Compositor::Sequence, Compositor::Choice] {
                groups.push(Group {
                    compositor,
                    particles: particles.clone(),
                });
            }
        }
        groups
    }

    /// Models of nesting depth 2 or less, up to renaming `a` and `b`.
    fn decider_models() -> Vec<Group> {
        let mut models = decider_groups(
            &OCCURRENCES,
            &PAIRED_OCCURRENCES,
            &[("a", "a"), ("a", "b"), ("a", "h"), ("h", "a"), ("h", "h")],
        );
        let nested = decider_groups(
            &OCCURRENCES,
            &NESTED_OCCURRENCES,
            &[("a", "a"), ("a", "b"), ("a", "h")],
        );
        for group in nested {
            for &(min, max) in &OUTER_OCCURRENCES {
                models.push(seq(vec![group_particle(group.clone(), min, max)]));
            }
        }
        models
    }

    fn decider_names(group: &Group, names: &mut BTreeSet<char>) {
        for particle in &group.particles {
            match &particle.term {
                Term::Element(decl) => names.extend(decl.name.chars()),
                Term::Group(group) => decider_names(group, names),
                Term::Any(_) => {}
            }
        }
    }

    /// The child names that words over `group` use: its local names, the head's member, and the
    /// stranger `z`. The head's own name joins them only in a model without a local name, so that
    /// a word never mixes more than two names that the model accepts.
    fn decider_alphabet(group: &Group) -> BTreeSet<char> {
        let mut names = BTreeSet::new();
        decider_names(group, &mut names);
        if names.contains(&'h') {
            names.insert('m');
            if names.len() > 2 {
                names.remove(&'h');
            }
        }
        names.insert('z');
        names
    }

    /// Every word of length 5 or less over `ab`, `hm`, and `am`, and the short words with the
    /// stranger `z`.
    fn decider_words() -> BTreeSet<String> {
        let mut words = BTreeSet::from([String::new(), String::from("z")]);
        for alphabet in ["ab", "hm", "am"] {
            let mut layer = vec![String::new()];
            for _ in 0..5 {
                layer = layer
                    .iter()
                    .flat_map(|word| alphabet.chars().map(move |name| format!("{word}{name}")))
                    .collect();
                words.extend(layer.iter().cloned());
            }
        }
        for name in "abhmz".chars() {
            words.extend([format!("{name}z"), format!("z{name}")]);
        }
        words
    }

    /// The greedy matcher, the count proof, the uniform-repeat plan, and the content automaton
    /// each agree with the exact reachability matcher wherever they answer. The models are
    /// sequences and choices over the local names `a` and `b` and a referenced head `h` with the
    /// member `m`; the words are every child sequence of length 5 or less over the names a model
    /// accepts, and the short words that add the stranger `z`.
    #[test]
    fn content_model_deciders_agree_with_exact_reachability() {
        let mut schema = Schema::new();
        let mut member = decl("m");
        member.substitution_group = vec![(None, "h".into())];
        schema.elements.insert(expanded_key(None, "h"), decl("h"));
        schema.elements.insert(expanded_key(None, "m"), member);
        schema.substitutions.insert(
            expanded_key(None, "h"),
            BTreeSet::from([expanded_key(None, "m")]),
        );
        let models = decider_models();
        let alphabets: Vec<_> = models.iter().map(decider_alphabet).collect();
        let plans: Vec<_> = models.iter().map(UniformRepeat::compile).collect();

        let empty = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let checker = Checker::new(&schema, &empty);
        let automata: Vec<_> = models
            .iter()
            .filter_map(|model| {
                let automaton = checker.content_automaton(model)?;
                Some((ptr::from_ref(model) as usize, automaton))
            })
            .collect();
        let declarations: Vec<_> = models
            .iter()
            .map(|model| {
                let mut by_name = BTreeMap::new();
                checker.flatten(model, &mut by_name, &mut Vec::new());
                by_name
            })
            .collect();
        let verdicts = SubstitutionVerdicts::new(&checker);
        assert!(verdicts.is_some(), "the member may substitute for the head");
        schema.preparation.automata.extend(automata);
        schema.preparation.substitution_verdicts = verdicts;

        let mut answers = [0_usize; 4];
        for word in &decider_words() {
            let mut xml = String::from("<r>");
            for name in word.chars() {
                xml.push('<');
                xml.push(name);
                xml.push_str("/>");
            }
            xml.push_str("</r>");
            let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            let root = doc.document_element_handle().unwrap().as_node();
            let children = kids(&doc, root);
            let mut checker = Checker::new(&schema, &doc);
            for (index, model) in models.iter().enumerate() {
                if !word.chars().all(|name| alphabets[index].contains(&name)) {
                    continue;
                }
                let expected = checker
                    .group_reachable(model, &children, 0)
                    .expect("small models stay within the reachability budget")
                    .contains(children.len());
                if checker.match_group(model, &children, 0) == Some(children.len()) {
                    answers[0] += 1;
                    assert!(
                        expected,
                        "the greedy matcher accepts {word:?} for {model:?}"
                    );
                }
                if checker.content_model_definitely_rejects(model, &children, &declarations[index])
                {
                    answers[1] += 1;
                    assert!(!expected, "the count proof rejects {word:?} for {model:?}");
                }
                if let Some(plan) = plans[index] {
                    answers[2] += 1;
                    assert_eq!(
                        checker.uniform_repeat_match(model, &children, plan, MAX_REACH_STEPS),
                        Ok(expected),
                        "the uniform-repeat plan decides {word:?} for {model:?}"
                    );
                }
                if let Some(accepted) = checker.check_content_automaton(
                    NodeRef::new(&doc, root),
                    model,
                    Path::Root("r"),
                ) {
                    answers[3] += 1;
                    assert_eq!(
                        accepted, expected,
                        "the automaton decides {word:?} for {model:?}"
                    );
                }
                checker.automaton_symbols = AutomatonSymbols::default();
                checker.entries.clear();
            }
        }
        assert!(
            answers.iter().all(|&answered| answered > 0),
            "every decider answers for some word: {answers:?}"
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "sweeps UPA, matcher, and interleave work budgets"
    )]
    fn content_model_upa_matcher_and_interleave_budget_boundaries() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        use crate::xsd::validate::model::{DerivationSet, ReferenceId, Wildcard, WildcardNs};
        use crate::xsd::validate::parse::compile;
        use core::fmt::Write as _;

        // Helper to collect `(NodeHandle, &str, CompactString)` children from an XML doc.
        fn make_children(doc: &ReadOnlyDocument) -> Vec<(NodeHandle, &str, CompactString)> {
            let root = doc.document_element().unwrap().as_node();
            root.child_elements()
                .map(|el| {
                    let node = el.as_node();
                    let name = el.local_name();
                    (node.handle(), name, expanded_key_compact(None, name))
                })
                .collect()
        }

        // 1. UPA & Glushkov budget exhaustion (single-particle, element, substitution, wildcard,
        // all-group quadratic/merge charges, and transition-set scan charge).
        let sub_schema = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:element name="head" type="xs:string"/>
                 <xs:element name="member" substitutionGroup="head" type="xs:string"/>
               </xs:schema>"#,
            &|_| None,
        )
        .unwrap();
        let head_ref = {
            let mut decl = sub_schema.element_by(None, "head").unwrap().clone();
            decl.reference = true;
            Particle {
                term: Term::Element(decl),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }
        };
        let elem = |name: &str, min: u32, max: MaxOccurs| Particle {
            term: Term::Element(ElementDecl {
                name: name.into(),
                namespace: None,
                type_ref: TypeRef::Named {
                    ns: Some(XSD_NS.into()),
                    local: "string".into(),
                    linked: ReferenceId::default(),
                },
                nillable: false,
                is_abstract: false,
                recursive: false,
                reference: false,
                implicit_any_type: false,
                default: None,
                fixed: None,
                block: DerivationSet::default(),
                constraints: Vec::new(),
                substitution_group: Vec::new(),
                alternatives: Vec::new(),
            }),
            min_occurs: min,
            max_occurs: max,
        };
        let wild_other = Wildcard {
            namespace: WildcardNs::Other,
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        let wild_any = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };

        let single = Group {
            compositor: Compositor::Sequence,
            particles: vec![elem("a", 1, MaxOccurs::Bounded(1))],
        };
        let mut remaining = 0usize;
        let mut errs = Vec::new();
        assert!(!check_upa_budget(
            &sub_schema,
            &single,
            "Single",
            &mut errs,
            false,
            &mut remaining
        ));

        let seq_sub_wild = Group {
            compositor: Compositor::Sequence,
            particles: vec![
                head_ref,
                elem("plain", 1, MaxOccurs::Bounded(1)),
                Particle {
                    term: Term::Any(wild_other.clone()),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ],
        };
        let all_group = Group {
            compositor: Compositor::All,
            particles: vec![
                elem("alpha", 1, MaxOccurs::Bounded(1)),
                elem("beta", 1, MaxOccurs::Bounded(1)),
                elem("gamma", 1, MaxOccurs::Bounded(1)),
            ],
        };
        for (name, group) in [("SeqSubWild", &seq_sub_wild), ("All", &all_group)] {
            let mut saw_false = false;
            let mut saw_true = false;
            for budget in 0..=250 {
                let mut rem = budget;
                let mut errs = Vec::new();
                if check_upa_budget(&sub_schema, group, name, &mut errs, true, &mut rem) {
                    saw_true = true;
                    break;
                }
                saw_false = true;
            }
            assert!(saw_false && saw_true, "{name}");
        }

        // 2. match_direct_sequence and check_elements resource_failed exits.
        let mut wide_src = format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}"><xs:complexType name="Wide"><xs:attribute name="req" type="xs:string" use="required"/>"#
        );
        for i in 0..128 {
            write!(wide_src, "<xs:attribute name='a{i}' type='xs:string'/>").unwrap();
        }
        wide_src.push_str(
            r#"</xs:complexType>
               <xs:element name="direct">
                 <xs:complexType><xs:sequence><xs:element name="a" type="Wide"/><xs:element name="b" type="xs:string"/></xs:sequence></xs:complexType>
               </xs:element>
               <xs:element name="fallback">
                 <xs:complexType><xs:choice maxOccurs="2"><xs:element name="a" type="Wide"/><xs:element name="b" type="xs:string"/></xs:choice></xs:complexType>
               </xs:element>
               <xs:element name="plain">
                 <xs:complexType><xs:choice maxOccurs="2"><xs:element name="a" type="xs:string"/><xs:element name="b" type="xs:string"/></xs:choice></xs:complexType>
               </xs:element></xs:schema>"#,
        );
        let mut wide_schema = compile(&wide_src, &|_| None).unwrap();
        wide_schema.preparation.automata.clear();
        for (root_name, xml) in [
            ("direct", "<direct><a/><b/></direct>"),
            ("fallback", "<fallback><a/><b/></fallback>"),
            ("plain", "<plain><a/><b/></plain>"),
        ] {
            let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
            let root = doc.document_element().unwrap().as_node();
            let mut checker = Checker::new(&wide_schema, &doc);
            checker.validation_work.set(0);
            checker.check_root(root);
            assert!(checker.resource_failed(), "{root_name}");
        }

        let seq_ab = Group {
            compositor: Compositor::Sequence,
            particles: vec![
                elem("a", 1, MaxOccurs::Bounded(1)),
                elem("b", 1, MaxOccurs::Bounded(1)),
            ],
        };
        let choice_nested = Group {
            compositor: Compositor::Choice,
            particles: vec![
                Particle {
                    term: Term::Group(seq_ab.clone()),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                elem("c", 0, MaxOccurs::Bounded(1)),
            ],
        };
        let simple_all = Group {
            compositor: Compositor::All,
            particles: vec![
                elem("a", 1, MaxOccurs::Bounded(1)),
                elem("b", 1, MaxOccurs::Bounded(1)),
            ],
        };
        let general_all = Group {
            compositor: Compositor::All,
            particles: vec![
                Particle {
                    term: Term::Any(wild_other.clone()),
                    min_occurs: 0,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                Particle {
                    term: Term::Group(seq_ab.clone()),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ],
        };

        // 3. match_group / match_all / match_particle budget sweeps.
        let doc_ab =
            ReadOnlyDocument::parse(StringEventReader::from_str("<r><a/><b/></r>")).unwrap();
        let ch_ab = make_children(&doc_ab);
        let doc_z = ReadOnlyDocument::parse(StringEventReader::from_str("<r><z/></r>")).unwrap();
        let ch_z = make_children(&doc_z);
        let schema = Schema::new();
        for (group, doc, ch, expect_end) in [
            (&choice_nested, &doc_ab, &ch_ab, 2usize),
            (&choice_nested, &doc_z, &ch_z, 0usize),
            (&simple_all, &doc_ab, &ch_ab, 2usize),
            (&general_all, &doc_ab, &ch_ab, 2usize),
        ] {
            let mut saw_fail = false;
            let mut saw_ok = false;
            for limit in 0..=40 {
                let checker = Checker::new(&schema, doc);
                checker.validation_work.set(limit);
                let matched = checker.match_group(group, ch, 0);
                if checker.resource_failed() {
                    saw_fail = true;
                } else {
                    assert_eq!(matched, Some(expect_end));
                    saw_ok = true;
                    break;
                }
            }
            assert!(saw_fail && saw_ok);
        }

        // 4. assign_group / assign_all / assign_particle budget sweeps.
        for (group, doc, ch, expect_end) in [
            (&choice_nested, &doc_ab, &ch_ab, 2usize),
            (&choice_nested, &doc_z, &ch_z, 0usize),
            (&simple_all, &doc_ab, &ch_ab, 2usize),
            (&general_all, &doc_ab, &ch_ab, 2usize),
        ] {
            let mut saw_fail = false;
            let mut saw_ok = false;
            for limit in 0..=40 {
                let checker = Checker::new(&schema, doc);
                checker.validation_work.set(limit);
                let mut out = Vec::new();
                let assigned = checker.assign_group(group, ch, 0, &mut out);
                if checker.resource_failed() {
                    assert!(assigned.is_none());
                    assert!(out.is_empty());
                    saw_fail = true;
                } else {
                    assert_eq!(assigned, Some(expect_end));
                    saw_ok = true;
                    break;
                }
            }
            assert!(saw_fail && saw_ok);
        }

        // 5. assign_*_interleave budget sweeps + assign_all_interleave follow break.
        let interleave_choice_seq = Group {
            compositor: Compositor::Sequence,
            particles: vec![
                Particle {
                    term: Term::Group(Group {
                        compositor: Compositor::Choice,
                        particles: vec![
                            Particle {
                                term: Term::Group(seq_ab.clone()),
                                min_occurs: 1,
                                max_occurs: MaxOccurs::Bounded(1),
                            },
                            elem("c", 1, MaxOccurs::Bounded(1)),
                        ],
                    }),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                elem("d", 1, MaxOccurs::Bounded(1)),
            ],
        };
        let interleave_all_seq = Group {
            compositor: Compositor::Sequence,
            particles: vec![
                Particle {
                    term: Term::Group(Group {
                        compositor: Compositor::All,
                        particles: vec![
                            Particle {
                                term: Term::Group(seq_ab.clone()),
                                min_occurs: 1,
                                max_occurs: MaxOccurs::Bounded(1),
                            },
                            elem("c", 1, MaxOccurs::Bounded(1)),
                        ],
                    }),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                elem("d", 1, MaxOccurs::Bounded(1)),
            ],
        };
        let interleave_rep_seq = Group {
            compositor: Compositor::Sequence,
            particles: vec![
                Particle {
                    term: Term::Group(seq_ab),
                    min_occurs: 0,
                    max_occurs: MaxOccurs::Bounded(2),
                },
                elem("d", 1, MaxOccurs::Bounded(1)),
            ],
        };

        let doc_xcd =
            ReadOnlyDocument::parse(StringEventReader::from_str("<r><x/><c/><d/></r>")).unwrap();
        let ch_xcd = make_children(&doc_xcd);
        let doc_abcd =
            ReadOnlyDocument::parse(StringEventReader::from_str("<r><a/><b/><c/><d/></r>"))
                .unwrap();
        let ch_abcd = make_children(&doc_abcd);
        let doc_ababd =
            ReadOnlyDocument::parse(StringEventReader::from_str("<r><a/><b/><a/><b/><d/></r>"))
                .unwrap();
        let ch_ababd = make_children(&doc_ababd);

        for (group, doc, ch, expect_end) in [
            (&interleave_choice_seq, &doc_xcd, &ch_xcd, 3usize),
            (&interleave_all_seq, &doc_abcd, &ch_abcd, 4usize),
            (&interleave_rep_seq, &doc_ababd, &ch_ababd, 5usize),
        ] {
            let mut saw_fail = false;
            let mut saw_ok = false;
            for limit in 0..=80 {
                let checker = Checker::new(&schema, doc);
                checker.validation_work.set(limit);
                let mut out = Vec::new();
                let assigned =
                    checker.assign_group_interleave(group, ch, 0, &wild_any, None, &mut out);
                if checker.resource_failed() {
                    assert!(assigned.is_none());
                    assert!(out.is_empty());
                    saw_fail = true;
                } else {
                    assert_eq!(assigned, Some(expect_end));
                    saw_ok = true;
                    break;
                }
            }
            assert!(saw_fail && saw_ok);
        }

        // 6. Open-content choice `accumulate_max_occurrences` (unbounded, nested group, max_opt
        // with None) + `assign_group_interleave` nullable particle returning `Some(p)`.
        let open_choice_schema = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:element name="root">
                   <xs:complexType>
                     <xs:openContent mode="interleave"><xs:any namespace="urn:extra" processContents="skip"/></xs:openContent>
                     <xs:choice>
                       <xs:element name="a" type="xs:string" maxOccurs="unbounded"/>
                       <xs:sequence>
                         <xs:element name="b" type="xs:string"/>
                         <xs:element name="a" type="xs:string"/>
                       </xs:sequence>
                     </xs:choice>
                   </xs:complexType>
                 </xs:element>
               </xs:schema>"#,
            &|_| None,
        )
        .unwrap();
        // Incomplete `<root><b/></root>` fails `assign_open_content` so the fallback path runs
        // `open_content_max_occurrences` across the unbounded branch and nested sequence branch.
        let open_choice_doc =
            ReadOnlyDocument::parse(StringEventReader::from_str("<root><b/></root>")).unwrap();
        let mut oc_checker = Checker::new(&open_choice_schema, &open_choice_doc);
        oc_checker.check_root(open_choice_doc.document_element().unwrap().as_node());
        assert_ne!(oc_checker.entries.len(), 0);

        let opt_seq_ab = Group {
            compositor: Compositor::Choice,
            particles: vec![
                Particle {
                    term: Term::Group(Group {
                        compositor: Compositor::Sequence,
                        particles: vec![
                            elem("a", 1, MaxOccurs::Bounded(1)),
                            elem("b", 1, MaxOccurs::Bounded(1)),
                        ],
                    }),
                    min_occurs: 0,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                elem("a", 1, MaxOccurs::Bounded(1)),
            ],
        };
        let doc_ac = ReadOnlyDocument::parse(StringEventReader::from_str("<r><a/></r>")).unwrap();
        let ch_ac = make_children(&doc_ac);
        let interleave_checker = Checker::new(&schema, &doc_ac);
        let mut interleave_out = Vec::new();
        assert_eq!(
            interleave_checker.assign_group_interleave(
                &opt_seq_ab,
                &ch_ac,
                0,
                &wild_any,
                None,
                &mut interleave_out
            ),
            Some(1)
        );

        // 7. Budget sweeps for `check_direct_element_sequence` outer loop, `check_content_model`
        // fallback child loop, and post-structural-match resource failure.
        let direct_seq_schema = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:complexType name="Inner">
                   <xs:sequence><xs:element name="y" type="xs:string"/></xs:sequence>
                 </xs:complexType>
                 <xs:element name="r">
                   <xs:complexType>
                     <xs:sequence>
                       <xs:element name="a" type="Inner"/>
                       <xs:element name="b" type="Inner"/>
                     </xs:sequence>
                   </xs:complexType>
                 </xs:element>
               </xs:schema>"#,
            &|_| None,
        )
        .unwrap();
        let open_struct_schema = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:complexType name="Inner">
                   <xs:sequence><xs:element name="y" type="xs:string"/></xs:sequence>
                 </xs:complexType>
                 <xs:element name="r">
                   <xs:complexType>
                     <xs:openContent mode="interleave"><xs:any namespace="urn:extra" processContents="skip"/></xs:openContent>
                     <xs:sequence>
                       <xs:element name="a" type="Inner"/>
                       <xs:element name="b" type="Inner"/>
                     </xs:sequence>
                   </xs:complexType>
                 </xs:element>
               </xs:schema>"#,
            &|_| None,
        )
        .unwrap();
        for (sc, xml, expect_valid) in [
            (&direct_seq_schema, "<r><a><y/></a><b><y/></b></r>", true),
            (&open_struct_schema, "<r><b><y/></b><a><y/></a></r>", false),
        ] {
            let d = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
            let root = d.document_element().unwrap().as_node();
            let mut saw_fail = false;
            let mut saw_done = false;
            for limit in 0..=250 {
                let mut checker = Checker::new(sc, &d);
                checker.validation_work.set(limit);
                checker.check_root(root);
                if checker.resource_failed() {
                    saw_fail = true;
                } else {
                    assert_eq!(
                        checker.entries.is_empty(),
                        expect_valid,
                        "{:?}",
                        checker.entries
                    );
                    saw_done = true;
                    break;
                }
            }
            assert!(saw_fail && saw_done);
        }
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "exact UPA budget, scan-label, wildcard, substitution, and Glushkov charge assertions share fixtures"
    )]
    fn upa_budget_scan_label_wildcard_cost_and_substitution_charges_are_exact() {
        use super::super::super::model::NotQName;

        // Nested group inside choice in accumulate_max_occurrences.
        let nested_choice = choice(vec![
            group_particle(
                seq(vec![particle("a", 1, MaxOccurs::Bounded(2))]),
                1,
                MaxOccurs::Bounded(1),
            ),
            group_particle(
                seq(vec![particle("a", 1, MaxOccurs::Bounded(3))]),
                1,
                MaxOccurs::Bounded(1),
            ),
        ]);
        let maxima = max_occurrences_by_name(&nested_choice);
        assert_eq!(maxima[expanded_key(None, "a").as_str()], Some(3));

        // empty_fragment must be nullable.
        let empty = empty_fragment();
        assert!(empty.nullable && empty.first.is_empty() && empty.last.is_empty());

        // wildcard_cost exact values across all WildcardNs and NotQName arms.
        let wc_any = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        assert_eq!(wildcard_cost(&wc_any), 1);
        let wc_other = Wildcard {
            namespace: WildcardNs::Other,
            process: ProcessContents::Skip,
            not_qnames: vec![NotQName::Defined],
        };
        assert_eq!(wildcard_cost(&wc_other), 2);
        let wc_list_none = Wildcard {
            namespace: WildcardNs::List(vec![None]),
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        assert_eq!(wildcard_cost(&wc_list_none), 2);
        let wc_list_qname = Wildcard {
            namespace: WildcardNs::List(vec![Some("abc".into())]),
            process: ProcessContents::Skip,
            not_qnames: vec![NotQName::QName("xy".into())],
        };
        assert_eq!(wildcard_cost(&wc_list_qname), 8);
        let wc_not_list = Wildcard {
            namespace: WildcardNs::NotList(vec![Some("a".into()), None]),
            process: ProcessContents::Skip,
            not_qnames: vec![NotQName::DefinedSibling],
        };
        assert_eq!(wildcard_cost(&wc_not_list), 5);

        // charge_scan_label exact costs for Element and Wildcard.
        let empty_el = Label::Element(Arc::new(ElementLabel::new(Vec::new())));
        let mut rem = 0;
        assert!(!charge_scan_label(&empty_el, &mut rem));
        rem = 1;
        assert!(charge_scan_label(&empty_el, &mut rem) && rem == 0);

        let two_el = Label::Element(Arc::new(ElementLabel::new(vec!["ab".into(), "cde".into()])));
        rem = 7;
        assert!(!charge_scan_label(&two_el, &mut rem));
        rem = 8;
        assert!(charge_scan_label(&two_el, &mut rem) && rem == 0);

        let lbl_any = Label::Wildcard(wc_any);
        rem = 1;
        assert!(!charge_scan_label(&lbl_any, &mut rem));
        rem = 2;
        assert!(charge_scan_label(&lbl_any, &mut rem) && rem == 0);

        let wc_complex = Wildcard {
            namespace: WildcardNs::List(vec![Some("abc".into()), None]),
            process: ProcessContents::Skip,
            not_qnames: vec![NotQName::QName("xy".into()), NotQName::Defined],
        };
        // names=2, not_qnames=2 => first take = 5; wildcard_cost = (1 + 4 + 1) + 3 + 1 = 10; total = 15.
        let lbl_complex = Label::Wildcard(wc_complex);
        rem = 10;
        assert!(!charge_scan_label(&lbl_complex, &mut rem));
        rem = 14;
        assert!(!charge_scan_label(&lbl_complex, &mut rem));
        rem = 15;
        assert!(charge_scan_label(&lbl_complex, &mut rem) && rem == 0);

        // check_upa_budget: single leaf, nested single leaf, empty group, exact build/scan charges,
        // exhaustion deduction, and u32::MAX cap.
        let schema = Schema::new();
        let mut errs = Vec::new();
        let single_leaf = seq(vec![particle("a", 1, MaxOccurs::Bounded(1))]);
        rem = 0;
        assert!(!check_upa_budget(
            &schema,
            &single_leaf,
            "S",
            &mut errs,
            false,
            &mut rem
        ));
        rem = 1;
        assert!(check_upa_budget(
            &schema,
            &single_leaf,
            "S",
            &mut errs,
            false,
            &mut rem
        ));
        assert_eq!(rem, 0);

        let nested_single = seq(vec![group_particle(single_leaf, 1, MaxOccurs::Bounded(1))]);
        rem = 1;
        assert!(!check_upa_budget(
            &schema,
            &nested_single,
            "N",
            &mut errs,
            false,
            &mut rem
        ));
        rem = 2;
        assert!(check_upa_budget(
            &schema,
            &nested_single,
            "N",
            &mut errs,
            false,
            &mut rem
        ));
        assert_eq!(rem, 0);

        let empty_group = seq(Vec::new());
        rem = 0;
        assert!(check_upa_budget(
            &schema,
            &empty_group,
            "E",
            &mut errs,
            false,
            &mut rem
        ));

        let pair = seq(vec![
            particle("a", 1, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ]);
        // Build cost: group(3) + a(1+1+0+2=4) + b(1+1+1+2=5) = 12; scan cost: labels(4+4) + first(4) + follow[0](4) = 16; total = 28.
        rem = 3;
        assert!(!check_upa_budget(
            &schema, &pair, "P", &mut errs, false, &mut rem
        ));
        assert_eq!(rem, 0);
        rem = 27;
        assert!(!check_upa_budget(
            &schema, &pair, "P", &mut errs, false, &mut rem
        ));
        rem = 28;
        assert!(check_upa_budget(
            &schema, &pair, "P", &mut errs, false, &mut rem
        ));
        assert_eq!(rem, 0);

        if usize::BITS > 32 {
            let huge_all = Group {
                compositor: Compositor::All,
                particles: vec![particle("a", 0, MaxOccurs::Bounded(0)); 65_536],
            };
            rem = (u32::MAX as usize) + 10;
            assert!(!check_upa_budget(
                &schema, &huge_all, "Huge", &mut errs, false, &mut rem
            ));
            assert_eq!(rem, 10);
        }

        // Glushkov::build_group exact work charges for Sequence, Choice, and All.
        let mut g = Glushkov::new(&schema, false);
        g.budget = 13;
        let frag = g.build_group(&pair);
        assert!(!g.exhausted && g.budget == 1 && !frag.nullable);

        // Exhaust at Sequence frag.first+last charge (after group=3, a build_term=2 => budget 2 fails charge(2)).
        let mut g = Glushkov::new(&schema, false);
        g.budget = 7; // 3 (group) + 1 (term) + 1 (name) = 5 -> left 2 -> charge(2) sets budget=0, exhausted=true
        let frag = g.build_group(&pair);
        assert!(g.exhausted && frag.nullable && frag.first.is_empty());

        let ch = choice(vec![
            particle("a", 1, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ]);
        let mut g = Glushkov::new(&schema, false);
        g.budget = 7; // 3 (group) + 2 (term a) -> left 2 -> charge(2) exhausts
        let frag = g.build_group(&ch);
        assert!(g.exhausted && frag.nullable && frag.first.is_empty());

        let all_two = Group {
            compositor: Compositor::All,
            particles: vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        };
        // Exhaust at n*n charge: group(3) + n*n(4) = 7.
        let mut g = Glushkov::new(&schema, false);
        g.budget = 7;
        let frag = g.build_group(&all_two);
        assert!(g.exhausted && frag.nullable && frag.first.is_empty());
        // Exhaust at per-frag first+last charge: group(3) + n*n(4) + a(2) + b(2) = 11 -> left 2 -> charge(2) exhausts.
        let mut g = Glushkov::new(&schema, false);
        g.budget = 13;
        let frag = g.build_group(&all_two);
        assert!(g.exhausted && frag.nullable && frag.first.is_empty());

        // charge_substitution_names: prepared branch (closure len 4 => ilog2=2, factor=3).
        let prepared_schema = super::super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                <xs:element name="h" type="xs:string"/>
                <xs:element name="s1" type="xs:string" substitutionGroup="h"/>
                <xs:element name="s2" type="xs:string" substitutionGroup="h"/>
                <xs:element name="s3" type="xs:string" substitutionGroup="h"/>
            </xs:schema>"#,
            &|_| None,
        )
        .expect("prepared schema");
        let head = expanded_key(None, "h");
        let closure = prepared_schema
            .preparation
            .substitutions
            .as_ref()
            .and_then(|idx| idx.closure(&head))
            .expect("prepared closure");
        assert_eq!(closure.len(), 4);
        let expected_prepared: Vec<usize> = iter::once(4)
            .chain(closure.iter().map(|n| (n.len() + 1) * 3))
            .collect();
        let mut recorded = Vec::new();
        assert!(charge_substitution_names(&prepared_schema, &head, |c| {
            recorded.push(c);
            true
        }));
        assert_eq!(recorded, expected_prepared);
        for fail_at in 0..expected_prepared.len() {
            let mut idx = 0;
            let ok = charge_substitution_names(&prepared_schema, &head, |_| {
                let allow = idx != fail_at;
                idx += 1;
                allow
            });
            assert!(!ok, "prepared fail_at={fail_at}");
        }

        // charge_substitution_names: unprepared branch.
        let mut unprep = Schema::new();
        unprep
            .substitutions
            .insert("h1".into(), BTreeSet::from(["m1".into(), "m22".into()]));
        unprep
            .substitutions
            .insert("h22".into(), BTreeSet::from(["m3".into()]));
        let expected_unprep = vec![
            2 + 4 + 1, // substitutions.len(2) + "head".len(4) + 1
            2 + 2 + 1, // "h1".len(2) + members.len(2) + 1
            2 + 1,     // "m1".len(2) + 1
            3 + 1,     // "m22".len(3) + 1
            3 + 1 + 1, // "h22".len(3) + members.len(1) + 1
            2 + 1,     // "m3".len(2) + 1
        ];
        let mut recorded = Vec::new();
        assert!(charge_substitution_names(&unprep, "head", |c| {
            recorded.push(c);
            true
        }));
        assert_eq!(recorded, expected_unprep);
        for fail_at in 0..expected_unprep.len() {
            let mut idx = 0;
            let ok = charge_substitution_names(&unprep, "head", |_| {
                let allow = idx != fail_at;
                idx += 1;
                allow
            });
            assert!(!ok, "unprepared fail_at={fail_at}");
        }
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "covers direct sequence, fallback loop, backtracking limit, and diagnostic branches on shared checker fixtures"
    )]
    fn direct_sequence_and_check_content_model_handle_resource_failures_fallback_and_diagnostics() {
        let schema = Schema::new();
        let empty_doc =
            Document::parse(StringEventReader::from_str("<r/>")).expect("empty document");
        let empty_root = empty_doc.document_element().expect("root").as_node();

        // group_can_match_key false case.
        let checker = Checker::new(&schema, &empty_doc);
        assert!(!checker.group_can_match_key(
            &seq(vec![particle("a", 1, MaxOccurs::Bounded(1))]),
            &expanded_key(None, "b"),
        ));

        // check_direct_element_sequence: exact work charge (1 per particle), truncate + restore + true on exhaustion.
        let two_opt = seq(vec![
            particle("a", 0, MaxOccurs::Bounded(1)),
            particle("b", 0, MaxOccurs::Bounded(1)),
        ]);
        let mut checker = Checker::new(&schema, &empty_doc)
            .with_validation_work(Arc::new(crate::U64Cell::new(2)));
        assert!(checker.check_direct_element_sequence(empty_root, &two_opt, Path::Root("r")));
        assert_eq!(checker.validation_work.get(), 0);
        assert!(!checker.resource_failed() && checker.entries.is_empty());

        let mut checker = Checker::new(&schema, &empty_doc)
            .with_validation_work(Arc::new(crate::U64Cell::new(1)));
        checker.direct_counts.push(99);
        assert!(checker.check_direct_element_sequence(empty_root, &two_opt, Path::Root("r")));
        assert_eq!(checker.direct_counts.as_slice(), &[99]);
        assert!(checker.resource_failed());
        assert_eq!(checker.entries.len(), 1);
        assert_eq!(
            checker.entries[0].category(),
            ValidationErrorCategory::ResourceLimit
        );

        // check_direct_element_sequence: outer-loop and inner-loop resource_failed() truncate + return true.
        let doc_ab =
            Document::parse(StringEventReader::from_str("<r><a/><b/></r>")).expect("doc ab");
        let root_ab = doc_ab.document_element().expect("root").as_node();
        let seq_ab = seq(vec![
            particle("a", 1, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ]);
        let mut checker = Checker::new(&schema, &doc_ab);
        checker.direct_counts.push(77);
        checker.depth = super::super::MAX_NATIVE_VALIDATION_DEPTH;
        assert!(checker.check_direct_element_sequence(root_ab, &seq_ab, Path::Root("r")));
        assert_eq!(checker.direct_counts.as_slice(), &[77]);
        assert!(checker.resource_failed());

        let doc_aa =
            Document::parse(StringEventReader::from_str("<r><a/><a/></r>")).expect("doc aa");
        let root_aa = doc_aa.document_element().expect("root").as_node();
        let seq_aa = seq(vec![particle("a", 2, MaxOccurs::Bounded(2))]);
        let mut checker = Checker::new(&schema, &doc_aa);
        checker.direct_counts.push(88);
        checker.depth = super::super::MAX_NATIVE_VALIDATION_DEPTH;
        assert!(checker.check_direct_element_sequence(root_aa, &seq_aa, Path::Root("r")));
        assert_eq!(checker.direct_counts.as_slice(), &[88]);
        assert!(checker.resource_failed());

        // check_content_model L1680: resource_failed() after assignment restores error even for empty sequence.
        let mut checker = Checker::new(&schema, &empty_doc);
        let prev = Arc::new(BTreeSet::from(["outer".into()]));
        checker.sib_names = Some(Arc::clone(&prev));
        checker.record_xpath_failure(&crate::Error::resource_limit(crate::Position::START));
        checker.check_content_model(
            empty_root,
            &seq(Vec::new()),
            None,
            &BTreeMap::new(),
            false,
            Path::Root("r"),
        );
        assert_eq!(checker.entries.len(), 1);
        assert_eq!(
            checker.entries[0].category(),
            ValidationErrorCategory::ResourceLimit
        );
        assert!(Arc::ptr_eq(
            checker.sib_names.as_ref().expect("restored"),
            &prev
        ));

        // check_content_model L1698-1700: child 1 sets xpath_failure via union xsi:type member work check
        // without calling restore_resource_failure; child 2 <bad/> must not run.
        let xsi_schema = super::super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                <xs:simpleType name="U">
                    <xs:union memberTypes="xs:int xs:string"/>
                </xs:simpleType>
                <xs:element name="a" type="U"/>
            </xs:schema>"#,
            &|_| None,
        )
        .expect("xsi schema");
        let doc_xsi = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xs="http://www.w3.org/2001/XMLSchema"><a xsi:type="xs:int">1</a><bad/></r>"#,
        ))
        .expect("doc xsi");
        let root_xsi = doc_xsi.document_element().expect("root").as_node();
        let mut a_ref = xsi_schema.element_by(None, "a").expect("a").clone();
        a_ref.reference = true;
        let grp_xsi = seq(vec![Particle {
            term: Term::Element(a_ref),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        }]);
        let mut checker = Checker::new(&xsi_schema, &doc_xsi)
            .with_validation_work(Arc::new(crate::U64Cell::new(0)));
        checker.sib_names = Some(Arc::clone(&prev));
        checker.check_content_model(
            root_xsi,
            &grp_xsi,
            None,
            &BTreeMap::new(),
            true,
            Path::Root("r"),
        );
        assert_eq!(checker.entries.len(), 1, "{:?}", checker.messages());
        assert_eq!(
            checker.entries[0].category(),
            ValidationErrorCategory::ResourceLimit
        );
        assert!(Arc::ptr_eq(
            checker.sib_names.as_ref().expect("restored"),
            &prev
        ));

        // check_content_model L1711, L1712, L1719: fallback validates declared children, increments seen by 1, and validates wildcard children.
        let int_schema = super::super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                <xs:element name="w" type="xs:int"/>
            </xs:schema>"#,
            &|_| None,
        )
        .expect("int schema");
        let doc_fb = Document::parse(StringEventReader::from_str(
            "<r><a>1</a><a>bad</a><a>over</a><w>not-int</w></r>",
        ))
        .expect("doc fb");
        let root_fb = doc_fb.document_element().expect("root").as_node();
        let mut a_int = decl("a");
        a_int.type_ref = TypeRef::Named {
            ns: Some(XSD_NS.into()),
            local: "int".into(),
            linked: ReferenceId::default(),
        };
        let grp_fb = seq(vec![
            Particle {
                term: Term::Element(a_int),
                min_occurs: 0,
                max_occurs: MaxOccurs::Bounded(2),
            },
            Particle {
                term: Term::Any(Wildcard {
                    namespace: WildcardNs::Any,
                    process: ProcessContents::Strict,
                    not_qnames: Vec::new(),
                }),
                min_occurs: 0,
                max_occurs: MaxOccurs::Bounded(1),
            },
        ]);
        let open_skip = OpenContent {
            mode: OpenContentMode::Interleave,
            wildcard: Wildcard {
                namespace: WildcardNs::Any,
                process: ProcessContents::Skip,
                not_qnames: Vec::new(),
            },
        };
        let mut checker = Checker::new(&int_schema, &doc_fb);
        checker.check_content_model(
            root_fb,
            &grp_fb,
            Some(&open_skip),
            &BTreeMap::new(),
            true,
            Path::Root("r"),
        );
        // Must validate 2nd <a> ("bad" -> int error), skip 3rd <a> (over-count >= 2 -> skip), and strict-validate <w> ("not-int" -> int error).
        let int_errors = checker
            .messages()
            .into_iter()
            .filter(|m| m.contains("bad") || m.contains("not-int") || m.contains("int"))
            .count();
        assert!(
            int_errors >= 2,
            "expected both declared and wildcard int errors: {:?}",
            checker.messages()
        );
        assert!(
            checker.messages().iter().any(|m| m.contains("/r/a:")),
            "second <a> must be validated against xs:int: {:?}",
            checker.messages()
        );
        assert!(
            checker.messages().iter().any(|m| m.contains("/r/w:")),
            "<w> must be validated via wildcard: {:?}",
            checker.messages()
        );

        // check_content_model L1727, L1737: disallowed_child skips step-2 match_group.
        let doc_bad =
            Document::parse(StringEventReader::from_str("<r><bad/></r>")).expect("doc bad");
        let root_bad = doc_bad.document_element().expect("root").as_node();
        let req_a = seq(vec![particle("a", 1, MaxOccurs::Bounded(1))]);
        let mut checker = Checker::new(&schema, &doc_bad)
            .with_validation_work(Arc::new(crate::U64Cell::new(100)));
        GROUP_MATCHES.with(|c| c.set(0));
        checker.check_content_model(
            root_bad,
            &req_a,
            None,
            &BTreeMap::new(),
            false,
            Path::Root("r"),
        );
        assert_eq!(GROUP_MATCHES.with(Cell::get), 0);
        // assign_group charged 2 (seq particle + assign_particle); step 2 must not charge more.
        assert_eq!(checker.validation_work.get(), 98);

        // check_content_model L1750: non-repeatable group must not enter backtracking.
        let doc_ba =
            Document::parse(StringEventReader::from_str("<r><b/><a/></r>")).expect("doc ba");
        let root_ba = doc_ba.document_element().expect("root").as_node();
        let restore_ba = RestoreReach(INITIAL_REACH_BUDGET.with(|b| b.replace(1)));
        let mut checker = Checker::new(&schema, &doc_ba);
        checker.check_content_model(
            root_ba,
            &seq_ab,
            None,
            &BTreeMap::new(),
            false,
            Path::Root("r"),
        );
        assert_eq!(checker.entries.len(), 1);
        assert_eq!(
            checker.entries[0].category(),
            ValidationErrorCategory::ContentModel
        );
        drop(restore_ba);

        // check_content_model L1775, L1781: backtracking ceiling vs validation work exhaustion & sib_names restore.
        let ambig = seq(vec![
            group_particle(
                choice(vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    particle("b", 1, MaxOccurs::Bounded(1)),
                ]),
                1,
                MaxOccurs::Bounded(2),
            ),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ]);
        // First find exact work spent before group_reachable starts so validation_work == 1 when INITIAL_REACH_BUDGET fails.
        let restore_ambig = RestoreReach(INITIAL_REACH_BUDGET.with(|b| b.replace(1)));
        let mut probe = Checker::new(&schema, &doc_ab)
            .with_validation_work(Arc::new(crate::U64Cell::new(1000)));
        probe.check_content_model(
            root_ab,
            &ambig,
            None,
            &BTreeMap::new(),
            false,
            Path::Root("r"),
        );
        let spent = 1000 - probe.validation_work.get();
        let mut checker = Checker::new(&schema, &doc_ab)
            .with_validation_work(Arc::new(crate::U64Cell::new(spent + 1)));
        checker.sib_names = Some(Arc::clone(&prev));
        checker.check_content_model(
            root_ab,
            &ambig,
            None,
            &BTreeMap::new(),
            false,
            Path::Root("r"),
        );
        assert_eq!(checker.validation_work.get(), 1);
        assert_eq!(checker.entries.len(), 1);
        assert!(
            checker.messages()[0].contains("content-model backtracking limit exceeded"),
            "{:?}",
            checker.messages()
        );
        assert!(Arc::ptr_eq(
            checker.sib_names.as_ref().expect("restored"),
            &prev
        ));
        drop(restore_ambig);

        // And when validation_work hits 0 inside group_reachable, emit VALIDATION_WORK_LIMIT.
        let probe = Checker::new(&schema, &doc_ab)
            .with_validation_work(Arc::new(crate::U64Cell::new(1000)));
        let _ = probe.assign_group(&ambig, &kids(&doc_ab, root_ab.handle()), 0, &mut Vec::new());
        let _ = probe.match_group(&ambig, &kids(&doc_ab, root_ab.handle()), 0);
        let pre_reach_work = 1000 - probe.validation_work.get();
        let mut checker = Checker::new(&schema, &doc_ab)
            .with_validation_work(Arc::new(crate::U64Cell::new(pre_reach_work + 1)));
        checker.sib_names = Some(Arc::clone(&prev));
        checker.check_content_model(
            root_ab,
            &ambig,
            None,
            &BTreeMap::new(),
            false,
            Path::Root("r"),
        );
        assert_eq!(checker.validation_work.get(), 0);
        assert_eq!(checker.entries.len(), 1);
        assert!(
            checker.messages()[0].contains(VALIDATION_WORK_LIMIT),
            "{:?}",
            checker.messages()
        );
        assert!(Arc::ptr_eq(
            checker.sib_names.as_ref().expect("restored"),
            &prev
        ));

        // check_content_model L1790-1792: step-2 match_group exhausts work -> restore + sib_names restore + early return.
        let doc_bb =
            Document::parse(StringEventReader::from_str("<r><b/><b/></r>")).expect("doc bb");
        let root_bb = doc_bb.document_element().expect("root").as_node();
        // assign_group on seq([a, b]) with <b/><b/> charges 2 (seq particle + assign_particle); step-2 match_group needs 2 -> give 3.
        let mut checker =
            Checker::new(&schema, &doc_bb).with_validation_work(Arc::new(crate::U64Cell::new(3)));
        checker.sib_names = Some(Arc::clone(&prev));
        checker.check_content_model(
            root_bb,
            &seq_ab,
            None,
            &BTreeMap::new(),
            false,
            Path::Root("r"),
        );
        assert_eq!(checker.entries.len(), 1, "{:?}", checker.messages());
        assert_eq!(
            checker.entries[0].category(),
            ValidationErrorCategory::ResourceLimit
        );
        assert!(Arc::ptr_eq(
            checker.sib_names.as_ref().expect("restored"),
            &prev
        ));

        // check_content_model L1805, L1816: distinguish available == 0 (calls match_group & restores sib_names)
        // from available == 1 (emits ResourceLimit directly without calling match_group).
        let mut sub_schema = Schema::new();
        sub_schema.substitutions.insert(
            expanded_key_compact(None, "head").to_string(),
            BTreeSet::from([expanded_key_compact(None, "member").to_string()]),
        );
        let head_seq = seq(vec![particle("head", 1, MaxOccurs::Bounded(1))]);
        for (limit, expect_matches) in [(0_u64, 1_usize), (1_u64, 0_usize)] {
            let mut checker = Checker::new(&sub_schema, &empty_doc)
                .with_validation_work(Arc::new(crate::U64Cell::new(limit)));
            checker.sib_names = Some(Arc::clone(&prev));
            GROUP_MATCHES.with(|c| c.set(0));
            checker.check_content_model(
                empty_root,
                &head_seq,
                None,
                &BTreeMap::new(),
                true,
                Path::Root("r"),
            );
            assert_eq!(
                GROUP_MATCHES.with(Cell::get),
                expect_matches,
                "limit={limit}"
            );
            assert_eq!(checker.entries.len(), 1, "limit={limit}");
            assert_eq!(
                checker.entries[0].category(),
                ValidationErrorCategory::ResourceLimit
            );
            assert!(Arc::ptr_eq(
                checker.sib_names.as_ref().expect("restored"),
                &prev
            ));
        }
    }

    struct RestoreReach(u32);
    impl Drop for RestoreReach {
        fn drop(&mut self) {
            INITIAL_REACH_BUDGET.with(|b| b.set(self.0));
        }
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "exact work-accounting and rollback assertions for match_* and assign_* share compact fixtures"
    )]
    fn match_and_assign_group_all_and_particle_charge_exact_work_and_rollback() {
        fn mk<'a>(schema: &'a Schema, doc: &'a Document, work: u64) -> Checker<'a, Document> {
            Checker::new(schema, doc).with_validation_work(Arc::new(crate::U64Cell::new(work)))
        }
        let schema = Schema::new();
        let doc_ab =
            Document::parse(StringEventReader::from_str("<r><a/><b/></r>")).expect("doc ab");
        let root_ab = doc_ab.document_element().expect("root").as_node();
        let ch_ab = kids(&doc_ab, root_ab.handle());

        let doc_aa =
            Document::parse(StringEventReader::from_str("<r><a/><a/></r>")).expect("doc aa");
        let root_aa = doc_aa.document_element().expect("root").as_node();
        let ch_aa = kids(&doc_aa, root_aa.handle());

        let doc_empty = Document::parse(StringEventReader::from_str("<r/>")).expect("empty");
        let root_empty = doc_empty.document_element().expect("root").as_node();
        let ch_empty = kids(&doc_empty, root_empty.handle());

        let mk_checker = |doc, work| mk(&schema, doc, work);

        let seq_ab = seq(vec![
            particle("a", 1, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ]);
        let choice_ab = choice(vec![
            particle("a", 1, MaxOccurs::Bounded(1)),
            particle("b", 0, MaxOccurs::Bounded(1)),
        ]);
        let all_idx = Group {
            compositor: Compositor::All,
            particles: vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        };
        let all_opt = Group {
            compositor: Compositor::All,
            particles: vec![
                particle("a", 0, MaxOccurs::Bounded(1)),
                particle("b", 0, MaxOccurs::Bounded(1)),
            ],
        };
        let mut ref_a = decl("a");
        ref_a.reference = true;
        let mut ref_b = decl("b");
        ref_b.reference = true;
        let all_slow = Group {
            compositor: Compositor::All,
            particles: vec![
                Particle {
                    term: Term::Element(ref_a.clone()),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                Particle {
                    term: Term::Element(ref_b),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ],
        };
        let all_slow_opt = Group {
            compositor: Compositor::All,
            particles: vec![Particle {
                term: Term::Element(ref_a.clone()),
                min_occurs: 0,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        };
        let all_slow_nested = Group {
            compositor: Compositor::All,
            particles: vec![
                Particle {
                    term: Term::Element(ref_a),
                    min_occurs: 0,
                    max_occurs: MaxOccurs::Bounded(1),
                },
                group_particle(
                    seq(vec![particle("b", 1, MaxOccurs::Bounded(1))]),
                    0,
                    MaxOccurs::Bounded(1),
                ),
            ],
        };

        // match_group: Sequence (seq=1 + p(a)=1 + seq=1 + p(b)=1 = 4).
        let c = mk_checker(&doc_ab, 4);
        assert_eq!(c.match_group(&seq_ab, &ch_ab, 0), Some(2));
        assert_eq!(c.validation_work.get(), 0);
        let c = mk_checker(&doc_ab, 2); // fails at 2nd particle in seq
        assert_eq!(c.match_group(&seq_ab, &ch_ab, 0), None);
        assert!(c.resource_failed());

        // match_group: Choice work charges & resource_failed() early abort.
        let c = mk_checker(&doc_empty, 4); // a: 1+1, b: 1+1
        assert_eq!(c.match_group(&choice_ab, &ch_empty, 0), Some(0));
        assert_eq!(c.validation_work.get(), 0);
        let c = mk_checker(&doc_empty, 0);
        assert_eq!(c.match_group(&choice_ab, &ch_empty, 0), None);
        assert!(c.resource_failed());
        let c = mk_checker(&doc_empty, 10);
        c.record_xpath_failure(&crate::Error::resource_limit(crate::Position::START));
        assert_eq!(c.match_group(&choice_ab, &ch_empty, 0), None);

        // match_all: indexed fast path (2 children + 2 min checks = 4).
        let c = mk_checker(&doc_ab, 4);
        assert_eq!(c.match_all(&all_idx, &ch_ab, 0), Some(2));
        assert_eq!(c.validation_work.get(), 0);
        let c = mk_checker(&doc_ab, 1);
        assert_eq!(c.match_all(&all_idx, &ch_ab, 0), None);
        assert!(c.resource_failed());

        // match_all: min-check loop only (0 children, 2 particles = 2).
        let c = mk_checker(&doc_empty, 2);
        assert_eq!(c.match_all(&all_opt, &ch_empty, 0), Some(0));
        assert_eq!(c.validation_work.get(), 0);
        let c = mk_checker(&doc_empty, 1);
        assert_eq!(c.match_all(&all_opt, &ch_empty, 0), None);
        assert!(c.resource_failed());

        // match_all: slow path work charges & resource_failed() abort.
        // Round 1: i=0 matches a (1); Round 2: i=0 skip (1), i=1 matches b (1); Round 3: i=0 skip (1), i=1 skip (1); min checks: 2 => 7.
        let c = mk_checker(&doc_ab, 7);
        assert_eq!(c.match_all(&all_slow, &ch_ab, 0), Some(2));
        assert_eq!(c.validation_work.get(), 0);
        let c = mk_checker(&doc_ab, 0);
        assert_eq!(c.match_all(&all_slow, &ch_ab, 0), None);
        assert!(c.resource_failed());
        let c = mk_checker(&doc_empty, 10);
        c.record_xpath_failure(&crate::Error::resource_limit(crate::Position::START));
        assert_eq!(c.match_all(&all_slow_opt, &ch_empty, 0), None);

        // match_particle: exact work & resource_failed() abort.
        let p_aa = particle("a", 0, MaxOccurs::Bounded(2));
        let c = mk_checker(&doc_aa, 2);
        assert_eq!(c.match_particle(&p_aa, &ch_aa, 0), Some(2));
        assert_eq!(c.validation_work.get(), 0);
        let c = mk_checker(&doc_aa, 1);
        assert_eq!(c.match_particle(&p_aa, &ch_aa, 0), None);
        assert!(c.resource_failed());
        let c = mk_checker(&doc_empty, 10);
        c.record_xpath_failure(&crate::Error::resource_limit(crate::Position::START));
        assert_eq!(c.match_particle(&p_aa, &ch_empty, 0), None);

        // assign_group: Sequence exact work & rollback of pushed entries.
        let mut out = Vec::new();
        let c = mk_checker(&doc_ab, 4);
        assert_eq!(c.assign_group(&seq_ab, &ch_ab, 0, &mut out), Some(2));
        assert_eq!(c.validation_work.get(), 0);
        assert_eq!(out.len(), 2);
        out.clear();
        let c = mk_checker(&doc_ab, 2); // pushes a, then fails work on b -> must truncate to 0 and return None
        assert_eq!(c.assign_group(&seq_ab, &ch_ab, 0, &mut out), None);
        assert!(out.is_empty());

        // assign_group: Choice first loop, resource_failed(), and second (empty-match) loop.
        let c = mk_checker(&doc_empty, 6); // loop1: a(1+1) + b(1+1) = 4; loop2: a(1) + b(1) = 2 => 6
        assert_eq!(c.assign_group(&choice_ab, &ch_empty, 0, &mut out), Some(0));
        assert_eq!(c.validation_work.get(), 0);
        let c = mk_checker(&doc_empty, 5);
        assert_eq!(c.assign_group(&choice_ab, &ch_empty, 0, &mut out), None);
        let c = mk_checker(&doc_empty, 0);
        assert_eq!(c.assign_group(&choice_ab, &ch_empty, 0, &mut out), None);
        let c = mk_checker(&doc_empty, 10);
        c.record_xpath_failure(&crate::Error::resource_limit(crate::Position::START));
        assert_eq!(c.assign_group(&choice_ab, &ch_empty, 0, &mut out), None);

        // assign_all: indexed fast path, slow path, resource_failed() + truncate, and min-check loop.
        let c = mk_checker(&doc_ab, 4);
        assert_eq!(c.assign_all(&all_idx, &ch_ab, 0, &mut out), Some(2));
        assert_eq!(c.validation_work.get(), 0);
        out.clear();
        let c = mk_checker(&doc_ab, 1);
        assert_eq!(c.assign_all(&all_idx, &ch_ab, 0, &mut out), None);
        assert!(out.is_empty());

        let c = mk_checker(&doc_ab, 7);
        assert_eq!(c.assign_all(&all_slow, &ch_ab, 0, &mut out), Some(2));
        assert_eq!(c.validation_work.get(), 0);
        out.clear();
        let c = mk_checker(&doc_ab, 1);
        assert_eq!(c.assign_all(&all_slow, &ch_ab, 0, &mut out), None);
        assert!(out.is_empty());

        let c = mk_checker(&doc_empty, 10);
        c.record_xpath_failure(&crate::Error::resource_limit(crate::Position::START));
        assert_eq!(c.assign_all(&all_slow_opt, &ch_empty, 0, &mut out), None);

        // Nested slow all: round 1 matches a (work=1, out.len()=1); round 2 skips a (work=1), enters seq([b]) (work=1),
        // then assign_particle(b) exhausts work -> resource_failed() true -> must truncate out to 0!
        let c = mk_checker(&doc_ab, 3);
        assert_eq!(c.assign_all(&all_slow_nested, &ch_ab, 0, &mut out), None);
        assert!(c.resource_failed() && out.is_empty());

        let c = mk_checker(&doc_empty, 2);
        assert_eq!(c.assign_all(&all_opt, &ch_empty, 0, &mut out), Some(0));
        assert_eq!(c.validation_work.get(), 0);
        let c = mk_checker(&doc_empty, 1);
        assert_eq!(c.assign_all(&all_opt, &ch_empty, 0, &mut out), None);

        // assign_particle: exact work, truncate on work failure, and resource_failed() + truncate.
        let c = mk_checker(&doc_aa, 2);
        assert_eq!(c.assign_particle(&p_aa, &ch_aa, 0, &mut out), Some(2));
        assert_eq!(c.validation_work.get(), 0);
        out.clear();
        let c = mk_checker(&doc_aa, 1);
        assert_eq!(c.assign_particle(&p_aa, &ch_aa, 0, &mut out), None);
        assert!(out.is_empty());

        let c = mk_checker(&doc_empty, 10);
        c.record_xpath_failure(&crate::Error::resource_limit(crate::Position::START));
        assert_eq!(c.assign_particle(&p_aa, &ch_empty, 0, &mut out), None);

        // Nested group particle: copy 1 matches a (1 outer + 1 seq + 1 inner = 3, out.len()=1);
        // copy 2 charges 1 outer + 1 seq -> inner assign_particle exhausts -> resource_failed() must truncate out!
        let gp_aa = group_particle(
            seq(vec![particle("a", 1, MaxOccurs::Bounded(1))]),
            0,
            MaxOccurs::Bounded(2),
        );
        let c = mk_checker(&doc_aa, 5);
        assert_eq!(c.assign_particle(&gp_aa, &ch_aa, 0, &mut out), None);
        assert!(c.resource_failed() && out.is_empty());
    }

    #[test]
    fn open_content_start_and_follow_lookahead_and_suffix_assignment_are_exact() {
        let schema = Schema::new();
        let doc = Document::parse(StringEventReader::from_str(
            r#"<r><a/><b/><c/><d/><ok xmlns="urn:ok"/><bad xmlns="urn:no"/></r>"#,
        ))
        .expect("doc");
        let root = doc.document_element().expect("root").as_node();
        let ch = kids(&doc, root.handle());
        let node = |idx: usize| NodeRef::new(&doc, ch[idx].0);
        let key = |idx: usize| ch[idx].2.as_str();
        let checker = Checker::new(&schema, &doc);

        // term_can_start_with true and false.
        let term_a = Term::Element(decl("a"));
        assert!(checker.term_can_start_with(&term_a, node(0), key(0)));
        assert!(!checker.term_can_start_with(&term_a, node(1), key(1)));

        // group_can_start_with: Sequence (non-nullable blocks later particles; nullable lets them through; maxOccurs=0 skipped).
        let seq_req = seq(vec![
            particle("a", 1, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ]);
        assert!(checker.group_can_start_with(&seq_req, node(0), key(0)));
        assert!(!checker.group_can_start_with(&seq_req, node(1), key(1)));
        assert!(!checker.group_can_start_with(&seq_req, node(2), key(2)));

        let seq_opt = seq(vec![
            particle("a", 0, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ]);
        assert!(checker.group_can_start_with(&seq_opt, node(1), key(1)));
        assert!(!checker.group_can_start_with(&seq_opt, node(2), key(2)));

        let seq_zero = seq(vec![
            particle("a", 0, MaxOccurs::Bounded(0)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ]);
        assert!(!checker.group_can_start_with(&seq_zero, node(0), key(0)));
        assert!(checker.group_can_start_with(&seq_zero, node(1), key(1)));

        // group_can_start_with: Choice and All (any vs all, maxOccurs=0 skipped).
        let ch_group = choice(vec![
            particle("a", 0, MaxOccurs::Bounded(0)),
            particle("b", 1, MaxOccurs::Bounded(1)),
            particle("c", 1, MaxOccurs::Bounded(1)),
        ]);
        assert!(!checker.group_can_start_with(&ch_group, node(0), key(0)));
        assert!(checker.group_can_start_with(&ch_group, node(1), key(1)));
        assert!(!checker.group_can_start_with(&ch_group, node(3), key(3)));

        let all_group = Group {
            compositor: Compositor::All,
            particles: vec![
                particle("a", 0, MaxOccurs::Bounded(0)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        };
        assert!(!checker.group_can_start_with(&all_group, node(0), key(0)));
        assert!(checker.group_can_start_with(&all_group, node(1), key(1)));

        // follow_can_start_with: maxOccurs=0 skipped, non-optional non-nullable blocks both later in slice and next follow, optional passes through.
        let tail_c = [particle("c", 1, MaxOccurs::Bounded(1))];
        let next_c = Follow {
            slice: &tail_c,
            optional: false,
            next: None,
        };
        let slice_zero_b = [
            particle("a", 0, MaxOccurs::Bounded(0)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ];
        let f_blocking = Follow {
            slice: &slice_zero_b,
            optional: false,
            next: Some(&next_c),
        };
        assert!(!checker.follow_can_start_with(Some(&f_blocking), node(0), key(0)));
        assert!(checker.follow_can_start_with(Some(&f_blocking), node(1), key(1)));
        assert!(!checker.follow_can_start_with(Some(&f_blocking), node(2), key(2)));
        assert!(!checker.follow_can_start_with(Some(&f_blocking), node(3), key(3)));

        let slice_ab = [
            particle("a", 1, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ];
        let f_in_slice_block = Follow {
            slice: &slice_ab,
            optional: false,
            next: None,
        };
        assert!(!checker.follow_can_start_with(Some(&f_in_slice_block), node(1), key(1)));

        let slice_a = [particle("a", 1, MaxOccurs::Bounded(1))];
        let f_optional = Follow {
            slice: &slice_a,
            optional: true,
            next: Some(&next_c),
        };
        assert!(checker.follow_can_start_with(Some(&f_optional), node(2), key(2)));
    }

    #[test]
    fn open_content_suffix_and_interleave_assignment_are_exact() {
        let schema = Schema::new();

        // assign_open_content Suffix: pushes Wildcard for allowed trailing children and truncates out on rejected trailing child.
        let doc_suf_ok =
            Document::parse(StringEventReader::from_str("<r><a/><b/></r>")).expect("suf ok");
        let ch_suf_ok = kids(
            &doc_suf_ok,
            doc_suf_ok.document_element().unwrap().as_node().handle(),
        );
        let open_any_suffix = OpenContent {
            mode: OpenContentMode::Suffix,
            wildcard: Wildcard {
                namespace: WildcardNs::Any,
                process: ProcessContents::Skip,
                not_qnames: Vec::new(),
            },
        };
        let seq_a_only = seq(vec![particle("a", 1, MaxOccurs::Bounded(1))]);
        let mut out = Vec::new();
        let c_ok = Checker::new(&schema, &doc_suf_ok);
        assert!(c_ok.assign_open_content(&seq_a_only, &ch_suf_ok, &open_any_suffix, &mut out,));
        assert_eq!(out.len(), 2);
        assert!(matches!(out[0], ChildMatch::Element(_)));
        assert!(matches!(out[1], ChildMatch::Wildcard(_)));

        let doc_suf_bad = Document::parse(StringEventReader::from_str(
            r#"<r><a/><bad xmlns="urn:no"/></r>"#,
        ))
        .expect("suf bad");
        let ch_suf_bad = kids(
            &doc_suf_bad,
            doc_suf_bad.document_element().unwrap().as_node().handle(),
        );
        let open_ns_suffix = OpenContent {
            mode: OpenContentMode::Suffix,
            wildcard: Wildcard {
                namespace: WildcardNs::List(vec![Some("urn:ok".into())]),
                process: ProcessContents::Skip,
                not_qnames: Vec::new(),
            },
        };
        out.clear();
        let c_bad = Checker::new(&schema, &doc_suf_bad);
        assert!(!c_bad.assign_open_content(&seq_a_only, &ch_suf_bad, &open_ns_suffix, &mut out,));
        assert!(out.is_empty());

        // assign_sequence_interleave: exact work charge & optional:false blocking in next_follow.
        let doc_empty = Document::parse(StringEventReader::from_str("<r/>")).expect("empty");
        let ch_empty = kids(
            &doc_empty,
            doc_empty.document_element().unwrap().as_node().handle(),
        );
        let two_opt = seq(vec![
            particle("a", 0, MaxOccurs::Bounded(1)),
            particle("b", 0, MaxOccurs::Bounded(1)),
        ]);
        let wc_any = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        // 2 particles * (1 seq + 1 particle) = 4 work.
        let c = Checker::new(&schema, &doc_empty)
            .with_validation_work(Arc::new(crate::U64Cell::new(4)));
        assert_eq!(
            c.assign_sequence_interleave(&two_opt, &ch_empty, 0, &wc_any, None, &mut out),
            Some(0)
        );
        assert_eq!(c.validation_work.get(), 0);
        let c = Checker::new(&schema, &doc_empty)
            .with_validation_work(Arc::new(crate::U64Cell::new(3)));
        assert_eq!(
            c.assign_sequence_interleave(&two_opt, &ch_empty, 0, &wc_any, None, &mut out),
            None
        );

        let doc_cabc =
            Document::parse(StringEventReader::from_str("<r><c/><a/><b/><c/></r>")).expect("cabc");
        let ch_cabc = kids(
            &doc_cabc,
            doc_cabc.document_element().unwrap().as_node().handle(),
        );
        let seq_abc = seq(vec![
            particle("a", 0, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
            particle("c", 1, MaxOccurs::Bounded(1)),
        ]);
        out.clear();
        let c = Checker::new(&schema, &doc_cabc);
        assert_eq!(
            c.assign_sequence_interleave(&seq_abc, &ch_cabc, 0, &wc_any, None, &mut out),
            Some(4)
        );
        assert!(matches!(out[0], ChildMatch::Wildcard(_)));
        assert!(matches!(out[1], ChildMatch::Element(d) if d.name == "a"));
        assert!(matches!(out[2], ChildMatch::Element(d) if d.name == "b"));
        assert!(matches!(out[3], ChildMatch::Element(d) if d.name == "c"));
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "covers assign_choice_interleave, assign_all_interleave, and assign_particle_interleave lookahead, work, and rollback"
    )]
    fn interleave_choice_all_and_particle_assignment_cover_lookahead_work_and_rollback() {
        let schema = Schema::new();
        let wc_any = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        let wc_ok = Wildcard {
            namespace: WildcardNs::List(vec![Some("urn:ok".into())]),
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        let follow_c_slice = [particle("c", 1, MaxOccurs::Bounded(1))];
        let follow_c = Follow {
            slice: &follow_c_slice,
            optional: false,
            next: None,
        };
        let parse_kids = |xml: &str| {
            let d = Document::parse(StringEventReader::from_str(xml)).expect("xml");
            let r = d.document_element().expect("root").as_node().handle();
            (d, r)
        };

        // ---- assign_choice_interleave ----
        // 1) Prefix wildcard pushed, then exact work + branch matching + skip non-starting branch.
        let (d, r) = parse_kids("<r><x/><a/><b/></r>");
        let ch = kids(&d, r);
        let choice_ba = choice(vec![
            particle("b", 1, MaxOccurs::Bounded(1)),
            particle("a", 1, MaxOccurs::Bounded(1)),
        ]);
        // At <x/>: b(1), a(1), open_w(1) = 3; at <a/>: b(1), a(1 + 1 inner particle) = 3; total = 6.
        let mut out = Vec::new();
        let c = Checker::new(&schema, &d).with_validation_work(Arc::new(crate::U64Cell::new(6)));
        assert_eq!(
            c.assign_choice_interleave(&choice_ba, &ch, 0, &wc_any, None, &mut out),
            Some(2)
        );
        assert_eq!(c.validation_work.get(), 0);
        assert_eq!(out.len(), 2);
        assert!(matches!(out[0], ChildMatch::Wildcard(_)));
        assert!(matches!(out[1], ChildMatch::Element(decl) if decl.name == "a"));

        // Work exhausts at open_w charge (after 2 branch checks on <x/>) and at loop after pushing <x/>.
        out.clear();
        let c = Checker::new(&schema, &d).with_validation_work(Arc::new(crate::U64Cell::new(2)));
        assert_eq!(
            c.assign_choice_interleave(&choice_ba, &ch, 0, &wc_any, None, &mut out),
            None
        );
        assert!(out.is_empty());
        let c = Checker::new(&schema, &d).with_validation_work(Arc::new(crate::U64Cell::new(3)));
        assert_eq!(
            c.assign_choice_interleave(&choice_ba, &ch, 0, &wc_any, None, &mut out),
            None
        );
        assert!(out.is_empty());

        // Work exhausts on second wildcard before pushing it, truncating first wildcard.
        let (d2, r2) = parse_kids("<r><x/><y/><a/></r>");
        let ch2 = kids(&d2, r2);
        let c = Checker::new(&schema, &d2).with_validation_work(Arc::new(crate::U64Cell::new(5)));
        assert_eq!(
            c.assign_choice_interleave(&choice_ba, &ch2, 0, &wc_any, None, &mut out),
            None
        );
        assert!(out.is_empty());

        // resource_failed() inside branch truncates earlier wildcard and returns None even when choice is nullable.
        let choice_nested = choice(vec![
            group_particle(
                seq(vec![
                    particle("a", 1, MaxOccurs::Bounded(1)),
                    particle("b", 1, MaxOccurs::Bounded(1)),
                ]),
                1,
                MaxOccurs::Bounded(1),
            ),
            particle("a", 0, MaxOccurs::Bounded(1)),
        ]);
        // At <x/>: 2 branch charges + 1 open_w = 3 (out=[W]); at <a/>: 1 branch charge + 1 outer particle + 1 seq + 1 inner a = 4; seq's 2nd particle fails!
        let c = Checker::new(&schema, &d).with_validation_work(Arc::new(crate::U64Cell::new(7)));
        assert_eq!(
            c.assign_choice_interleave(&choice_nested, &ch, 0, &wc_any, None, &mut out),
            None
        );
        assert!(c.resource_failed() && out.is_empty());

        // choice_nullable && follow_can_start_with:
        let choice_null = choice(vec![
            particle("a", 0, MaxOccurs::Bounded(1)),
            particle("b", 1, MaxOccurs::Bounded(1)),
        ]);
        let (dc, rc) = parse_kids("<r><c/></r>");
        let chc = kids(&dc, rc);
        let c = Checker::new(&schema, &dc);
        assert_eq!(
            c.assign_choice_interleave(&choice_null, &chc, 0, &wc_any, Some(&follow_c), &mut out),
            Some(0)
        );
        assert!(out.is_empty());
        // choice_nullable true, follow false -> consumes <x/> via open_w and matches <a>.
        let c = Checker::new(&schema, &d);
        assert_eq!(
            c.assign_choice_interleave(&choice_null, &ch, 0, &wc_any, Some(&follow_c), &mut out),
            Some(2)
        );
        out.clear();
        // choice_nullable false, follow true -> skips <c/> via open_w and matches <a>.
        let (dca, rca) = parse_kids("<r><c/><a/></r>");
        let chca = kids(&dca, rca);
        let c = Checker::new(&schema, &dca);
        assert_eq!(
            c.assign_choice_interleave(&choice_ba, &chca, 0, &wc_any, Some(&follow_c), &mut out),
            Some(2)
        );
        out.clear();

        // Rejected wildcard child truncates earlier wildcard & returns None; EOF when !choice_nullable truncates & returns None.
        let (dok, rok) = parse_kids(r#"<r><ok xmlns="urn:ok"/><bad xmlns="urn:no"/></r>"#);
        let chok = kids(&dok, rok);
        let c = Checker::new(&schema, &dok);
        assert_eq!(
            c.assign_choice_interleave(&choice_ba, &chok, 0, &wc_ok, None, &mut out),
            None
        );
        assert!(out.is_empty());
        let (dx, rx) = parse_kids("<r><x/></r>");
        let chx = kids(&dx, rx);
        let c = Checker::new(&schema, &dx);
        assert_eq!(
            c.assign_choice_interleave(&choice_ba, &chx, 0, &wc_any, None, &mut out),
            None
        );
        assert!(out.is_empty());

        // ---- assign_all_interleave ----
        // 1) Non-zero pos parameter (kills parameter.default_shadow).
        let (dp, rp) = parse_kids("<r><prefix/><a/></r>");
        let chp = kids(&dp, rp);
        let all_a_opt_b = Group {
            compositor: Compositor::All,
            particles: vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 0, MaxOccurs::Bounded(1)),
            ],
        };
        // At pos=1 (<a/>): idx 0 matches a (1 charge, breaks without charging b!), then 2 min-checks = 3 work total.
        let c = Checker::new(&schema, &dp).with_validation_work(Arc::new(crate::U64Cell::new(3)));
        assert_eq!(
            c.assign_all_interleave(&all_a_opt_b, &chp, 1, &wc_ok, None, &mut out),
            Some(2)
        );
        assert_eq!(c.validation_work.get(), 0);
        out.clear();

        // Work failure in child loop truncates earlier matched element; work failure in min-check loop truncates earlier matched element.
        let (dab, rab) = parse_kids("<r><a/><b/></r>");
        let chab = kids(&dab, rab);
        let all_ab_req = Group {
            compositor: Compositor::All,
            particles: vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 1, MaxOccurs::Bounded(1)),
            ],
        };
        let c = Checker::new(&schema, &dab).with_validation_work(Arc::new(crate::U64Cell::new(1)));
        assert_eq!(
            c.assign_all_interleave(&all_ab_req, &chab, 0, &wc_any, None, &mut out),
            None
        );
        assert!(out.is_empty());
        // On <r><a/></r> with all_a_opt_b: 1 child charge + 1st min-check charge = 2 -> exhausts on 2nd min-check!
        let (da, ra) = parse_kids("<r><a/></r>");
        let cha = kids(&da, ra);
        let c = Checker::new(&schema, &da).with_validation_work(Arc::new(crate::U64Cell::new(2)));
        assert_eq!(
            c.assign_all_interleave(&all_a_opt_b, &cha, 0, &wc_any, None, &mut out),
            None
        );
        assert!(out.is_empty());

        // used[idx] += 1 (not += 2): All([a(0..2)]) on <a/><a/> with rejecting open_w.
        let (daa, raa) = parse_kids("<r><a/><a/></r>");
        let chaa = kids(&daa, raa);
        let all_a2 = Group {
            compositor: Compositor::All,
            particles: vec![particle("a", 1, MaxOccurs::Bounded(2))],
        };
        let c = Checker::new(&schema, &daa);
        assert_eq!(
            c.assign_all_interleave(&all_a2, &chaa, 0, &wc_ok, None, &mut out),
            Some(2)
        );
        out.clear();

        // resource_failed() inside nested all particle truncates out and returns None.
        let all_nested_fail = Group {
            compositor: Compositor::All,
            particles: vec![
                particle("a", 0, MaxOccurs::Bounded(1)),
                group_particle(
                    seq(vec![particle("b", 1, MaxOccurs::Bounded(1))]),
                    0,
                    MaxOccurs::Bounded(1),
                ),
            ],
        };
        // Child 0 <a>: idx=0 matches (1 work, out=[a]); Child 1 <b>: idx=0 skip (1), idx=1 enters seq (1), inner particle exhausts!
        let c = Checker::new(&schema, &dab).with_validation_work(Arc::new(crate::U64Cell::new(3)));
        assert_eq!(
            c.assign_all_interleave(&all_nested_fail, &chab, 0, &wc_any, None, &mut out),
            None
        );
        assert!(c.resource_failed() && out.is_empty());

        // all_mins_met (all vs any, >= vs <=) && follow_can_start_with:
        let (dacb, racb) = parse_kids("<r><a/><c/><b/></r>");
        let chacb = kids(&dacb, racb);
        let c = Checker::new(&schema, &dacb);
        assert_eq!(
            c.assign_all_interleave(&all_ab_req, &chacb, 0, &wc_any, Some(&follow_c), &mut out),
            Some(3)
        );
        out.clear();
        let (daac, raac) = parse_kids("<r><a/><a/><c/></r>");
        let chaac = kids(&daac, raac);
        let c = Checker::new(&schema, &daac);
        assert_eq!(
            c.assign_all_interleave(&all_a2, &chaac, 0, &wc_any, Some(&follow_c), &mut out),
            Some(2)
        );
        out.clear();
        let (dax, rax) = parse_kids("<r><a/><x/></r>");
        let chax = kids(&dax, rax);
        let all_a1 = Group {
            compositor: Compositor::All,
            particles: vec![particle("a", 1, MaxOccurs::Bounded(1))],
        };
        let c = Checker::new(&schema, &dax);
        assert_eq!(
            c.assign_all_interleave(&all_a1, &chax, 0, &wc_any, Some(&follow_c), &mut out),
            Some(2)
        );
        out.clear();

        // Disallowed open_w child breaks cleanly without exhausting small work budget.
        let (dbad, rbad) = parse_kids(r#"<r><bad xmlns="urn:no"/></r>"#);
        let chbad = kids(&dbad, rbad);
        let all_a0 = Group {
            compositor: Compositor::All,
            particles: vec![particle("a", 0, MaxOccurs::Bounded(1))],
        };
        let c =
            Checker::new(&schema, &dbad).with_validation_work(Arc::new(crate::U64Cell::new(10)));
        assert_eq!(
            c.assign_all_interleave(&all_a0, &chbad, 0, &wc_ok, None, &mut out),
            Some(0)
        );
        assert!(!c.resource_failed() && c.validation_work.get() == 8);

        // Missing required member truncates earlier matched element.
        let c = Checker::new(&schema, &da);
        assert_eq!(
            c.assign_all_interleave(&all_ab_req, &cha, 0, &wc_any, None, &mut out),
            None
        );
        assert!(out.is_empty());

        // ---- assign_particle_interleave ----
        // 1) Exact work charge & truncate on work exhaustion.
        let p_a2 = particle("a", 0, MaxOccurs::Bounded(2));
        let c = Checker::new(&schema, &daa).with_validation_work(Arc::new(crate::U64Cell::new(2)));
        assert_eq!(
            c.assign_particle_interleave(&p_a2, &chaa, 0, &wc_any, None, &mut out),
            Some(2)
        );
        assert_eq!(c.validation_work.get(), 0);
        out.clear();
        let c = Checker::new(&schema, &daa).with_validation_work(Arc::new(crate::U64Cell::new(1)));
        assert_eq!(
            c.assign_particle_interleave(&p_a2, &chaa, 0, &wc_any, None, &mut out),
            None
        );
        assert!(out.is_empty());

        // 2) Group lookahead (L3227 p, L3229 count >= min && !group_can_start && follow_can_start, L3233 break).
        let gp_opt = group_particle(
            seq(vec![particle("a", 1, MaxOccurs::Bounded(1))]),
            0,
            MaxOccurs::Bounded(2),
        );
        // <c/><a/> with follow=[c]: breaks at p=0 (returns Some(0), not Some(2)).
        let c = Checker::new(&schema, &dca);
        assert_eq!(
            c.assign_particle_interleave(&gp_opt, &chca, 0, &wc_any, Some(&follow_c), &mut out),
            Some(0)
        );
        // <x/><a/> with follow=[c]: !follow_can_start_with(x) => must not break, matches Some(2).
        let (dxa, rxa) = parse_kids("<r><x/><a/></r>");
        let chxa = kids(&dxa, rxa);
        let c = Checker::new(&schema, &dxa);
        assert_eq!(
            c.assign_particle_interleave(&gp_opt, &chxa, 0, &wc_any, Some(&follow_c), &mut out),
            Some(2)
        );
        out.clear();
        // <a/> with follow=[a]: group_can_start_with(a) is true => must not break, matches Some(1).
        let follow_a_slice = [particle("a", 1, MaxOccurs::Bounded(1))];
        let follow_a = Follow {
            slice: &follow_a_slice,
            optional: false,
            next: None,
        };
        let c = Checker::new(&schema, &da);
        assert_eq!(
            c.assign_particle_interleave(&gp_opt, &cha, 0, &wc_any, Some(&follow_a), &mut out),
            Some(1)
        );
        out.clear();

        // 3) inner_follow (L3241: max_occurs.allows(count + 2)) with g = seq([a(1..1), b(0..1)]).
        let gp_ab_1_2 = group_particle(
            seq(vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 0, MaxOccurs::Bounded(1)),
            ]),
            1,
            MaxOccurs::Bounded(2),
        );
        // count=0, allows(2)=true: <a/><a/><b/> => b(0..1) yields to copy 2 on 2nd <a> -> [E(a), E(a), E(b)].
        let (daab, raab) = parse_kids("<r><a/><a/><b/></r>");
        let chaab = kids(&daab, raab);
        let c = Checker::new(&schema, &daab);
        assert_eq!(
            c.assign_particle_interleave(&gp_ab_1_2, &chaab, 0, &wc_any, None, &mut out),
            Some(3)
        );
        assert!(matches!(out[0], ChildMatch::Element(d) if d.name == "a"));
        assert!(matches!(out[1], ChildMatch::Element(d) if d.name == "a"));
        assert!(matches!(out[2], ChildMatch::Element(d) if d.name == "b"));
        out.clear();
        // count=1, allows(3)=false: <a/><b/><a/><a/><b/> => copy 2's b(0..1) skips <a> as wildcard and matches <b> -> Some(5).
        let (dabaab, rabaab) = parse_kids("<r><a/><b/><a/><a/><b/></r>");
        let chabaab = kids(&dabaab, rabaab);
        let c = Checker::new(&schema, &dabaab);
        assert_eq!(
            c.assign_particle_interleave(&gp_ab_1_2, &chabaab, 0, &wc_any, None, &mut out),
            Some(5)
        );
        assert!(matches!(out[3], ChildMatch::Wildcard(_)));
        assert!(matches!(out[4], ChildMatch::Element(d) if d.name == "b"));
        out.clear();

        // 4) repeat_follow.optional (L3238: count + 1 >= min_occurs).
        // Case A: min=1, max=2, count=0 => optional=true => <a/><c/><b/> with follow=[c] breaks at <c/> -> Some(1).
        let c = Checker::new(&schema, &dacb);
        assert_eq!(
            c.assign_particle_interleave(&gp_ab_1_2, &chacb, 0, &wc_any, Some(&follow_c), &mut out),
            Some(1)
        );
        out.clear();
        // Case B: min=2, max=3, count=0 => optional=false => <a/><c/><b/><a/> with follow=[c] skips <c/> as wildcard, matches <b>, then copy 2 matches <a>.
        let gp_ab_2_3 = group_particle(
            seq(vec![
                particle("a", 1, MaxOccurs::Bounded(1)),
                particle("b", 0, MaxOccurs::Bounded(1)),
            ]),
            2,
            MaxOccurs::Bounded(3),
        );
        let (dacba, racba) = parse_kids("<r><a/><c/><b/><a/></r>");
        let chacba = kids(&dacba, racba);
        let c = Checker::new(&schema, &dacba);
        assert_eq!(
            c.assign_particle_interleave(
                &gp_ab_2_3,
                &chacba,
                0,
                &wc_any,
                Some(&follow_c),
                &mut out
            ),
            Some(4)
        );
        assert!(matches!(out[0], ChildMatch::Element(d) if d.name == "a"));
        assert!(matches!(out[1], ChildMatch::Wildcard(_)));
        assert!(matches!(out[2], ChildMatch::Element(d) if d.name == "b"));
        assert!(matches!(out[3], ChildMatch::Element(d) if d.name == "a"));
        out.clear();

        // 5) Empty group match stops after 1 iteration (L3247 end > p, L3253 break) without looping to max=2.
        let (de, re) = parse_kids("<r/>");
        let che = kids(&de, re);
        let gp_nullable = group_particle(
            seq(vec![particle("a", 0, MaxOccurs::Bounded(1))]),
            1,
            MaxOccurs::Bounded(2),
        );
        let c = Checker::new(&schema, &de).with_validation_work(Arc::new(crate::U64Cell::new(3)));
        assert_eq!(
            c.assign_particle_interleave(&gp_nullable, &che, 0, &wc_any, None, &mut out),
            Some(0)
        );
        assert!(!c.resource_failed() && c.validation_work.get() == 0);

        // 6) count += 1 (not += 2), min_occurs failure truncates out & returns None (L3249, L3269-3270).
        let gp_req2 = group_particle(
            seq(vec![particle("a", 1, MaxOccurs::Bounded(1))]),
            2,
            MaxOccurs::Bounded(2),
        );
        let c = Checker::new(&schema, &da);
        assert_eq!(
            c.assign_particle_interleave(&gp_req2, &cha, 0, &wc_any, None, &mut out),
            None
        );
        assert!(out.is_empty());

        // 7) resource_failed() inside group copy 2 truncates copy 1 & returns None (L3256-3258).
        // Copy 1: 1 outer + 1 seq + 1 inner a = 3 (out=[a]); Copy 2: 1 outer + 1 seq = 2 -> inner a exhausts!
        let c = Checker::new(&schema, &daa).with_validation_work(Arc::new(crate::U64Cell::new(5)));
        assert_eq!(
            c.assign_particle_interleave(&gp_opt, &chaa, 0, &wc_any, None, &mut out),
            None
        );
        assert!(c.resource_failed() && out.is_empty());
    }
}
