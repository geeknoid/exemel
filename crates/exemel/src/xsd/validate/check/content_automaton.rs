//! Compiled automata for deterministic element-only content models.
//!
//! A model without wildcards, `xs:all`, or large occurrence bounds compiles to a table over the
//! expanded names its particles accept. A state is the set of particle positions that may match
//! the next child, so one lookup both advances the match and names the declaration that the child
//! is assessed against.

use super::super::model::{Compositor, ElementDecl, Group, MaxOccurs, Particle, Term};
use super::super::schema::expanded_key;
use super::{Checker, Path};
use crate::dom::{Navigator, NodeRef, NodeSource};
use alloc::boxed::Box;
use alloc::collections::btree_map::Entry;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::{cell::Cell, mem, ptr};

/// Occurrence bounds above this are not unrolled; such models keep the generic matcher.
const MAX_OCCURS: u32 = 20;
/// Particle positions after occurrence bounds are unrolled. Each position keeps a follow set and
/// each state is a set of positions, so a larger value compiles bigger models at the cost of build
/// memory. Models with more positions keep the generic matcher.
const MAX_POSITIONS: usize = 1024;
/// States of one automaton. The subset construction can need exponentially many states, so this
/// bounds its build time; a larger value compiles more models at the cost of more build work.
/// `docs/SECURITY.md` quotes this value. It must stay below `u16::MAX` (see [`STATE_SHIFT`]).
const MAX_STATES: usize = 1024;
/// Transition-table entries (states times symbols), which caps one table at 256 KiB.
/// `docs/SECURITY.md` quotes this value.
const MAX_EDGES: usize = 1 << 16;
/// Follow-set entries that one model may copy while it is compiled.
const BUILD_BUDGET: usize = 1 << 20;
/// An edge that rejects the child.
const REJECT: u32 = u32::MAX;
/// An edge keeps the declaration index in its low 16 bits, which the build caps at [`DECL_MASK`],
/// and the next state in the high 16 bits. [`MAX_STATES`] is below `u16::MAX`, so no edge equals
/// [`REJECT`].
const STATE_SHIFT: u32 = 16;
const DECL_MASK: u32 = (1 << STATE_SHIFT) - 1;

#[derive(Clone, Copy)]
struct DeclarationLimit(u32);

impl Default for DeclarationLimit {
    fn default() -> Self {
        Self(DECL_MASK)
    }
}

impl DeclarationLimit {
    fn admit(self, count: usize) -> Option<u32> {
        u32::try_from(count).ok().filter(|&index| index <= self.0)
    }
}

pub(in crate::xsd::validate) struct ContentAutomaton {
    /// The expanded-name keys that some particle accepts, sorted. A key's index is its symbol.
    symbols: Box<[String]>,
    /// `edges[state * symbols.len() + symbol]` packs the next state above [`STATE_SHIFT`] and the
    /// index of the child's declaration below it, or is [`REJECT`].
    edges: Box<[u32]>,
    accepting: Box<[bool]>,
    decls: Box<[ElementDecl]>,
    /// The `##definedSibling` names of the content model.
    siblings: Arc<BTreeSet<String>>,
}

impl ContentAutomaton {
    #[cfg(test)]
    pub(super) fn test_symbols(mut symbols: Vec<String>) -> Self {
        symbols.sort_unstable();
        Self {
            symbols: symbols.into_boxed_slice(),
            edges: Box::default(),
            accepting: Box::default(),
            decls: Box::default(),
            siblings: Arc::default(),
        }
    }

    /// The symbol of the expanded name `(namespace, local)`, if a particle accepts it.
    pub(super) fn symbol(&self, namespace: Option<&str>, local: &str) -> Option<u32> {
        let key = expanded_key(namespace, local);
        self.symbols
            .binary_search(&key)
            .ok()
            .and_then(|index| u32::try_from(index).ok())
    }
}

struct Fragment {
    nullable: bool,
    first: BTreeSet<u32>,
    last: BTreeSet<u32>,
}

impl Fragment {
    fn empty(nullable: bool) -> Self {
        Self {
            nullable,
            first: BTreeSet::new(),
            last: BTreeSet::new(),
        }
    }
}

/// Glushkov positions with every occurrence range unrolled exactly.
struct Positions<'g> {
    leaves: Vec<&'g ElementDecl>,
    /// The leaf index of each `Term` address, so copies of one particle share a leaf.
    terms: BTreeMap<usize, u32>,
    leaf: Vec<u32>,
    follow: Vec<BTreeSet<u32>>,
    budget: usize,
    total_work: Option<&'g Cell<usize>>,
    table_entries: Option<&'g Cell<usize>>,
}

impl<'g> Positions<'g> {
    fn charge_declaration(&self, decl: &ElementDecl) -> Option<()> {
        self.charge_total(
            decl.name
                .len()
                .saturating_add(decl.constraints.len())
                .saturating_add(decl.alternatives.len())
                .saturating_add(decl.substitution_group.len())
                .saturating_add(1),
        )?;
        for value in decl.default.iter().chain(&decl.fixed) {
            self.charge_total(value.len())?;
        }
        for (_, name) in &decl.substitution_group {
            self.charge_total(name.len().saturating_add(1))?;
        }
        for constraint in &decl.constraints {
            self.charge_total(
                constraint
                    .selector
                    .len()
                    .saturating_add(constraint.name.len())
                    .saturating_add(constraint.key.len())
                    .saturating_add(constraint.fields.len()),
            )?;
            for field in &constraint.fields {
                self.charge_total(field.len().saturating_add(1))?;
            }
            for ns in constraint.field_default_ns.iter().flatten() {
                self.charge_total(ns.len().saturating_add(1))?;
            }
        }
        for alternative in &decl.alternatives {
            self.charge_total(
                alternative
                    .test
                    .as_deref()
                    .map_or(0, str::len)
                    .saturating_add(1),
            )?;
        }
        Some(())
    }

    fn charge(&mut self, cost: usize) -> Option<()> {
        self.budget = self.budget.checked_sub(cost)?;
        // #[gamma::skip(expr.increment, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        self.charge_total(cost)
    }

    fn charge_total(&self, cost: usize) -> Option<()> {
        if let Some(work) = self.total_work {
            work.set(work.get().checked_sub(cost)?);
        }
        Some(())
    }

    fn group(&mut self, group: &'g Group) -> Option<Fragment> {
        self.charge(group.particles.len().saturating_add(1))?;
        match group.compositor {
            Compositor::Sequence => {
                let mut fragment = Fragment::empty(true);
                for particle in &group.particles {
                    let next = self.particle(particle)?;
                    self.charge(next.first.len().saturating_add(next.last.len()))?;
                    self.concatenate(&mut fragment, next)?;
                }
                Some(fragment)
            }
            Compositor::Choice => {
                // An empty choice matches nothing, not even the empty sequence.
                let mut fragment = Fragment::empty(false);
                for particle in &group.particles {
                    let next = self.particle(particle)?;
                    self.charge(next.first.len().saturating_add(next.last.len()))?;
                    fragment.first.extend(next.first);
                    fragment.last.extend(next.last);
                    fragment.nullable |= next.nullable;
                }
                Some(fragment)
            }
            Compositor::All => None,
        }
    }

    fn particle(&mut self, particle: &'g Particle) -> Option<Fragment> {
        self.charge(1)?;
        let min = particle.min_occurs;
        if min > MAX_OCCURS {
            return None;
        }
        let (copies, unbounded) = match particle.max_occurs {
            MaxOccurs::Unbounded => (min.max(1), true),
            MaxOccurs::Bounded(max) if max > MAX_OCCURS => return None,
            MaxOccurs::Bounded(max) => (max, false),
        };
        let mut fragment = Fragment::empty(true);
        let mut tail = None;
        for copy in 1..=copies {
            let mut next = self.term(&particle.term)?;
            if copy > min {
                next.nullable = true;
            }
            if
            // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Earlier tail clones are overwritten; the final unbounded copy stores exactly the same first and last sets")]
            unbounded && copy == copies {
                self.charge(next.first.len().saturating_add(next.last.len()))?;
                tail = Some((next.first.clone(), next.last.clone()));
            }
            self.concatenate(&mut fragment, next)?;
        }
        if let Some((first, last)) = tail {
            self.link(&last, &first)?;
        }
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "At min zero every copy is already nullable, including the empty initial fragment; otherwise OR false changes nothing")]
        fragment.nullable |= min == 0;
        Some(fragment)
    }

    fn term(&mut self, term: &'g Term) -> Option<Fragment> {
        self.charge(1)?;
        match term {
            Term::Element(decl) => {
                if self.leaf.len() >= MAX_POSITIONS {
                    return None;
                }
                let position =
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The preceding MAX_POSITIONS guard limits this length to 1023, so its u32 conversion always succeeds")]
                    u32::try_from(self.leaf.len()).ok()?;
                let next =
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Every unique leaf is appended together with a position, so leaves.len <= leaf.len <= 1023 after the preceding guard; this conversion always succeeds")]
                    u32::try_from(self.leaves.len()).ok()?;
                let leaf = *self
                    .terms
                    .entry(
                        // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "All keys are nonzero live Term addresses used only for identity; uniform subtraction preserves identity, ordering, allocations and lookups and is never dereferenced")]
                        // #[gamma::skip(expr.increment, tag = "equivalent", reason = "All keys are live multi-byte Term addresses with space above the start; uniform addition preserves identity, ordering, allocations and lookups and is never dereferenced")]
                        ptr::from_ref(term) as usize,
                    )
                    .or_insert_with(|| {
                        self.leaves.push(decl);
                        next
                    });
                self.leaf.push(leaf);
                self.follow.push(BTreeSet::new());
                Some(Fragment {
                    nullable: false,
                    first: BTreeSet::from([position]),
                    last: BTreeSet::from([position]),
                })
            }
            Term::Any(_) => None,
            Term::Group(group) => self.group(group),
        }
    }

    fn concatenate(&mut self, fragment: &mut Fragment, next: Fragment) -> Option<()> {
        self.charge(next.first.len().saturating_add(next.last.len()))?;
        self.link(&fragment.last, &next.first)?;
        if fragment.nullable {
            fragment.first.extend(&next.first);
        }
        if next.nullable {
            fragment.last.extend(next.last);
        } else {
            fragment.last = next.last;
        }
        fragment.nullable &= next.nullable;
        Some(())
    }

    fn link(&mut self, from: &BTreeSet<u32>, to: &BTreeSet<u32>) -> Option<()> {
        self.charge(from.len().saturating_mul(to.len()))?;
        for &position in from {
            self.follow[position as usize].extend(to);
        }
        Some(())
    }

    /// The subset construction over the positions: the transition table, `width` symbols to a
    /// row, and whether each state accepts.
    fn determinize(
        &mut self,
        model: &Fragment,
        leaf_edges: &[Vec<(u32, u32)>],
        width: usize,
    ) -> Option<(Vec<u32>, Vec<bool>)> {
        self.charge(model.first.len().saturating_mul(2).saturating_add(1))?;
        let mut frontiers: Vec<Vec<u32>> = vec![model.first.iter().copied().collect()];
        let mut accepting = vec![model.nullable];
        let mut states: BTreeMap<(Vec<u32>, bool), u32> = BTreeMap::new();
        states.insert((frontiers[0].clone(), model.nullable), 0);
        let mut edges: Vec<u32> = Vec::new();
        let mut state = 0;
        while state < frontiers.len() {
            let frontier = mem::take(&mut frontiers[state]);
            let mut targets: BTreeMap<u32, Target> = BTreeMap::new();
            for position in frontier {
                let leaf = self.leaf[position as usize];
                let follow = &self.follow[position as usize];
                for &(symbol, decl) in &leaf_edges[leaf as usize] {
                    let cost = follow.len().saturating_add(1);
                    self.budget = self.budget.checked_sub(cost)?;
                    self.charge_total(cost)?;
                    let target = targets.entry(symbol).or_insert_with(|| Target {
                        leaf,
                        decl,
                        follow: BTreeSet::new(),
                        accepting: false,
                    });
                    if target.leaf != leaf {
                        return None;
                    }
                    target.follow.extend(follow);
                    target.accepting |= model.last.contains(&position);
                }
            }
            let row = edges.len();
            if row + width > MAX_EDGES {
                return None;
            }
            self.charge(width)?;
            if let Some(entries) = self.table_entries {
                entries.set(entries.get().checked_sub(width)?);
            }
            edges.resize(row + width, REJECT);
            for (symbol, target) in targets {
                self.charge(target.follow.len().saturating_mul(2).saturating_add(1))?;
                let next =
                    match states.entry((target.follow.into_iter().collect(), target.accepting)) {
                        Entry::Occupied(entry) => *entry.get(),
                        Entry::Vacant(entry) => {
                            if frontiers.len() >= MAX_STATES {
                                return None;
                            }
                            let next =
                                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The immediately preceding MAX_STATES guard bounds this conversion below 1024, so it cannot fail")]
                                u32::try_from(frontiers.len()).ok()?;
                            frontiers.push(entry.key().0.clone());
                            accepting.push(entry.key().1);
                            *entry.insert(next)
                        }
                    };
                edges[row + symbol as usize] = (next << STATE_SHIFT) | target.decl;
            }
            state += 1;
        }
        Some((edges, accepting))
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::items_after_test_module,
        reason = "builder regression module precedes checker implementation"
    )]
    #![expect(clippy::unwrap_used, reason = "known-valid automaton fixtures")]
    use super::*;

    #[test]
    fn aggregate_build_and_table_allowances_are_shared_by_prepared_models() {
        use crate::xsd::SchemaOptions;

        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="A"><xs:choice><xs:element name="a"/><xs:element name="b"/></xs:choice></xs:complexType>
          <xs:complexType name="B"><xs:choice><xs:element name="c"/><xs:element name="d"/></xs:choice></xs:complexType>
        </xs:schema>"#;
        let compile_options = |options| {
            super::super::super::parse::compile_with_options(source, &|_| None, options)
                .expect("schema")
        };
        let full = compile_options(SchemaOptions::new());
        assert_eq!(full.preparation.automata.len(), 2);
        let entries = full
            .preparation
            .automata
            .values()
            .next()
            .unwrap()
            .edges
            .len();
        let limited =
            compile_options(SchemaOptions::new().with_max_automaton_table_entries(entries));
        assert_eq!(limited.preparation.automata.len(), 1);
        assert_eq!(
            limited
                .preparation
                .automata
                .values()
                .map(|plan| plan.edges.len())
                .sum::<usize>(),
            entries
        );

        let document =
            Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>"))
                .expect("document");
        let checker = Checker::new(&full, &document);
        checker.automaton_build_work.set(10_000);
        let group = match &full.complex_types["A"].content {
            super::super::super::model::Content::Elements(group) => Some(group),
            _ => None,
        }
        .expect("choice content");
        checker.content_automaton(group).expect("one model");
        let cost = 10_000 - checker.automaton_build_work.get();
        let limited = compile_options(SchemaOptions::new().with_max_automaton_build_work(cost));
        assert_eq!(limited.preparation.automata.len(), 1);
    }
    #[test]
    #[expect(
        clippy::panic,
        reason = "asserts the compiled test fixture's content kind"
    )]
    fn zero_dec11_automaton_declaration_budget_is_inclusive_and_keeps_sibling_names() {
        let schema = crate::xsd::validate::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="T"><xs:sequence><xs:element name="a" type="xs:string"/><xs:element name="b" type="xs:string"/></xs:sequence></xs:complexType><xs:element name="r" type="T"/></xs:schema>"#,
            &|_| None,
        ).expect("schema");
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<r><a/><b/></r>"),
        )
        .expect("document");
        let checker = Checker::new(&schema, &document);
        let super::super::Content::Elements(group) = &schema.complex_types["T"].content else {
            panic!("element content");
        };
        assert!(
            checker
                .content_automaton_with_declaration_limit(group, DeclarationLimit(0))
                .is_none()
        );
        let automaton = checker
            .content_automaton_with_declaration_limit(group, DeclarationLimit(1))
            .expect("declaration index one is inclusive");
        assert_eq!(automaton.decls.len(), 2);
        assert_eq!(
            automaton.siblings.as_ref(),
            &BTreeSet::from([expanded_key(None, "a"), expanded_key(None, "b"),])
        );
        assert!(
            automaton
                .edges
                .iter()
                .filter(|&&edge| edge != REJECT)
                .all(|&edge| (edge & DECL_MASK) <= 1)
        );
        let limit = DeclarationLimit::default();
        assert_eq!(limit.admit(65_535), Some(65_535));
        assert_eq!(limit.admit(65_536), None);
        assert_eq!(limit.admit(0), Some(0));
        #[cfg(target_pointer_width = "64")]
        assert_eq!(limit.admit(u32::MAX as usize + 1), None);
    }
    use crate::dom::ReadOnlyDocument as Document;
    use crate::stream::adapters::StringEventReader;
    use crate::xsd::validate::parse::compile;

    std::thread_local! {
        static CANDIDATE_CHARGES: Cell<usize> = const { Cell::new(0) };
        pub(super) static INITIAL_BUDGET: Cell<usize> = const { Cell::new(BUILD_BUDGET) };
    }

    pub(super) fn record_candidate_charge(count: usize) {
        CANDIDATE_CHARGES.with(|total| total.set(total.get() + count));
    }

    #[test]
    fn campaign_sequence_link_exhaustion_propagates_and_exact_edge_budget_is_accepted() {
        let schema = compile(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e" type="xs:string"/></xs:schema>"#, &|_| None).unwrap();
        let particle = Particle {
            term: Term::Element(schema.element_by(None, "e").unwrap().clone()),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let group = Group {
            compositor: Compositor::Sequence,
            particles: vec![particle.clone(), particle],
        };
        let mut builder = positions();
        builder.budget = 0;
        assert!(builder.group(&group).is_none());
        let mut builder = positions();
        builder.follow.push(BTreeSet::new());
        builder.budget = 1;
        assert_eq!(
            builder.link(&BTreeSet::from([0]), &BTreeSet::from([0])),
            Some(())
        );
        assert_eq!(builder.budget, 0);
        assert_eq!(builder.follow, vec![BTreeSet::from([0])]);
    }

    #[test]
    fn latest_unaccepted_substitution_names_do_not_consume_automaton_build_budget() {
        let mut schema = compile(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="head" type="xs:string"/><xs:element name="member" type="xs:string" substitutionGroup="head"/></xs:schema>"#, &|_| None).unwrap();
        schema.preparation.substitutions = None;
        let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        for (reference, blocked, charged) in [
            (false, false, 1),
            (false, true, 1),
            (true, true, 1),
            (true, false, 2),
        ] {
            let mut decl = schema.element_by(None, "head").unwrap().clone();
            decl.reference = reference;
            decl.block.substitution = blocked;
            let group = Group {
                compositor: Compositor::Sequence,
                particles: vec![Particle {
                    term: Term::Element(decl),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                }],
            };
            CANDIDATE_CHARGES.with(|count| count.set(0));
            let automaton = Checker::new(&schema, &doc)
                .content_automaton(&group)
                .expect("small automaton");
            assert_eq!(automaton.symbols.len(), charged);
            assert_eq!(CANDIDATE_CHARGES.with(Cell::get), charged);
        }
    }

    fn positions<'a>() -> Positions<'a> {
        Positions {
            leaves: Vec::new(),
            terms: BTreeMap::new(),
            leaf: Vec::new(),
            follow: Vec::new(),
            budget: BUILD_BUDGET,
            total_work: None,
            table_entries: None,
        }
    }

    #[test]
    fn campaign_position_expansion_stops_at_the_exact_position_cap() {
        let schema = compile(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e" type="xs:string"/></xs:schema>"#, &|_| None).unwrap();
        let term = Term::Element(schema.element_by(None, "e").unwrap().clone());
        let mut builder = positions();
        for _ in 0..MAX_POSITIONS {
            assert!(builder.term(&term).is_some());
        }
        assert!(builder.term(&term).is_none());
        assert_eq!(builder.leaf.len(), MAX_POSITIONS);
        assert_eq!(builder.follow.len(), MAX_POSITIONS);
        assert_eq!(builder.leaves.len(), 1);
    }

    #[test]
    fn campaign_substitution_candidates_must_fit_the_remaining_automaton_budget() {
        let schema = compile(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="head" type="xs:string"/><xs:element name="member" type="xs:string" substitutionGroup="head"/></xs:schema>"#, &|_| None).unwrap();
        let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let mut decl = schema.element_by(None, "head").unwrap().clone();
        decl.reference = true;
        let group = Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                term: Term::Element(decl),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        };
        INITIAL_BUDGET.with(|budget| {
            let previous = budget.replace(1);
            let result = Checker::new(&schema, &doc).content_automaton(&group);
            budget.set(previous);
            assert!(
                result.is_none(),
                "both substitution names must be charged before building edges"
            );
        });
    }

    #[test]
    fn latest_unrolling_records_exact_optional_and_unbounded_positions() {
        let schema = compile(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e" type="xs:int"/></xs:schema>"#, &|_| None).unwrap();
        for (min, max, nullable, first, last, follow) in [
            (0, MaxOccurs::Bounded(0), true, vec![], vec![], vec![]),
            (
                0,
                MaxOccurs::Bounded(1),
                true,
                vec![0],
                vec![0],
                vec![vec![]],
            ),
            (
                1,
                MaxOccurs::Bounded(2),
                false,
                vec![0],
                vec![0, 1],
                vec![vec![1], vec![]],
            ),
            (
                0,
                MaxOccurs::Unbounded,
                true,
                vec![0],
                vec![0],
                vec![vec![0]],
            ),
            (
                2,
                MaxOccurs::Unbounded,
                false,
                vec![0],
                vec![1],
                vec![vec![1], vec![1]],
            ),
        ] {
            let particle = Particle {
                term: Term::Element(schema.element_by(None, "e").unwrap().clone()),
                min_occurs: min,
                max_occurs: max,
            };
            let mut builder = positions();
            let model = builder.particle(&particle).unwrap();
            assert_eq!(model.nullable, nullable);
            assert_eq!(model.first.into_iter().collect::<Vec<_>>(), first);
            assert_eq!(model.last.into_iter().collect::<Vec<_>>(), last);
            assert_eq!(
                builder
                    .follow
                    .into_iter()
                    .map(|set| set.into_iter().collect::<Vec<_>>())
                    .collect::<Vec<_>>(),
                follow
            );
        }
        for (min, max, admitted) in [
            (20, MaxOccurs::Unbounded, true),
            (21, MaxOccurs::Unbounded, false),
            (0, MaxOccurs::Bounded(20), true),
            (0, MaxOccurs::Bounded(21), false),
        ] {
            let particle = Particle {
                term: Term::Element(schema.element_by(None, "e").unwrap().clone()),
                min_occurs: min,
                max_occurs: max,
            };
            assert_eq!(positions().particle(&particle).is_some(), admitted);
        }
        for (min, max) in [(2, MaxOccurs::Bounded(2)), (1, MaxOccurs::Unbounded)] {
            let particle = Particle {
                term: Term::Element(schema.element_by(None, "e").unwrap().clone()),
                min_occurs: min,
                max_occurs: max,
            };
            let mut builder = positions();
            builder.budget = 0;
            assert!(builder.particle(&particle).is_none());
        }
    }

    #[test]
    fn latest_subset_states_edges_collision_and_charges_have_exact_boundaries() {
        let mut cycle = positions();
        cycle.leaf = vec![0];
        cycle.follow = vec![BTreeSet::from([0])];
        let model = Fragment {
            nullable: true,
            first: BTreeSet::from([0]),
            last: BTreeSet::from([0]),
        };
        assert_eq!(
            cycle.determinize(&model, &[vec![(0, 7)]], 1),
            Some((vec![7], vec![true]))
        );
        let mut collision = positions();
        collision.leaf = vec![0, 1];
        collision.follow = vec![BTreeSet::new(), BTreeSet::new()];
        let model = Fragment {
            nullable: false,
            first: BTreeSet::from([0, 1]),
            last: BTreeSet::from([0, 1]),
        };
        assert!(
            collision
                .determinize(&model, &[vec![(0, 0)], vec![(0, 1)]], 1)
                .is_none()
        );
        for (count, width, admitted) in [(1023, 64, true), (1023, 65, false), (1024, 1, false)] {
            let mut chain = positions();
            chain.leaf = (0..count).collect();
            chain.follow = (0..count)
                .map(|i| {
                    if i + 1 < count {
                        BTreeSet::from([i + 1])
                    } else {
                        BTreeSet::new()
                    }
                })
                .collect();
            let model = Fragment {
                nullable: false,
                first: BTreeSet::from([0]),
                last: BTreeSet::from([count - 1]),
            };
            let edges = vec![vec![(0, 7)]; count as usize];
            let result = chain.determinize(&model, &edges, width);
            assert_eq!(result.is_some(), admitted, "{count}/{width}");
            if let Some((edges, accepting)) = result {
                assert_eq!(accepting.len(), 1024);
                assert_eq!(edges.len(), 65536);
                assert_eq!(accepting.iter().filter(|&&value| value).count(), 1);
                assert!(accepting[1023]);
                assert_eq!(edges[1022 * width], (1023 << STATE_SHIFT) | 7);
            }
        }
        let mut charged = positions();
        charged.leaf = vec![1; 1024];
        charged.leaf[0] = 0;
        charged.follow = vec![BTreeSet::new(); 1024];
        charged.follow[0] = (1..1024).collect();
        let model = Fragment {
            nullable: false,
            first: BTreeSet::from([0]),
            last: BTreeSet::from([0]),
        };
        for (copies, admitted) in [(1020, true), (1024, false)] {
            charged.budget = BUILD_BUDGET;
            let edges = vec![vec![(0, 7); copies], vec![]];
            assert_eq!(charged.determinize(&model, &edges, 1).is_some(), admitted);
        }
    }

    #[test]
    fn latest_automaton_rejections_and_assessment_restore_the_declaration_stack() {
        let mut schema = compile(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e" type="xs:int"/></xs:schema>"#, &|_| None).unwrap();
        let group = Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                term: Term::Element(schema.element_by(None, "e").unwrap().clone()),
                min_occurs: 2,
                max_occurs: MaxOccurs::Bounded(2),
            }],
        };
        let document = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let automaton = Checker::new(&schema, &document)
            .content_automaton(&group)
            .unwrap();
        schema
            .preparation
            .automata
            .insert(ptr::from_ref(&group) as usize, automaton);
        for (xml, accepted, errors) in [
            ("<r><other/></r>", false, 0),
            ("<r><e>1</e><other/></r>", false, 0),
            ("<r/>", false, 0),
            ("<r><e>1</e></r>", false, 0),
            ("<r><e>bad</e><e>1</e></r>", true, 1),
        ] {
            let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
            let node = NodeRef::new(&doc, doc.document_element_handle().unwrap().as_node());
            let mut checker = Checker::new(&schema, &doc);
            checker.automaton_decls.push(77);
            assert_eq!(
                checker.check_content_automaton(node, &group, Path::Root("r")),
                Some(accepted)
            );
            assert_eq!(checker.automaton_decls.as_slice(), &[77]);
            assert_eq!(checker.entries.len(), errors);
        }
    }

    #[test]
    fn automaton_build_stops_when_substitution_name_budget_is_exhausted() {
        use crate::xsd::validate::model::{Content, TypeDef, TypeRef};

        let schema = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:element name="head" type="xs:string"/>
                 <xs:element name="member" substitutionGroup="head" type="xs:string"/>
                 <xs:element name="root">
                   <xs:complexType>
                     <xs:sequence><xs:element ref="head"/></xs:sequence>
                   </xs:complexType>
                 </xs:element>
               </xs:schema>"#,
            &|_| None,
        )
        .unwrap();
        let root = schema.element_by(None, "root").unwrap();
        let TypeRef::Inline(def) = &root.type_ref else {
            unreachable!("inline root complex type");
        };
        let TypeDef::Complex(ct) = def.as_ref() else {
            unreachable!("complex type");
        };
        let Content::Elements(group) = &ct.content else {
            unreachable!("element content");
        };
        let document = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let mut saw_none = false;
        let mut saw_some = false;
        for limit in 0..=2000 {
            let checker = Checker::new(&schema, &document);
            checker.automaton_build_work.set(limit);
            if checker.content_automaton(group).is_some() {
                saw_some = true;
                break;
            }
            saw_none = true;
        }
        assert!(saw_none && saw_some);
    }

    #[test]
    fn declaration_and_position_charges_account_for_exact_costs_and_propagate_exhaustion() {
        use crate::xsd::validate::model::{ConstraintKind, IdentityConstraint, TypeAlternative};
        use compact_str::CompactString;

        let schema = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:element name="ab" type="xs:string"/>
                 <xs:element name="cd" type="xs:string"/>
               </xs:schema>"#,
            &|_| None,
        )
        .unwrap();
        let mut decl = schema.element_by(None, "ab").unwrap().clone();
        decl.default = Some(CompactString::from("dd").into());
        decl.fixed = Some(CompactString::from("fff").into());
        decl.substitution_group
            .push((None, CompactString::from("sg")));
        decl.constraints.push(IdentityConstraint {
            kind: ConstraintKind::Unique,
            name: CompactString::from("cn"),
            key: CompactString::from("k"),
            selector: Box::from("sel"),
            fields: vec![Box::from("f1")],
            selector_namespaces: Arc::default(),
            field_namespaces: vec![Arc::default()],
            selector_default_ns: None,
            field_default_ns: vec![Some(CompactString::from("urn:n"))],
        });
        let base_type = decl.type_ref.clone();
        decl.alternatives.push(TypeAlternative {
            test: None,
            type_ref: base_type.clone(),
            namespaces: Arc::default(),
            default_ns: None,
        });
        decl.alternatives.push(TypeAlternative {
            test: Some(Box::from("t")),
            type_ref: base_type,
            namespaces: Arc::default(),
            default_ns: None,
        });

        // Header: name(2)+constraints(1)+alts(2)+sg(1)+1 = 7
        // default(2) + fixed(3) = 5 -> cum 12
        // sg: "sg"(2)+1 = 3 -> cum 15
        // constraint: sel(3)+cn(2)+k(1)+fields(1) = 7 -> cum 22
        // field: "f1"(2)+1 = 3 -> cum 25
        // field_default_ns: "urn:n"(5)+1 = 6 -> cum 31
        // alt[0] (test=None): 0+1 = 1 -> cum 32
        // alt[1] (test="t"): 1+1 = 2 -> cum 34
        let expected_decl_cost = 34;
        for limit in 0..expected_decl_cost {
            let work = Cell::new(limit);
            let mut pos = positions();
            pos.total_work = Some(&work);
            assert!(pos.charge_declaration(&decl).is_none(), "limit={limit}");
        }
        let work = Cell::new(expected_decl_cost);
        let mut pos = positions();
        pos.total_work = Some(&work);
        assert_eq!(pos.charge_declaration(&decl), Some(()));
        assert_eq!(work.get(), 0);
    }

    #[test]
    fn position_and_determinize_charges_account_for_exact_costs_and_propagate_exhaustion() {
        let schema = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:element name="ab" type="xs:string"/>
                 <xs:element name="cd" type="xs:string"/>
               </xs:schema>"#,
            &|_| None,
        )
        .unwrap();

        // Positions::group (Choice), particle (Unbounded), term, concatenate, link exact budgets.
        let p_ab = Particle {
            term: Term::Element(schema.element_by(None, "ab").unwrap().clone()),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let p_cd = Particle {
            term: Term::Element(schema.element_by(None, "cd").unwrap().clone()),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        // Choice group: group(2+1=3) + 2 * (particle(1) + term(1) + concat(2) + link(0) + choice_charge(2)) = 3 + 12 = 15
        let choice = Group {
            compositor: Compositor::Choice,
            particles: vec![p_ab, p_cd],
        };
        for limit in 0..15 {
            let mut pos = positions();
            pos.budget = limit;
            assert!(pos.group(&choice).is_none(), "choice limit={limit}");
        }
        let mut pos = positions();
        pos.budget = 15;
        assert!(pos.group(&choice).is_some());
        assert_eq!(pos.budget, 0);

        // Unbounded particle: particle(1) + term(1) + tail_charge(2) + concat(2) + link(0) + tail_link(1) = 7
        let unbounded = Particle {
            term: Term::Element(schema.element_by(None, "ab").unwrap().clone()),
            min_occurs: 1,
            max_occurs: MaxOccurs::Unbounded,
        };
        for limit in 0..7 {
            let mut pos = positions();
            pos.budget = limit;
            assert!(
                pos.particle(&unbounded).is_none(),
                "unbounded limit={limit}"
            );
        }
        let mut pos = positions();
        pos.budget = 7;
        assert!(pos.particle(&unbounded).is_some());
        assert_eq!(pos.budget, 0);

        // Sequence concatenate link failure: link(1 * 1 = 1) fails when budget covers concat(2) but not link(1).
        let mut pos = positions();
        pos.follow = vec![BTreeSet::new(), BTreeSet::new()];
        let mut left = Fragment {
            nullable: false,
            first: BTreeSet::from([0]),
            last: BTreeSet::from([0]),
        };
        let right = Fragment {
            nullable: false,
            first: BTreeSet::from([1]),
            last: BTreeSet::from([1]),
        };
        pos.budget = 2;
        assert!(pos.concatenate(&mut left, right).is_none());
        let mut pos = positions();
        pos.follow = vec![BTreeSet::new()];
        pos.budget = 0;
        assert!(
            pos.link(&BTreeSet::from([0]), &BTreeSet::from([0]))
                .is_none()
        );

        // Determinize exact budget: 2 positions (0 -> 1), width = 1.
        // init: first(1)*2+1 = 3
        // state 0: pos 0 -> follow(1)+1 = 2; row width = 1; target follow(1)*2+1 = 3
        // state 1: pos 1 -> follow(0)+1 = 1; row width = 1; target follow(0)*2+1 = 1
        // state 2 (empty): row width = 1
        // Total = 3 + (2 + 1 + 3) + (1 + 1 + 1) + 1 = 13.
        let model = Fragment {
            nullable: false,
            first: BTreeSet::from([0]),
            last: BTreeSet::from([1]),
        };
        let edges = vec![vec![(0, 0)], vec![(0, 0)]];
        for limit in 0..13 {
            let mut pos = positions();
            pos.leaf = vec![0, 1];
            pos.follow = vec![BTreeSet::from([1]), BTreeSet::new()];
            pos.budget = limit;
            assert!(
                pos.determinize(&model, &edges, 1).is_none(),
                "determinize limit={limit}"
            );
        }
        let mut pos = positions();
        pos.leaf = vec![0, 1];
        pos.follow = vec![BTreeSet::from([1]), BTreeSet::new()];
        pos.budget = 13;
        assert!(pos.determinize(&model, &edges, 1).is_some());
        assert_eq!(pos.budget, 0);
    }

    #[test]
    fn content_automaton_build_charges_exact_work_and_candidate_budget() {
        let schema = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:complexType name="T">
                   <xs:sequence>
                     <xs:element name="ab" type="xs:string"/>
                   </xs:sequence>
                 </xs:complexType>
               </xs:schema>"#,
            &|_| None,
        )
        .unwrap();
        let super::super::Content::Elements(group) = &schema.complex_types["T"].content else {
            unreachable!("element content");
        };
        let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();

        // Exact work calculation for single unnamespaced element "ab" (expanded_key = "\0ab", len 3):
        // group(1+1=2) + particle(1) + term(1) + particle_concat(2) + seq_charge(2) + seq_concat(2) = 10
        // decl name(2) + ns(0) + 1 = 3 -> 13
        // candidate key(3)*3+1 = 10 -> 23
        // leaf_edges key(3)+1 = 4 -> 27
        // charge_declaration: name(2)+0+0+0+1 = 3 -> 30
        // determinize: init(1*2+1=3) + state0(follow0+1=1, width=1, target0*2+1=1) + state1(width=1) = 7 -> 37
        // final charge_total(leaf(1) + symbols(1) = 2) -> 39.
        let expected_work = 39;
        let checker = Checker::new(&schema, &doc);
        checker.automaton_build_work.set(expected_work);
        assert!(checker.content_automaton(group).is_some());
        assert_eq!(checker.automaton_build_work.get(), 0);

        let checker = Checker::new(&schema, &doc);
        checker.automaton_build_work.set(expected_work - 1);
        assert!(checker.content_automaton(group).is_none());

        // Exact per-model positions.budget: group(10) + candidates(1) + determinize(7) = 18.
        // At 10 (right after group), L891 candidates.len() fails (kills try.propagate_to_unwrap).
        // At 17 (one short of 18), determinize fails unless L891 was deleted (kills stmt.delete_assign).
        for (budget, expected) in [(10, false), (17, false), (18, true)] {
            INITIAL_BUDGET.with(|cell| cell.set(budget));
            let checker = Checker::new(&schema, &doc);
            let built = checker.content_automaton(group).is_some();
            INITIAL_BUDGET.with(|cell| cell.set(BUILD_BUDGET));
            assert_eq!(built, expected, "budget={budget}");
        }
    }
}
/// The children that one symbol selects from a state.
struct Target {
    leaf: u32,
    decl: u32,
    follow: BTreeSet<u32>,
    accepting: bool,
}

impl<'s, N: Navigator + ?Sized> Checker<'s, N> {
    /// Compile `group`, or `None` when it has a wildcard, an `xs:all`, an occurrence bound above
    /// [`MAX_OCCURS`], exceeds a size limit, or lets one name select two particles.
    pub(super) fn content_automaton(&self, group: &Group) -> Option<ContentAutomaton> {
        self.content_automaton_with_declaration_limit(group, DeclarationLimit::default())
    }

    fn content_automaton_with_declaration_limit(
        &self,
        group: &Group,
        declaration_limit: DeclarationLimit,
    ) -> Option<ContentAutomaton> {
        #[cfg(not(test))]
        let budget = BUILD_BUDGET;
        #[cfg(test)]
        let budget = tests::INITIAL_BUDGET.with(Cell::get);
        let mut positions = Positions {
            leaves: Vec::new(),
            terms: BTreeMap::new(),
            leaf: Vec::new(),
            follow: Vec::new(),
            budget,
            total_work: Some(&self.automaton_build_work),
            table_entries: Some(&self.automaton_table_entries),
        };
        let model = positions.group(group)?;

        let mut symbols: BTreeMap<String, u32> = BTreeMap::new();
        let mut accepted = Vec::with_capacity(positions.leaves.len());
        for &decl in &positions.leaves {
            positions.charge_total(
                decl.name
                    .len()
                    .saturating_add(decl.namespace.as_deref().map_or(0, str::len))
                    .saturating_add(1),
            )?;
            let own = expanded_key(decl.namespace.as_deref(), &decl.name);
            let candidates = if decl.reference && !decl.block.substitution {
                // #[gamma::skip(cond.always_false, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                if !super::content_model::charge_substitution_names(self.schema, &own, |cost| {
                    positions.charge_total(cost).is_some()
                }) {
                    return None;
                }
                self.schema.substitutable_names(&own)
            } else {
                vec![own]
            };
            #[cfg(test)]
            tests::record_candidate_charge(candidates.len());
            positions.budget = positions.budget.checked_sub(candidates.len())?;
            let mut names = Vec::with_capacity(candidates.len());
            for key in candidates {
                positions.charge_total(key.len().saturating_mul(3).saturating_add(1))?;
                if self.element_particle_accepts(decl, &key) {
                    let resolved = self.resolve_matched_decl(decl, &key);
                    symbols.entry(key.clone()).or_insert(
                        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "This is a placeholder u32 value; the immediately following values_mut enumeration overwrites every symbol value before any value is read")]
                        0,
                    );
                    names.push((key, resolved));
                }
            }
            accepted.push(names);
        }
        for (index, symbol) in symbols.values_mut().enumerate() {
            *symbol =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Every candidate was charged from BUILD_BUDGET (2^20) before insertion, so at most that many unique symbols exist and each index fits u32")]
                u32::try_from(index).ok()?;
        }
        let mut decl_indexes: BTreeMap<usize, u32> = BTreeMap::new();
        let mut decls: Vec<ElementDecl> = Vec::new();
        let mut leaf_edges: Vec<Vec<(u32, u32)>> = Vec::with_capacity(accepted.len());
        for names in accepted {
            let mut edges = Vec::with_capacity(names.len());
            for (key, resolved) in names {
                positions.charge_total(key.len().saturating_add(1))?;
                let decl = match decl_indexes.entry(
                    // #[gamma::skip(expr.decrement, expr.increment, tag = "equivalent", reason = "All keys are nonzero live ElementDecl addresses used only for deduplication; uniform neighboring offsets preserve identity and ordering and are never dereferenced")]
                    ptr::from_ref(resolved) as usize,
                ) {
                    Entry::Occupied(entry) => *entry.get(),
                    Entry::Vacant(entry) => {
                        let index = declaration_limit.admit(decls.len())?;
                        positions.charge_declaration(resolved)?;
                        decls.push(resolved.clone());
                        *entry.insert(index)
                    }
                };
                edges.push((
                    *(
                        // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="Every accepted key was inserted into symbols in the preceding construction loop; assigning symbol indices removes no keys, so this lookup is always Some.")]
                        symbols.get(&key)?
                    ),
                    decl,
                ));
            }
            leaf_edges.push(edges);
        }

        let (edges, accepting) = positions.determinize(&model, &leaf_edges, symbols.len())?;

        positions.charge_total(positions.leaf.len().saturating_add(symbols.len()))?;
        let mut by_name = BTreeMap::new();
        let mut wildcards = Vec::new();
        self.flatten(group, &mut by_name, &mut wildcards);
        Some(ContentAutomaton {
            symbols: symbols.into_keys().collect(),
            edges: edges.into_boxed_slice(),
            accepting: accepting.into_boxed_slice(),
            decls: decls.into_boxed_slice(),
            siblings: Arc::new(by_name.into_keys().collect()),
        })
    }

    /// Validate the children of `node` with the compiled automaton of `group`. A first pass proves
    /// the complete match before any child is assessed. Returns `Some(true)` when the children
    /// matched and were assessed, `Some(false)` when the automaton proved that they do not match, and
    /// `None` when `group` has no automaton. Only `Some(true)` assesses any child, so the generic
    /// matcher still produces the diagnostics.
    pub(super) fn check_content_automaton(
        &mut self,
        node: NodeRef<'s, N>,
        group: &Group,
        path: Path<'_>,
    ) -> Option<bool> {
        let schema = self.schema;
        let automaton = schema
            .preparation
            .automata
            .get(&(ptr::from_ref(group) as usize))?;
        let names = node.document().interner();
        let width = automaton.symbols.len();
        let base = self.automaton_decls.len();
        let mut state = 0;
        for child in node.child_elements() {
            let edge = self
                .automaton_symbols
                .symbol(automaton, names, child.raw_expanded_name())
                .map_or(REJECT, |symbol| {
                    automaton.edges[state * width + symbol as usize]
                });
            if edge == REJECT {
                self.automaton_decls.truncate(base);
                return Some(false);
            }
            state = (edge >> STATE_SHIFT) as usize;
            self.automaton_decls.push(edge & DECL_MASK);
        }
        if !automaton.accepting[state] {
            self.automaton_decls.truncate(base);
            return Some(false);
        }

        let siblings = self.sib_names.replace(Arc::clone(&automaton.siblings));
        for (index, child) in node.child_elements().enumerate() {
            let decl = &automaton.decls[self.automaton_decls[base + index] as usize];
            self.check_element(
                child.as_node(),
                decl,
                Path::Child(&path, child.local_name()),
            );
        }
        self.sib_names = siblings;
        self.automaton_decls.truncate(base);
        Some(true)
    }
}
