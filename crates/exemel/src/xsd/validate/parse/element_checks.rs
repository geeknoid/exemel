//! Element and attribute declaration representation checks.

use super::*;
use alloc::borrow::Cow;

/// Per-element schema-representation checks that depend on the element's *set* of attributes and
/// its position (global vs local) rather than on a single attribute value.
#[inline(never)]
pub(super) fn check_element_representation(node: SchemaRef<'_>, ctx: &Ctx) {
    let local = node.local_name().unwrap_or(
        // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "The schema walk passes checked named XSD Elements, so this fallback is unreachable.")]
        "",
    );
    // A declaration is *global* when it is an immediate child of xs:schema (or of a redefine /
    // override, which still contribute top-level components).
    let is_global = node.parent().is_some_and(|p| {
        p.namespace_uri() == Some(XSD_NS)
            && matches!(p.local_name(), Some("schema" | "redefine" | "override"))
    });
    // The XSD-namespace local name of the parent element, if any.
    let parent_local = node
        .parent()
        .filter(|&p| p.namespace_uri() == Some(XSD_NS))
        .and_then(crate::dom::NodeRef::local_name);
    check_common_element_representation(node, ctx, local);
    check_element_kind(node, ctx, local, is_global, parent_local);
}

#[inline(never)]
fn check_common_element_representation(node: SchemaRef<'_>, ctx: &Ctx, local: &str) {
    check_occurs_range(node, ctx);
    check_annotation_placement(node, ctx, local);
    check_no_foreign_content(node, ctx, local);
    check_allowed_attributes(node, ctx, local);
    check_qname_valued_attributes(node, ctx);
    check_vc_attributes(node, ctx);
    check_xsd_namespace_type_refs(node, ctx);
    check_reference_existence(node, ctx, local);
}

#[inline(never)]
fn check_element_kind(
    node: SchemaRef<'_>,
    ctx: &Ctx,
    local: &str,
    is_global: bool,
    parent_local: Option<&str>,
) {
    let has = |name: &str| {
        node.as_element()
            .and_then(|element| element.attribute(name))
            .map(Cow::into_owned)
            .is_some()
    };
    match local {
        // xs:notation requires a name, an identifier, and a top-level position.
        "notation" => check_notation(node, ctx, parent_local),
        // xs:element / xs:attribute must carry exactly one of `name` (a declaration) or `ref` (a
        // reference); a global one must additionally omit the particle- / local-only attributes
        // (XSD src-element/src-attribute; XSTS Attribute_w3c/attA001, Element_w3c).
        "element" | "attribute" => {
            check_element_or_attribute_extras(node, ctx, local, is_global);
        }
        // Every constraining facet requires a `value`.
        "enumeration" | "length" | "minLength" | "maxLength" | "minInclusive" | "maxInclusive"
        | "minExclusive" | "maxExclusive" | "totalDigits" | "fractionDigits" | "whiteSpace"
        | "pattern" | "explicitTimezone" => {
            if !has("value") {
                ctx.error(format!("xs:{local} facet requires a 'value'"));
            }
        }
        // Identity-constraint pieces have required attributes, and the constraints themselves may
        // only appear inside an element declaration (XSD src-identity-constraint; XSTS
        // IdentityConstraint_w3c/idA020,idA021).
        "selector" | "field" => check_selector_field(node, ctx, local, parent_local),
        "key" | "unique" | "keyref" => {
            check_identity_constraint(node, ctx, local, parent_local);
        }
        // A top-level type definition requires a name, and a *local* one must not have one (XSD
        // src-ct / src-simple-type).
        "simpleType" | "complexType" => check_type_definition(node, ctx, local, is_global),
        // Model-group compositors take no `name` and only contain particles (XSTS
        // ModelGroups_w3c/mgA013,mgB008); an `xs:all` is further limited to maxOccurs 0/1.
        "all" | "sequence" | "choice" => check_compositor(node, ctx, local),
        // A top-level xs:group / xs:attributeGroup is a named definition; a local one is a `ref`.
        // (XSD src-attribute_group / src-model_group; XSTS Group_w3c/attgB002.)
        "group" | "attributeGroup" => {
            check_group_or_attribute_group(node, ctx, local, is_global);
        }
        // Facet co-occurrence and simpleContent-base checks for a restriction step.
        "restriction" => check_restriction(node, ctx, parent_local),
        // A simpleContent extension's base must have simple content, and it may only add
        // attribute/attributeGroup/anyAttribute (no particle) (XSTS ComplexType_w3c/ctE003,ctE004,ctE011).
        // A simpleContent/complexContent extension has content-model constraints depending on the
        // wrapper (XSTS ComplexType_w3c/ctE003,ctG003).
        "extension" => check_extension(node, ctx, parent_local),
        // include / redefine require a schemaLocation (import's is optional) (XSTS
        // Schema_w3c/schB3).
        "include" | "redefine" if !has("schemaLocation") => {
            ctx.error(format!("xs:{local} requires a 'schemaLocation'"));
        }
        // simpleContent / complexContent must contain exactly one restriction or extension (XSTS
        // ComplexType_w3c/ctC009).
        "simpleContent" | "complexContent" => check_derivation_wrapper(node, ctx, local),
        // A wildcard's namespace spelling and its annotation-only content.
        "any" | "anyAttribute" => check_wildcard(node, ctx, local),
        // xs:list has exactly one of itemType / inline simpleType; xs:union has memberTypes and/or
        // at least one inline simpleType (XSD src-list / src-union; XSTS SimpleType_w3c).
        "list" | "union" => check_list_or_union(node, ctx, local),
        // An xs:annotation may only contain xs:appinfo and xs:documentation — never a nested
        // annotation or other element (XSD src-annotation; XSTS Annotations_w3c/annotB001).
        "annotation"
            if xsd_children(node)
                .any(|c| !matches!(c.local_name(), Some("appinfo" | "documentation"))) =>
        {
            ctx.error("xs:annotation may only contain xs:appinfo and xs:documentation".to_string());
        }
        _ => {}
    }
}

/// A simpleContent derivation's base must itself have simple content: a complex type with
/// element-only/mixed/empty content (or the ur-type `anyType`) is not a valid base (XSTS
/// ur-type `anyType`) is not a valid base (XSTS `ComplexType_w3c/ctE003,ctE004,ctD004`). Resolved
/// only for import-free schemas.
pub(super) fn check_simple_content_base(node: SchemaRef<'_>, ctx: &Ctx) {
    let Some(b) = attr(node, "base") else {
        return;
    };
    let lref = local_ref(b.trim());
    if lref == "anyType" && key_ns(&type_reference_key(ctx, node, &b)) == Some(XSD_NS) {
        ctx.error("simpleContent derivation base must have simple content".to_string());
        return;
    }
    if ctx.ref_is_knowable(node, b.trim())
        && let Some((bidx, bnode)) = resolve_base_complex_type(ctx, node, &b)
    {
        let bdoc = ctx.doc(bidx);
        let ct = parse_complex_type(
            NodeRef::new(bdoc as &dyn Navigator, bnode),
            ctx,
            &mut Vec::new(),
        );
        // XSD §3.4.6 derivation-ok clause 2.2.2.2: a simpleContent *restriction* may derive from a
        // complex base with mixed content whose content particle is ·emptiable· — the restriction
        // reduces it to simple content (XSTS CTA/cta0001, typeAlternatives/s3_12v01). An *extension*
        // still requires a simple-content base.
        let base_ok = matches!(ct.content, Content::Simple(_))
            || (is_xsd(node, "restriction")
                && ct.mixed
                && content_occurrence_bounds(&ct.content).0 == 0);
        if !base_ok {
            ctx.error("simpleContent derivation base must have simple content".to_string());
        }
        // A simpleContent whose underlying simple type is `anySimpleType` admits no length/ordering
        // facets — `anySimpleType` has none (XSTS SimpleType_w3c/stZ010). An empty restriction of it
        // is still valid (stZ007).
        if xsd_children(node).any(|c| {
            matches!(
                c.local_name(),
                Some(
                    "length"
                        | "minLength"
                        | "maxLength"
                        | "minInclusive"
                        | "maxInclusive"
                        | "minExclusive"
                        | "maxExclusive"
                        | "totalDigits"
                        | "fractionDigits"
                )
            )
        }) && let Some(sc) = xsd_children(NodeRef::new(bdoc as &dyn Navigator, bnode))
            .find(|&c| c.local_name() == Some("simpleContent"))
            && let Some(step) = xsd_children(sc)
                .find(|&c| matches!(c.local_name(), Some("extension" | "restriction")))
            && attr(step, "base").as_deref().map(|b| local_ref(b.trim())) == Some("anySimpleType")
        {
            ctx.error("a facet may not be applied to anySimpleType content".to_string());
        }
    }
}

/// Inside a simpleContent derivation only attributes (and, for a restriction, facets / an inline
/// simpleType) may appear; a particle such as a group/sequence is illegal (XSTS
/// `ComplexType_w3c/ctE011, ctD013`).
pub(super) fn check_simple_content_children(node: SchemaRef<'_>, ctx: &Ctx, is_restriction: bool) {
    let mut seen_attribute = false;
    let mut seen_any_attribute = false;
    let mut any_attributes = 0usize;
    for c in xsd_children(node) {
        let name = c.local_name();
        let ok = match name {
            None
            | Some("annotation" | "attribute" | "attributeGroup" | "anyAttribute" | "assert") => {
                true
            }
            Some("simpleType") => is_restriction,
            Some(l) => is_restriction && is_facet(l),
        };
        if !ok {
            ctx.error("invalid child inside a simpleContent derivation".to_string());
            break;
        }
        // The inline simpleType and facets must precede the attribute declarations, and
        // anyAttribute must come last and appear at most once (XSD schema-for-schemas order; XSTS
        // ComplexType_w3c/ctD041, ctG077, Wildcards_w3c/wildQ001).
        match name {
            Some("anyAttribute") => {
                seen_attribute = true;
                seen_any_attribute = true;
                any_attributes += 1;
            }
            Some("attribute" | "attributeGroup") => {
                seen_attribute = true;
                if seen_any_attribute {
                    ctx.error(
                        "xs:anyAttribute must be the last attribute in a simpleContent derivation"
                            .to_string(),
                    );
                    break;
                }
            }
            Some("simpleType") if seen_attribute => {
                ctx.error(
                    "the simpleType must precede attributes in a simpleContent restriction"
                        .to_string(),
                );
                break;
            }
            Some(l) if seen_attribute && is_facet(l) => {
                ctx.error(
                    "facets must precede attributes in a simpleContent restriction".to_string(),
                );
                break;
            }
            _ => {}
        }
    }
    if any_attributes > 1 {
        ctx.error("a simpleContent derivation may have at most one anyAttribute".to_string());
    }
}

/// An element `default`/`fixed` value constraint is illegal on an element typed by a non-mixed
/// complex type (element-only content has no character value); resolved only for import-free
/// schemas (XSTS `Element_w3c/elemD004`).
fn check_inline_value_constraint(inline: SchemaRef<'_>, value: &str, ctx: &Ctx) {
    let ct = parse_complex_type(inline, ctx, &mut Vec::new());
    if matches!(ct.content, Content::Elements(_)) && !ct.mixed {
        ctx.error(
            "an element with 'default'/'fixed' must have simple or mixed content".to_string(),
        );
    } else if let Content::Simple(sr) = &ct.content
        && let Some(cbi) = simple_ref_builtin(sr, ctx)
        && !matches!(
            cbi,
            BuiltIn::Unsupported
                | BuiltIn::GYear
                | BuiltIn::GMonth
                | BuiltIn::GDay
                | BuiltIn::GYearMonth
                | BuiltIn::GMonthDay
        )
    {
        let normalized = crate::xsd::convert::collapse_whitespace(value);
        if cbi.validate_lexical(&normalized).is_err() {
            ctx.error(format!(
                "value constraint {value:?} is not valid for the element's type"
            ));
        }
    }
}

pub(super) fn check_element_value_constraint(node: SchemaRef<'_>, ctx: &Ctx) {
    let Some(value) = attr(node, "default").or_else(|| attr(node, "fixed")) else {
        return;
    };
    let complex_element_only =
        |ct: &ComplexType| matches!(ct.content, Content::Elements(_)) && !ct.mixed;
    // An inline complex type with element-only, non-mixed content has no character value (XSTS
    // Element_w3c/elemG003).
    if let Some(inline) = xsd_children(node).find(|&c| is_xsd(c, "complexType")) {
        check_inline_value_constraint(inline, &value, ctx);
        return;
    }
    let Some(ty) = attr(node, "type") else {
        return;
    };
    let t = ty.trim();
    let bi = referenced_builtin(ctx, node, t);
    // Against a built-in simple type the value constraint must be a valid instance (XSTS
    // Element_w3c/elemD005, ElemDecl/valueConstraint). Gregorian types are skipped (their XSTS
    // lexical forms diverge from exemel's, mirroring the facet-value check).
    let gregorian = matches!(
        bi,
        BuiltIn::GYear | BuiltIn::GMonth | BuiltIn::GDay | BuiltIn::GYearMonth | BuiltIn::GMonthDay
    );
    if !matches!(bi, BuiltIn::Unsupported) && !gregorian {
        // Collapse whitespace before checking (the value is normalized per the type's whiteSpace
        // facet, and collapse is the default for every non-string type).
        let normalized = crate::xsd::convert::collapse_whitespace(&value);
        if bi.validate_lexical(&normalized).is_err() {
            ctx.error(format!("value constraint {value:?} is not a valid {t}"));
        }
    } else if ctx.ref_is_knowable(node, t)
        && let Some(&(sidx, snode)) = ctx.simple_types.get(local_ref(t))
    {
        // A user simple type: the value must at least be lexically valid for its underlying atomic
        // primitive (XSTS ElemDecl/valueConstraint00601), and satisfy its pattern facets
        // (valueConstraint00401). Gregorian primitives are skipped as above.
        let st = parse_simple_type(NodeRef::new(ctx.doc(sidx) as &dyn Navigator, snode), ctx);
        let normalized = crate::xsd::convert::collapse_whitespace(&value);
        if let SimpleVariety::Atomic(cbi) = st.variety
            && !matches!(
                cbi,
                BuiltIn::Unsupported
                    | BuiltIn::GYear
                    | BuiltIn::GMonth
                    | BuiltIn::GDay
                    | BuiltIn::GYearMonth
                    | BuiltIn::GMonthDay
            )
            && cbi.validate_lexical(&normalized).is_err()
        {
            ctx.error(format!(
                "value constraint {value:?} is not valid for type {t}"
            ));
        } else {
            let mut work = ctx.value_work.get();
            let violates = value_violates_patterns_with(
                &st.facets.patterns,
                &value,
                &normalized,
                &mut ctx.regex_scratch.borrow_mut(),
                &mut work,
            );
            ctx.value_work.set(work);
            match violates {
                Some(false) => {}
                Some(true) => ctx.error(format!(
                    "value constraint {value:?} violates a pattern facet of type {t}"
                )),
                None => ctx.error(format!(
                    "value constraint {value:?} of type {t} exceeded the pattern matching work \
                     limit"
                )),
            }
        }
    } else if ctx.ref_is_knowable(node, t)
        && let Some(&(bidx, bnode)) = ctx.complex_types.get(local_ref(t))
    {
        let ct = parse_complex_type(
            NodeRef::new(ctx.doc(bidx) as &dyn Navigator, bnode),
            ctx,
            &mut Vec::new(),
        );
        if complex_element_only(&ct) {
            ctx.error(
                "an element with 'default'/'fixed' must have simple or mixed content".to_string(),
            );
        } else if let Content::Simple(sr) = &ct.content
            && let Some(cbi) = simple_ref_builtin(sr, ctx)
            && !matches!(
                cbi,
                BuiltIn::Unsupported
                    | BuiltIn::GYear
                    | BuiltIn::GMonth
                    | BuiltIn::GDay
                    | BuiltIn::GYearMonth
                    | BuiltIn::GMonthDay
            )
        {
            // The value must be valid against the simpleContent type (XSTS
            // ElemDecl/valueConstraint00401).
            let normalized = crate::xsd::convert::collapse_whitespace(&value);
            if cbi.validate_lexical(&normalized).is_err() {
                ctx.error(format!(
                    "value constraint {value:?} is not valid for type {t}"
                ));
            }
        }
    }
}

/// The ID/IDREF/IDREFS identity kind a built-in (or directly-named) type has, if any. `BuiltIn`
/// folds these into `NCName`, so the distinction is recovered from the type's local name.
pub(super) fn builtin_id_kind(name: &str) -> IdKind {
    match local_ref(name) {
        "ID" => IdKind::Id,
        "IDREF" => IdKind::IdRef,
        "IDREFS" => IdKind::IdRefs,
        "ENTITY" => IdKind::Entity,
        "ENTITIES" => IdKind::Entities,
        _ => IdKind::None,
    }
}

/// The ID/IDREF identity kind of a simple-type reference: a built-in name, or a user simple type
/// resolved to its restriction base's kind (used for an `xs:list` item type).
pub(super) fn simple_ref_id_kind(item: &SimpleRef, ctx: &Ctx) -> IdKind {
    match item {
        SimpleRef::Inline(st) => st.id_kind,
        SimpleRef::Named(name) => {
            if name.contains('\u{1f}') {
                if key_ns(name) == Some(XSD_NS) {
                    return builtin_id_kind(key_local(name));
                }
                return ctx
                    .simple_types_ns
                    .get(name.as_str())
                    .map_or(IdKind::None, |&(idx, node)| {
                        parse_simple_type(NodeRef::new(ctx.doc(idx), node), ctx).id_kind
                    });
            }
            let direct = builtin_id_kind(name);
            if direct != IdKind::None {
                return direct;
            }
            if let Some(&(idx, node)) = ctx.simple_types.get(local_ref(name)) {
                return parse_simple_type(NodeRef::new(ctx.doc(idx) as &dyn Navigator, node), ctx)
                    .id_kind;
            }
            IdKind::None
        }
    }
}

/// Whether `type_name`, written at `at`, is `xs:ID` or a user simple type that restricts down to
/// `xs:ID`. Each step resolves by expanded name, so a user type that is merely named `ID` does not
/// count. Uses the raw type name because `BuiltIn` folds `ID`/`IDREF`/`ENTITY` into `NCName`,
/// losing the distinction.
pub(super) fn type_derived_from_id(ctx: &Ctx, at: SchemaRef<'_>, type_name: &str) -> bool {
    let id = expanded_key(Some(XSD_NS), "ID");
    let mut current = type_reference_key(ctx, at, type_name);
    for _ in 0..128 {
        if current == id {
            return true;
        }
        let Some(&(idx, node)) = ctx.simple_types_ns.get(&current) else {
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
            false;
        };
        let doc = ctx.doc(idx);
        let Some((restriction, base)) = xsd_children(NodeRef::new(doc as &dyn Navigator, node))
            .find(|&c| c.local_name() == Some("restriction"))
            .and_then(|r| Some((r, attr(r, "base")?)))
        else {
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
            false;
        };
        current = type_reference_key(ctx, restriction, base.trim());
    }
    false
}

/// The atomic built-in underlying a simple-type reference, following named user restrictions to
/// their primitive; `None` for list/union or unresolved types. A named user type is an expanded
/// key from [`simple_type_reference`], so it resolves through the expanded-name table only.
pub(super) fn simple_ref_builtin(sr: &SimpleRef, ctx: &Ctx) -> Option<BuiltIn> {
    match sr {
        SimpleRef::Inline(st) => match st.variety {
            SimpleVariety::Atomic(bi) => Some(bi),
            _ => None,
        },
        SimpleRef::Named(name) => {
            let (ns, local) = super::super::schema::reference_parts(name);
            let bi = if ns == Some(XSD_NS) || !name.contains('\u{1f}') {
                BuiltIn::resolve(local)
            } else {
                BuiltIn::Unsupported
            };
            if !matches!(bi, BuiltIn::Unsupported) {
                return Some(bi);
            }
            let &(idx, node) = ctx.simple_types_ns.get(name.as_str())?;
            match parse_simple_type(NodeRef::new(ctx.doc(idx) as &dyn Navigator, node), ctx).variety
            {
                SimpleVariety::Atomic(bi) => Some(bi),
                _ => None,
            }
        }
    }
}

/// XSD 1.0 forbids any value constraint (`default` or `fixed`) on an `xs:ID`-typed declaration; XSD
/// 1.1 removes this restriction. The type must resolve to `xs:ID` within the loaded schema set, so
/// this only reports when the derivation is known.
fn check_id_value_constraint(node: SchemaRef<'_>, ctx: &Ctx) {
    let has_constraint = node
        .as_element()
        .and_then(|element| element.attribute("default"))
        .map(Cow::into_owned)
        .is_some()
        || node
            .as_element()
            .and_then(|element| element.attribute("fixed"))
            .map(Cow::into_owned)
            .is_some();
    if has_constraint
        && ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd10
        && let Some(ty) = node
            .as_element()
            .and_then(|element| element.attribute("type"))
            .map(Cow::into_owned)
        && ctx.ref_is_knowable(node, ty.trim())
        && type_derived_from_id(ctx, node, ty.trim())
    {
        ctx.error(
            "an xs:ID-typed declaration may not have a value constraint in XSD 1.0".to_string(),
        );
    }
}

/// Whether any ancestor of `node` is an `xs:restriction`.
/// A `targetNamespace` on a *local* element/attribute is allowed when it equals the schema's target
/// namespace (a no-op) or appears within a complexType restriction whose base is **not** `xs:anyType`
/// (the renamed local must correspond to a component of the restricted base, and `xs:anyType` has
/// none — XSD 1.1 §3.3.3/§3.2.2; XSTS `constraintsOnAttribute` `s3_2_3si05`,`s3_2_3si08`). A differing
/// target namespace outside such a restriction is invalid (and in XSD 1.0 the attribute is not
/// permitted at all). Rejecting only that case is FN-safe (src-element.3.3.3).
pub(super) fn check_local_target_namespace(node: SchemaRef<'_>, ctx: &Ctx, local: &str) {
    if let Some(tns) = attr(node, "targetNamespace") {
        // `targetNamespace` explicitly sets the local declaration's namespace, so a co-occurring
        // `form` (the qualified/unqualified shorthand) is redundant and disallowed (XSD 1.1 §3.2.3;
        // XSTS constraintsOnAttribute/s3_2_3si03).
        if node
            .as_element()
            .and_then(|element| element.attribute("form"))
            .map(Cow::into_owned)
            .is_some()
        {
            ctx.error(format!(
                "xs:{local} may not have both 'form' and 'targetNamespace'"
            ));
        }
        if ctx.target_ns.as_deref() != Some(tns.trim()) {
            let restriction_ok = enclosing_restriction_base(node)
                .as_deref()
                .is_some_and(|b| !matches!(local_ref(b), "anyType" | "anySimpleType"));
            if !restriction_ok {
                ctx.error(format!(
                    "xs:{local} 'targetNamespace' must equal the schema's target namespace or appear within a restriction of a non-anyType base"
                ));
            }
        }
    }
}

/// Value-constraint/`use` rules specific to an `<xs:attribute>`: a `default` requires
/// `use="optional"` (XSTS `Attribute_w3c`/attKb004), and under XSD 1.1 a prohibited attribute may not
/// carry a `fixed` value constraint (src-attribute; XSTS `Attribute_w3c`/attKb009,attKc009 — valid in
/// XSD 1.0, invalid in 1.1). `fixed` with `use="required"` stays valid in both versions.
fn check_attribute_use_value_constraint(node: SchemaRef<'_>, ctx: &Ctx) {
    let use_ = attr(node, "use");
    let use_ = use_.as_deref().map(str::trim);
    if node
        .as_element()
        .and_then(|element| element.attribute("default"))
        .map(Cow::into_owned)
        .is_some()
        && matches!(use_, Some("required" | "prohibited"))
    {
        ctx.error("an xs:attribute 'default' requires use='optional'".to_string());
    }
    if node
        .as_element()
        .and_then(|element| element.attribute("fixed"))
        .map(Cow::into_owned)
        .is_some()
        && use_ == Some("prohibited")
        && ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd11
    {
        ctx.error("a prohibited xs:attribute may not have a 'fixed' value".to_string());
    }
}

/// The declaration-only and reference-only attribute prohibitions. A global declaration carries
/// neither the particle nor the local-form attributes; a local `xs:element` has no
/// `abstract`/`substitutionGroup`/`final` (XSD src-element; XSTS `Particles_w3c/particlesDa`*); and a
/// *reference* only carries occurrence/use/id/annotation, never the declaration-only properties
/// (XSD src-element/src-attribute; XSTS `ElemDecl`/name*).
fn check_element_or_attribute_prohibitions(
    node: SchemaRef<'_>,
    ctx: &Ctx,
    local: &str,
    is_global: bool,
) {
    let has = |n: &str| {
        node.as_element()
            .and_then(|element| element.attribute(n))
            .map(Cow::into_owned)
            .is_some()
    };

    if is_global {
        let prohibited: &[&str] = if local == "element" {
            &["ref", "form", "minOccurs", "maxOccurs"]
        } else {
            &["ref", "form", "use"]
        };
        for a in prohibited {
            if has(a) {
                ctx.error(format!("global xs:{local} must not have '{a}'"));
            }
        }
    } else if local == "element" {
        for a in ["abstract", "substitutionGroup", "final"] {
            if has(a) {
                ctx.error(format!("local xs:element must not have '{a}'"));
            }
        }
    }

    if has("ref") {
        let prohibited: &[&str] = if local == "element" {
            &[
                "type",
                "nillable",
                "default",
                "fixed",
                "form",
                "block",
                "abstract",
                "substitutionGroup",
                "final",
            ]
        } else {
            &["type", "form"]
        };
        for a in prohibited {
            if has(a) {
                ctx.error(format!("an xs:{local} reference must not have '{a}'"));
            }
        }
    }
}

/// The `xs:attribute`-only representation constraints: the {type definition} must be a simple type
/// (XSD src-attribute; XSTS `Attribute_w3c/attD002`), the {name} must not be `xmlns` (XSTS
/// `Attribute_w3c/attKb015`, attKc015), and a reference's `fixed` must match the referenced
/// attribute's (XSD Attribute Use; XSTS `Attribute_w3c/attO025`, `Additional_w3c/addB108`).
fn check_attribute_specific_constraints(node: SchemaRef<'_>, ctx: &Ctx) {
    if let Some(ty) = attr(node, "type")
        && ctx
            .complex_types_ns
            .contains_key(&type_reference_key(ctx, node, ty.trim()))
    {
        ctx.error(format!("xs:attribute type {ty:?} must be a simple type"));
    }

    if attr(node, "name").as_deref() == Some("xmlns") {
        ctx.error("an attribute must not be named 'xmlns'".to_string());
    }

    if let Some(r) = attr(node, "ref")
        && ctx.ref_is_knowable(node, r.trim())
        && let Some(f) = attr(node, "fixed")
        && let Some(&(aidx, anode)) = ctx.attributes.get(local_ref(&r))
        && let Some(bf) = attr(
            NodeRef::new(ctx.doc(aidx) as &dyn Navigator, anode),
            "fixed",
        )
        && f != bf
    {
        ctx.error(
            "an attribute reference's 'fixed' must match the referenced attribute".to_string(),
        );
    }
}

/// An element may only contain an annotation, one inline type, and identity constraints; an
/// attribute only an annotation and an inline `simpleType` (XSD src-element/src-attribute; XSTS
/// `Attribute_w3c/attP001,attP002`, attQ002).
fn check_element_or_attribute_children(node: SchemaRef<'_>, ctx: &Ctx, local: &str) {
    let allowed: &[&str] = if node
        .as_element()
        .and_then(|element| element.attribute("ref"))
        .map(Cow::into_owned)
        .is_some()
    {
        // A reference is not a declaration, so it may only carry an annotation (XSTS
        // Element_w3c/elemP007).
        &["annotation"]
    } else if local == "attribute" {
        &["annotation", "simpleType"]
    } else {
        &[
            "annotation",
            "simpleType",
            "complexType",
            "alternative",
            "key",
            "keyref",
            "unique",
        ]
    };

    if xsd_children(node).any(|c| c.local_name().is_some_and(|l| !allowed.contains(&l))) {
        ctx.error(format!("xs:{local} has an invalid child element"));
    }
}

pub(super) fn check_element_or_attribute(
    node: SchemaRef<'_>,
    ctx: &Ctx,
    local: &str,
    is_global: bool,
) {
    let has = |n: &str| {
        node.as_element()
            .and_then(|element| element.attribute(n))
            .map(Cow::into_owned)
            .is_some()
    };
    if has("name") == has("ref") {
        ctx.error(format!(
            "xs:{local} must have exactly one of 'name' or 'ref'"
        ));
    }
    // `default` and `fixed` are mutually exclusive (XSD src-element/src-attribute; XSTS
    // Element_w3c/elemD003, Attribute_w3c).
    if has("default") && has("fixed") {
        ctx.error(format!(
            "xs:{local} may not have both 'default' and 'fixed'"
        ));
    }
    // XSD 1.1 `inheritable` must be a valid xs:boolean (XSTS CTA/cta9006err, cta9007err).
    if let Some(v) = attr(node, "inheritable")
        && !matches!(v.trim(), "true" | "false" | "0" | "1")
    {
        ctx.error(format!("xs:{local} 'inheritable' must be a boolean value"));
    }
    // An attribute `default` requires `use="optional"` (XSTS Attribute_w3c/attKb004), and a
    // prohibited attribute may not carry a `fixed` value constraint under XSD 1.1.
    if local == "attribute" {
        check_attribute_use_value_constraint(node, ctx);
    }
    // At most one inline type definition (XSTS Attribute_w3c/attI006).
    let inline_types = xsd_children(node)
        .filter(|&c| matches!(c.local_name(), Some("simpleType" | "complexType")))
        .count();
    if inline_types > 1 {
        ctx.error(format!("xs:{local} may have at most one inline type"));
    }
    // xs:element child order is (annotation?, (simpleType | complexType)?, (unique | key | keyref)*):
    // an identity constraint may not precede the inline type definition (XSTS
    // `IdentityConstraint_w3c/idZ003`), checked by the caller.
    // A `type` attribute and an inline type definition are mutually exclusive (XSTS
    // Attribute_w3c/attKa011, Element_w3c).
    if has("type") && inline_types > 0 {
        ctx.error(format!(
            "xs:{local} may not have both a 'type' and an inline type"
        ));
    }
    // A `default`/`fixed` value constraint must be a valid instance of the type, and an element's
    // requires simple or mixed content (XSTS Element_w3c/elemD004,elemD005).
    if
    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "check_element_value_constraint immediately returns when neither default nor fixed exists, before checking a type or charging work.")]
    has("default") || has("fixed") {
        check_element_value_constraint(node, ctx);
    }
    // XSD 1.1 (src-element.3.3.3 / src-attribute): a local `targetNamespace` must equal the schema's
    // target namespace or appear within a restriction (XSTS constraintsOnAttribute/s3_2_3si*).
    if !is_global {
        check_local_target_namespace(node, ctx, local);
    }
    // XSD 1.0 forbids any value constraint (`default` or `fixed`) on an `xs:ID`-typed declaration;
    // XSD 1.1 removes this restriction (XSTS ElemDecl/valueconstraint01001m2,m3,m5,m6,
    // Attribute_w3c/attZ013a,attZ013b — each invalid in 1.0, valid in 1.1).
    check_id_value_constraint(node, ctx);
    check_element_or_attribute_prohibitions(node, ctx, local, is_global);
    if local == "attribute" {
        check_attribute_specific_constraints(node, ctx);
    }
    check_element_or_attribute_children(node, ctx, local);
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::assertions_on_result_states,
        clippy::format_push_string,
        clippy::needless_raw_string_hashes,
        clippy::unwrap_used,
        reason = "test code"
    )]

    use super::super::test_support::empty_ctx;
    use super::*;
    use crate::stream::adapters::StringEventReader;
    use crate::xsd::schema_options::SchemaVersion;
    use alloc::format;

    #[test]
    fn campaign_builtin_simple_references_respect_canonical_namespaces_and_missing_types() {
        let sources = [
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:user"><xs:simpleType name="int"><xs:restriction base="xs:string"/></xs:simpleType></xs:schema>"#,
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="int"><xs:restriction base="xs:boolean"/></xs:simpleType></xs:schema>"#,
        ];
        let mut ctx = empty_ctx(
            sources
                .into_iter()
                .map(|source| {
                    Document::parse(StringEventReader::from_str(source)).expect("schema document")
                })
                .collect(),
        );
        ctx.doc_effective_ns = vec![Some("urn:user".into()), None];
        register_top_level(&mut ctx, 0);
        register_top_level(&mut ctx, 1);
        for (name, expected) in [
            ("int".into(), Some(BuiltIn::Int)),
            (expanded_key(Some(XSD_NS), "int"), Some(BuiltIn::Int)),
            (expanded_key(Some("urn:user"), "int"), Some(BuiltIn::String)),
            (expanded_key(None, "int"), Some(BuiltIn::Boolean)),
            (expanded_key(Some("urn:user"), "missing"), None),
        ] {
            assert_eq!(
                simple_ref_builtin(&SimpleRef::Named(name.into()), &ctx),
                expected
            );
        }
    }

    // coverage:off -- test resolver refuses all locations; these fixtures have no external links.
    fn no_resolve(_: &str) -> Option<String> {
        None
    }
    // coverage:on

    fn schema(body: &str) -> String {
        format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#)
    }

    fn latest_context(body: &str) -> Ctx {
        let xml = schema(body);
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let mut ctx = empty_ctx(vec![doc]);
        register_top_level(&mut ctx, 0);
        ctx
    }

    #[test]
    fn latest_simple_content_base_admission_requires_restriction_mixed_and_emptiable_together() {
        for method in ["restriction", "extension"] {
            for mixed in [false, true] {
                for minimum in [0, 1] {
                    let ctx = latest_context(&format!(
                        r#"<xs:complexType name="Base" mixed="{mixed}"><xs:sequence><xs:element name="a" minOccurs="{minimum}"/></xs:sequence></xs:complexType><xs:complexType name="D"><xs:simpleContent><xs:{method} base="Base"/></xs:simpleContent></xs:complexType>"#
                    ));
                    let node = ctx
                        .doc(0)
                        .root()
                        .descendants()
                        .find(|&n| is_xsd(n, method))
                        .unwrap();
                    check_simple_content_base(node, &ctx);
                    let admitted = method == "restriction" && mixed && minimum == 0;
                    assert_eq!(
                        ctx.errors.borrow().len(),
                        usize::from(!admitted),
                        "{method}/{mixed}/{minimum}"
                    );
                    if !admitted {
                        assert_eq!(
                            ctx.errors.borrow()[0],
                            "simpleContent derivation base must have simple content"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn latest_local_prohibitions_keep_all_three_diagnostics_in_declaration_order() {
        let ctx = latest_context(
            r#"<xs:element name="e" abstract="true" substitutionGroup="h" final="extension"/>"#,
        );
        let node = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&n| is_xsd(n, "element"))
            .unwrap();
        check_element_or_attribute_prohibitions(node, &ctx, "element", false);
        assert_eq!(
            ctx.errors.borrow().as_slice(),
            &[
                "local xs:element must not have 'abstract'".to_string(),
                "local xs:element must not have 'substitutionGroup'".to_string(),
                "local xs:element must not have 'final'".to_string(),
            ]
        );
    }

    #[test]
    fn latest_gregorian_value_waiver_and_pattern_work_meter_remain_distinct() {
        for builtin in ["gYear", "gMonth", "gDay", "gYearMonth", "gMonthDay"] {
            let ctx = latest_context(&format!(
                r#"<xs:element name="e" type="xs:{builtin}" default="invalid"/>"#
            ));
            let node = ctx
                .doc(0)
                .root()
                .descendants()
                .find(|&n| is_xsd(n, "element"))
                .unwrap();
            check_element_value_constraint(node, &ctx);
            assert_eq!(ctx.errors.borrow().len(), 0, "{builtin}");
        }
        let ctx = latest_context(
            r#"<xs:simpleType name="S"><xs:restriction base="xs:string"><xs:pattern value="(a|b)*"/></xs:restriction></xs:simpleType><xs:element name="e" type="S" default="ab"/>"#,
        );
        let node = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&n| is_xsd(n, "element"))
            .unwrap();
        ctx.value_work.set(10_000);
        check_element_value_constraint(node, &ctx);
        assert_eq!(ctx.errors.borrow().len(), 0);
        assert!(ctx.value_work.get() < 10_000);
        assert!(ctx.value_work.get() > 0);
    }

    fn errors(body: &str) -> String {
        compile(&schema(body), &no_resolve)
            .err()
            .unwrap_or_default()
    }

    fn errors_10(body: &str) -> String {
        compile_with_options(
            &schema(body),
            &no_resolve,
            crate::xsd::schema_options::SchemaOptions::default().with_version(SchemaVersion::Xsd10),
        )
        .err()
        .unwrap_or_default()
    }

    /// A `Ctx` whose `simple_types` table holds every top-level `xs:simpleType` in `body`.
    fn ctx_with_simple_types(body: &str) -> Ctx {
        let doc = Document::parse(StringEventReader::from_str(&schema(body))).unwrap();
        let mut ctx = empty_ctx(vec![doc]);
        let registered: Vec<(CompactString, Loc)> = {
            let doc = ctx.doc(0);
            let root = doc.document_element_handle().unwrap();
            doc.node(root)
                .expect("source node")
                .child_elements()
                .filter(|&c| is_xsd(c.as_node(), "simpleType"))
                .filter_map(|c| attr(c.as_node(), "name").map(|n| (n, (0, c.as_node().handle()))))
                .collect()
        };
        ctx.simple_types_ns.extend(
            registered
                .iter()
                .map(|(name, loc)| (expanded_key(None, name), *loc)),
        );
        ctx.simple_types.extend(registered);
        ctx
    }

    /// `xs:annotation` holds only `xs:appinfo` and `xs:documentation`.
    #[test]
    fn an_annotation_may_only_hold_appinfo_and_documentation() {
        let err = errors(r#"<xs:annotation><xs:annotation/></xs:annotation>"#);
        assert!(
            err.contains("xs:annotation may only contain xs:appinfo and xs:documentation"),
            "{err}"
        );
        assert!(
            compile(
                &schema(r#"<xs:annotation><xs:appinfo/><xs:documentation/></xs:annotation>"#),
                &no_resolve
            )
            .is_ok()
        );
    }

    /// A `simpleContent` derivation needs a base that has simple content — including when the base
    /// is spelled `anyType`, unless the schema really does declare a type of that local name.
    #[test]
    fn simple_content_requires_a_simple_content_base() {
        let err = errors(
            r#"<xs:complexType name="D"><xs:simpleContent><xs:extension base="xs:anyType"/></xs:simpleContent></xs:complexType>"#,
        );
        assert!(
            err.contains("simpleContent derivation base must have simple content"),
            "{err}"
        );

        let err = errors(
            r#"<xs:complexType name="B"><xs:sequence><xs:element name="x" type="xs:string"/></xs:sequence></xs:complexType>
               <xs:complexType name="D"><xs:simpleContent><xs:extension base="B"/></xs:simpleContent></xs:complexType>"#,
        );
        assert!(
            err.contains("simpleContent derivation base must have simple content"),
            "an element-only base has no simple content: {err}"
        );

        // A schema that declares its own type named `anyType` is talking about that type.
        let own_any_type = schema(
            r#"<xs:complexType name="anyType"><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType>
               <xs:complexType name="D"><xs:simpleContent><xs:extension base="anyType"/></xs:simpleContent></xs:complexType>"#,
        );
        let compiled = compile(&own_any_type, &no_resolve);
        assert!(compiled.is_ok(), "{compiled:?}");
    }

    /// `anySimpleType` carries no facets, so a simpleContent restriction of a type built on it may
    /// not apply one.
    #[test]
    fn a_facet_may_not_be_applied_to_any_simple_type_content() {
        let err = errors(
            r#"<xs:complexType name="B"><xs:simpleContent><xs:extension base="xs:anySimpleType"/></xs:simpleContent></xs:complexType>
               <xs:complexType name="D"><xs:simpleContent><xs:restriction base="B"><xs:maxLength value="5"/></xs:restriction></xs:simpleContent></xs:complexType>"#,
        );
        assert!(
            err.contains("a facet may not be applied to anySimpleType content"),
            "{err}"
        );
    }

    /// Every structural rule inside a `simpleContent` derivation is reported once: the scan stops at
    /// the first violation rather than repeating itself down the rest of the children.
    #[test]
    fn simple_content_child_rules_are_reported_once_each() {
        let base = r#"<xs:complexType name="B"><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType>"#;
        let case = |children: &str| {
            errors(&format!(
                r#"{base}<xs:complexType name="D"><xs:simpleContent><xs:restriction base="B">{children}</xs:restriction></xs:simpleContent></xs:complexType>"#
            ))
        };

        let err = case(r#"<xs:sequence/><xs:sequence/>"#);
        assert_eq!(
            err.matches("invalid child inside a simpleContent derivation")
                .count(),
            1,
            "{err}"
        );

        let err = case(
            r#"<xs:anyAttribute/><xs:attribute name="a" type="xs:string"/><xs:attribute name="b" type="xs:string"/>"#,
        );
        assert_eq!(
            err.matches("xs:anyAttribute must be the last attribute in a simpleContent derivation")
                .count(),
            1,
            "{err}"
        );

        let inline = r#"<xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType>"#;
        let err = case(&format!(
            r#"<xs:attribute name="a" type="xs:string"/>{inline}{inline}"#
        ));
        assert_eq!(
            err.matches("the simpleType must precede attributes in a simpleContent restriction")
                .count(),
            1,
            "{err}"
        );

        let err = case(
            r#"<xs:attribute name="a" type="xs:string"/><xs:maxLength value="3"/><xs:minLength value="1"/>"#,
        );
        assert_eq!(
            err.matches("facets must precede attributes in a simpleContent restriction")
                .count(),
            1,
            "{err}"
        );

        // `anyAttribute` also closes the attribute section, so a facet after it is out of order.
        let err = case(r#"<xs:anyAttribute/><xs:maxLength value="3"/>"#);
        assert!(
            err.contains("facets must precede attributes in a simpleContent restriction"),
            "an anyAttribute opens the attribute section too: {err}"
        );

        let err = case(r#"<xs:anyAttribute/><xs:anyAttribute/>"#);
        assert!(
            err.contains("a simpleContent derivation may have at most one anyAttribute"),
            "{err}"
        );
    }

    /// An element's `default`/`fixed` needs somewhere for the character value to live, and must be a
    /// valid instance of whatever type the element has.
    #[test]
    fn an_element_value_constraint_must_fit_the_elements_type() {
        let inline_only = r#"<xs:element name="e" default="x"><xs:complexType><xs:sequence><xs:element name="c" type="xs:string"/></xs:sequence></xs:complexType></xs:element>"#;
        let err = errors(inline_only);
        assert!(
            err.contains("an element with 'default'/'fixed' must have simple or mixed content"),
            "inline element-only content: {err}"
        );

        let named = r#"<xs:complexType name="EO"><xs:sequence><xs:element name="c" type="xs:string"/></xs:sequence></xs:complexType>
                       <xs:element name="e" type="EO" default="x"/>"#;
        let err = errors(named);
        assert!(
            err.contains("an element with 'default'/'fixed' must have simple or mixed content"),
            "named element-only content: {err}"
        );

        let err = errors(r#"<xs:element name="e" type="xs:int" default="abc"/>"#);
        assert!(
            err.contains(r#"value constraint "abc" is not a valid xs:int"#),
            "{err}"
        );
        assert!(
            compile(
                &schema(r#"<xs:element name="e" type="xs:int" default="42"/>"#),
                &no_resolve
            )
            .is_ok()
        );

        let user_typed = r#"<xs:simpleType name="MyInt"><xs:restriction base="xs:int"/></xs:simpleType>
                            <xs:element name="e" type="MyInt" default="abc"/>"#;
        let err = errors(user_typed);
        assert!(
            err.contains(r#"value constraint "abc" is not valid for type MyInt"#),
            "{err}"
        );

        let patterned = r#"<xs:simpleType name="Pat"><xs:restriction base="xs:string"><xs:pattern value="[0-9]+"/></xs:restriction></xs:simpleType>
                           <xs:element name="e" type="Pat" default="abc"/>"#;
        let err = errors(patterned);
        assert!(
            err.contains(r#"value constraint "abc" violates a pattern facet of type Pat"#),
            "{err}"
        );
    }

    /// The ID-family identity kinds are recovered from the type's local name, all five of them, and
    /// a user simple type inherits the kind of the type it restricts.
    #[test]
    fn the_id_family_identity_kinds_are_recovered_by_name() {
        assert_eq!(builtin_id_kind("xs:ID"), IdKind::Id);
        assert_eq!(builtin_id_kind("IDREF"), IdKind::IdRef);
        assert_eq!(builtin_id_kind("IDREFS"), IdKind::IdRefs);
        assert_eq!(builtin_id_kind("ENTITY"), IdKind::Entity);
        assert_eq!(builtin_id_kind("ENTITIES"), IdKind::Entities);
        assert_eq!(builtin_id_kind("xs:string"), IdKind::None);

        let ctx = ctx_with_simple_types(
            r#"<xs:simpleType name="MyId"><xs:restriction base="xs:ID"/></xs:simpleType>"#,
        );
        assert_eq!(
            simple_ref_id_kind(&SimpleRef::Named("MyId".into()), &ctx),
            IdKind::Id,
            "a user type restricting xs:ID is still ID-typed"
        );
        assert_eq!(
            simple_ref_id_kind(&SimpleRef::Named("xs:IDREF".into()), &ctx),
            IdKind::IdRef
        );
        assert_eq!(
            simple_ref_id_kind(&SimpleRef::Named("Unknown".into()), &ctx),
            IdKind::None
        );
    }

    /// The `xs:ID` derivation walk follows a bounded number of restriction steps.
    #[test]
    fn the_id_derivation_walk_follows_a_bounded_chain() {
        // `T000` restricts `T001` … `T{links-1}` restricts `xs:ID`: `links` user types, reached on
        // hop `links + 1`.
        let chain = |links: usize| {
            let mut body = String::new();
            for i in 0..links {
                let base = if i + 1 == links {
                    "xs:ID".to_string()
                } else {
                    format!("T{:03}", i + 1)
                };
                body.push_str(&format!(
                    r#"<xs:simpleType name="T{i:03}"><xs:restriction base="{base}"/></xs:simpleType>"#
                ));
            }
            ctx_with_simple_types(&body)
        };

        let derived = |ctx: &Ctx, name: &str| {
            let root = ctx.doc(0).document_element_handle().unwrap();
            type_derived_from_id(ctx, NodeRef::new(ctx.doc(0), root), name)
        };

        let ctx = chain(127);
        assert!(
            derived(&ctx, "T000"),
            "a chain reaching xs:ID on the last admitted hop still resolves"
        );

        let ctx = chain(128);
        assert!(!derived(&ctx, "T000"), "one hop further is refused");

        assert!(derived(&ctx, "xs:ID"));
        assert!(!derived(&ctx, "xs:string"));
    }

    /// XSD 1.0 forbids a value constraint on an `xs:ID`-typed declaration; 1.1 allows it.
    #[test]
    fn xsd_10_rejects_a_value_constraint_on_an_id_typed_declaration() {
        let body = r#"<xs:element name="e" type="xs:ID" fixed="x"/>"#;
        let err = errors_10(body);
        assert!(
            err.contains("an xs:ID-typed declaration may not have a value constraint in XSD 1.0"),
            "{err}"
        );
        assert!(
            compile(&schema(body), &no_resolve).is_ok(),
            "legal in XSD 1.1"
        );
    }

    /// The `use`/value-constraint rules belong to `xs:attribute` alone.
    #[test]
    fn attribute_value_constraint_rules_apply_only_to_attributes() {
        let err = errors(
            r#"<xs:complexType name="T"><xs:sequence/><xs:attribute name="a" type="xs:string" default="x" use="required"/></xs:complexType>"#,
        );
        assert!(
            err.contains("an xs:attribute 'default' requires use='optional'"),
            "{err}"
        );

        let err = errors(
            r#"<xs:complexType name="T"><xs:sequence/><xs:attribute name="a" type="xs:string" fixed="x" use="prohibited"/></xs:complexType>"#,
        );
        assert!(
            err.contains("a prohibited xs:attribute may not have a 'fixed' value"),
            "{err}"
        );
        assert!(
            !errors_10(
                r#"<xs:complexType name="T"><xs:sequence/><xs:attribute name="a" type="xs:string" fixed="x" use="prohibited"/></xs:complexType>"#
            )
            .contains("may not have a 'fixed' value"),
            "XSD 1.0 allows it"
        );

        let err = errors(
            r#"<xs:complexType name="T"><xs:sequence><xs:element name="e" type="xs:string" default="x" use="required"/></xs:sequence></xs:complexType>"#,
        );
        assert!(
            !err.contains("an xs:attribute 'default' requires"),
            "an element is not an attribute: {err}"
        );
    }

    /// The local-declaration prohibitions are `xs:element`'s, and the local `targetNamespace` rule
    /// applies to local declarations only.
    #[test]
    fn declaration_prohibitions_are_scoped_to_their_own_kind_and_position() {
        let err = errors(
            r#"<xs:complexType name="T"><xs:sequence><xs:element name="e" type="xs:string" substitutionGroup="h"/></xs:sequence></xs:complexType>"#,
        );
        assert!(
            err.contains("local xs:element must not have 'substitutionGroup'"),
            "{err}"
        );

        let err = errors(
            r#"<xs:complexType name="T"><xs:sequence/><xs:attribute name="a" type="xs:string" final="restriction"/></xs:complexType>"#,
        );
        assert!(
            !err.contains("local xs:element must not have"),
            "an attribute is not an element: {err}"
        );

        let err = errors(r#"<xs:element name="e" type="xs:string" targetNamespace="urn:other"/>"#);
        assert!(
            !err.contains("must equal the schema's target namespace"),
            "a global declaration has no local targetNamespace rule: {err}"
        );
        let err = errors(
            r#"<xs:complexType name="T"><xs:sequence><xs:element name="e" type="xs:string" targetNamespace="urn:other"/></xs:sequence></xs:complexType>"#,
        );
        assert!(
            err.contains("must equal the schema's target namespace"),
            "{err}"
        );
    }

    /// The `xs:attribute`-only constraints: no `xmlns` name, and a reference's `fixed` must agree
    /// with the declaration's.
    #[test]
    fn attribute_specific_constraints_are_reported() {
        let err = errors(r#"<xs:attribute name="xmlns" type="xs:string"/>"#);
        assert!(
            err.contains("an attribute must not be named 'xmlns'"),
            "{err}"
        );

        let err = errors(
            r#"<xs:attribute name="a" type="xs:string" fixed="one"/>
               <xs:complexType name="T"><xs:sequence/><xs:attribute ref="a" fixed="two"/></xs:complexType>"#,
        );
        assert!(
            err.contains("an attribute reference's 'fixed' must match the referenced attribute"),
            "{err}"
        );
        assert!(
            compile(
                &schema(
                    r#"<xs:attribute name="a" type="xs:string" fixed="one"/>
                       <xs:complexType name="T"><xs:sequence/><xs:attribute ref="a" fixed="one"/></xs:complexType>"#
                ),
                &no_resolve
            )
            .is_ok()
        );
    }

    /// An `xs:attribute` may only hold an annotation and an inline *simple* type; the wider element
    /// child list is not its.
    #[test]
    fn an_attribute_holds_only_an_annotation_and_an_inline_simple_type() {
        let err = errors(
            r#"<xs:attribute name="a"><xs:complexType><xs:sequence/></xs:complexType></xs:attribute>"#,
        );
        assert!(
            err.contains("xs:attribute has an invalid child element"),
            "{err}"
        );

        assert!(
            compile(
                &schema(
                    r#"<xs:attribute name="a"><xs:annotation/><xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType></xs:attribute>"#
                ),
                &no_resolve
            )
            .is_ok()
        );

        let err = errors(
            r#"<xs:element name="e"><xs:complexType><xs:sequence/></xs:complexType></xs:element>"#,
        );
        assert!(
            !err.contains("has an invalid child element"),
            "an inline complexType is an element's business: {err}"
        );
    }
}
