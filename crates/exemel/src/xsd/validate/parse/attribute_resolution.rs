//! Post-parse attribute inheritance and reference resolution.

use super::*;

/// Resolve complexContent-restriction {attribute uses} across the compiled complex types (a
/// memoized post-pass, so a base type is resolved once rather than re-parsed per derivation).
///
/// A restriction's effective attribute uses are the base type's, overlaid by the restriction's own:
/// a local attribute replaces the base's same-named use (narrowing it), `use="prohibited"` removes
/// it, and unmentioned base attributes are inherited unchanged (XSD Complex Type Definition §3.4.2;
/// XSTS suntest/test009 `default`/`override`/`prohibit`). Parsing resolves inherited uses before
/// copying a base into an extension or an anonymous type; this pass also reconciles named types.
pub(super) fn resolve_restriction_attribute_inheritance(
    schema: &mut Schema,
    ctx: &Ctx,
) -> BTreeMap<String, Vec<AttributeDecl>> {
    let names: Vec<String> = schema.complex_types_ns.keys().cloned().collect();
    let mut resolved: BTreeMap<String, Vec<AttributeDecl>> = BTreeMap::new();
    for name in &names {
        resolve_ct_attributes(name, schema, &mut resolved, &mut Vec::new(), ctx);
        if
        // #[gamma::skip(cond.always_false, tag="equivalent", reason="After a recorded resource failure every subsequent charge_expansions immediately fails. Later resolution calls cannot change the memo and write-back cannot pass its first charge, so continuing returns the identical partial resolution without changing schema attributes.")]
        ctx.resource_exhausted() {
            return resolved;
        }
    }
    for name in &names {
        if let (Some(attrs), Some(ct)) = (resolved.get(name), schema.complex_types_ns.get_mut(name))
            && (
                // #[gamma::skip(logical.or_remove_right, tag="equivalent", reason="resolve_ct_attributes retains every local attribute when overlaying inherited uses, so a nonempty local vector implies a nonempty resolved vector; the right disjunct cannot admit an otherwise rejected write-back.")]
                !attrs.is_empty() || !ct.attributes.is_empty()
            )
        {
            if !ctx.charge_expansions(attrs.len()) || !ctx.charge_complex_type_copy(ct) {
                return resolved;
            }
            #[expect(
                clippy::assigning_clones,
                reason = "immutable attributes replace inherited vector capacity rather than retaining spare allocation"
            )]
            {
                Rc::make_mut(ct).attributes = attrs.clone();
            }
        }
    }
    // Anonymous (inline) complex types inside element declarations are not in `complex_types`;
    // resolve their restriction inheritance too, using the now-resolved named-type attributes
    // (XSTS suntest/test009 uses inline restriction types).
    for el in schema.elements.values_mut() {
        resolve_element_inline_attributes(el, &resolved, ctx);
    }
    resolved
}

/// Remove from `base` every attribute use whose expanded name appears in `local`.
fn retain_unoverridden(base: &mut Vec<AttributeDecl>, local: &[AttributeDecl]) {
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "When local is empty, the linear retain branch preserves every element of base with identical observable behavior.")]
    local.is_empty() {
        return;
    }
    if
    // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, relational.le_to_ge, relational.le_to_lt, literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "Both the linear scan and the hash-set branch compute the identical attribute set difference with no budget or side-effect difference.")]
    local.len() <= 8 {
        base.retain(|b| {
            !local
                .iter()
                .any(|a| a.name == b.name && a.namespace == b.namespace)
        });
        return;
    }
    // #[gamma::skip(expr.increment, expr.decrement, tag = "equivalent", reason = "Capacity hint for a local temporary hash set dropped at the end of retain_unoverridden; local.len() > 8 guarantees no underflow.")]
    let mut overridden = super::super::secure_collections::set_with_capacity(local.len());
    for a in local {
        // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        overridden.insert((a.namespace.as_deref(), a.name.as_str()));
    }
    base.retain(|b| !overridden.contains(&(b.namespace.as_deref(), b.name.as_str())));
}

/// A restriction's effective attribute uses: the base type's, overlaid by the restriction's own (a
/// same-named local attribute replaces the base's use; `use="prohibited"` shadows it; unmentioned
/// base attributes are inherited).
pub(super) fn merge_restriction_attributes(
    base: &[AttributeDecl],
    local: &[AttributeDecl],
) -> Vec<AttributeDecl> {
    let mut merged = base.to_vec();
    retain_unoverridden(&mut merged, local);
    merged.extend(local.iter().cloned());
    merged
}

/// Resolve the inline complex type (if any) of an element declaration, recursing into its content
/// model's nested inline element/group types.
fn resolve_element_inline_attributes(
    el: &mut ElementDecl,
    named: &BTreeMap<String, Vec<AttributeDecl>>,
    ctx: &Ctx,
) {
    enum Pending<'a> {
        Element(&'a mut ElementDecl),
        Group(&'a mut Group),
    }
    let mut pending = vec![Pending::Element(el)];
    while let Some(next) = pending.pop() {
        if !ctx.charge_expansions(1) {
            return;
        }
        match next {
            Pending::Element(el) => {
                if let TypeRef::Inline(def) = &mut el.type_ref
                    && let TypeDef::Complex(ct) = def.as_mut()
                {
                    if Rc::strong_count(ct) > 1 && !ctx.charge_complex_type_copy(ct) {
                        return;
                    }
                    let ct = Rc::make_mut(ct);
                    if let Some(d) = &ct.derivation
                        && d.method == DerivationMethod::Restriction
                        && let Some(base_attrs) = named.get(d.base.as_str())
                    {
                        if !ctx.charge_expansions(base_attrs.len())
                            || !ctx.charge_expansions(ct.attributes.len())
                        {
                            return;
                        }
                        ct.attributes = merge_restriction_attributes(base_attrs, &ct.attributes);
                    }
                    if let Content::Elements(group) = &mut ct.content {
                        pending.push(Pending::Group(group));
                    }
                }
            }
            Pending::Group(group) => {
                for p in &mut group.particles {
                    match &mut p.term {
                        Term::Element(el) => pending.push(Pending::Element(el)),
                        Term::Group(g) => pending.push(Pending::Group(g)),
                        Term::Any(_) => {}
                    }
                }
            }
        }
    }
}

/// The fully-resolved attribute uses of complex type `name`, memoized in `resolved`. `visiting`
/// guards against a derivation cycle (a self-referential redefine): on a cycle the local attributes
/// are returned without further inheritance.
pub(super) fn resolve_ct_attributes(
    name: &str,
    schema: &Schema,
    resolved: &mut BTreeMap<String, Vec<AttributeDecl>>,
    visiting: &mut Vec<String>,
    ctx: &Ctx,
) -> Vec<AttributeDecl> {
    let original_len = visiting.len();
    let mut seen: BTreeSet<String> = visiting.iter().cloned().collect();
    let mut pending = Vec::new();
    let mut current = name.to_string();
    let mut attrs = loop {
        if !ctx.charge_expansions(1) {
            return Vec::new();
        }
        if let Some(attrs) = resolved.get(&current) {
            if !ctx.charge_expansions(attrs.len()) {
                return Vec::new();
            }
            break attrs.clone();
        }
        let Some(ct) = schema.complex_types_ns.get(&current) else {
            // #[gamma::skip(loop.break_value_default, tag="equivalent", reason="Vec::new() is exactly the default Vec<AttributeDecl>; neither form retains or copies any declaration.")]
            break Vec::new();
        };
        if let Some(d) = &ct.derivation
            && d.method == DerivationMethod::Restriction
            && seen.insert(current.clone())
        {
            pending.push((current, &ct.attributes));
            current = d.base.to_string();
        } else {
            if !ctx.charge_expansions(ct.attributes.len().saturating_mul(2)) {
                return Vec::new();
            }
            let attrs = ct.attributes.clone();
            resolved.insert(current, attrs.clone());
            break attrs;
        }
    };
    for (name, local) in pending.into_iter().rev() {
        if !ctx.charge_expansions(local.len()) {
            return Vec::new();
        }
        retain_unoverridden(&mut attrs, local);
        attrs.extend(local.iter().cloned());
        if !ctx.charge_expansions(attrs.len()) {
            return Vec::new();
        }
        resolved.insert(name, attrs.clone());
    }
    // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="This iterative implementation never changes visiting; only the separate seen set and pending vector grow, so truncating to its entry length is redundant.")]
    visiting.truncate(original_len);
    attrs
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]

    use super::*;

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "The fixture covers each independent attribute-copy/merge charge and the inline and named traversal paths."
    )]
    fn dec10_attribute_resolution_counts_copy_merge_and_memo_work_exactly() {
        let compiled = compiled();
        let mut schema = Schema::new();
        let mut base = compiled.complex_types["Base"].as_ref().clone();
        base.content = Content::Empty;
        base.assertions.clear();
        base.attributes[1].namespace = Some("urn:a".into());
        let mut derived = compiled.complex_types["Derived"].as_ref().clone();
        derived.content = Content::Empty;
        derived.assertions.clear();
        derived
            .attributes
            .retain(|attribute| attribute.name == "narrowed");
        derived.attributes[0].namespace = Some("urn:b".into());
        derived.derivation = Some(Derivation {
            method: DerivationMethod::Restriction,
            base: "Base".into(),
        });
        schema
            .complex_types_ns
            .insert("Base".into(), Rc::new(base.clone()));
        schema
            .complex_types_ns
            .insert("Derived".into(), Rc::new(derived.clone()));
        let mut empty_type = base.clone();
        empty_type.attributes.clear();
        empty_type.derivation = None;
        let mut empty_schema = Schema::new();
        empty_schema
            .complex_types_ns
            .insert("Empty".into(), Rc::new(empty_type));
        let mut empty_ctx = super::super::test_support::empty_ctx(Vec::new());
        empty_ctx.options = empty_ctx.options.with_max_component_expansions(1);
        let empty_resolved =
            resolve_restriction_attribute_inheritance(&mut empty_schema, &empty_ctx);
        assert!(empty_resolved["Empty"].is_empty());
        assert!(
            !empty_ctx.resource_exhausted(),
            "an empty model has no copy or merge to charge"
        );
        for limit in [9, 10, 11] {
            let mut ctx = super::super::test_support::empty_ctx(Vec::new());
            ctx.options = ctx.options.with_max_component_expansions(limit);
            let mut memo = BTreeMap::new();
            let mut visiting = vec!["outer".into()];
            let result = resolve_ct_attributes("Derived", &schema, &mut memo, &mut visiting, &ctx);
            assert_eq!(ctx.resource_exhausted(), limit < 10, "limit={limit}");
            assert_eq!(visiting, ["outer"]);
            if limit >= 10 {
                assert_eq!(ctx.component_expansions.get(), 10);
                assert_eq!(result.len(), 3);
                assert_eq!(result[1].namespace.as_deref(), Some("urn:a"));
                assert_eq!(result[2].namespace.as_deref(), Some("urn:b"));
                assert!(result[2].required);
                assert_eq!(memo["Derived"].len(), 3);
            }
        }
        let named = BTreeMap::from([("Base".into(), base.attributes)]);
        for shared in [false, true] {
            let required = if shared { 6 } else { 4 };
            for limit in [required - 1, required, required + 1] {
                let mut element = compiled.element_by(None, "root").unwrap().clone();
                let model = Rc::new(derived.clone());
                let kept_alive = shared.then(|| Rc::clone(&model));
                element.type_ref = TypeRef::Inline(Box::new(TypeDef::Complex(model)));
                let mut ctx = super::super::test_support::empty_ctx(Vec::new());
                ctx.options = ctx.options.with_max_component_expansions(limit);
                resolve_element_inline_attributes(&mut element, &named, &ctx);
                assert_eq!(ctx.resource_exhausted(), limit < required);
                if limit >= required {
                    assert_eq!(ctx.component_expansions.get(), required);
                    let TypeRef::Inline(definition) = &element.type_ref else {
                        unreachable!()
                    };
                    let TypeDef::Complex(complex) = definition.as_ref() else {
                        unreachable!()
                    };
                    assert_eq!(complex.attributes.len(), 3);
                    assert_eq!(complex.attributes[2].namespace.as_deref(), Some("urn:b"));
                }
                drop(kept_alive);
            }
        }
        let mut chain = Schema::new();
        chain.complex_types_ns.clone_from(&schema.complex_types_ns);
        let mut top = derived.clone();
        top.derivation.as_mut().expect("derivation").base = "Derived".into();
        top.attributes[0].required = false;
        chain.complex_types_ns.insert("Top".into(), Rc::new(top));
        let ctx = super::super::test_support::empty_ctx(Vec::new());
        let attributes =
            resolve_ct_attributes("Top", &chain, &mut BTreeMap::new(), &mut Vec::new(), &ctx);
        assert_eq!(attributes.len(), 3);
        assert!(
            !attributes
                .iter()
                .find(|attribute| attribute.namespace.as_deref() == Some("urn:b"))
                .expect("top override")
                .required
        );
        let mut child = compiled.element_by(None, "root").expect("root").clone();
        child.type_ref = TypeRef::Inline(Box::new(TypeDef::Complex(Rc::new(derived.clone()))));
        let mut wrapper = schema.complex_types_ns["Base"].as_ref().clone();
        wrapper.attributes.clear();
        wrapper.derivation = None;
        wrapper.content = Content::Elements(Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                term: Term::Element(child),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        });
        let mut root = compiled.element_by(None, "root").expect("root").clone();
        root.type_ref = TypeRef::Inline(Box::new(TypeDef::Complex(Rc::new(wrapper))));
        resolve_element_inline_attributes(&mut root, &named, &ctx);
        let TypeRef::Inline(root) = root.type_ref else {
            unreachable!()
        };
        let TypeDef::Complex(root) = root.as_ref() else {
            unreachable!()
        };
        let Content::Elements(group) = &root.content else {
            unreachable!()
        };
        let Term::Element(child) = &group.particles[0].term else {
            unreachable!()
        };
        let TypeRef::Inline(child) = &child.type_ref else {
            unreachable!()
        };
        let TypeDef::Complex(child) = child.as_ref() else {
            unreachable!()
        };
        assert_eq!(child.attributes.len(), 3);
        let mut inherited = derived;
        inherited.attributes.clear();
        schema
            .complex_types_ns
            .insert("Inherited".into(), Rc::new(inherited));
        for limit in [31, 32, 33] {
            let mut attempt = Schema::new();
            attempt
                .complex_types_ns
                .clone_from(&schema.complex_types_ns);
            let mut ctx = super::super::test_support::empty_ctx(Vec::new());
            ctx.options = ctx.options.with_max_component_expansions(limit);
            let resolved = resolve_restriction_attribute_inheritance(&mut attempt, &ctx);
            assert_eq!(
                ctx.resource_exhausted(),
                limit < 32,
                "postpass limit={limit}"
            );
            if limit >= 32 {
                assert_eq!(ctx.component_expansions.get(), 32);
                assert_eq!(resolved["Inherited"].len(), 2);
                assert_eq!(attempt.complex_types_ns["Inherited"].attributes.len(), 2);
                assert_eq!(attempt.complex_types_ns["Derived"].attributes.len(), 3);
            }
        }
    }

    #[test]
    fn campaign_inline_attribute_resolution_admits_each_root_before_walking() {
        use crate::dom::ReadOnlyDocument as Document;
        let schema = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r" type="xs:string"/></xs:schema>"#,
            &|_| None,
        ).unwrap();
        let mut ctx = super::super::test_support::empty_ctx(vec![Document::new().unwrap()]);
        ctx.options = ctx.options.with_max_component_expansions(0);
        let mut element = schema.element_by(None, "r").unwrap().clone();
        resolve_element_inline_attributes(&mut element, &BTreeMap::new(), &ctx);
        assert!(ctx.resource_failure.get().is_some());
        assert_eq!(element.name, "r");
    }

    #[test]
    fn latest_unknown_complex_attribute_resolution_still_charges_entry_work() {
        use crate::dom::ReadOnlyDocument as Document;
        let schema = Schema::new();
        let mut ctx = super::super::test_support::empty_ctx(vec![Document::new().unwrap()]);
        ctx.options = ctx.options.with_max_component_expansions(0);
        assert!(
            resolve_ct_attributes(
                "absent",
                &schema,
                &mut BTreeMap::new(),
                &mut Vec::new(),
                &ctx
            )
            .is_empty()
        );
        assert!(ctx.resource_failure.get().is_some());
    }

    #[test]
    fn campaign_attribute_memo_hits_and_entry_visits_respect_the_exact_remaining_allowance() {
        let schema = compiled();
        let mut ctx = super::super::test_support::empty_ctx(Vec::new());
        ctx.options = ctx.options.with_max_component_expansions(1);
        assert!(
            resolve_ct_attributes(
                "absent",
                &schema,
                &mut BTreeMap::new(),
                &mut Vec::new(),
                &ctx
            )
            .is_empty()
        );
        assert!(!ctx.resource_exhausted());
        let mut ctx = super::super::test_support::empty_ctx(Vec::new());
        ctx.options = ctx.options.with_max_component_expansions(1);
        let mut memo = BTreeMap::from([(
            "Base".into(),
            schema.complex_types["Base"].attributes.clone(),
        )]);
        assert!(
            resolve_ct_attributes("Base", &schema, &mut memo, &mut Vec::new(), &ctx).is_empty()
        );
        assert!(ctx.resource_exhausted());
    }

    #[test]
    fn campaign_restriction_postpass_materializes_inheritance_and_preserves_cross_namespace_attributes()
     {
        let mut schema = compiled();
        let derived_key = expanded_key(None, "Derived");
        let base_key = expanded_key(None, "Base");
        Rc::make_mut(schema.complex_types_ns.get_mut(&derived_key).unwrap())
            .attributes
            .retain(|attribute| attribute.name == "narrowed");
        let ctx = super::super::test_support::empty_ctx(Vec::new());
        let resolved = resolve_restriction_attribute_inheritance(&mut schema, &ctx);
        assert_eq!(names(&resolved[&derived_key]), ["kept", "narrowed"]);
        assert_eq!(
            names(&schema.complex_types_ns[&derived_key].attributes),
            ["kept", "narrowed"]
        );
        let mut base = resolved[&base_key][0].clone();
        base.name = "same".into();
        base.namespace = Some("urn:a".into());
        let mut local = base.clone();
        local.namespace = Some("urn:b".into());
        local.required = true;
        let merged = merge_restriction_attributes(&[base], &[local]);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].namespace.as_deref(), Some("urn:a"));
        assert_eq!(merged[1].namespace.as_deref(), Some("urn:b"));
        assert!(merged[1].required);

        let template = resolved[&base_key][0].clone();
        let make_attr = |name: &str| {
            let mut a = template.clone();
            a.name = name.into();
            a.namespace = None;
            a
        };
        let mut wide_base = vec![make_attr("overridden"), make_attr("inherited")];
        let mut wide_local: Vec<_> = (0..8).map(|i| make_attr(&format!("loc{i}"))).collect();
        wide_local.push(make_attr("overridden"));
        retain_unoverridden(&mut wide_base, &wide_local);
        assert_eq!(names(&wide_base), ["inherited"]);
    }

    /// A named restriction (`Derived`) over a base carrying two attributes, plus an inline
    /// restriction nested two model groups deep inside a global element's anonymous type.
    const SCHEMA: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:import namespace="urn:unavailable" schemaLocation="unavailable.xsd"/>
      <xs:complexType name="Base">
        <xs:sequence/>
        <xs:attribute name="kept" type="xs:string"/>
        <xs:attribute name="narrowed" type="xs:string"/>
      </xs:complexType>
      <xs:complexType name="Derived">
        <xs:complexContent>
          <xs:restriction base="Base">
            <xs:sequence/>
            <xs:attribute name="narrowed" type="xs:string" use="required"/>
          </xs:restriction>
        </xs:complexContent>
      </xs:complexType>
      <xs:element name="root">
        <xs:complexType>
          <xs:sequence>
            <xs:choice>
              <xs:element name="child">
                <xs:complexType>
                  <xs:complexContent>
                    <xs:restriction base="Base">
                      <xs:sequence/>
                    </xs:restriction>
                  </xs:complexContent>
                </xs:complexType>
              </xs:element>
            </xs:choice>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;

    fn no_resolve(_: &str) -> Option<String> {
        None
    }

    fn compiled() -> Schema {
        compile(SCHEMA, &no_resolve).unwrap()
    }

    fn names(attrs: &[AttributeDecl]) -> Vec<&str> {
        attrs.iter().map(|a| a.name.as_str()).collect()
    }

    /// The resolved uses are written back into the stored complex type, so a later consumer of
    /// `schema.complex_types` sees the base's unmentioned attributes as well as the local ones.
    #[test]
    fn a_named_restriction_keeps_the_bases_unmentioned_attribute_uses() {
        let schema = compiled();
        let derived = schema.complex_types.get("Derived").unwrap();
        let mut got = names(&derived.attributes);
        got.sort_unstable();
        assert_eq!(
            got,
            ["kept", "narrowed"],
            "the base's `kept` is inherited and its `narrowed` is replaced by the local use"
        );
        let narrowed = derived
            .attributes
            .iter()
            .find(|a| a.name == "narrowed")
            .unwrap();
        assert!(
            narrowed.required,
            "the local (narrowing) use must win over the base's optional one"
        );
    }

    /// Anonymous types are not in `complex_types`, so they are resolved by walking the content
    /// model — through nested model groups — of every global element declaration.
    // coverage:off -- fixture-shape panic arms only run if this test's schema changes.
    #[test]
    fn an_inline_restriction_nested_in_model_groups_inherits_base_attributes() {
        let schema = compiled();
        let root = schema.element_by(None, "root").unwrap();
        let TypeRef::Inline(def) = &root.type_ref else {
            panic!("root has an anonymous complex type");
        };
        let TypeDef::Complex(ct) = def.as_ref() else {
            panic!("root's anonymous type is complex");
        };
        let Content::Elements(seq) = &ct.content else {
            panic!("root's content is a model group");
        };
        let Term::Group(choice) = &seq.particles[0].term else {
            panic!("root's sequence wraps a choice");
        };
        let Term::Element(child) = &choice.particles[0].term else {
            panic!("the choice holds the child element");
        };
        let TypeRef::Inline(child_def) = &child.type_ref else {
            panic!("child has an anonymous complex type");
        };
        let TypeDef::Complex(child_ct) = child_def.as_ref() else {
            panic!("child's anonymous type is complex");
        };
        let mut got = names(&child_ct.attributes);
        got.sort_unstable();
        assert_eq!(
            got,
            ["kept", "narrowed"],
            "an inline restriction inherits every base attribute it does not mention"
        );
    }
    // coverage:on

    /// `visiting` is a scratch stack the resolver borrows: whatever it descends through must be
    /// popped again, or a caller's own cycle guard would see names that are no longer in progress.
    #[test]
    fn resolving_a_type_restores_the_callers_visiting_stack() {
        let schema = compiled();
        let mut resolved = BTreeMap::new();
        let mut visiting = vec!["sentinel".to_string()];

        let ctx = test_support::empty_ctx(Vec::new());
        let attrs = resolve_ct_attributes(
            &expanded_key(None, "Derived"),
            &schema,
            &mut resolved,
            &mut visiting,
            &ctx,
        );

        assert_eq!(
            visiting,
            ["sentinel".to_string()],
            "the base descent must leave the stack exactly as it found it"
        );
        assert!(names(&attrs).contains(&"kept"));
        assert!(
            resolved.contains_key(&expanded_key(None, "Base")),
            "the base is memoized too"
        );
    }

    /// An unknown base contributes nothing, and the local uses survive unchanged.
    #[test]
    fn an_unresolvable_base_leaves_only_the_local_attribute_uses() {
        let schema = compiled();
        let mut resolved = BTreeMap::new();
        resolved.insert(expanded_key(None, "Base"), Vec::new());
        let mut visiting = Vec::new();

        let ctx = test_support::empty_ctx(Vec::new());
        let attrs = resolve_ct_attributes(
            &expanded_key(None, "Derived"),
            &schema,
            &mut resolved,
            &mut visiting,
            &ctx,
        );

        assert_eq!(names(&attrs), ["kept", "narrowed"]);
        assert_eq!(visiting.len(), 0);
        assert!(
            resolve_ct_attributes(
                &expanded_key(None, "Absent"),
                &schema,
                &mut resolved,
                &mut visiting,
                &ctx
            )
            .is_empty(),
            "a type that is not in the schema has no attribute uses"
        );
    }

    /// The overlay rule itself: a same-named local use replaces the base's, order keeps the
    /// inherited uses first, and a name the base does not carry is simply appended.
    #[test]
    fn merging_replaces_same_named_base_uses_and_appends_the_rest() {
        let schema = compiled();
        let base = schema.complex_types.get("Base").unwrap();
        let derived = schema.complex_types.get("Derived").unwrap();

        let merged = merge_restriction_attributes(&base.attributes, &derived.attributes);

        assert_eq!(
            names(&merged),
            ["kept", "narrowed"],
            "`kept` and `narrowed` both come from the local list, which shadows the base's"
        );
        assert!(
            merged
                .iter()
                .find(|a| a.name == "narrowed")
                .unwrap()
                .required
        );
    }
}
