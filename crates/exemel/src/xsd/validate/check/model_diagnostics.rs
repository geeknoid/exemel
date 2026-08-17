use super::*;

#[expect(
    clippy::too_many_lines,
    reason = "the benchmark-only iterative walk accounts for each retained model-vector family"
)]
pub(in crate::xsd) fn model_vector_slack(schema: &Schema) -> [usize; 7] {
    enum Part<'a> {
        Complex(&'a ComplexType),
        Simple(&'a SimpleType),
        Element(&'a ElementDecl),
        Group(&'a Group),
        Attribute(&'a AttributeDecl),
        Type(&'a TypeRef),
        SimpleRef(&'a SimpleRef),
        Wildcard(&'a Wildcard),
    }

    // Each vector has one owner, which the walk reaches once.
    fn record<T>(values: &Vec<T>, bucket: usize, stats: &mut [usize; 7]) {
        stats[bucket] += (values.capacity() - values.len()) * size_of::<T>();
        stats[4] += 1;
    }

    fn term_part(term: &Term) -> Part<'_> {
        match term {
            Term::Element(decl) => Part::Element(decl),
            Term::Group(group) => Part::Group(group),
            Term::Any(wildcard) => Part::Wildcard(wildcard),
        }
    }

    let mut stats = [0; 7];
    let mut complex = BTreeSet::new();
    let mut simple = BTreeSet::new();
    let mut programs = BTreeSet::new();
    let mut pending = Vec::new();
    pending.extend(
        schema
            .complex_types_ns
            .values()
            .chain(schema.complex_types.values())
            .map(|value| Part::Complex(value)),
    );
    pending.extend(
        schema
            .simple_types_ns
            .values()
            .chain(schema.simple_types.values())
            .map(|value| Part::Simple(value)),
    );
    pending.extend(schema.elements.values().map(Part::Element));
    pending.extend(schema.global_attribute_decls.values().map(Part::Attribute));
    pending.extend(
        schema
            .preparation
            .builtins
            .values()
            .map(|value| Part::Simple(value)),
    );
    for model in schema.preparation.flattened.values() {
        record(&model.1, 1, &mut stats);
        pending.extend(model.0.values().map(Part::Element));
        pending.extend(model.1.iter().map(Part::Wildcard));
    }
    for declarations in schema.preparation.restrictions.values() {
        pending.extend(declarations.values().map(Part::Element));
    }
    for summary in schema.preparation.attribute_summaries.values() {
        record(&summary.absent, 1, &mut stats);
        record(&summary.inheritable, 1, &mut stats);
    }
    for keys in schema.preparation.atomic_enumerations.values() {
        let (bytes, count) = keys.vector_slack();
        stats[1] += bytes;
        stats[4] += count;
    }
    for keys in schema.preparation.list_enumerations.values() {
        let (bytes, count) = keys.vector_slack();
        stats[1] += bytes;
        stats[4] += count;
    }
    for members in schema.preparation.union_enumerations.values() {
        record(members, 1, &mut stats);
        for keys in members {
            let (bytes, count) = keys.vector_slack();
            stats[1] += bytes;
            stats[4] += count;
        }
    }
    for all in schema.preparation.all_particles.values() {
        let (bytes, count) = all.vector_slack();
        stats[1] += bytes;
        stats[4] += count;
        pending.extend(
            all.flattened()
                .iter()
                .map(|particle| term_part(&particle.term)),
        );
    }
    record(&schema.references.types, 2, &mut stats);
    record(&schema.references.simples, 2, &mut stats);
    pending.extend(
        schema
            .references
            .simples
            .iter()
            .map(|value| Part::Simple(value)),
    );
    pending.extend(schema.references.types.iter().map(|value| match value {
        ResolvedType::Simple(value) => Part::Simple(value),
        ResolvedType::Complex(value) => Part::Complex(value),
    }));
    while let Some(part) = pending.pop() {
        match part {
            Part::Complex(value) => {
                if !complex.insert(
                    // #[gamma::skip(expr.increment, expr.decrement, tag="equivalent", reason="The nonzero aligned live address is used only as a deduplication token; uniform plus/minus one is injective and is never dereferenced.")]
                    ptr::from_ref(value) as usize,
                ) {
                    continue;
                }
                record(&value.attributes, 0, &mut stats);
                record(&value.assertions, 0, &mut stats);
                pending.extend(value.attributes.iter().map(Part::Attribute));
                pending.extend(value.attribute_wildcard.iter().map(Part::Wildcard));
                pending.extend(
                    value
                        .open_content
                        .iter()
                        .map(|open| Part::Wildcard(&open.wildcard)),
                );
                match &value.content {
                    Content::Elements(group) => pending.push(Part::Group(group)),
                    Content::Simple(reference) => pending.push(Part::SimpleRef(reference)),
                    Content::Empty => {}
                }
            }
            Part::Simple(value) => {
                if !simple.insert(
                    // #[gamma::skip(expr.increment, expr.decrement, tag="equivalent", reason="The nonzero aligned live address is used only as a deduplication token; uniform plus/minus one is injective and is never dereferenced.")]
                    ptr::from_ref(value) as usize,
                ) {
                    continue;
                }
                record(&value.facets.enumeration, 0, &mut stats);
                record(&value.facets.patterns, 0, &mut stats);
                record(&value.facets.assertions, 0, &mut stats);
                for group in &value.facets.patterns {
                    record(group, 0, &mut stats);
                    for regex in group {
                        if let Some((identity, bytes)) = regex.program_vector_slack()
                            && programs.insert(identity)
                        {
                            // #[gamma::skip(assign.add_to_sub, assign.add_to_mul, stmt.delete_assign, literal.int_to_zero, literal.int_to_one, literal.int_increment, literal.int_decrement, tag="equivalent", reason="Regex production compilation reserves the exact program_len and emits exactly that many nonzero-sized instructions, including Match; table construction never changes insts. Thus every program's vector slack is zero, and this initially-zero bucket remains zero under these variants.")]
                            stats[3] += bytes;
                            stats[4] += 1;
                        }
                    }
                }
                match &value.variety {
                    SimpleVariety::Atomic(_) => {}
                    SimpleVariety::List(reference) => pending.push(Part::SimpleRef(reference)),
                    SimpleVariety::Union(members) => {
                        record(members, 0, &mut stats);
                        pending.extend(members.iter().map(Part::SimpleRef));
                    }
                }
            }
            Part::Element(value) => {
                record(&value.constraints, 0, &mut stats);
                record(&value.alternatives, 0, &mut stats);
                pending.push(Part::Type(&value.type_ref));
                pending.extend(
                    value
                        .alternatives
                        .iter()
                        .map(|alternative| Part::Type(&alternative.type_ref)),
                );
                for constraint in &value.constraints {
                    record(&constraint.fields, 0, &mut stats);
                    record(&constraint.field_default_ns, 0, &mut stats);
                    record(&constraint.field_namespaces, 0, &mut stats);
                }
            }
            Part::Group(value) => {
                record(&value.particles, 0, &mut stats);
                pending.extend(
                    value
                        .particles
                        .iter()
                        .map(|particle| term_part(&particle.term)),
                );
            }
            Part::Attribute(value) => pending.push(Part::SimpleRef(&value.simple)),
            Part::Type(TypeRef::Inline(value)) => pending.push(match value.as_ref() {
                TypeDef::Simple(value) => Part::Simple(value),
                TypeDef::Complex(value) => Part::Complex(value),
            }),
            Part::Type(TypeRef::Named { .. }) | Part::SimpleRef(SimpleRef::Named(_)) => {}
            Part::SimpleRef(SimpleRef::Inline(value)) => pending.push(Part::Simple(value)),
            Part::Wildcard(value) => {
                record(&value.not_qnames, 0, &mut stats);
                if let WildcardNs::List(values) | WildcardNs::NotList(values) = &value.namespace {
                    record(values, 0, &mut stats);
                }
            }
        }
    }
    stats[5] = complex.len();
    stats[6] = simple.len();
    stats
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::ReadOnlyDocument as Document;
    use crate::stream::adapters::StringEventReader;
    use crate::xsd::validate::model::NotQName;
    use alloc::format;
    use core::fmt::Write as _;

    #[test]
    fn processing_dec11_assertion_capacity_is_model_storage() {
        let mut simple = SimpleType::atomic(BuiltIn::String);
        simple.facets.assertions.reserve_exact(3);
        simple
            .facets
            .assertions
            .push(crate::xsd::validate::model::Assertion {
                test: "true()".into(),
                namespaces: Arc::default(),
                default_ns: None,
            });
        let bytes = (simple.facets.assertions.capacity() - simple.facets.assertions.len())
            * size_of::<crate::xsd::validate::model::Assertion>();
        assert!(bytes > 0);
        let mut schema = Schema::new();
        schema.simple_types.insert("T".into(), Arc::new(simple));
        let stats = model_vector_slack(&schema);
        assert_eq!(stats[0], bytes);
        assert_eq!(stats[1], 0);
    }

    #[test]
    fn zero_dec11_enumeration_capacity_is_model_storage_not_preparation_storage() {
        let mut simple = SimpleType::atomic(BuiltIn::String);
        simple.facets.enumeration = Vec::with_capacity(3);
        simple.facets.enumeration.push("allowed".into());
        let expected = (simple.facets.enumeration.capacity() - 1)
            * size_of::<crate::xsd::validate::model::EnumerationValue>();
        let mut schema = Schema::new();
        schema.simple_types.insert("T".into(), Arc::new(simple));
        let stats = model_vector_slack(&schema);
        assert_eq!(stats[0], expected);
        assert_eq!(stats[1], 0);
    }

    #[test]
    fn dec10_late_pattern_group_slack_belongs_to_model_not_preparation() {
        let mut simple = SimpleType::atomic(BuiltIn::String);
        simple.facets.patterns = Vec::with_capacity(7);
        simple
            .facets
            .patterns
            .push(vec![super::super::super::regex::Regex::compile("allowed")]);
        let bytes = (simple.facets.patterns.capacity() - simple.facets.patterns.len())
            * size_of::<Vec<super::super::super::regex::Regex>>();
        let mut schema = Schema::new();
        schema.simple_types.insert("T".into(), Arc::new(simple));
        let stats = model_vector_slack(&schema);
        assert_eq!(stats[0], bytes);
        assert_eq!(stats[1], 0);
        assert!(bytes > 0);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "Each independent owned-vector family needs distinct nonzero capacity and exact aggregate accounting."
    )]
    fn dec10_diagnostics_account_for_owned_vectors_in_the_correct_buckets() {
        use super::super::enumeration_keys::EnumerationKeys;
        use super::super::list_enumeration_keys::ListEnumerationKeys;
        use crate::xsd::validate::model::{ConstraintKind, IdentityConstraint, TypeAlternative};

        fn spare<T: Clone>(value: T, capacity: usize) -> Vec<T> {
            let mut values = Vec::with_capacity(capacity);
            values.push(value);
            values
        }
        let compiled = crate::xsd::validate::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e" type="xs:string"/></xs:schema>"#,
            &|_| None,
        ).expect("template schema");
        let template = compiled.element_by(None, "e").expect("element").clone();
        let namespaces = Arc::default();
        let constraint = IdentityConstraint {
            kind: ConstraintKind::Key,
            name: "key".into(),
            key: "key".into(),
            selector: ".".into(),
            fields: spare("@id".into(), 5),
            selector_namespaces: Arc::clone(&namespaces),
            field_namespaces: spare(Arc::clone(&namespaces), 7),
            selector_default_ns: None,
            field_default_ns: spare(None, 9),
        };
        let mut declaration = template.clone();
        declaration.constraints = spare(constraint, 3);
        declaration.alternatives = spare(
            TypeAlternative {
                test: None,
                type_ref: TypeRef::Inline(Box::new(TypeDef::Simple(Arc::new(SimpleType::atomic(
                    BuiltIn::Boolean,
                ))))),
                namespaces,
                default_ns: None,
            },
            4,
        );
        let constraint = &declaration.constraints[0];
        let bytes = 2 * size_of::<IdentityConstraint>()
            + 3 * size_of::<TypeAlternative>()
            + 4 * size_of::<Box<str>>()
            + 6 * size_of::<crate::xpath::SharedNamespaces>()
            + 8 * size_of::<Option<CompactString>>();
        assert_eq!(constraint.fields.len(), 1);
        let mut schema = Schema::new();
        schema.elements.insert("e".into(), declaration);
        assert_eq!(model_vector_slack(&schema), [bytes, 0, 0, 0, 10, 0, 1]);

        let mut simple = SimpleType::atomic(BuiltIn::String);
        simple.variety = SimpleVariety::Union(spare(
            SimpleRef::Inline(Arc::new(SimpleType::atomic(BuiltIn::Boolean))),
            6,
        ));
        let bytes = 5 * size_of::<SimpleRef>();
        let mut schema = Schema::new();
        schema.simple_types.insert("union".into(), Arc::new(simple));
        assert_eq!(model_vector_slack(&schema), [bytes, 0, 0, 0, 9, 0, 2]);

        let wildcard = || Wildcard {
            namespace: WildcardNs::List(spare(Some("urn:a".into()), 4)),
            process: ProcessContents::Skip,
            not_qnames: spare(NotQName::Defined, 3),
        };
        let wildcard_bytes = 3 * size_of::<Option<String>>() + 2 * size_of::<NotQName>();
        let particle = Particle {
            term: Term::Any(wildcard()),
            min_occurs: 0,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let mut complex = super::super::ur_any_type();
        complex.attributes = spare(
            AttributeDecl {
                name: "flag".into(),
                namespace: None,
                simple: SimpleRef::Inline(Arc::new(SimpleType::atomic(BuiltIn::Boolean))),
                simple_namespace: None,
                required: false,
                prohibited: false,
                fixed: None,
                default: None,
                inheritable: false,
            },
            3,
        );
        complex.assertions = Vec::with_capacity(4);
        complex.attribute_wildcard = Some(wildcard());
        complex.open_content = Some(super::super::super::model::OpenContent {
            mode: super::super::super::model::OpenContentMode::Suffix,
            wildcard: wildcard(),
        });
        complex.content = Content::Elements(Group {
            compositor: Compositor::Sequence,
            particles: spare(particle, 5),
        });
        let mut schema = Schema::new();
        schema.complex_types.insert("C".into(), Arc::new(complex));
        assert_eq!(
            model_vector_slack(&schema),
            [
                3 * wildcard_bytes
                    + 4 * size_of::<Particle>()
                    + 2 * size_of::<AttributeDecl>()
                    + 4 * size_of::<crate::xsd::validate::model::Assertion>(),
                0,
                0,
                0,
                14,
                1,
                1
            ]
        );
        let mut expected = model_vector_slack(&schema);
        let shared = Arc::clone(schema.complex_types.get("C").expect("complex"));
        let mut extra = (*shared).clone();
        extra.attributes = Vec::new();
        extra.assertions = Vec::with_capacity(2);
        extra.attribute_wildcard = None;
        extra.open_content = None;
        extra.content = Content::Empty;
        schema.complex_types.insert("A".into(), Arc::new(extra));
        schema.complex_types.insert("D".into(), shared);
        expected[0] += 2 * size_of::<crate::xsd::validate::model::Assertion>();
        expected[4] += 2;
        expected[5] += 1;
        assert_eq!(model_vector_slack(&schema), expected);

        let mut schema = Schema::new();
        let mut lists = ListEnumerationKeys::default();
        lists.push_key("one\0");
        lists.push_key("two\0");
        let (list_bytes, list_count) = lists.vector_slack();
        assert_eq!(list_count, 1);
        let mut members = Vec::with_capacity(3);
        members.push(EnumerationKeys::Small(spare("key".into(), 5)));
        let prepared_bytes =
            2 * size_of::<EnumerationKeys>() + 4 * size_of::<String>() + list_bytes;
        schema.preparation.union_enumerations.insert(11, members);
        schema.preparation.list_enumerations.insert(12, lists);
        schema
            .preparation
            .atomic_enumerations
            .insert(13, EnumerationKeys::Small(spare("atomic".into(), 7)));
        schema
            .preparation
            .atomic_enumerations
            .insert(14, EnumerationKeys::Single("single".into()));
        assert_eq!(
            model_vector_slack(&schema),
            [0, prepared_bytes + 6 * size_of::<String>(), 0, 0, 6, 0, 0]
        );

        let mut schema = Schema::new();
        let inline = Arc::new(SimpleType::atomic(BuiltIn::Boolean));
        schema.references.simples = spare(Arc::clone(&inline), 4);
        schema.references.types = spare(ResolvedType::Simple(inline), 6);
        let reference_bytes = 3 * size_of::<Arc<SimpleType>>() + 5 * size_of::<ResolvedType>();
        assert_eq!(
            model_vector_slack(&schema),
            [0, 0, reference_bytes, 0, 5, 0, 1]
        );
        let mut extra_simple = SimpleType::atomic(BuiltIn::Boolean);
        extra_simple.facets.enumeration = spare("true".into(), 4);
        schema.references.simples.push(Arc::new(extra_simple));
        let mut extra_complex = super::super::ur_any_type();
        extra_complex.content = Content::Empty;
        extra_complex.attribute_wildcard = None;
        extra_complex.open_content = None;
        extra_complex.assertions = Vec::with_capacity(2);
        schema
            .references
            .types
            .push(ResolvedType::Complex(Arc::new(extra_complex)));
        assert_eq!(
            model_vector_slack(&schema),
            [
                3 * size_of::<crate::xsd::validate::model::EnumerationValue>()
                    + 2 * size_of::<crate::xsd::validate::model::Assertion>(),
                0,
                reference_bytes - size_of::<Arc<SimpleType>>() - size_of::<ResolvedType>(),
                0,
                10,
                1,
                2,
            ]
        );

        let mut schema = Schema::new();
        let mut flattened_declarations = BTreeMap::new();
        flattened_declarations.insert("e".into(), template.clone());
        schema.preparation.flattened.insert(
            21,
            Arc::new((flattened_declarations, spare(wildcard(), 4), Arc::default())),
        );
        let mut restricted_declarations = BTreeMap::new();
        restricted_declarations.insert("e".into(), template.clone());
        schema
            .preparation
            .restrictions
            .insert(22, Arc::new(restricted_declarations));
        schema.preparation.attribute_summaries.insert(
            23,
            super::super::super::attribute_summary::AttributeSummary {
                absent: spare(0, 5),
                inheritable: spare(1, 7),
                may_carry_id: false,
            },
        );
        schema.preparation.builtins.insert(
            (BuiltIn::Boolean, IdKind::None),
            Arc::new(SimpleType::atomic(BuiltIn::Boolean)),
        );
        let source_bytes = wildcard_bytes;
        let prepared_bytes = 3 * size_of::<Wildcard>() + 10 * size_of::<usize>();
        assert_eq!(
            model_vector_slack(&schema),
            [source_bytes, prepared_bytes, 0, 0, 14, 0, 1]
        );

        let document = Document::new().expect("document");
        let empty = Schema::new();
        let checker = Checker::new(&empty, &document);
        let leaf = Particle {
            term: Term::Element(template),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        let plain = Group {
            compositor: Compositor::All,
            particles: vec![leaf.clone()],
        };
        let mut schema = Schema::new();
        schema
            .preparation
            .all_particles
            .insert(24, checker.flattened_all_particles(&plain));
        assert_eq!(model_vector_slack(&schema), [0, 0, 0, 0, 2, 0, 0]);
        let nested = Group {
            compositor: Compositor::All,
            particles: vec![
                leaf.clone(),
                Particle {
                    term: Term::Group(Group {
                        compositor: Compositor::All,
                        particles: vec![leaf.clone(), leaf],
                    }),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                },
            ],
        };
        schema
            .preparation
            .all_particles
            .insert(25, checker.flattened_all_particles(&nested));
        assert_eq!(model_vector_slack(&schema), [0, 0, 0, 0, 9, 0, 0]);

        let regex = crate::xsd::validate::regex::Regex::compile("[a-z]+");
        let mut patterned = SimpleType::atomic(BuiltIn::String);
        patterned.facets.patterns = Vec::with_capacity(3);
        patterned.facets.patterns.push(spare(regex.clone(), 5));
        patterned.facets.patterns[0].push(regex);
        let pattern_bytes = 2 * size_of::<Vec<crate::xsd::validate::regex::Regex>>()
            + 3 * size_of::<crate::xsd::validate::regex::Regex>();
        let mut schema = Schema::new();
        schema.simple_types.insert("P".into(), Arc::new(patterned));
        assert_eq!(
            model_vector_slack(&schema),
            [pattern_bytes, 0, 0, 0, 7, 0, 1]
        );
    }

    #[test]
    fn campaign_vector_accounting_counts_shared_pattern_programs_once() {
        use crate::xsd::validate::regex::Regex;
        let regex = Regex::compile("[a-z]+");
        let mut simple = SimpleType::atomic(BuiltIn::String);
        simple.facets.patterns = vec![vec![regex.clone(), regex]];
        let mut schema = Schema::new();
        schema.simple_types.insert("T".into(), Arc::new(simple));
        let with_program = model_vector_slack(&schema);
        Arc::make_mut(schema.simple_types.get_mut("T").expect("simple type"))
            .facets
            .patterns
            .clear();
        let without_program = model_vector_slack(&schema);
        assert_eq!(
            with_program[4],
            without_program[4] + 2,
            "removing one pattern-group vector releases exactly one shared program vector"
        );
    }

    #[test]
    fn campaign_prepared_summary_and_atomic_key_slack_are_not_lost_or_misbucketed() {
        let mut schema = Schema::new();
        let mut inheritable = Vec::with_capacity(8);
        inheritable.push(0);
        let slack = (inheritable.capacity() - inheritable.len()) * size_of::<usize>();
        schema.preparation.attribute_summaries.insert(
            0,
            super::super::super::attribute_summary::AttributeSummary {
                absent: Vec::new(),
                inheritable,
                may_carry_id: false,
            },
        );
        assert_eq!(model_vector_slack(&schema), [0, slack, 0, 0, 4, 0, 0]);

        let mut schema = Schema::new();
        let mut values = Vec::with_capacity(8);
        values.extend(["one".to_string(), "two".to_string()]);
        let slack = (values.capacity() - values.len()) * size_of::<String>();
        schema.preparation.atomic_enumerations.insert(
            0,
            super::super::enumeration_keys::EnumerationKeys::Small(values),
        );
        assert_eq!(model_vector_slack(&schema), [0, slack, 0, 0, 3, 0, 0]);
    }

    #[test]
    fn empty_schema_counts_only_its_two_reference_vectors() {
        assert_eq!(model_vector_slack(&Schema::new()), [0, 0, 0, 0, 2, 0, 0]);
    }

    #[test]
    fn latest_prepared_owners_each_contribute_their_exact_vector_storage() {
        let compiled = crate::xsd::validate::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e" type="xs:string"/></xs:schema>"#,
            &|_| None,
        ).expect("schema");
        let declaration = compiled.element_by(None, "e").expect("element").clone();
        let mut schema = Schema::new();
        schema.preparation.flattened.insert(
            0,
            Arc::new((
                BTreeMap::from([("e".into(), declaration.clone())]),
                Vec::new(),
                Arc::default(),
            )),
        );
        assert_eq!(model_vector_slack(&schema), [0, 0, 0, 0, 5, 0, 0]);
        let mut schema = Schema::new();
        schema
            .preparation
            .restrictions
            .insert(0, Arc::new(BTreeMap::from([("e".into(), declaration)])));
        assert_eq!(model_vector_slack(&schema), [0, 0, 0, 0, 4, 0, 0]);
        let mut not_qnames = Vec::with_capacity(2);
        not_qnames.push(NotQName::Defined);
        let mut namespaces = Vec::with_capacity(3);
        namespaces.push(Some("urn:a".into()));
        let spare = size_of::<NotQName>() + 2 * size_of::<Option<String>>();
        let wildcard = Wildcard {
            namespace: WildcardNs::List(namespaces),
            process: ProcessContents::Skip,
            not_qnames,
        };
        let mut schema = Schema::new();
        schema.preparation.flattened.insert(
            0,
            Arc::new((BTreeMap::new(), vec![wildcard], Arc::default())),
        );
        assert_eq!(model_vector_slack(&schema), [spare, 0, 0, 0, 5, 0, 0]);
        let mut absent = Vec::with_capacity(4);
        absent.push(0);
        let mut schema = Schema::new();
        schema.preparation.attribute_summaries.insert(
            0,
            super::super::super::attribute_summary::AttributeSummary {
                absent,
                inheritable: Vec::new(),
                may_carry_id: false,
            },
        );
        assert_eq!(
            model_vector_slack(&schema),
            [0, 3 * size_of::<usize>(), 0, 0, 4, 0, 0]
        );
    }

    #[test]
    fn mutation_prepared_builtin_vectors_are_retained_and_counted_once() {
        let mut schema = Schema::new();
        let mut builtin = SimpleType::atomic(BuiltIn::String);
        builtin.facets.enumeration = Vec::with_capacity(4);
        builtin.facets.enumeration.push("value".into());
        let spare = (builtin.facets.enumeration.capacity() - 1)
            * size_of_val(&builtin.facets.enumeration[0]);
        let builtin = Arc::new(builtin);
        schema
            .preparation
            .builtins
            .insert((BuiltIn::String, IdKind::None), Arc::clone(&builtin));
        assert_eq!(model_vector_slack(&schema), [spare, 0, 0, 0, 5, 0, 1]);
        schema.simple_types.insert("alias".into(), builtin);
        assert_eq!(model_vector_slack(&schema), [spare, 0, 0, 0, 5, 0, 1]);
    }

    #[test]
    fn mutation_flattened_wildcard_storage_belongs_to_the_prepared_bucket() {
        let mut schema = Schema::new();
        let wildcards = Vec::<Wildcard>::with_capacity(4);
        let spare = wildcards.capacity() * size_of::<Wildcard>();
        schema.preparation.flattened.insert(
            0,
            Arc::new((BTreeMap::new(), wildcards, Arc::new(BTreeSet::new()))),
        );
        assert_eq!(model_vector_slack(&schema), [0, spare, 0, 0, 3, 0, 0]);
    }

    #[test]
    fn unreferenced_global_declarations_are_included_in_vector_accounting() {
        let compiled = crate::xsd::Schema::compile(
            Document::parse(StringEventReader::from_str(
                "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
                 <xs:complexType name='UnusedComplex'><xs:attribute name='a'/></xs:complexType>\
                 <xs:simpleType name='UnusedSimple'><xs:restriction base='xs:string'/></xs:simpleType>\
                 <xs:attribute name='unused'><xs:simpleType><xs:restriction base='xs:string'/></xs:simpleType></xs:attribute>\
                 </xs:schema>",
            )).expect("schema XML"),
        ).expect("compile").into_result().expect("self-contained");
        let mut schema = Schema::new();
        schema
            .complex_types
            .clone_from(&compiled.inner.complex_types);
        assert_eq!(model_vector_slack(&schema)[5], 1);
        schema.complex_types.clear();
        schema.simple_types.clone_from(&compiled.inner.simple_types);
        assert_eq!(model_vector_slack(&schema)[6], 1);
        schema.simple_types.clear();
        schema
            .global_attribute_decls
            .clone_from(&compiled.inner.global_attribute_decls);
        let attribute = schema
            .global_attribute_decls
            .values_mut()
            .next()
            .expect("global attribute");
        attribute.simple = SimpleRef::Inline(Arc::new(SimpleType::atomic(BuiltIn::String)));
        assert_eq!(model_vector_slack(&schema)[6], 1);
    }

    #[test]
    fn shared_named_types_are_counted_once_without_changing_assessment() {
        let schema = crate::xsd::Schema::compile(
            Document::parse(StringEventReader::from_str(
                "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
                 <xs:simpleType name='Shared'><xs:restriction base='xs:string'><xs:pattern value='[a-z]+'/></xs:restriction></xs:simpleType>\
                 <xs:element name='a' type='Shared'/><xs:element name='b' type='Shared'/></xs:schema>",
            )).expect("schema XML"),
        ).expect("compile schema").into_result().expect("self-contained schema");
        let document =
            Document::parse(StringEventReader::from_str("<a>value</a>")).expect("instance XML");
        assert!(schema.validate(&document).expect("assessment").is_valid());
        let first = model_vector_slack(&schema.inner);
        assert_eq!(first[5], 0);
        assert_eq!(first[6], 1);
        assert_eq!(model_vector_slack(&schema.inner), first);
        assert!(schema.validate(&document).expect("assessment").is_valid());
    }

    #[test]
    fn every_model_family_is_walked_with_shared_types_counted_once() {
        let numbered = |prefix: &str, count: usize, attributes: &str| {
            (1..=count).fold(String::new(), |mut out, n| {
                write!(out, "<xs:element name='{prefix}{n}' {attributes}/>")
                    .expect("write to a String");
                out
            })
        };
        let source = format!(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
             <xs:simpleType name='Lower'><xs:restriction base='xs:string'><xs:pattern value='[a-z]+'/></xs:restriction></xs:simpleType>\
             <xs:simpleType name='Short'><xs:restriction base='Lower'><xs:pattern value='.{{1,3}}'/></xs:restriction></xs:simpleType>\
             <xs:simpleType name='Color'><xs:restriction base='xs:string'><xs:enumeration value='red'/><xs:enumeration value='blue'/></xs:restriction></xs:simpleType>\
             <xs:simpleType name='Pair'><xs:restriction><xs:simpleType><xs:list><xs:simpleType><xs:restriction base='xs:int'/></xs:simpleType></xs:list></xs:simpleType><xs:enumeration value='1 2'/></xs:restriction></xs:simpleType>\
             <xs:simpleType name='Either'><xs:restriction><xs:simpleType><xs:union memberTypes='xs:int xs:boolean'/></xs:simpleType><xs:enumeration value='1'/><xs:enumeration value='true'/></xs:restriction></xs:simpleType>\
             <xs:attribute name='global' type='Color'/>\
             <xs:group name='Tail'><xs:all><xs:element name='t1'/><xs:element name='t2'/></xs:all></xs:group>\
             <xs:complexType name='Base'><xs:sequence>{optional}</xs:sequence>\
               <xs:attribute name='a1' default='x' inheritable='true'/><xs:attribute name='a2'/><xs:attribute name='a3'/>\
               <xs:attribute name='a4'/><xs:attribute name='a5'/><xs:attribute name='a6'/><xs:attribute name='a7'/>\
               <xs:attribute name='kind'/><xs:anyAttribute notNamespace='urn:x' processContents='skip'/></xs:complexType>\
             <xs:complexType name='Narrow'><xs:complexContent><xs:restriction base='Base'>\
               <xs:sequence><xs:element name='b1' minOccurs='0'/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>\
             <xs:complexType name='Mixed'><xs:openContent mode='suffix'><xs:any namespace='urn:open' processContents='skip'/></xs:openContent>\
               <xs:choice maxOccurs='unbounded'>{choices}\
               <xs:any namespace='urn:a urn:b' notQName='##defined' processContents='skip'/></xs:choice></xs:complexType>\
             <xs:complexType name='Everything'><xs:all>{members}<xs:group ref='Tail'/>\
               <xs:any namespace='##other' processContents='skip'/></xs:all></xs:complexType>\
             <xs:complexType name='Measure'><xs:simpleContent><xs:extension base='xs:decimal'>\
               <xs:attribute name='unit'/></xs:extension></xs:simpleContent></xs:complexType>\
             <xs:element name='root'><xs:complexType><xs:sequence>\
               <xs:element name='item' type='Base' maxOccurs='unbounded'><xs:alternative test=\"@kind = 'n'\" type='Narrow'/></xs:element>\
               <xs:choice minOccurs='0'><xs:element name='m' type='Mixed'/><xs:element name='all' type='Everything'/></xs:choice>\
               <xs:element name='s' type='Short' minOccurs='0'/><xs:element name='n' type='xs:int' minOccurs='0'/>\
               <xs:element name='pair' type='Pair' minOccurs='0'/><xs:element name='either' type='Either' minOccurs='0'/>\
               <xs:element name='length' type='Measure' minOccurs='0'/>\
               <xs:element name='flag' minOccurs='0'><xs:complexType><xs:attribute name='on'/></xs:complexType></xs:element>\
             </xs:sequence></xs:complexType>\
             <xs:unique name='u'><xs:selector xpath='item'/><xs:field xpath='@a2'/></xs:unique></xs:element>\
             </xs:schema>",
            optional = numbered("b", 8, "minOccurs='0'"),
            choices = numbered("c", 8, ""),
            members = numbered("e", 6, ""),
        );
        let schema = crate::xsd::Schema::compile(
            Document::parse(StringEventReader::from_str(&source)).expect("schema XML"),
        )
        .expect("compile schema")
        .into_result()
        .expect("self-contained schema");
        let document = Document::parse(StringEventReader::from_str(
            "<root><item a2='1'/><item kind='n' a2='2'><b1/></item><m><c2/><c1/><o:x xmlns:o='urn:open'/></m>\
             <s>ab</s><n>3</n><pair>1 2</pair><either>true</either><length unit='m'>1.5</length><flag on='y'/></root>",
        ))
        .expect("instance XML");
        assert!(schema.validate(&document).expect("assessment").is_valid());
        let stats = model_vector_slack(&schema.inner);
        // Base, Narrow, Mixed, Everything, Measure, and the anonymous types of `root` and `flag`.
        assert_eq!(stats[5], 7);
        assert_eq!(model_vector_slack(&schema.inner), stats);
    }
}
