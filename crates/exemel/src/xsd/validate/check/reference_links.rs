use super::super::model::ReferenceId;
use super::*;
#[test]
fn zero_dec11_reference_link_default_policy_and_explicit_disable_are_distinct() {
    assert!(enabled_by_policy(None));
    assert!(enabled_by_policy(Some(false)));
    assert!(!enabled_by_policy(Some(true)));
    let schema = crate::xsd::validate::parse::compile(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="S"><xs:restriction base="xs:string"/></xs:simpleType><xs:element name="r" type="S"/></xs:schema>"#,
        &|_| None,
    ).expect("schema");
    assert!(!schema.references.types.is_empty());
}

#[derive(Default)]
pub(in crate::xsd::validate) struct ReferenceLinks {
    pub(super) types: Vec<ResolvedType>,
    pub(super) simples: Vec<Arc<SimpleType>>,
}

impl fmt::Debug for ReferenceLinks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReferenceLinks")
            .field("types", &self.types.len())
            .field("simples", &self.simples.len())
            .finish()
    }
}

pub(super) fn enabled() -> bool {
    #[cfg(all(test, feature = "std"))]
    let disabled = Some(tests::DISABLED.with(Cell::get));
    #[cfg(not(all(test, feature = "std")))]
    let disabled = None;
    enabled_by_policy(disabled)
}

fn enabled_by_policy(disabled: Option<bool>) -> bool {
    !disabled.unwrap_or_default()
}

enum Component<'a> {
    Complex(&'a ComplexType),
    Simple(&'a SimpleType),
    Element(&'a ElementDecl),
    Group(&'a Group),
    Attribute(&'a AttributeDecl),
    Type(&'a TypeRef),
    SimpleRef(&'a SimpleRef),
}

fn particle_component(particle: &Particle) -> Option<Component<'_>> {
    match &particle.term {
        Term::Element(decl) => Some(Component::Element(decl)),
        Term::Group(group) =>
        // #[gamma::skip(option.some_to_none, tag="equivalent", reason="This helper only walks cloned all-plan particles. Their original declarations are already included in the schema roots, so omitting a cloned group only leaves its references on the identical uncharged resolve_type/resolve_simple fallback.")]
        {
            Some(Component::Group(group))
        }
        Term::Any(_) => None,
    }
}

impl ReferenceLinks {
    #[expect(
        clippy::too_many_lines,
        reason = "an iterative walk binds references without cloning or preparing additional type plans"
    )]
    pub(in crate::xsd::validate) fn build<N: Navigator + ?Sized>(
        schema: &Schema,
        source: &N,
    ) -> Self {
        if !enabled() {
            return Self::default();
        }
        let checker = Checker::new(schema, source);
        let mut links = Self::default();
        let mut type_ids = BTreeMap::new();
        let mut simple_ids = BTreeMap::new();
        let mut bindings: Vec<(&ReferenceId, usize)> = Vec::new();
        let mut complex_seen = BTreeSet::new();
        let mut simple_seen = BTreeSet::new();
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
                    .map(Component::Attribute),
            )
            .chain(
                schema
                    .preparation
                    .flattened
                    .values()
                    .flat_map(|model| model.0.values().map(Component::Element)),
            )
            .chain(
                schema
                    .preparation
                    .restrictions
                    .values()
                    .flat_map(|decls| decls.values().map(Component::Element)),
            )
            .collect();
        for all in schema.preparation.all_particles.values() {
            stack.extend(all.flattened().iter().filter_map(particle_component));
        }
        while let Some(component) = stack.pop() {
            match component {
                Component::Complex(ct) => {
                    if
                    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Rewalking an immutable inline complex DAG binds the same references to the same deduplicated type indices; named references are not recursively traversed")]
                    !complex_seen.insert(
                        // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Subtracting one from each nonzero live object address is injective and these keys are only compared, never dereferenced")]
                        // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Adding one to each aligned live object address is injective and these keys are only compared, never dereferenced")]
                        ptr::from_ref(ct) as usize,
                    ) {
                        // #[gamma::skip(loop.delete_continue, tag = "equivalent", reason = "Rewalking an immutable inline complex DAG binds the same references to the same deduplicated type indices; named references are not recursively traversed")]
                        continue;
                    }
                    stack.extend(ct.attributes.iter().map(Component::Attribute));
                    match &ct.content {
                        Content::Elements(group) => stack.push(Component::Group(group)),
                        Content::Simple(simple) => stack.push(Component::SimpleRef(simple)),
                        Content::Empty => {}
                    }
                }
                Component::Simple(st) => {
                    if
                    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Rewalking an immutable inline simple DAG binds the same references to the same deduplicated simple indices; named references are not recursively traversed")]
                    !simple_seen.insert(
                        // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Subtracting one from each nonzero live object address is injective and these keys are only compared, never dereferenced")]
                        // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Adding one to each aligned live object address is injective and these keys are only compared, never dereferenced")]
                        ptr::from_ref(st) as usize,
                    ) {
                        // #[gamma::skip(loop.delete_continue, tag = "equivalent", reason = "Rewalking an immutable inline simple DAG binds the same references to the same deduplicated simple indices; named references are not recursively traversed")]
                        continue;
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
                    stack.extend(
                        decl.alternatives
                            .iter()
                            .map(|alt| Component::Type(&alt.type_ref)),
                    );
                }
                Component::Group(group) => {
                    stack.extend(group.particles.iter().filter_map(particle_component));
                }
                Component::Type(TypeRef::Inline(def)) => stack.push(match def.as_ref() {
                    TypeDef::Simple(st) => Component::Simple(st),
                    TypeDef::Complex(ct) => Component::Complex(ct),
                }),
                Component::Type(reference @ TypeRef::Named { linked, .. }) => {
                    let value = checker.resolve_type(reference);
                    let key = match &value {
                        ResolvedType::Simple(st) => (
                            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Live non-zero-sized Arc<SimpleType> and Arc<ComplexType> allocations have disjoint addresses, so the address already distinguishes their keys without this kind bit.")]
                            false,
                            Arc::as_ptr(st) as usize,
                        ),
                        ResolvedType::Complex(ct) => (
                            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Live non-zero-sized Arc<SimpleType> and Arc<ComplexType> allocations have disjoint addresses, so the address already distinguishes their keys without this kind bit.")]
                            true,
                            Arc::as_ptr(ct) as usize,
                        ),
                    };
                    let index = *type_ids.entry(key).or_insert_with(|| {
                        let index = links.types.len();
                        links.types.push(value);
                        index
                    });
                    bindings.push((linked, index));
                }
                Component::Attribute(decl) => {
                    if let SimpleRef::Named(reference) = &decl.simple {
                        let value = checker.resolve_attribute_simple(decl);
                        let index = simple_id(&mut links.simples, &mut simple_ids, value);
                        bindings.push((&reference.attribute_linked, index));
                    }
                    stack.push(Component::SimpleRef(&decl.simple));
                }
                Component::SimpleRef(SimpleRef::Inline(st)) => stack.push(Component::Simple(st)),
                Component::SimpleRef(reference @ SimpleRef::Named(named)) => {
                    let value = checker.resolve_simple(reference);
                    let index = simple_id(&mut links.simples, &mut simple_ids, value);
                    bindings.push((&named.linked, index));
                }
            }
        }
        // Publish IDs only after every resolution finishes: the schema's arena is still empty here.
        for (reference, index) in bindings {
            if let Some(previous) = reference.get() {
                assert_eq!(
                    previous, index,
                    "one schema reference must have one identity"
                );
            } else {
                reference.bind(index);
            }
        }
        links.types.shrink_to_fit();
        links.simples.shrink_to_fit();
        links
    }
}

fn simple_id(
    values: &mut Vec<Arc<SimpleType>>,
    ids: &mut BTreeMap<usize, usize>,
    value: Arc<SimpleType>,
) -> usize {
    *ids.entry(
        // #[gamma::skip(expr.decrement, expr.increment, tag = "equivalent", reason = "These live Arc addresses are nonzero and aligned; adding or subtracting one is injective and cannot wrap. Every lookup and insertion uses this same transformed identity key, never dereferences it.")]
        Arc::as_ptr(&value) as usize,
    )
    .or_insert_with(|| {
        let index = values.len();
        values.push(value);
        index
    })
}

#[cfg(test)]
mod dec10_tests {
    use super::*;
    use crate::dom::ReadOnlyDocument;
    use crate::stream::adapters::StringEventReader;
    use core::fmt::Write;

    #[test]
    fn dec10_late_duplicate_complex_roots_do_not_stop_linking_later_distinct_types() {
        let mut source = String::from(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:simpleType name='I'><xs:restriction base='xs:int'/></xs:simpleType><xs:simpleType name='B'><xs:restriction base='xs:boolean'/></xs:simpleType><xs:element name='a'><xs:complexType><xs:attribute name='flag' type='B'/></xs:complexType></xs:element>",
        );
        for index in 0..8 {
            write!(source, "<xs:element name='g{index}'><xs:complexType><xs:attribute name='code' type='I'/></xs:complexType></xs:element>").expect("append global declaration");
        }
        source.push_str("<xs:element name='z'><xs:complexType><xs:choice>");
        for index in 0..8 {
            write!(source, "<xs:element ref='g{index}'/>").expect("append element reference");
        }
        source.push_str("</xs:choice></xs:complexType></xs:element></xs:schema>");
        let schema = super::super::super::parse::compile(&source, &|_| None).expect("schema");
        let complex = |name| {
            let TypeRef::Inline(definition) = &schema.elements[&expanded_key(None, name)].type_ref
            else {
                unreachable!()
            };
            let TypeDef::Complex(complex) = definition.as_ref() else {
                unreachable!()
            };
            complex
        };
        let prepared = schema
            .preparation
            .flattened
            .values()
            .flat_map(|model| model.0.values())
            .find(|declaration| declaration.name == "g0")
            .expect("prepared global reference");
        let TypeRef::Inline(prepared) = &prepared.type_ref else {
            unreachable!()
        };
        let TypeDef::Complex(prepared) = prepared.as_ref() else {
            unreachable!()
        };
        assert!(Arc::ptr_eq(complex("g0"), prepared));
        let kinds: BTreeSet<_> = schema
            .references
            .simples
            .iter()
            .filter_map(|simple| match simple.variety {
                SimpleVariety::Atomic(base) => Some(format!("{base:?}")),
                _ => None,
            })
            .collect();
        assert_eq!(kinds, BTreeSet::from(["Boolean".into(), "Int".into()]));
    }

    #[test]
    fn dec10_linking_shared_inline_simple_graphs_retains_all_distinct_member_types() {
        let parsed = super::super::super::parse::compile(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:element name='r' type='xs:string'/></xs:schema>",
            &|_| None,
        ).expect("schema");
        let mut root = parsed.elements.values().next().expect("root").clone();
        let shared = Arc::new(SimpleType {
            variety: SimpleVariety::List(Box::new(SimpleRef::Named(
                expanded_key(Some(XSD_NS), "int").into(),
            ))),
            ..SimpleType::atomic(BuiltIn::String)
        });
        root.type_ref = TypeRef::Inline(Box::new(TypeDef::Simple(Arc::new(SimpleType {
            variety: SimpleVariety::Union(vec![
                SimpleRef::Named(expanded_key(Some(XSD_NS), "string").into()),
                SimpleRef::Inline(Arc::clone(&shared)),
                SimpleRef::Inline(shared),
            ]),
            ..SimpleType::atomic(BuiltIn::String)
        }))));
        let mut schema = Schema::new();
        schema.elements.insert("r".into(), root);
        let document =
            ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).expect("instance");
        let links = ReferenceLinks::build(&schema, &document);
        let kinds: BTreeSet<_> = links
            .simples
            .iter()
            .filter_map(|simple| match simple.variety {
                SimpleVariety::Atomic(base) => Some(format!("{base:?}")),
                _ => None,
            })
            .collect();
        assert_eq!(
            kinds,
            BTreeSet::from(["Int".to_string(), "String".to_string()])
        );
    }
}

#[cfg(all(test, feature = "std"))]
pub(super) mod tests {
    #![expect(
        clippy::format_push_string,
        clippy::panic,
        reason = "shared private reference-link regression fixtures"
    )]
    use super::*;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;
    std::thread_local! {
        pub(super) static DISABLED: Cell<bool> = const { Cell::new(false) };
        static RESOLUTIONS: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    }

    pub(in crate::xsd::validate::check) fn record_resolution(attribute: bool) {
        RESOLUTIONS.with(|counts| {
            let (named, attributes) = counts.get();
            counts.set((
                named + usize::from(!attribute),
                attributes + usize::from(attribute),
            ));
        });
    }

    pub(in crate::xsd::validate::check) fn measure<T>(
        linked: bool,
        run: impl FnOnce() -> T,
    ) -> (T, (usize, usize), (usize, usize)) {
        struct Restore(bool);
        impl Drop for Restore {
            fn drop(&mut self) {
                DISABLED.with(|disabled| disabled.set(self.0));
            }
        }
        let _restore = Restore(DISABLED.with(|disabled| disabled.replace(!linked)));
        RESOLUTIONS.with(|counts| counts.set((0, 0)));
        reference_memo::tests::reset_probes();
        let result = run();
        (
            result,
            RESOLUTIONS.with(Cell::get),
            reference_memo::tests::probes(),
        )
    }

    #[test]
    fn latest_prepared_all_and_shared_types_bind_every_reference() {
        let mut children = String::new();
        for index in 0..10 {
            children.push_str(&format!(r#"<xs:element name="v{index}" type="L"/>"#));
        }
        children.push_str(r#"<xs:element name="nested"><xs:complexType><xs:attribute name="p" type="P"/></xs:complexType></xs:element>"#);
        let schema = crate::xsd::validate::parse::compile_with_options(&format!(r#"
            <xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:simpleType name="P"><xs:restriction base="xs:int"/></xs:simpleType>
              <xs:simpleType name="Q"><xs:restriction base="xs:string"/></xs:simpleType>
              <xs:simpleType name="U"><xs:union memberTypes="P Q"/></xs:simpleType>
              <xs:simpleType name="L"><xs:list itemType="U"/></xs:simpleType>
              <xs:complexType name="T0"><xs:attribute name="p" type="P"/></xs:complexType>
              <xs:complexType name="T1"><xs:attribute name="q" type="Q"/></xs:complexType>
              <xs:group name="G"><xs:all>{children}</xs:all></xs:group>
              <xs:element name="r"><xs:complexType><xs:all><xs:group ref="G"/></xs:all></xs:complexType></xs:element>
            </xs:schema>"#), &|_| None, crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11)).expect("schema");
        assert!(!schema.preparation.all_particles.is_empty());
        assert_eq!(
            schema.references.types.capacity(),
            schema.references.types.len()
        );
        assert_eq!(
            schema.references.simples.capacity(),
            schema.references.simples.len()
        );
        let debug = format!("{:?}", schema.references);
        assert!(debug.starts_with("ReferenceLinks {"));
        assert!(debug.contains(&format!("types: {}", schema.references.types.len())));
        assert!(debug.contains(&format!("simples: {}", schema.references.simples.len())));
        let mut prepared_named = 0;
        for all in schema.preparation.all_particles.values() {
            for particle in all.flattened() {
                if let Term::Element(decl) = &particle.term
                    && let TypeRef::Named { linked, .. } = &decl.type_ref
                {
                    assert!(linked.get().is_some(), "prepared declaration {}", decl.name);
                    prepared_named += 1;
                }
            }
        }
        assert!(prepared_named >= 10);
        for name in ["U", "L"] {
            let simple = schema.simple_types.get(name).expect("named simple");
            let members: Vec<&SimpleRef> = match &simple.variety {
                SimpleVariety::List(item) => vec![item.as_ref()],
                SimpleVariety::Union(members) => members.iter().collect(),
                SimpleVariety::Atomic(_) => panic!("list or union"),
            };
            for member in members {
                if let SimpleRef::Named(named) = member {
                    assert!(named.linked.get().is_some(), "{name}");
                }
            }
        }
        for name in ["T0", "T1"] {
            let complex = schema.complex_types.get(name).expect("named complex");
            for attribute in &complex.attributes {
                if let SimpleRef::Named(named) = &attribute.simple {
                    assert!(named.linked.get().is_some(), "{name}");
                    assert!(named.attribute_linked.get().is_some(), "{name}");
                }
            }
        }
    }

    /// With linking disabled the build binds nothing, so every reference resolves by name.
    #[test]
    fn a_disabled_build_binds_no_references() {
        let schema = crate::xsd::validate::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:simpleType name="Code"><xs:restriction base="xs:integer"/></xs:simpleType>
                 <xs:element name="record">
                   <xs:complexType><xs:attribute name="code" type="Code"/></xs:complexType>
                 </xs:element>
               </xs:schema>"#,
            &|_| None,
        )
        .expect("schema compiles");
        let doc =
            crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str("<record code='1'/>"))
                .expect("valid instance");
        let (disabled, _, _) = measure(false, || ReferenceLinks::build(&schema, &doc));
        assert!(disabled.types.is_empty());
        assert!(disabled.simples.is_empty());
        let (linked, _, _) = measure(true, || ReferenceLinks::build(&schema, &doc));
        assert!(!linked.simples.is_empty());
    }
}
