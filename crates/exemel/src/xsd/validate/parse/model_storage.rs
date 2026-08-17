use super::*;

#[cfg(test)]
std::thread_local! {
    static PENDING_GROUP_PUSHES: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
mod campaign_tests {
    #![expect(
        clippy::panic,
        reason = "test fixture node kinds must remain unchanged"
    )]
    use super::*;
    use crate::xsd::validate::regex::Regex;
    use alloc::sync::Arc;

    #[test]
    fn campaign_simple_finalization_releases_slack_in_union_and_nested_facet_vectors() {
        let mut value = SimpleType::atomic(BuiltIn::String);
        value.facets.enumeration = vec!["x".into()];
        value.facets.enumeration.reserve(8);
        value.facets.patterns = vec![vec![Regex::compile("x")]];
        value.facets.patterns.reserve(8);
        value.facets.patterns[0].reserve(8);
        value.facets.assertions.reserve(8);
        let mut members = vec![SimpleRef::Inline(Arc::new(SimpleType::atomic(
            BuiltIn::String,
        )))];
        members.reserve(8);
        value.variety = SimpleVariety::Union(members);
        simple(&mut value);
        assert_eq!(
            value.facets.enumeration.capacity(),
            value.facets.enumeration.len()
        );
        assert_eq!(
            value.facets.patterns.capacity(),
            value.facets.patterns.len()
        );
        assert_eq!(
            value.facets.patterns[0].capacity(),
            value.facets.patterns[0].len()
        );
        assert_eq!(
            value.facets.assertions.capacity(),
            value.facets.assertions.len()
        );
        let SimpleVariety::Union(members) = &value.variety else {
            panic!("union")
        };
        assert_eq!(members.capacity(), members.len());
        assert_eq!(members.len(), 1);
        assert_eq!(&*value.facets.enumeration[0], "x");
    }

    #[test]
    fn campaign_complex_finalization_trims_optional_wildcards_and_element_metadata() {
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="C"><xs:openContent><xs:any notNamespace="urn:q urn:r"/></xs:openContent><xs:sequence><xs:element name="e" type="xs:string"><xs:unique name="u"><xs:selector xpath="."/><xs:field xpath="."/></xs:unique></xs:element></xs:sequence><xs:anyAttribute namespace="urn:a urn:b"/><xs:assert test="true()"/></xs:complexType></xs:schema>"#;
        let schema = compile(source, &|_| None).expect("schema");
        let mut value = (*schema.complex_types["C"]).clone();
        value.assertions.reserve(8);
        let Content::Elements(content) = &mut value.content else {
            panic!("element content")
        };
        content.particles.reserve(8);
        let Term::Element(declaration) = &mut content.particles[0].term else {
            panic!("element")
        };
        declaration.constraints.reserve(8);
        declaration.alternatives.reserve(8);
        for constraint in &mut declaration.constraints {
            constraint.fields.reserve(8);
            constraint.field_default_ns.reserve(8);
            constraint.field_namespaces.reserve(8);
        }
        for wildcard in [
            value
                .attribute_wildcard
                .as_mut()
                .expect("attribute wildcard"),
            &mut value.open_content.as_mut().expect("open content").wildcard,
        ] {
            wildcard.not_qnames.reserve(8);
            match &mut wildcard.namespace {
                WildcardNs::List(values) | WildcardNs::NotList(values) => values.reserve(8),
                _ => panic!("list wildcard"),
            }
        }
        complex(&mut value);
        assert_eq!(value.assertions.capacity(), value.assertions.len());
        let Content::Elements(content) = &value.content else {
            panic!("element content")
        };
        assert_eq!(content.particles.capacity(), content.particles.len());
        let Term::Element(declaration) = &content.particles[0].term else {
            panic!("element")
        };
        assert_eq!(
            declaration.constraints.capacity(),
            declaration.constraints.len()
        );
        assert_eq!(
            declaration.alternatives.capacity(),
            declaration.alternatives.len()
        );
        for constraint in &declaration.constraints {
            assert_eq!(constraint.fields.capacity(), constraint.fields.len());
            assert_eq!(
                constraint.field_default_ns.capacity(),
                constraint.field_default_ns.len()
            );
            assert_eq!(
                constraint.field_namespaces.capacity(),
                constraint.field_namespaces.len()
            );
        }
        for wildcard in [
            value
                .attribute_wildcard
                .as_ref()
                .expect("attribute wildcard"),
            &value.open_content.as_ref().expect("open content").wildcard,
        ] {
            assert_eq!(wildcard.not_qnames.capacity(), wildcard.not_qnames.len());
            let (WildcardNs::List(values) | WildcardNs::NotList(values)) = &wildcard.namespace
            else {
                panic!("list wildcard")
            };
            assert_eq!(values.capacity(), values.len());
        }
    }
}

pub(super) fn simple(value: &mut SimpleType) {
    value.facets.enumeration.shrink_to_fit();
    value.facets.patterns.shrink_to_fit();
    for group in &mut value.facets.patterns {
        group.shrink_to_fit();
    }
    value.facets.assertions.shrink_to_fit();
    if let SimpleVariety::Union(members) = &mut value.variety {
        members.shrink_to_fit();
    }
}

pub(super) fn complex(value: &mut ComplexType) {
    value.attributes.shrink_to_fit();
    value.assertions.shrink_to_fit();
    if let Content::Elements(content) = &mut value.content {
        // #[gamma::skip(call_result.default, tag = "equivalent", reason = "default_after preserves compaction and replaces only its unit return value with unit.")]
        group(content);
    }
    if let Some(value) = &mut value.attribute_wildcard {
        wildcard(value);
    }
    if let Some(value) = &mut value.open_content {
        wildcard(&mut value.wildcard);
    }
}

pub(super) fn element(value: &mut ElementDecl) {
    value.substitution_group.shrink_to_fit();
    value.constraints.shrink_to_fit();
    for constraint in &mut value.constraints {
        constraint.fields.shrink_to_fit();
        constraint.field_default_ns.shrink_to_fit();
        constraint.field_namespaces.shrink_to_fit();
    }
    value.alternatives.shrink_to_fit();
}

fn group(root: &mut Group) {
    let mut current = Some(root);
    let mut pending = Vec::new();
    while let Some(value) = current.take().or_else(|| pending.pop()) {
        value.particles.shrink_to_fit();
        for particle in &mut value.particles {
            match &mut particle.term {
                Term::Group(nested) => {
                    if current.is_none() {
                        current = Some(nested);
                    } else {
                        pending.push(nested);
                        #[cfg(test)]
                        PENDING_GROUP_PUSHES.with(|count| count.set(count.get() + 1));
                    }
                }
                Term::Element(declaration) => element(declaration),
                Term::Any(value) => wildcard(value),
            }
        }
    }
}

fn wildcard(value: &mut Wildcard) {
    value.not_qnames.shrink_to_fit();
    if let WildcardNs::List(values) | WildcardNs::NotList(values) = &mut value.namespace {
        values.shrink_to_fit();
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::panic,
        reason = "test fixture node kinds must remain unchanged"
    )]

    use super::*;

    #[test]
    fn campaign_finalization_visits_every_branch_of_nested_group_siblings() {
        let nested = || {
            let mut particles = vec![Particle {
                term: Term::Any(Wildcard {
                    namespace: WildcardNs::Any,
                    process: ProcessContents::Skip,
                    not_qnames: Vec::with_capacity(8),
                }),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }];
            particles.reserve(8);
            Particle {
                term: Term::Group(Group {
                    compositor: Compositor::Sequence,
                    particles,
                }),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }
        };
        let mut content = Group {
            compositor: Compositor::Sequence,
            particles: vec![nested(), nested(), nested()],
        };
        group(&mut content);
        for particle in &content.particles {
            let Term::Group(nested) = &particle.term else {
                panic!("nested group")
            };
            assert_eq!(nested.particles.capacity(), nested.particles.len());
            let Term::Any(wildcard) = &nested.particles[0].term else {
                panic!("wildcard")
            };
            assert_eq!(wildcard.not_qnames.capacity(), 0);
        }
    }

    #[test]
    fn finalization_trims_nested_groups_and_wildcards_without_recursive_descent() {
        let mut namespaces = Vec::with_capacity(16);
        namespaces.push(Some("urn:retained".to_string()));
        let mut exclusions = Vec::with_capacity(8);
        exclusions.push(NotQName::Defined);
        let mut content = Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                term: Term::Any(Wildcard {
                    namespace: WildcardNs::List(namespaces),
                    process: ProcessContents::Lax,
                    not_qnames: exclusions,
                }),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        };
        for _ in 0..512 {
            let mut particles = Vec::with_capacity(4);
            particles.push(Particle {
                term: Term::Group(content),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            });
            content = Group {
                compositor: Compositor::Sequence,
                particles,
            };
        }
        PENDING_GROUP_PUSHES.with(|count| count.set(0));
        group(&mut content);
        assert_eq!(PENDING_GROUP_PUSHES.with(Cell::get), 0);
        let mut current = &content;
        loop {
            assert_eq!(current.particles.capacity(), current.particles.len());
            match &current.particles[0].term {
                Term::Group(nested) => current = nested,
                Term::Any(wildcard) => {
                    let WildcardNs::List(namespaces) = &wildcard.namespace else {
                        panic!("namespace kind changed");
                    };
                    assert_eq!(namespaces.capacity(), namespaces.len());
                    assert_eq!(namespaces[0].as_deref(), Some("urn:retained"));
                    assert_eq!(wildcard.not_qnames.capacity(), wildcard.not_qnames.len());
                    break;
                }
                Term::Element(_) => panic!("term kind changed"),
            }
        }
    }

    #[test]
    fn element_finalization_shrinks_substitution_group_vector() {
        use alloc::sync::Arc;

        let mut decl = ElementDecl {
            name: "e".into(),
            namespace: None,
            type_ref: TypeRef::Inline(Box::new(TypeDef::Simple(Arc::new(SimpleType::atomic(
                BuiltIn::String,
            ))))),
            implicit_any_type: false,
            nillable: false,
            is_abstract: false,
            default: None,
            fixed: None,
            block: DerivationSet::default(),
            substitution_group: Vec::with_capacity(8),
            constraints: Vec::new(),
            alternatives: Vec::new(),
            reference: false,
            recursive: false,
        };
        decl.substitution_group.push((None, "head".into()));
        element(&mut decl);
        assert_eq!(decl.substitution_group.capacity(), 1);
    }
}
