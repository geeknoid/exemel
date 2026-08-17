//! Compiled-schema type-derivation consistency checks.

use super::super::schema::{key_local, key_ns, reference_parts};
use super::*;

pub(super) fn type_ref_key(reference: &TypeRef) -> Option<String> {
    let TypeRef::Named { ns, local, .. } = reference else {
        return None;
    };
    Some(expanded_key(ns.as_deref(), local))
}

#[cfg(test)]
pub(in crate::xsd::validate) fn schema_errors(
    schema: &Schema,
    xsd11: bool,
    upa_prechecked: bool,
) -> Vec<String> {
    let mut remaining = schema.upa_work_remaining;
    schema_errors_with_budget(schema, xsd11, upa_prechecked, &mut remaining)
        .expect("internal schema fixture fits its UPA budget")
}

#[expect(
    clippy::too_many_lines,
    reason = "one schema walk owns the shared UPA allowance and derivation diagnostics"
)]
pub(in crate::xsd::validate) fn schema_errors_with_budget(
    schema: &Schema,
    xsd11: bool,
    upa_prechecked: bool,
    remaining: &mut usize,
) -> Result<Vec<String>, crate::xsd::CompilationError> {
    fn push_ct<'a>(
        visited: &mut BTreeSet<usize>,
        worklist: &mut Vec<(String, &'a ComplexType)>,
        label: String,
        ct: &'a ComplexType,
    ) {
        // #[gamma::skip(expr.decrement, expr.increment, tag = "equivalent", reason = "Shifting a unique &ComplexType pointer address by a constant preserves injectivity in the visited set.")]
        if visited.insert(ptr::from_ref(ct) as usize) {
            worklist.push((label, ct));
        }
    }
    fn push_decl_inline_cts<'a>(
        visited: &mut BTreeSet<usize>,
        worklist: &mut Vec<(String, &'a ComplexType)>,
        label: &str,
        decl: &'a ElementDecl,
    ) {
        if let TypeRef::Inline(def) = &decl.type_ref
            && let TypeDef::Complex(ct) = def.as_ref()
        {
            push_ct(visited, worklist, label.to_string(), ct);
        }
        for alt in &decl.alternatives {
            if let TypeRef::Inline(def) = &alt.type_ref
                && let TypeDef::Complex(ct) = def.as_ref()
            {
                push_ct(visited, worklist, label.to_string(), ct);
            }
        }
    }
    let mut errors = Vec::new();
    let mut complex_types_ns: Vec<_> = schema.complex_types_ns.iter().collect();
    complex_types_ns.sort_unstable_by(|a, b| a.0.cmp(b.0));
    let mut visited: BTreeSet<usize> = BTreeSet::new();
    let mut worklist: Vec<(String, &ComplexType)> = Vec::new();
    for (name, ct) in complex_types_ns.into_iter().chain(
        schema
            .complex_types
            .iter()
            .filter(|_| schema.complex_types_ns.is_empty() && schema.simple_types_ns.is_empty()),
    ) {
        push_ct(&mut visited, &mut worklist, name.clone(), ct);
    }
    // Inline complex types on top-level element declarations (and their CTA alternatives) are
    // seeded alongside named complex types, and nested local/CTA inline complex types are walked
    // iteratively below.
    for (name, decl) in &schema.elements {
        push_decl_inline_cts(&mut visited, &mut worklist, name, decl);
    }
    while let Some((name, ct)) = worklist.pop() {
        if !upa_prechecked
            && let Content::Elements(group) = &ct.content
            && !super::content_model::check_upa_budget(
                schema,
                group,
                &name,
                &mut errors,
                xsd11,
                remaining,
            )
        {
            return Err(crate::xsd::CompilationError::ResourceLimit {
                resource: crate::xsd::CompilationResource::UpaWork,
                limit: schema.upa_work_limit,
                location: None,
            });
        }
        check_complex_type(schema, ct, &name, &mut errors);
        if let Content::Elements(root_group) = &ct.content {
            let mut groups = vec![root_group];
            while let Some(group) = groups.pop() {
                for particle in &group.particles {
                    match &particle.term {
                        Term::Group(g) => groups.push(g),
                        Term::Element(child_decl) => {
                            if !child_decl.recursive && !child_decl.reference {
                                push_decl_inline_cts(
                                    &mut visited,
                                    &mut worklist,
                                    &child_decl.name,
                                    child_decl,
                                );
                            }
                        }
                        Term::Any(_) => {}
                    }
                }
            }
        }
    }

    // Substitution-group membership must target a declared head (by exact expanded name) and the
    // member's type must validly derive from the head's type. XSD 1.1 permits several heads.
    for decl in schema.elements.values() {
        for (head_ns, head_local) in &decl.substitution_group {
            match schema.element_by(head_ns.as_deref(), head_local) {
                None => {
                    errors.push(format!(
                        "schema: element '{}' has substitutionGroup '{head_local}' which is not declared",
                        decl.name
                    ));
                }
                // A head whose type the member's type does not validly derive from is a schema error.
                // (A head that merely blocks substitution via `block` is not — the member just may not
                // substitute in an instance, enforced by `element_particle_matches`; XSTS
                // Element_w3c/elemT044.)
                Some(h)
                    if !decl.implicit_any_type
                        && !h.implicit_any_type
                        && !type_validly_derives(schema, &decl.type_ref, &h.type_ref) =>
                {
                    errors.push(format!(
                        "schema: element '{}' cannot substitute for '{head_local}' (type is not validly derived from the head type)",
                        decl.name
                    ));
                }
                Some(_) => {}
            }
        }
    }

    Ok(errors)
}

/// Check one complex type for any `final`-blocked derivation.
fn check_complex_type(schema: &Schema, ct: &ComplexType, name: &str, errors: &mut Vec<String>) {
    if let Some(d) = &ct.derivation {
        let (ns, base_local) = reference_parts(&d.base);
        if let Some(base) = schema.complex_type_by(ns, base_local)
            && base.final_.blocks(d.method)
        {
            errors.push(format!(
                "schema: complex type '{name}' cannot derive from '{base_local}' by {:?} (base is final)",
                d.method
            ));
        }
    }
}

pub(super) fn type_validly_derives(schema: &Schema, derived: &TypeRef, base: &TypeRef) -> bool {
    let mut visited = BTreeSet::new();
    type_validly_derives_with(schema, derived, base, &mut visited, 0)
}

const MAX_UNION_DERIVATION_DEPTH: usize = 64;

fn type_validly_derives_with(
    schema: &Schema,
    derived: &TypeRef,
    base: &TypeRef,
    visited: &mut BTreeSet<String>,
    depth: usize,
) -> bool {
    // Every type derives from the ur-types xs:anyType/xs:anySimpleType.
    let derived_key = type_ref_key(derived);
    let base_key = type_ref_key(base);
    if base_key.as_deref().is_some_and(|key| {
        (key_ns(key) == Some(XSD_NS)
            || (key_ns(key).is_none()
                && schema.complex_types_ns.is_empty()
                && schema.simple_types_ns.is_empty()))
            && matches!(key_local(key), "anyType" | "anySimpleType")
    }) {
        return true;
    }
    if derived_key.is_some() && derived_key == base_key {
        return true;
    }
    if let Some(key) = &base_key {
        visited.insert(key.clone());
    }
    match (
        resolve_type_in_schema(schema, derived),
        resolve_type_in_schema(schema, base),
    ) {
        (ResolvedType::Simple(d), ResolvedType::Simple(b)) => {
            let derived_start = derived_key.as_deref().or(d.base.as_deref());
            if let Some(base) = base_key.as_deref()
                && (!(schema.complex_types_ns.is_empty() && schema.simple_types_ns.is_empty())
                    || d.base.is_some())
            {
                if let Some(mut current) = derived_start {
                    let mut seen = BTreeSet::new();
                    while seen.insert(current) {
                        if current == base {
                            return true;
                        }
                        if key_ns(current) == Some(XSD_NS) && key_ns(base) == Some(XSD_NS) {
                            return builtin_derives_from(
                                BuiltIn::resolve(key_local(current)),
                                BuiltIn::resolve(key_local(base)),
                            );
                        }
                        let Some(next) = schema.simple_type_bases.get(current) else {
                            // #[gamma::skip(loop.break_to_continue, tag="equivalent", reason="The current key was just inserted into seen and is not changed in this arm. Continuing immediately fails the while seen.insert(current) guard and reaches the identical union fallback.")]
                            break;
                        };
                        current = next;
                    }
                }
                return simple_derives_from_union_member_with(schema, derived, &b, visited, depth);
            }
            simple_type_compatible(&d, &b)
                || simple_derives_from_union_member_with(schema, derived, &b, visited, depth)
        }
        (ResolvedType::Complex(d_ct), ResolvedType::Complex(_) | ResolvedType::Simple(_)) => {
            // A complex type (with simpleContent) may derive from a simple base, so a complex
            // derived vs a simple base is also valid when the derivation chain reaches it
            // (XSTS Element_w3c/elemT062, elemT064).
            match (derived_key.as_deref(), base_key.as_deref()) {
                (Some(d), Some(b)) => complex_derives_from(schema, d, b),
                (None, Some(b)) => {
                    // An inline (anonymous) derived complex type has no name to look up; walk its
                    // own {derivation} chain instead (XSTS suntest/xsd008: an anonymous restriction
                    // of a substitution-group head's type is validly derived from it).
                    d_ct.derivation.as_ref().is_some_and(|der| {
                        let next = der.base.as_str();
                        next == b || complex_derives_from(schema, next, b)
                    })
                }
                _ => false,
            }
        }
        _ => false,
    }
}

#[cfg(test)]
pub(super) fn type_ref_name(type_ref: &TypeRef) -> Option<&str> {
    match type_ref {
        TypeRef::Named { local, .. } => Some(local),
        TypeRef::Inline(_) => None,
    }
}

/// Clause 2.2.4 of Type Derivation OK (Simple): a type is validly derived from a `union` base when
/// it is (derived from) one of the union's *named* member types. Inline/anonymous members are
/// unreferenceable by a named type, so contribute nothing (XSTS `Particles_w3c/particlesZ012`: an
/// `xsd:integer`-typed element substitutes for a head whose union type lists `xsd:integer`).
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "production callers invoke simple_derives_from_union_member_with with a shared visited set"
    )
)]
pub(super) fn simple_derives_from_union_member(
    schema: &Schema,
    derived: &TypeRef,
    base: &SimpleType,
) -> bool {
    let mut visited = BTreeSet::new();
    simple_derives_from_union_member_with(schema, derived, base, &mut visited, 0)
}

fn simple_derives_from_union_member_with(
    schema: &Schema,
    derived: &TypeRef,
    base: &SimpleType,
    visited: &mut BTreeSet<String>,
    depth: usize,
) -> bool {
    if depth >= MAX_UNION_DERIVATION_DEPTH {
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is false.")]
        return false;
    }
    let SimpleVariety::Union(members) = &base.variety else {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    };
    members.iter().any(|m| match m {
        SimpleRef::Named(name) => {
            let (ns, local) = reference_parts(name);
            let target = TypeRef::Named {
                ns: ns.map(Arc::from),
                local: local.into(),
                linked: super::super::model::ReferenceId::default(),
            };
            if let Some(key) = type_ref_key(&target)
                && !visited.insert(key)
            {
                return false;
            }
            type_validly_derives_with(schema, derived, &target, visited, depth + 1)
        }
        SimpleRef::Inline(_) => false,
    })
}

pub(super) fn resolve_type_in_schema(schema: &Schema, type_ref: &TypeRef) -> ResolvedType {
    match type_ref {
        TypeRef::Inline(def) => match def.as_ref() {
            TypeDef::Complex(ct) => ResolvedType::Complex(Arc::clone(ct)),
            TypeDef::Simple(st) => ResolvedType::Simple(Arc::clone(st)),
        },
        TypeRef::Named { ns, local, .. } => {
            if let Some(ct) = schema.complex_type_by(ns.as_deref(), local) {
                ResolvedType::Complex(Arc::clone(ct))
            } else if let Some(st) = schema.simple_type_by(ns.as_deref(), local) {
                ResolvedType::Simple(Arc::clone(st))
            } else {
                ResolvedType::Simple(Arc::new(SimpleType::atomic(
                    if ns.as_deref().is_none_or(|ns| ns == XSD_NS) {
                        BuiltIn::resolve(local)
                    } else {
                        BuiltIn::Unsupported
                    },
                )))
            }
        }
    }
}

pub(super) fn simple_type_compatible(derived: &SimpleType, base: &SimpleType) -> bool {
    match (&derived.variety, &base.variety) {
        // A built-in atomic type validly derives from another when it is that type or reaches it
        // through the built-in derivation hierarchy (e.g. xs:byte derives from xs:decimal — XSTS
        // Wild/wild064, wild065).
        (SimpleVariety::Atomic(d), SimpleVariety::Atomic(b)) => builtin_derives_from(*d, *b),
        (SimpleVariety::List(_), SimpleVariety::List(_))
        | (SimpleVariety::Union(_), SimpleVariety::Union(_)) => true,
        _ => false,
    }
}

pub(super) fn complex_derives_from(schema: &Schema, derived: &str, base: &str) -> bool {
    let mut current = derived;
    for _ in
        // #[gamma::skip(literal.int_increment, range.exclusive_to_inclusive, tag = "equivalent", reason = "The named-type count covers every productive acyclic derivation step; the extra terminating lookup changes neither the result nor a validation budget.")]
        0..schema.complex_derivation_walk_limit()
    {
        let (ns, local) = reference_parts(current);
        let Some(ct) = schema.complex_type_by(ns, local) else {
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
            false;
        };
        let Some(d) = &ct.derivation else {
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
            false;
        };
        let next = d.base.as_str();
        if reference_parts(next) == reference_parts(base) {
            return true;
        }
        current = next;
    }
    false
}

#[cfg(test)]
mod tests {
    #![expect(clippy::assert_is_empty, reason = "schema verdict assertions")]
    use super::super::super::model::ReferenceId;
    use super::*;

    #[test]
    fn dec10_late_anonymous_union_base_uses_named_member_derivation() {
        let schema = Schema::new();
        let derived = TypeRef::Named {
            ns: Some(XSD_NS.into()),
            local: "int".into(),
            linked: ReferenceId::default(),
        };
        let base = TypeRef::Inline(Box::new(TypeDef::Simple(Arc::new(SimpleType {
            variety: SimpleVariety::Union(vec![SimpleRef::Named(
                expanded_key(Some(XSD_NS), "decimal").into(),
            )]),
            ..SimpleType::atomic(BuiltIn::String)
        }))));
        assert!(type_validly_derives(&schema, &derived, &base));
        let unrelated = TypeRef::Named {
            ns: Some(XSD_NS.into()),
            local: "boolean".into(),
            linked: ReferenceId::default(),
        };
        assert!(!type_validly_derives(&schema, &unrelated, &base));
    }

    #[test]
    fn dec10_late_user_type_with_builtin_local_name_has_no_builtin_ancestry() {
        let mut schema = Schema::new();
        schema.simple_types_ns.insert(
            expanded_key(Some("urn:user"), "int"),
            Arc::new(SimpleType::atomic(BuiltIn::Int)),
        );
        let derived = TypeRef::Named {
            ns: Some("urn:user".into()),
            local: "int".into(),
            linked: ReferenceId::default(),
        };
        let base = TypeRef::Named {
            ns: Some(XSD_NS.into()),
            local: "decimal".into(),
            linked: ReferenceId::default(),
        };
        assert!(!type_validly_derives(&schema, &derived, &base));
        schema.simple_type_bases.insert(
            expanded_key(Some("urn:user"), "int"),
            expanded_key(Some(XSD_NS), "int"),
        );
        assert!(type_validly_derives(&schema, &derived, &base));
    }

    #[test]
    fn dec10_type_derivation_uses_namespace_ancestry_not_atomic_shape_or_ur_spelling() {
        let schema = super::super::super::parse::compile(r#"
          <xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:t" targetNamespace="urn:t">
            <xs:simpleType name="Base"><xs:restriction base="xs:string"/></xs:simpleType>
            <xs:simpleType name="Derived"><xs:restriction base="t:Base"/></xs:simpleType>
            <xs:simpleType name="Other"><xs:restriction base="xs:string"/></xs:simpleType>
            <xs:simpleType name="anyType"><xs:restriction base="xs:int"/></xs:simpleType>
            <xs:simpleType name="Union"><xs:union memberTypes="t:Base xs:int"/></xs:simpleType>
            <xs:complexType name="Content"><xs:simpleContent><xs:extension base="t:Derived"/></xs:simpleContent></xs:complexType>
          </xs:schema>"#, &|_| None).expect("schema");
        let named = |namespace: &str, local: &str| TypeRef::Named {
            ns: Some(namespace.into()),
            local: local.into(),
            linked: ReferenceId::default(),
        };
        for (derived_ns, derived, base_ns, base, expected) in [
            ("urn:t", "Derived", "urn:t", "Base", true),
            ("urn:t", "Other", "urn:t", "Base", false),
            ("urn:t", "Base", "urn:t", "Derived", false),
            ("urn:t", "Derived", "urn:t", "Derived", true),
            ("urn:t", "Content", "urn:t", "Derived", true),
            ("urn:t", "Content", "urn:t", "Other", false),
            ("urn:t", "Derived", "urn:t", "Union", true),
            ("urn:t", "Other", "urn:t", "Union", false),
            ("urn:t", "Derived", "urn:t", "anyType", false),
            (XSD_NS, "int", XSD_NS, "integer", true),
            (XSD_NS, "int", XSD_NS, "decimal", true),
            (XSD_NS, "string", XSD_NS, "decimal", false),
            (XSD_NS, "int", XSD_NS, "unsignedInt", false),
            (XSD_NS, "string", XSD_NS, "anyType", true),
            (XSD_NS, "boolean", XSD_NS, "anySimpleType", true),
        ] {
            assert_eq!(
                type_validly_derives(&schema, &named(derived_ns, derived), &named(base_ns, base)),
                expected,
                "{derived} derives from {base}"
            );
        }

        let anonymous = |base| {
            TypeRef::Inline(Box::new(TypeDef::Simple(Arc::new(SimpleType::atomic(
                base,
            )))))
        };
        assert!(!type_validly_derives(
            &schema,
            &anonymous(BuiltIn::Boolean),
            &anonymous(BuiltIn::String)
        ));
        assert!(type_validly_derives(
            &schema,
            &anonymous(BuiltIn::String),
            &anonymous(BuiltIn::String)
        ));
        let content = Arc::clone(
            schema
                .complex_type_by(Some("urn:t"), "Content")
                .expect("content"),
        );
        let mut nested = (*content).clone();
        nested.derivation.as_mut().expect("derivation").base =
            expanded_key(Some("urn:t"), "Content").into();
        let inline = TypeRef::Inline(Box::new(TypeDef::Complex(content)));
        assert!(type_validly_derives(
            &schema,
            &inline,
            &named("urn:t", "Derived")
        ));
        assert!(!type_validly_derives(
            &schema,
            &inline,
            &named("urn:t", "Other")
        ));
        let nested = TypeRef::Inline(Box::new(TypeDef::Complex(Arc::new(nested))));
        assert!(type_validly_derives(
            &schema,
            &nested,
            &named("urn:t", "Derived")
        ));
    }

    #[test]
    fn campaign_canonical_type_tables_do_not_imply_derivation_from_matching_atomic_shapes() {
        for body in [
            "<xs:complexType name='C'/>",
            "<xs:simpleType name='D'><xs:restriction base='xs:string'/></xs:simpleType><xs:simpleType name='B'><xs:restriction base='xs:string'/></xs:simpleType>",
        ] {
            let schema = super::super::super::parse::compile(
                &format!(
                    "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>{body}</xs:schema>"
                ),
                &|_| None,
            )
            .expect("schema");
            let named = |name: &str| TypeRef::Named {
                ns: None,
                local: name.into(),
                linked: ReferenceId::default(),
            };
            assert!(!type_validly_derives(&schema, &named("D"), &named("B")));
        }
    }

    #[test]
    fn latest_ur_type_admission_distinguishes_legacy_and_each_canonical_table() {
        let derived = TypeRef::Inline(Box::new(TypeDef::Simple(Arc::new(SimpleType::atomic(
            BuiltIn::String,
        )))));
        let mut schema = Schema::new();
        schema.simple_types.insert(
            "anyType".into(),
            Arc::new(SimpleType::atomic(BuiltIn::Boolean)),
        );
        schema
            .type_namespaces
            .insert("anyType".into(), Some("urn:user".into()));
        let user = TypeRef::Named {
            ns: Some("urn:user".into()),
            local: "anyType".into(),
            linked: ReferenceId::default(),
        };
        assert!(!type_validly_derives(&schema, &derived, &user));
        let mut schema = Schema::new();
        schema.simple_types_ns.insert(
            expanded_key(None, "anySimpleType"),
            Arc::new(SimpleType::atomic(BuiltIn::Boolean)),
        );
        assert!(!type_validly_derives(
            &schema,
            &derived,
            &TypeRef::named_local("anySimpleType")
        ));
        let mut schema = Schema::new();
        schema.complex_types_ns.insert(
            expanded_key(None, "anyType"),
            Arc::new(ComplexType {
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
            }),
        );
        assert!(!type_validly_derives(
            &schema,
            &derived,
            &TypeRef::named_local("anyType")
        ));
    }

    #[test]
    fn latest_schema_uses_the_requested_version_for_named_and_inline_upa_and_ignores_legacy_projection()
     {
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="T"><xs:choice><xs:element name="a" type="xs:string"/><xs:any processContents="skip"/></xs:choice></xs:complexType><xs:element name="r" type="T"/></xs:schema>"#;
        let mut schema = super::super::super::parse::compile_with_options(
            source,
            &|_| None,
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11),
        )
        .expect("1.1 prioritizes the element");
        schema
            .elements
            .get_mut(&expanded_key(None, "r"))
            .expect("root")
            .type_ref = TypeRef::Inline(Box::new(TypeDef::Complex(Arc::clone(
            &schema.complex_types["T"],
        ))));
        assert!(schema_errors(&schema, true, false).is_empty());
        assert!(!schema_errors(&schema, false, false).is_empty());
        schema.elements.clear();
        schema.complex_types_ns.clear();
        schema.simple_types_ns.insert(
            expanded_key(None, "S"),
            Arc::new(SimpleType::atomic(BuiltIn::String)),
        );
        assert!(
            schema_errors(&schema, false, false).is_empty(),
            "the legacy projection is not an independent canonical definition"
        );
    }

    #[test]
    fn latest_implicit_any_member_keeps_its_inherited_type_admission() {
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="h" type="xs:string"/><xs:element name="m" type="xs:anyType"/></xs:schema>"#;
        let mut schema = super::super::super::parse::compile(source, &|_| None).expect("fixture");
        let member = schema
            .elements
            .get_mut(&expanded_key(None, "m"))
            .expect("member");
        member.implicit_any_type = true;
        member.substitution_group = vec![(None, "h".into())];
        assert!(schema_errors(&schema, false, false).is_empty());
    }

    #[test]
    fn schema_checks_dedup_cta_inline_legacy_flags_sub_errors_and_union_depth() {
        let base_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="FinalBase"><xs:sequence/></xs:complexType>
          <xs:complexType name="Bad"><xs:complexContent><xs:extension base="FinalBase"/></xs:complexContent></xs:complexType>
          <xs:complexType name="Good"><xs:sequence/></xs:complexType>
        </xs:schema>"#;
        let base_schema =
            super::super::super::parse::compile(base_xsd, &|_| None).expect("fixture");
        let bad_ct = Arc::clone(&base_schema.complex_types["Bad"]);
        let good_ct = Arc::clone(&base_schema.complex_types["Good"]);
        let mut final_base = (*base_schema.complex_types["FinalBase"]).clone();
        final_base.final_.extension = true;
        let final_base = Arc::new(final_base);

        // L41 cond.always_true: shared Arc<ComplexType> visited only once.
        let mut s = Schema::new();
        s.complex_types_ns
            .insert(expanded_key(None, "FinalBase"), Arc::clone(&final_base));
        s.complex_types_ns
            .insert(expanded_key(None, "A"), Arc::clone(&bad_ct));
        s.complex_types_ns
            .insert(expanded_key(None, "B"), Arc::clone(&bad_ct));
        assert_eq!(schema_errors(&s, false, true).len(), 1);

        // L73 and_remove_left: non-empty complex_types_ns disables legacy complex_types scan even when simple_types_ns is empty.
        let mut s = Schema::new();
        s.complex_types_ns
            .insert(expanded_key(None, "FinalBase"), Arc::clone(&final_base));
        s.complex_types_ns
            .insert(expanded_key(None, "Good"), Arc::clone(&good_ct));
        s.complex_types
            .insert("LegacyBad".into(), Arc::clone(&bad_ct));
        assert!(schema_errors(&s, false, true).is_empty());

        // L60 (CTA inline CT) + L109/L110 (nested child inline CT: normal vs recursive vs reference).
        let make_inline_decl = |name: &str, recursive: bool, reference: bool| ElementDecl {
            name: name.into(),
            namespace: None,
            type_ref: TypeRef::Inline(Box::new(TypeDef::Complex(Arc::clone(&bad_ct)))),
            implicit_any_type: false,
            nillable: false,
            is_abstract: false,
            default: None,
            fixed: None,
            substitution_group: Vec::new(),
            constraints: Vec::new(),
            recursive,
            reference,
            block: DerivationSet::default(),
            alternatives: Vec::new(),
        };
        let mut s = Schema::new();
        s.complex_types_ns
            .insert(expanded_key(None, "FinalBase"), Arc::clone(&final_base));
        let mut cta_decl = make_inline_decl("r", false, false);
        cta_decl.type_ref = TypeRef::named_local("Good");
        cta_decl
            .alternatives
            .push(crate::xsd::validate::model::TypeAlternative {
                test: Some("true()".into()),
                type_ref: TypeRef::Inline(Box::new(TypeDef::Complex(Arc::clone(&bad_ct)))),
                namespaces: Arc::new(alloc::collections::BTreeMap::new()),
                default_ns: None,
            });
        s.elements.insert(expanded_key(None, "r"), cta_decl);
        assert_eq!(schema_errors(&s, true, true).len(), 1);

        for (recursive, reference, expected_errs) in
            [(false, false, 1), (true, false, 0), (false, true, 0)]
        {
            let mut s = Schema::new();
            s.complex_types_ns
                .insert(expanded_key(None, "FinalBase"), Arc::clone(&final_base));
            let holder = Arc::new(ComplexType {
                attributes: Vec::new(),
                attribute_wildcard: None,
                content: Content::Elements(Group {
                    compositor: Compositor::Sequence,
                    particles: vec![Particle {
                        term: Term::Element(make_inline_decl("child", recursive, reference)),
                        min_occurs: 1,
                        max_occurs: MaxOccurs::Bounded(1),
                    }],
                }),
                mixed: false,
                is_abstract: false,
                derivation: None,
                final_: DerivationSet::default(),
                block: DerivationSet::default(),
                assertions: Vec::new(),
                open_content: None,
            });
            s.complex_types_ns
                .insert(expanded_key(None, "Holder"), holder);
            assert_eq!(
                schema_errors(&s, false, true).len(),
                expected_errs,
                "recursive={recursive} reference={reference}"
            );
        }
    }

    #[test]
    fn schema_checks_sub_errors_legacy_base_and_union_depth() {
        let make_decl = |name: &str, type_ref: TypeRef| ElementDecl {
            name: name.into(),
            namespace: None,
            type_ref,
            implicit_any_type: false,
            nillable: false,
            is_abstract: false,
            default: None,
            fixed: None,
            substitution_group: Vec::new(),
            constraints: Vec::new(),
            recursive: false,
            reference: false,
            block: DerivationSet::default(),
            alternatives: Vec::new(),
        };

        // L141/L145: invalid substitution group head/member derivation recorded by check_schema.
        let mut s = Schema::new();
        let head = make_decl(
            "head",
            TypeRef::Named {
                ns: Some(XSD_NS.into()),
                local: "int".into(),
                linked: ReferenceId::default(),
            },
        );
        let mut mem = make_decl(
            "mem",
            TypeRef::Named {
                ns: Some(XSD_NS.into()),
                local: "string".into(),
                linked: ReferenceId::default(),
            },
        );
        mem.substitution_group = vec![(None, "head".into())];
        s.elements.insert(expanded_key(None, "head"), head);
        s.elements.insert(expanded_key(None, "mem"), mem);
        let sub_errs = schema_errors(&s, false, true);
        assert!(
            sub_errs.iter().any(|e| e.contains("cannot substitute")),
            "{sub_errs:?}"
        );

        // L212/L213: legacy schema with explicit d.base follows simple_type_bases chain even when varieties differ.
        let mut legacy = Schema::new();
        let mut d_st = SimpleType::atomic(BuiltIn::String);
        d_st.base = Some(expanded_key(None, "B").into());
        legacy.simple_types.insert("D".into(), Arc::new(d_st));
        legacy
            .simple_types
            .insert("B".into(), Arc::new(SimpleType::atomic(BuiltIn::Int)));
        legacy
            .simple_type_bases
            .insert(expanded_key(None, "D"), expanded_key(None, "B"));
        assert!(type_validly_derives(
            &legacy,
            &TypeRef::named_local("D"),
            &TypeRef::named_local("B")
        ));

        // L175, L203, L234, L284, L286: exact MAX_UNION_DERIVATION_DEPTH=64 chain and visited tracking.
        let mut deep = Schema::new();
        for i in 0..MAX_UNION_DERIVATION_DEPTH {
            let member = if i + 1 == MAX_UNION_DERIVATION_DEPTH {
                expanded_key(Some(XSD_NS), "int")
            } else {
                expanded_key(None, &format!("U{}", i + 1))
            };
            deep.simple_types_ns.insert(
                expanded_key(None, &format!("U{i}")),
                Arc::new(SimpleType {
                    variety: SimpleVariety::Union(vec![SimpleRef::Named(member.into())]),
                    facets: crate::xsd::validate::model::Facets::default(),
                    id_kind: crate::xsd::validate::model::IdKind::None,
                    base: None,
                }),
            );
        }
        let int_ref = TypeRef::Named {
            ns: Some(XSD_NS.into()),
            local: "int".into(),
            linked: ReferenceId::default(),
        };
        let u0_ref = TypeRef::named_local("U0");
        assert!(type_validly_derives(&deep, &int_ref, &u0_ref));
        assert!(simple_derives_from_union_member(
            &deep,
            &int_ref,
            &deep.simple_types_ns[&expanded_key(None, "U0")]
        ));
        let mut visited = BTreeSet::new();
        assert!(type_validly_derives_with(
            &deep,
            &int_ref,
            &u0_ref,
            &mut visited,
            0
        ));
        assert!(visited.contains(&expanded_key(None, "U0")));
    }

    #[test]
    fn mutation_runtime_ur_types_require_the_builtin_namespace() {
        use alloc::sync::Arc;
        let reference = |namespace: &str, local: &str| TypeRef::Named {
            ns: Some(namespace.into()),
            local: local.into(),
            linked: ReferenceId::default(),
        };
        let derived = reference(XSD_NS, "int");
        let mut schema = Schema::new();
        for local in ["anyType", "anySimpleType"] {
            schema.simple_types_ns.insert(
                expanded_key(Some("urn:user"), local),
                Arc::new(SimpleType::atomic(BuiltIn::String)),
            );
            assert!(type_validly_derives(
                &schema,
                &derived,
                &reference(XSD_NS, local)
            ));
            assert!(!type_validly_derives(
                &schema,
                &derived,
                &reference("urn:user", local)
            ));
        }
        let schema = Schema::new();
        assert!(type_validly_derives(
            &schema,
            &TypeRef::named_local("xs:int"),
            &TypeRef::named_local("anyType")
        ));
    }

    fn element(name: &str) -> Particle {
        Particle {
            term: Term::Element(ElementDecl {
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
            }),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        }
    }

    /// Two `choice` branches that begin with the same element name are ambiguous, which only the
    /// automaton-based UPA check reached from here detects.
    fn ambiguous_type() -> ComplexType {
        let branch = |second: &str| Particle {
            term: Term::Group(Group {
                compositor: Compositor::Sequence,
                particles: vec![element("a"), element(second)],
            }),
            min_occurs: 1,
            max_occurs: MaxOccurs::Bounded(1),
        };
        ComplexType {
            content: Content::Elements(Group {
                compositor: Compositor::Choice,
                particles: vec![branch("b"), branch("c")],
            }),
            ..ur_any_type()
        }
    }

    /// A UPA violation must be reported for a *named* complex type and, separately, for the
    /// anonymous complex type that only an element declaration owns.
    #[test]
    fn upa_is_checked_for_named_and_inline_complex_types() {
        let mut named = Schema::new();
        named
            .complex_types
            .insert("Ambiguous".into(), Arc::new(ambiguous_type()));
        let errors = schema_errors(&named, false, false);
        assert!(
            errors
                .iter()
                .any(|e| e
                    .contains("content model of 'Ambiguous' violates Unique Particle Attribution")),
            "named complex types must be UPA-checked; got {errors:?}"
        );

        let mut inline = Schema::new();
        inline.elements.insert(
            "root".into(),
            ElementDecl {
                name: "root".into(),
                namespace: None,
                type_ref: TypeRef::Inline(Box::new(TypeDef::Complex(Arc::new(ambiguous_type())))),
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
            },
        );
        let errors = schema_errors(&inline, false, false);
        assert!(
            errors
                .iter()
                .any(|e| e.contains("content model of 'root' violates Unique Particle Attribution")),
            "an element's inline complex type must be UPA-checked under the element's name; got {errors:?}"
        );

        // An unambiguous model of the same shape produces no error, so the checks above are not
        // trivially satisfied.
        let mut clean = Schema::new();
        clean.complex_types.insert(
            "Fine".into(),
            Arc::new(ComplexType {
                content: Content::Elements(Group {
                    compositor: Compositor::Sequence,
                    particles: vec![element("a"), element("b")],
                }),
                ..ur_any_type()
            }),
        );
        assert!(
            schema_errors(&clean, false, false).is_empty(),
            "an unambiguous model must be clean"
        );
    }

    /// A type in a namespace the schema does not hold is not a built-in even when its local name
    /// matches one, so it derives from no built-in type.
    #[test]
    fn unknown_foreign_types_do_not_derive_from_same_named_builtins() {
        let named = |ns: &str, local: &str| TypeRef::Named {
            ns: Some(Arc::from(ns)),
            local: local.into(),
            linked: ReferenceId::default(),
        };
        let schema = Schema::new();
        let decimal = named(XSD_NS, "decimal");
        assert!(type_validly_derives(
            &schema,
            &named(XSD_NS, "int"),
            &decimal
        ));
        assert!(!type_validly_derives(
            &schema,
            &named("urn:other", "int"),
            &decimal
        ));
    }

    #[test]
    fn union_derivation_enforces_maximum_nesting_depth() {
        let mut schema = Schema::new();
        for depth in 0..=MAX_UNION_DERIVATION_DEPTH {
            let member = if depth == MAX_UNION_DERIVATION_DEPTH {
                SimpleRef::Named(expanded_key(Some(XSD_NS), "int").into())
            } else {
                SimpleRef::Named(format!("U{}", depth + 1).into())
            };
            schema.simple_types.insert(
                format!("U{depth}"),
                Arc::new(SimpleType {
                    variety: SimpleVariety::Union(vec![member]),
                    ..SimpleType::atomic(BuiltIn::String)
                }),
            );
        }
        let derived = TypeRef::Named {
            ns: Some(XSD_NS.into()),
            local: "int".into(),
            linked: ReferenceId::default(),
        };
        let too_deep = TypeRef::Named {
            ns: None,
            local: "U0".into(),
            linked: ReferenceId::default(),
        };
        let within_limit = TypeRef::Named {
            ns: None,
            local: "U2".into(),
            linked: ReferenceId::default(),
        };
        assert!(!type_validly_derives(&schema, &derived, &too_deep));
        assert!(type_validly_derives(&schema, &derived, &within_limit));

        // Self-referential union member hits the `visited` cycle guard.
        schema.simple_types.insert(
            "Cycle".into(),
            Arc::new(SimpleType {
                variety: SimpleVariety::Union(vec![SimpleRef::Named("Cycle".into())]),
                ..SimpleType::atomic(BuiltIn::String)
            }),
        );
        let cycle = TypeRef::Named {
            ns: None,
            local: "Cycle".into(),
            linked: ReferenceId::default(),
        };
        assert!(!type_validly_derives(&schema, &derived, &cycle));
    }
}
