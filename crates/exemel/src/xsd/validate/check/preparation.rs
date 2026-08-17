//! Immutable schema-derived plans. No instance state crosses the compilation boundary.

use super::super::attribute_index::AttributeIndex;
use super::super::attribute_summary::AttributeSummary;
use super::super::substitution_index::SubstitutionIndex;
use super::content_automaton::ContentAutomaton;
use super::content_model::{AllParticles, direct_element_sequence};
use super::substitution_verdicts::SubstitutionVerdicts;
use super::*;

// Underfilled B-tree nodes cost more than preparing tiny models per checker.
const MIN_PREPARED_PARTICLES: usize = 8;

type CompiledIdentityFields = Option<Arc<[Arc<XPath>]>>;

#[derive(Default)]
pub(in crate::xsd::validate) struct Preparation {
    pub(super) collect_node_types: Option<bool>,
    pub(super) flattened: BTreeMap<usize, Arc<FlattenedModel>>,
    pub(super) automata: BTreeMap<usize, ContentAutomaton>,
    pub(super) uniform_repeats: BTreeMap<usize, UniformRepeat>,
    pub(super) restrictions: BTreeMap<usize, Arc<BTreeMap<String, ElementDecl>>>,
    pub(super) empty_declarations: Arc<BTreeMap<String, ElementDecl>>,
    pub(super) all_particles: BTreeMap<usize, Arc<AllParticles>>,
    pub(super) occurrences: BTreeMap<usize, Arc<OccurrenceMaxima>>,
    pub(super) xpaths: BTreeMap<Box<str>, Option<Arc<XPath>>>,
    pub(super) identity_fields: BTreeMap<Vec<Box<str>>, CompiledIdentityFields>,
    pub(super) keyref_targets: Option<Set<CompactString>>,
    pub(in crate::xsd::validate) attributes: BTreeMap<usize, AttributeIndex>,
    pub(in crate::xsd::validate) attribute_summaries: BTreeMap<usize, AttributeSummary>,
    pub(in crate::xsd::validate) substitutions: Option<Arc<SubstitutionIndex>>,
    pub(super) substitution_verdicts: Option<SubstitutionVerdicts>,
    pub(super) builtins: BTreeMap<(BuiltIn, IdKind), Arc<SimpleType>>,
    pub(super) atomic_enumerations: BTreeMap<usize, EnumerationKeys>,
    pub(super) list_enumerations: BTreeMap<usize, ListEnumerationKeys>,
    pub(super) union_enumerations: BTreeMap<usize, Vec<EnumerationKeys>>,
}

impl Preparation {
    /// Whether the prepared enumeration keys of the atomic type `st`, whose built-in is `base`,
    /// hold the value-space key of `value`. `None` when `st` has no prepared keys.
    pub(in crate::xsd::validate) fn atomic_enumeration_contains(
        &self,
        st: &SimpleType,
        base: BuiltIn,
        value: &str,
    ) -> Option<bool> {
        let keys = self
            .atomic_enumerations
            .get(&(ptr::from_ref(st) as usize))?;
        Some(keys.contains(&canonical_context_free(base, value)))
    }
}

impl fmt::Debug for Preparation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Preparation")
            .field("collect_node_types", &self.collect_node_types)
            .field("flattened", &self.flattened.len())
            .field("automata", &self.automata.len())
            .field("uniform_repeats", &self.uniform_repeats.len())
            .field("restrictions", &self.restrictions.len())
            .field("all_particles", &self.all_particles.len())
            .field("occurrences", &self.occurrences.len())
            .field("xpaths", &self.xpaths.len())
            .field("identity_fields", &self.identity_fields.len())
            .field("attribute_indexes", &self.attributes.len())
            .field("substitution_index", &self.substitutions.is_some())
            .field(
                "substitution_verdicts",
                &self.substitution_verdicts.is_some(),
            )
            .finish_non_exhaustive()
    }
}

fn substantial(group: &Group) -> bool {
    if group.particles.len() >= MIN_PREPARED_PARTICLES {
        return true;
    }
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The preceding guard leaves fewer than eight direct particles; when none is a group the fallback scans at most seven leaves and necessarily returns the same false, with only one fixed-size stack-vector reservation and no validation charges")]
    !group
        .particles
        .iter()
        .any(|particle| matches!(particle.term, Term::Group(_)))
    {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    }
    let mut stack = vec![group];
    let mut count = 0;
    while let Some(group) = stack.pop() {
        for particle in &group.particles {
            if let Term::Group(nested) = &particle.term {
                stack.push(nested);
            } else {
                count += 1;
                if count >= MIN_PREPARED_PARTICLES {
                    return true;
                }
            }
        }
    }
    false
}

enum Component<'a> {
    Complex(&'a ComplexType),
    Simple(&'a SimpleType),
    Element(&'a ElementDecl),
    Group(&'a Group),
    Type(&'a TypeRef),
    SimpleRef(&'a SimpleRef),
}

impl Preparation {
    #[cfg(test)]
    pub(in crate::xsd::validate) fn build<N: Navigator + ?Sized>(
        schema: &Schema,
        source: &N,
    ) -> Result<Self, crate::xsd::CompilationError> {
        let limit = crate::xsd::SchemaOptions::default().max_component_expansions();
        Self::build_with_budget(
            schema,
            source,
            limit,
            limit,
            &crate::xsd::SchemaOptions::default(),
        )
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the iterative component walk keeps all schema-only preparation cases together without native recursion"
    )]
    pub(in crate::xsd::validate) fn build_with_budget<N: Navigator + ?Sized>(
        schema: &Schema,
        source: &N,
        remaining_expansions: usize,
        expansion_limit: usize,
        options: &crate::xsd::SchemaOptions,
    ) -> Result<Self, crate::xsd::CompilationError> {
        let checker = Checker::new(schema, source);
        checker
            .automaton_build_work
            .set(options.max_automaton_build_work());
        checker
            .automaton_table_entries
            .set(options.max_automaton_table_entries());
        let work_limit = u64::try_from(remaining_expansions)
            .unwrap_or(
                // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "u64::try_from(usize) never fails on targets with <= 64-bit pointers.")]
                u64::MAX,
            )
            .min(schema.validation_work_limit);
        checker.validation_work.set(work_limit);
        let mut enum_budget = remaining_expansions;
        let resource_limit = || crate::xsd::CompilationError::ResourceLimit {
            resource: crate::xsd::CompilationResource::ComponentExpansions,
            limit: expansion_limit,
            location: None,
        };
        let mut prepared = Self {
            empty_declarations: Arc::clone(&schema.preparation.empty_declarations),
            collect_node_types: Some(
                schema
                    .complex_types_ns
                    .values()
                    .any(|ct| ct_declares_assert(ct))
                    || schema.elements.values().any(el_declares_assert),
            ),
            flattened: BTreeMap::new(),
            automata: BTreeMap::new(),
            uniform_repeats: BTreeMap::new(),
            restrictions: BTreeMap::new(),
            all_particles: BTreeMap::new(),
            occurrences: BTreeMap::new(),
            xpaths: BTreeMap::new(),
            identity_fields: BTreeMap::new(),
            keyref_targets: Some(set_with_capacity(
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The set is used only for membership; reserving one empty slot changes neither inserted targets nor any membership result.")]
                0,
            )),
            attributes: BTreeMap::new(),
            attribute_summaries: BTreeMap::new(),
            substitutions: schema
                .preparation
                .substitutions
                .clone()
                .or_else(|| SubstitutionIndex::new(&schema.substitutions).map(Arc::new)),
            substitution_verdicts: None,
            builtins: BTreeMap::new(),
            atomic_enumerations: BTreeMap::new(),
            list_enumerations: BTreeMap::new(),
            union_enumerations: BTreeMap::new(),
        };
        let mut stack: Vec<_> = schema
            .complex_types_ns
            .values()
            .chain(schema.complex_types.values())
            .map(|ct| Component::Complex(ct))
            .chain(
                schema
                    .simple_types_ns
                    .values()
                    .chain(schema.simple_types.values())
                    .map(|st| Component::Simple(st)),
            )
            .chain(schema.elements.values().map(Component::Element))
            .chain(
                schema
                    .global_attribute_decls
                    .values()
                    .map(|a| Component::SimpleRef(&a.simple)),
            )
            .collect();
        let mut complex_seen = BTreeSet::new();
        let mut simple_seen = BTreeSet::new();
        let mut enumeration_eligibility = BTreeMap::new();
        while let Some(component) = stack.pop() {
            match component {
                Component::Complex(ct) => {
                    let key = ptr::from_ref(ct) as usize;
                    if
                    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Revisiting an immutable shared complex model repeats identical cache inserts; child simple models and compiled expressions remain separately deduplicated.")]
                    !complex_seen.insert(key) {
                        // #[gamma::skip(loop.delete_continue, tag = "equivalent", reason = "Revisiting an immutable shared complex model repeats identical cache inserts; child simple models and compiled expressions remain separately deduplicated.")]
                        continue;
                    }
                    if let Some(index) = AttributeIndex::new(ct) {
                        prepared.attributes.insert(key, index);
                    }
                    if let Some(summary) = AttributeSummary::new(ct) {
                        prepared.attribute_summaries.insert(key, summary);
                    }
                    if
                    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "This guard only chooses eager versus lazy restriction-base memoization; both call the same pure bounded declaration collector")]
                    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Non-restriction collection yields an empty map which this block immediately removes; restriction collection is unchanged")]
                    // #[gamma::skip(cond.negate, tag = "equivalent", reason = "Restriction maps are computed lazily by the identical collector; eagerly attempted non-restriction maps are empty and immediately removed")]
                    ct
                        .derivation
                        .as_ref()
                        .is_some_and(|d| d.method == DerivationMethod::Restriction)
                    {
                        let declarations = checker.collect_restriction_base_decls(ct);
                        if declarations.len() < MIN_PREPARED_PARTICLES {
                            checker.restriction_base_cache.borrow_mut().remove(&key);
                        }
                    }
                    for assertion in &ct.assertions {
                        prepared.xpath(&assertion.test);
                    }
                    stack.extend(
                        ct.attributes
                            .iter()
                            .map(|a| Component::SimpleRef(&a.simple)),
                    );
                    match &ct.content {
                        Content::Elements(group) => {
                            if let Some(plan) = UniformRepeat::compile(group) {
                                prepared
                                    .uniform_repeats
                                    .insert(ptr::from_ref(group) as usize, plan);
                            }
                            if (
                                // #[gamma::skip(logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag="equivalent", reason="The extra automata are never consumed: check_complex_content bypasses automata for open content and handles direct element sequences first. Compilation of this optional immutable cache charges no instance validation work.")]
                                ct.open_content.is_none() && !direct_element_sequence(group)
                            ) && let Some(automaton) = checker.content_automaton(group)
                            {
                                prepared
                                    .automata
                                    .insert(ptr::from_ref(group) as usize, automaton);
                            }
                            if
                            // #[gamma::skip(logical.and_remove_left, tag="equivalent", reason="substantial counts all leaves; below its threshold flattening has fewer than eight unique declarations/wildcards and the immediately following guard removes the temporary cache entry. No validation work is charged.")]
                            substantial(group)
                                && (ct.open_content.is_some() || !direct_element_sequence(group))
                            {
                                let model = checker.flattened_model(group);
                                if
                                // #[gamma::skip(cond.always_false, tag="equivalent", reason="Keeping a below-eight-entry flattened cache changes only bounded model retention; flattened_model otherwise rebuilds this same immutable declaration/wildcard map without validation charges.")]
                                model.0.len() + model.1.len() < MIN_PREPARED_PARTICLES {
                                    // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Keeping a below-eight-entry flattened cache changes only bounded model retention; flattened_model otherwise rebuilds this same immutable declaration/wildcard map without validation charges.")]
                                    checker
                                        .flatten_cache
                                        .borrow_mut()
                                        .remove(&(ptr::from_ref(group) as usize));
                                }
                                if
                                // #[gamma::skip(cond.always_true, tag="equivalent", reason="This only precomputes an extra occurrence-maxima cache for closed types. Only open-content matching consumes these maps, and this pure preparation does not charge validation work.")]
                                ct.open_content.is_some() {
                                    checker.open_content_max_occurrences(group);
                                }
                            }
                            stack.push(Component::Group(group));
                        }
                        Content::Simple(simple) => stack.push(Component::SimpleRef(simple)),
                        Content::Empty => {}
                    }
                }
                Component::Simple(st) => {
                    if
                    // #[gamma::skip(cond.always_false, loop.delete_continue, expr.increment, expr.decrement, tag="equivalent", reason="The inline simple-type graph is immutable and named references are not recursively expanded here. Repeated visits insert identical canonical keys; xpath and eligibility compilation have independent memos. Uniform address offsets remain injective deduplication tokens.")]
                    !simple_seen.insert(ptr::from_ref(st) as usize) {
                        // #[gamma::skip(loop.delete_continue, tag="equivalent", reason="Revisiting an immutable inline simple DAG inserts identical canonical keys; XPath compilation and eligibility have independent memos and named references are not recursively expanded here.")]
                        continue;
                    }
                    checker.check_enumeration_namespaces(st).map_err(|error| {
                        crate::xsd::CompilationError::Schema(vec![
                            crate::compile::CompilationDiagnostic::new(error),
                        ])
                    })?;
                    if let SimpleVariety::Atomic(base) = st.variety
                        && !matches!(base, BuiltIn::QName | BuiltIn::Notation)
                        && !st.facets.enumeration.is_empty()
                        && !prepared
                            .atomic_enumerations
                            .contains_key(&(ptr::from_ref(st) as usize))
                    {
                        let ws = effective_white_space(st);
                        prepared.atomic_enumerations.insert(
                            ptr::from_ref(st) as usize,
                            st.facets
                                .enumeration
                                .iter()
                                .map(|entry| {
                                    let normalized = apply_white_space(ws, entry);
                                    canonical_atomic(base, &normalized, None, source).into_owned()
                                })
                                .collect(),
                        );
                    }
                    if
                    // #[gamma::skip(cond.always_false, loop.delete_continue, tag="equivalent", reason="An assertion-free atomic type has no list/union key preparation, assertions, or child references in the remaining branches. Running those inactive branches instead of continuing has no effects.")]
                    st.facets.assertions.is_empty()
                        && matches!(st.variety, SimpleVariety::Atomic(_))
                    {
                        // #[gamma::skip(loop.delete_continue, tag="equivalent", reason="This assertion-free atomic type has no list/union key preparation, assertions, or child references in the remaining branches.")]
                        continue;
                    }
                    // Only list and union enumerations are prepared here. An atomic type with an
                    // assertion is never context free, and one without an assertion stopped above.
                    let enumerated = !st.facets.enumeration.is_empty();
                    match &st.variety {
                        SimpleVariety::List(item)
                            if enumerated
                                && checker.enumeration_is_context_free(
                                    st,
                                    0,
                                    &mut enumeration_eligibility,
                                ) =>
                        {
                            let keys = checker.list_enumeration_keys(
                                &st.facets,
                                &checker.resolve_simple(item),
                                None,
                            );
                            if checker.resource_failed() {
                                return Err(resource_limit());
                            }
                            prepared
                                .list_enumerations
                                .insert(ptr::from_ref(st) as usize, keys);
                        }
                        SimpleVariety::Union(members)
                            if enumerated
                                && checker.enumeration_is_context_free(
                                    st,
                                    0,
                                    &mut enumeration_eligibility,
                                ) =>
                        {
                            let cost = members.len().saturating_mul(st.facets.enumeration.len());
                            if
                            // #[gamma::skip(relational.gt_to_ge, tag = "equivalent", reason = "checker.validation_work starts <= enum_budget, spent 1 in check_enumeration_namespaces before this check, and spends cost in union_enumeration_keys; cost == enum_budget still exhausts validation_work and returns the identical Err(resource_limit()).")]
                            cost > enum_budget {
                                return Err(resource_limit());
                            }
                            // #[gamma::skip(assign.sub_to_add, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "checker.validation_work starts <= enum_budget and still decreases by 1 + cost per union, so cumulative overflow still exhausts validation_work and returns the identical Err(resource_limit()).")]
                            enum_budget -= cost;
                            let keys = checker.union_enumeration_keys(members, &st.facets, None);
                            if checker.resource_failed() {
                                return Err(resource_limit());
                            }
                            prepared
                                .union_enumerations
                                .insert(ptr::from_ref(st) as usize, keys);
                        }
                        _ => {}
                    }
                    for assertion in &st.facets.assertions {
                        prepared.xpath(&assertion.test);
                    }

                    match &st.variety {
                        SimpleVariety::List(item) => stack.push(Component::SimpleRef(item)),
                        SimpleVariety::Union(members) => {
                            stack.extend(members.iter().map(Component::SimpleRef));
                        }
                        SimpleVariety::Atomic(_) => {}
                    }
                }
                Component::Element(decl) => {
                    stack.push(Component::Type(&decl.type_ref));
                    for alternative in &decl.alternatives {
                        if let Some(test) = &alternative.test {
                            prepared.xpath(test);
                        }
                        stack.push(Component::Type(&alternative.type_ref));
                    }
                    for constraint in &decl.constraints {
                        if let ConstraintKind::KeyRef(refer) = &constraint.kind
                            && let Some(targets) = &mut prepared.keyref_targets
                        {
                            targets.insert(refer.clone());
                        }
                        prepared.xpath(&constraint.selector);
                        for field in &constraint.fields {
                            prepared.xpath(field);
                        }
                        prepared
                            .identity_fields
                            .entry(constraint.fields.clone())
                            .or_insert_with(|| {
                                constraint
                                    .fields
                                    .iter()
                                    .map(|field| {
                                        prepared
                                            .xpaths
                                            .get(field.as_ref())
                                            .expect("constraint field syntax was prepared")
                                            .clone()
                                    })
                                    .collect::<Option<Vec<_>>>()
                                    .map(Arc::from)
                            });
                    }
                }
                Component::Group(group) => {
                    if
                    // #[gamma::skip(logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag="equivalent", reason="This admission only precomputes an optional all-plan cache: non-All groups never consume it, and an uncached small All group builds the same pure flattened/indexed plan on demand without validation charges.")]
                    group.compositor == Compositor::All && substantial(group) {
                        checker.flattened_all_particles(group);
                    }

                    stack.extend(group.particles.iter().filter_map(|p| match &p.term {
                        Term::Element(decl) => Some(Component::Element(decl)),
                        Term::Group(group) => Some(Component::Group(group)),
                        Term::Any(_) => None,
                    }));
                }
                Component::Type(TypeRef::Inline(def)) => stack.push(match def.as_ref() {
                    TypeDef::Simple(st) => Component::Simple(st),
                    TypeDef::Complex(ct) => Component::Complex(ct),
                }),
                Component::SimpleRef(SimpleRef::Inline(st)) => stack.push(Component::Simple(st)),
                Component::Type(reference @ TypeRef::Named { ns, .. }) => {
                    if
                    // #[gamma::skip(cond.always_true, tag="equivalent", reason="A valid non-XSD named reference resolves to its already-owned schema model and adds no builtin; eagerly resolving it has no retained effects on Preparation.")]
                    ns.as_deref() == Some(XSD_NS) {
                        checker.resolve_type(reference);
                    }
                }
                Component::SimpleRef(reference @ SimpleRef::Named(name)) => {
                    if
                    // #[gamma::skip(cond.always_true, tag="equivalent", reason="A valid non-XSD named simple reference resolves to its already-owned schema model and adds no builtin; eagerly resolving it has no retained effects.")]
                    super::super::schema::reference_parts(name).0 == Some(XSD_NS) {
                        checker.resolve_simple(reference);
                    }
                }
            }
        }
        prepared.substitution_verdicts = SubstitutionVerdicts::new(&checker);
        prepared.flattened = checker.flatten_cache.into_inner().into_iter().collect();
        prepared.restrictions = checker
            .restriction_base_cache
            .into_inner()
            .into_iter()
            .collect();
        prepared.all_particles = checker
            .all_particles_cache
            .into_inner()
            .into_iter()
            .collect();
        prepared.occurrences = checker
            .open_content_max_cache
            .into_inner()
            .into_iter()
            .collect();
        prepared.builtins = checker.builtin_cache.into_inner().into_iter().collect();
        Ok(prepared)
    }

    fn xpath(&mut self, expression: &str) {
        if !self.xpaths.contains_key(expression) {
            self.xpaths.insert(
                Box::from(expression),
                XPath::compile(expression).ok().map(Arc::new),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::ReadOnlyDocument;
    use crate::stream::adapters::StringEventReader;
    use crate::xsd::validate::model::{Assertion, ReferenceId};
    use alloc::format;

    #[test]
    fn cor98_preparation_rejects_partially_built_list_and_union_enumerations() {
        let document = ReadOnlyDocument::new().expect("document");
        let integer = Arc::new(SimpleType::atomic(BuiltIn::Int));
        for variety in [
            SimpleVariety::List(Box::new(SimpleRef::Inline(Arc::clone(&integer)))),
            SimpleVariety::Union(vec![SimpleRef::Inline(Arc::clone(&integer))]),
        ] {
            let mut simple = SimpleType {
                variety,
                ..SimpleType::atomic(BuiltIn::String)
            };
            simple.facets.enumeration = vec!["01".into(), "02".into()];
            let simple = Arc::new(simple);
            let mut schema = Schema::new();
            schema
                .simple_types
                .insert("Values".into(), Arc::clone(&simple));
            schema.validation_work_limit = 1;
            assert!(matches!(
                Preparation::build(&schema, &document),
                Err(crate::xsd::CompilationError::ResourceLimit { .. })
            ));

            schema.validation_work_limit = 10_000;
            let prepared = Preparation::build(&schema, &document).expect("complete enumeration");
            let key = Arc::as_ptr(&simple) as usize;
            match &simple.variety {
                SimpleVariety::List(_) => {
                    assert!(prepared.list_enumerations[&key].contains("2\0"));
                }
                SimpleVariety::Union(_) => {
                    assert!(prepared.union_enumerations[&key][0].contains("2"));
                }
                SimpleVariety::Atomic(_) => unreachable!(),
            }
        }
    }

    #[test]
    fn dec10_late_preparation_reaches_anonymous_attribute_simple_types() {
        let document = ReadOnlyDocument::parse(StringEventReader::from_str("<r code='01'/>"))
            .expect("instance");
        let schema = super::super::super::parse::compile(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:complexType name='T'><xs:attribute name='code'><xs:simpleType><xs:restriction base='xs:int'><xs:enumeration value='01'/></xs:restriction></xs:simpleType></xs:attribute></xs:complexType><xs:element name='r' type='T'/></xs:schema>",
            &|_| None,
        ).expect("schema");
        let SimpleRef::Inline(simple) = &schema.complex_types["T"].attributes[0].simple else {
            unreachable!()
        };
        let prepared = Preparation::build(&schema, &document).expect("preparation");
        let keys = prepared
            .atomic_enumerations
            .get(&(Arc::as_ptr(simple) as usize))
            .expect("anonymous attribute enumeration is prepared");
        assert!(keys.contains("1"));
        assert!(!keys.contains("01"));
    }

    #[test]
    fn dec10_canonical_enumeration_keys_include_the_last_context_free_nesting_level() {
        let document = ReadOnlyDocument::new().expect("document");
        let mut item = Arc::new(SimpleType::atomic(BuiltIn::Int));
        for _ in 0..30 {
            item = Arc::new(SimpleType {
                variety: SimpleVariety::Union(vec![SimpleRef::Inline(item)]),
                ..SimpleType::atomic(BuiltIn::String)
            });
        }
        let mut list = SimpleType {
            variety: SimpleVariety::List(Box::new(SimpleRef::Inline(Arc::clone(&item)))),
            ..SimpleType::atomic(BuiltIn::String)
        };
        list.facets.enumeration = vec!["01 +2".into()];
        let mut union = SimpleType {
            variety: SimpleVariety::Union(vec![SimpleRef::Inline(item)]),
            ..SimpleType::atomic(BuiltIn::String)
        };
        union.facets.enumeration = vec!["01".into()];
        let list = Arc::new(list);
        let union = Arc::new(union);
        let mut schema = Schema::new();
        schema.simple_types.insert("List".into(), Arc::clone(&list));
        schema
            .simple_types
            .insert("Union".into(), Arc::clone(&union));
        let prepared = Preparation::build(&schema, &document).expect("preparation");
        assert!(
            prepared.list_enumerations[&(Arc::as_ptr(&list) as usize)]
                .contains(concat!("1\0", "2\0"))
        );
        let union_keys = &prepared.union_enumerations[&(Arc::as_ptr(&union) as usize)];
        assert_eq!(union_keys.len(), 1);
        assert!(union_keys[0].contains("1"));
        assert!(!union_keys[0].contains("01"));
    }

    #[test]
    fn dec10_preparation_retains_canonical_keys_and_expression_programs() {
        let document =
            ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).expect("document");
        let assertion = |test: &str| Assertion {
            test: test.into(),
            namespaces: Arc::default(),
            default_ns: None,
        };
        let mut asserted = SimpleType::atomic(BuiltIn::String);
        asserted
            .facets
            .assertions
            .push(assertion("$value = 'allowed'"));
        let asserted = Arc::new(asserted);
        let mut atomic = SimpleType::atomic(BuiltIn::Int);
        atomic.facets.enumeration = vec!["01".into(), "+2".into()];
        let atomic = Arc::new(atomic);
        let mut list = SimpleType::atomic(BuiltIn::Int);
        list.variety = SimpleVariety::List(Box::new(SimpleRef::Inline(Arc::new(
            SimpleType::atomic(BuiltIn::Int),
        ))));
        list.facets.enumeration = vec!["01  +2".into()];
        let list = Arc::new(list);
        let mut union = SimpleType::atomic(BuiltIn::Int);
        union.variety = SimpleVariety::Union(vec![
            SimpleRef::Inline(Arc::new(SimpleType::atomic(BuiltIn::Int))),
            SimpleRef::Inline(Arc::new(SimpleType::atomic(BuiltIn::Boolean))),
            SimpleRef::Inline(Arc::clone(&asserted)),
        ]);
        union.facets.enumeration = vec!["1".into()];
        let union = Arc::new(union);
        let mut plain_union = SimpleType::atomic(BuiltIn::Int);
        plain_union.variety = SimpleVariety::Union(vec![
            SimpleRef::Inline(Arc::new(SimpleType::atomic(BuiltIn::Int))),
            SimpleRef::Inline(Arc::new(SimpleType::atomic(BuiltIn::Boolean))),
        ]);
        plain_union.facets.enumeration = vec!["1".into()];
        let plain_union = Arc::new(plain_union);
        let mut schema = Schema::new();
        schema.simple_types.insert("A".into(), Arc::clone(&atomic));
        schema.simple_types.insert("L".into(), Arc::clone(&list));
        schema.simple_types.insert("U".into(), union);
        schema
            .simple_types
            .insert("Asserted".into(), Arc::clone(&asserted));
        schema
            .simple_types
            .insert("PlainUnion".into(), Arc::clone(&plain_union));
        let mut complex = super::super::ur_any_type();
        complex.attributes.push(AttributeDecl {
            name: "value".into(),
            namespace: None,
            simple: SimpleRef::Inline(asserted),
            simple_namespace: None,
            required: false,
            prohibited: false,
            fixed: None,
            default: None,
            inheritable: false,
        });
        complex.assertions.push(assertion("@value = 'allowed'"));
        schema.complex_types.insert("C".into(), Arc::new(complex));
        let prepared = Preparation::build(&schema, &document).expect("preparation");
        let atomic_keys = &prepared.atomic_enumerations[&(ptr::from_ref(atomic.as_ref()) as usize)];
        assert!(atomic_keys.contains("1"));
        assert!(atomic_keys.contains("2"));
        assert!(!atomic_keys.contains("01"));
        let list_keys = &prepared.list_enumerations[&(ptr::from_ref(list.as_ref()) as usize)];
        assert!(list_keys.contains(concat!("1\0", "2\0")));
        assert!(!list_keys.contains(concat!("01\0", "2\0")));
        let union_keys =
            &prepared.union_enumerations[&(ptr::from_ref(plain_union.as_ref()) as usize)];
        assert_eq!(union_keys.len(), 2);
        assert!(union_keys[0].contains("1"));
        assert!(union_keys[1].contains("true"));
        assert!(!union_keys[1].contains("1"));
        for expression in ["$value = 'allowed'", "@value = 'allowed'"] {
            assert!(prepared.xpaths[expression].is_some(), "{expression}");
        }
    }

    #[test]
    #[cfg(all(feature = "std", feature = "internal-bench"))]
    fn dec10_unenumerated_list_and_union_models_do_not_retain_unused_key_vectors() {
        let document = ReadOnlyDocument::new().expect("document");
        let item = Arc::new(SimpleType::atomic(BuiltIn::Boolean));
        let mut list = SimpleType::atomic(BuiltIn::Boolean);
        list.variety = SimpleVariety::List(Box::new(SimpleRef::Inline(Arc::clone(&item))));
        let mut union = SimpleType::atomic(BuiltIn::Boolean);
        union.variety = SimpleVariety::Union(vec![SimpleRef::Inline(item)]);
        let mut schema = Schema::new();
        schema.simple_types.insert("L".into(), Arc::new(list));
        schema.simple_types.insert("U".into(), Arc::new(union));
        schema.preparation = Preparation::build(&schema, &document).expect("preparation");
        assert_eq!(
            super::super::model_diagnostics::model_vector_slack(&schema),
            [0, 0, 0, 0, 12, 0, 3]
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        clippy::panic,
        reason = "The preparation fixture covers independent group models, shared builtin ownership, and every nested expression source."
    )]
    fn dec10_preparation_shares_wide_models_builtins_and_alternative_identity_programs() {
        use crate::xsd::validate::model::{IdentityConstraint, TypeAlternative};
        let document =
            ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).expect("document");
        let source = crate::xsd::validate::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e" type="xs:string"/></xs:schema>"#,
            &|_| None,
        ).expect("template");
        let mut template = source.element_by(None, "e").expect("element").clone();
        template.type_ref = TypeRef::Named {
            ns: Some(XSD_NS.into()),
            local: "string".into(),
            linked: ReferenceId::default(),
        };
        let group = |count, compositor| Group {
            compositor,
            particles: (0..count)
                .map(|i| {
                    let mut declaration = template.clone();
                    declaration.name = format!("e{i}").into();
                    Particle {
                        term: Term::Element(declaration),
                        min_occurs: 1,
                        max_occurs: MaxOccurs::Bounded(1),
                    }
                })
                .collect(),
        };
        let mut schema = Schema::new();
        for (name, compositor) in [("Choice", Compositor::Choice), ("All", Compositor::All)] {
            let mut complex = super::super::ur_any_type();
            complex.content = Content::Elements(group(8, compositor));
            schema.complex_types.insert(name.into(), Arc::new(complex));
        }
        let mut open = super::super::ur_any_type();
        open.content = Content::Elements(group(8, Compositor::Sequence));
        open.open_content = Some(crate::xsd::validate::model::OpenContent {
            mode: crate::xsd::validate::model::OpenContentMode::Suffix,
            wildcard: Wildcard {
                namespace: WildcardNs::Any,
                process: ProcessContents::Skip,
                not_qnames: Vec::new(),
            },
        });
        schema.complex_types.insert("Open".into(), Arc::new(open));
        let mut mixed = super::super::ur_any_type();
        let mut mixed_group = group(7, Compositor::Choice);
        mixed_group.particles.push(Particle {
            term: Term::Any(Wildcard {
                namespace: WildcardNs::Other,
                process: ProcessContents::Skip,
                not_qnames: Vec::new(),
            }),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        });
        mixed.content = Content::Elements(mixed_group);
        schema.complex_types.insert("Mixed".into(), Arc::new(mixed));
        let mut nested_member = SimpleType::atomic(BuiltIn::String);
        nested_member.facets.assertions.push(Assertion {
            test: "$value = 'nested'".into(),
            namespaces: Arc::default(),
            default_ns: None,
        });
        let nested_simple = SimpleType {
            variety: SimpleVariety::Union(vec![SimpleRef::Inline(Arc::new(nested_member))]),
            ..SimpleType::atomic(BuiltIn::String)
        };
        let mut child = template.clone();
        child.type_ref = TypeRef::Inline(Box::new(TypeDef::Simple(Arc::new(nested_simple))));
        let mut nested = super::super::ur_any_type();
        nested.content = Content::Elements(Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                term: Term::Group(Group {
                    compositor: Compositor::Sequence,
                    particles: vec![Particle {
                        term: Term::Element(child),
                        min_occurs: 1,
                        max_occurs: MaxOccurs::Bounded(1),
                    }],
                }),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        });
        schema
            .complex_types
            .insert("Nested".into(), Arc::new(nested));
        let mut root = template;
        root.name = "r".into();
        root.constraints.push(IdentityConstraint {
            kind: ConstraintKind::KeyRef("target".into()),
            name: "reference".into(),
            key: "reference".into(),
            selector: ".//e0".into(),
            fields: vec!["@id".into(), "child/@id".into()],
            selector_namespaces: Arc::default(),
            field_namespaces: vec![Arc::default(), Arc::default()],
            selector_default_ns: None,
            field_default_ns: vec![None, None],
        });
        let mut alternative = SimpleType::atomic(BuiltIn::Int);
        alternative.facets.assertions.push(Assertion {
            test: "$value > 0".into(),
            namespaces: Arc::default(),
            default_ns: None,
        });
        root.alternatives.push(TypeAlternative {
            test: Some("@kind = 'integer'".into()),
            type_ref: TypeRef::Inline(Box::new(TypeDef::Simple(Arc::new(alternative)))),
            namespaces: Arc::default(),
            default_ns: None,
        });
        schema.elements.insert("r".into(), root);
        schema.global_attribute_decls.insert(
            "global".into(),
            AttributeDecl {
                name: "global".into(),
                namespace: None,
                simple: SimpleRef::Named("xs:int".into()),
                simple_namespace: Some(XSD_NS.into()),
                required: false,
                prohibited: false,
                fixed: None,
                default: None,
                inheritable: false,
            },
        );
        schema.preparation = Preparation::build(&schema, &document).expect("preparation");
        for name in ["Choice", "All", "Open", "Mixed"] {
            let Content::Elements(group) = &schema.complex_types[name].content else {
                unreachable!()
            };
            let key = ptr::from_ref(group) as usize;
            let flattened = &schema.preparation.flattened[&key];
            assert_eq!(flattened.0.len() + flattened.1.len(), 8, "{name}");
            assert!(flattened.0.contains_key("\u{1f}e0"));
            if name == "Mixed" {
                assert_eq!(flattened.1.len(), 1);
            }
            if name == "All" {
                assert_eq!(schema.preparation.all_particles[&key].flattened().len(), 0);
            }
            if name == "Open" {
                assert_eq!(schema.preparation.occurrences[&key].len(), 8);
            }
        }
        let builtin = &schema.preparation.builtins[&(BuiltIn::Int, IdKind::None)];
        assert!(matches!(
            builtin.variety,
            SimpleVariety::Atomic(BuiltIn::Int)
        ));
        let checker = Checker::new(&schema, &document);
        let resolved = checker.resolve_simple(&schema.global_attribute_decls["global"].simple);
        assert!(
            Arc::ptr_eq(builtin, &resolved),
            "prepared builtin ownership is shared with every checker"
        );
        let Content::Elements(group) = &schema.complex_types["Choice"].content else {
            unreachable!()
        };
        let Term::Element(child) = &group.particles[0].term else {
            unreachable!()
        };
        let ResolvedType::Simple(resolved) = checker.resolve_type(&child.type_ref) else {
            panic!("simple builtin")
        };
        assert!(Arc::ptr_eq(
            &schema.preparation.builtins[&(BuiltIn::String, IdKind::None)],
            &resolved
        ));
        for expression in [
            ".//e0",
            "@id",
            "child/@id",
            "@kind = 'integer'",
            "$value > 0",
            "$value = 'nested'",
        ] {
            assert!(
                schema.preparation.xpaths[expression].is_some(),
                "{expression}"
            );
        }
        let fields = vec![Box::<str>::from("@id"), Box::<str>::from("child/@id")];
        assert_eq!(
            schema.preparation.identity_fields[&fields]
                .as_ref()
                .expect("fields")
                .len(),
            2
        );
        assert!(
            schema
                .preparation
                .keyref_targets
                .as_ref()
                .expect("keyrefs")
                .contains("target")
        );
    }

    #[test]
    fn dec10_preparation_debug_has_distinct_complete_field_names() {
        assert_eq!(
            format!("{:?}", Preparation::default()),
            "Preparation { collect_node_types: None, flattened: 0, automata: 0, uniform_repeats: 0, restrictions: 0, all_particles: 0, occurrences: 0, xpaths: 0, identity_fields: 0, attribute_indexes: 0, substitution_index: false, substitution_verdicts: false, .. }"
        );
    }

    #[test]
    fn campaign_preparation_reuses_compiled_xpath_handles_and_reports_its_caches() {
        let mut prepared = Preparation::default();
        let expression = "string-length('shared compiled expression') > 0";
        prepared.xpath(expression);
        let compiled = Arc::clone(prepared.xpaths[expression].as_ref().expect("compiled"));
        prepared.xpath(expression);
        assert!(Arc::ptr_eq(
            &compiled,
            prepared.xpaths[expression].as_ref().expect("cached")
        ));
        let diagnostic = format!("{prepared:?}");
        assert!(diagnostic.starts_with("Preparation {"));
        assert!(diagnostic.contains("xpaths: 1"));
    }

    #[test]
    fn build_with_budget_enforces_automaton_work_validation_work_and_union_enum_budget() {
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).expect("doc");

        let choice_schema = crate::xsd::validate::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:complexType name="C">
                <xs:choice>
                  <xs:element name="a" type="xs:string"/>
                  <xs:element name="b" type="xs:string"/>
                </xs:choice>
              </xs:complexType>
            </xs:schema>"#,
            &|_| None,
        )
        .expect("choice schema");
        let built = Preparation::build_with_budget(
            &choice_schema,
            &doc,
            1_000,
            1_000,
            &crate::xsd::SchemaOptions::default(),
        )
        .expect("default options build automaton");
        assert_eq!(built.automata.len(), 1);
        let zero_work = Preparation::build_with_budget(
            &choice_schema,
            &doc,
            1_000,
            1_000,
            &crate::xsd::SchemaOptions::default().with_max_automaton_build_work(0),
        )
        .expect("zero automaton build work skips automaton");
        assert!(zero_work.automata.is_empty());

        let list_schema = crate::xsd::validate::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:simpleType name="L">
                <xs:restriction>
                  <xs:simpleType><xs:list itemType="xs:int"/></xs:simpleType>
                  <xs:enumeration value="1 2 3 4 5"/>
                </xs:restriction>
              </xs:simpleType>
            </xs:schema>"#,
            &|_| None,
        )
        .expect("list schema");
        assert!(
            Preparation::build_with_budget(
                &list_schema,
                &doc,
                1,
                99,
                &crate::xsd::SchemaOptions::default(),
            )
            .is_err(),
            "small remaining_expansions must cap validation_work below default"
        );

        let str_ref = SimpleRef::Inline(Arc::new(SimpleType::atomic(BuiltIn::String)));
        let bool_ref = SimpleRef::Inline(Arc::new(SimpleType::atomic(BuiltIn::Boolean)));
        let make_union = |values: &[&str]| {
            let mut st = SimpleType::atomic(BuiltIn::String);
            st.variety = SimpleVariety::Union(vec![str_ref.clone(), bool_ref.clone()]);
            st.facets.enumeration = values.iter().map(|&v| v.into()).collect();
            Arc::new(st)
        };
        let mut union_schema = Schema::new();
        union_schema
            .simple_types
            .insert("U1".into(), make_union(&["a", "b", "c", "d"]));
        union_schema
            .simple_types
            .insert("U2".into(), make_union(&["e", "f", "g", "h"]));
        let ok = Preparation::build_with_budget(
            &union_schema,
            &doc,
            18,
            99,
            &crate::xsd::SchemaOptions::default(),
        );
        assert!(
            ok.is_ok(),
            "exact union work budget 18 must succeed: {ok:?}"
        );
        let err = Preparation::build_with_budget(
            &union_schema,
            &doc,
            17,
            99,
            &crate::xsd::SchemaOptions::default(),
        )
        .expect_err("budget 17 must fail on second union after 18 work is needed");
        assert!(
            matches!(
                err,
                crate::xsd::CompilationError::ResourceLimit { limit: 99, .. }
            ),
            "expected ResourceLimit with expansion_limit 99, got {err:?}"
        );
    }

    #[test]
    fn campaign_substantial_models_count_nested_leaves_without_counting_group_wrappers() {
        let leaf = Particle {
            term: Term::Any(Wildcard {
                namespace: super::super::super::model::WildcardNs::Any,
                process: ProcessContents::Skip,
                not_qnames: Vec::new(),
            }),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        for (nested, count, expected) in [
            (false, 7, false),
            (false, 8, true),
            (true, 6, false),
            (true, 7, true),
        ] {
            let particles = if nested {
                vec![
                    Particle {
                        term: Term::Group(Group {
                            compositor: Compositor::Sequence,
                            particles: vec![leaf.clone(); count],
                        }),
                        min_occurs: 1,
                        max_occurs: MaxOccurs::Bounded(1),
                    },
                    leaf.clone(),
                ]
            } else {
                vec![leaf.clone(); count]
            };
            assert_eq!(
                substantial(&Group {
                    compositor: Compositor::Sequence,
                    particles
                }),
                expected
            );
        }
    }

    #[test]
    fn campaign_restriction_base_declarations_are_shared_only_after_the_prepare_boundary() {
        use core::fmt::Write as _;
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).expect("instance");
        for count in [7, 8, 9] {
            let mut source =
                format!(r#"<xs:schema xmlns:xs="{XSD_NS}"><xs:complexType name="B"><xs:sequence>"#);
            for index in 0..count {
                write!(
                    source,
                    "<xs:element name='n{index}' type='xs:string' minOccurs='0'/>"
                )
                .expect("format element");
            }
            source.push_str("</xs:sequence></xs:complexType><xs:complexType name='R'><xs:complexContent><xs:restriction base='B'><xs:sequence/></xs:restriction></xs:complexContent></xs:complexType><xs:complexType name='E'><xs:complexContent><xs:extension base='B'/></xs:complexContent></xs:complexType></xs:schema>");
            let schema = crate::xsd::validate::parse::compile(&source, &|_| None)
                .expect("restriction schema");
            let base = schema.complex_type_by(None, "B").expect("base type");
            assert!(Arc::ptr_eq(
                &Checker::new(&schema, &doc).collect_restriction_base_decls(base),
                &schema.preparation.empty_declarations,
            ));
            let ct = schema.complex_type_by(None, "R").expect("restriction");
            let key = ptr::from_ref(ct.as_ref()) as usize;
            match schema.preparation.restrictions.get(&key) {
                Some(prepared) => {
                    assert!(count >= 8);
                    assert_eq!(prepared.len(), count);
                    let first = Checker::new(&schema, &doc).collect_restriction_base_decls(ct);
                    let second = Checker::new(&schema, &doc).collect_restriction_base_decls(ct);
                    assert!(Arc::ptr_eq(prepared, &first));
                    assert!(Arc::ptr_eq(&first, &second));
                }
                None => assert!(count < 8, "wide restrictions must share the prepared map"),
            }
        }
    }

    #[test]
    fn mutation_shared_complex_models_do_not_truncate_attribute_preparation() {
        let item = SimpleRef::Inline(Arc::new(SimpleType::atomic(BuiltIn::String)));
        let mut complex = super::super::ur_any_type();
        complex.attributes = (0..32)
            .map(|index| AttributeDecl {
                name: format!("a{index}").into(),
                namespace: None,
                simple: item.clone(),
                simple_namespace: None,
                required: false,
                prohibited: false,
                fixed: None,
                default: None,
                inheritable: false,
            })
            .collect();
        let mut schema = Schema::new();
        schema
            .complex_types
            .insert("A".into(), Arc::new(complex.clone()));
        let shared = Arc::new(complex);
        schema.complex_types.insert("B".into(), Arc::clone(&shared));
        schema.complex_types.insert("C".into(), shared);
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).expect("instance");
        let prepared = Preparation::build(&schema, &doc).expect("prepare models");
        assert_eq!(prepared.attributes.len(), 2);
        for name in ["A", "B", "C"] {
            let complex = &schema.complex_types[name];
            let key = ptr::from_ref(complex.as_ref()) as usize;
            let index = prepared
                .attributes
                .get(&key)
                .expect("retained attribute index");
            assert_eq!(index.find(&complex.attributes, None, "a0"), Some(0));
            assert_eq!(index.find(&complex.attributes, None, "a31"), Some(31));
            assert_eq!(index.find(&complex.attributes, None, "missing"), None);
        }
    }

    #[test]
    fn preparation_reports_resource_limits_during_enumeration_precomputation() {
        use crate::xsd::{CompilationError, CompilationResource, SchemaOptions};

        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).expect("instance");
        let int_ref = SimpleRef::Inline(Arc::new(SimpleType::atomic(BuiltIn::Int)));
        let str_ref = SimpleRef::Inline(Arc::new(SimpleType::atomic(BuiltIn::String)));

        let mut list = SimpleType::atomic(BuiltIn::Int);
        list.variety = SimpleVariety::List(Box::new(int_ref.clone()));
        list.facets.enumeration = vec!["1".into()];

        let mut union = SimpleType::atomic(BuiltIn::Int);
        union.variety = SimpleVariety::Union(vec![int_ref.clone()]);
        union.facets.enumeration = vec!["1".into()];

        for st in [list, union] {
            let mut schema = Schema::new();
            // 1 unit covers the namespace-sensitivity check; the subsequent enumeration
            // precomputation then exhausts the budget and aborts preparation.
            schema.validation_work_limit = 1;
            schema.simple_types.insert("T".into(), Arc::new(st));
            let err = Preparation::build(&schema, &doc).expect_err("exhausted validation work");
            assert!(matches!(
                err,
                CompilationError::ResourceLimit {
                    resource: CompilationResource::ComponentExpansions,
                    ..
                }
            ));
        }

        let mut budget_union = SimpleType::atomic(BuiltIn::Int);
        budget_union.variety = SimpleVariety::Union(vec![int_ref, str_ref]);
        budget_union.facets.enumeration = vec!["1".into(), "2".into()];
        let mut schema = Schema::new();
        schema
            .simple_types
            .insert("U".into(), Arc::new(budget_union));
        let err = Preparation::build_with_budget(&schema, &doc, 3, 3, &SchemaOptions::default())
            .expect_err("union enumeration exceeds enum_budget");
        assert!(matches!(
            err,
            CompilationError::ResourceLimit {
                resource: CompilationResource::ComponentExpansions,
                ..
            }
        ));
    }
}
